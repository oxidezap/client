//! The daemon, from a process that can open a socket.
//!
//! A thread parks in a blocking read for as long as the connection lives, and
//! the rest of the program writes while it does. That is all a
//! newline-delimited protocol over a local transport needs, and it is why
//! nothing here is async: the runtime the old client owned existed for the
//! network, and the network is somebody else's problem now.
//!
//! Starting a daemon is also this side's job, and only this side's: a page
//! cannot spawn a process, which is why the two front ends differ about what
//! "no daemon" means. Here it means "start one"; there it means "say so".

use std::io::BufReader;
use std::sync::Arc;

use log::info;
use oxidezap_ipc::{Endpoint, Link};

use super::attach;
use super::frames::Frames;
use super::media::Directory;
use super::sink::{Events, ReaderSink};
use super::{Pending, Session, Teardown};

/// How long to give the reader to notice it has been hung up on.
///
/// It normally leaves at once — the connection is shut down before this
/// waits, so its read returns end of file. The bound is for the one case that
/// is not instant: the reader parked publishing into a queue that only the UI
/// drains, which is the thread standing here. Waiting for it forever would
/// deadlock the reconnect; waiting a moment and moving on costs a thread that
/// is already on its way out.
const READER_PATIENCE: std::time::Duration = std::time::Duration::from_secs(2);

/// Connect to the daemon, starting one if nothing is listening.
///
/// Returns the events it will publish. The daemon reloads history for a
/// client that asks for events, so the chats arrive without being asked
/// for separately.
pub(super) fn connect(account: oxidezap_core::AccountId) -> std::io::Result<(Session, Events)> {
    connect_over_account(connect_or_start()?, account)
}

/// The control plane, over the same socket the account connection uses.
///
/// A second connection to the same daemon, not a second daemon: the control
/// plane is what owns the log level, a window and the shared plugin
/// catalogue, and it is a different scope on the same endpoint. Used by the
/// window beside its account connection so those global actions have a plane
/// to reach; see `attach::begin_control`.
pub(super) fn connect_control() -> std::io::Result<(Session, Events)> {
    let endpoint = connect_or_start()?;
    let (reader, writer) = endpoint.split()?;
    let hangup = reader.hangup()?;
    let attach::Attached {
        mut session,
        events,
        sink,
        pending,
        outbox,
        pictures,
        recover,
    } = attach::begin_control(Link::over_stream(writer), Arc::new(Directory))?;
    start_reader(
        reader,
        sink,
        pending,
        outbox,
        pictures,
        recover,
        hangup,
        &mut session,
    )?;
    Ok((session, events))
}

/// How long a link relay may wait for the daemon's answer before this
/// process stops waiting and becomes the window itself.
///
/// The daemon answers control requests from its connection loop, so the
/// ordinary answer is immediate; the bound is for a daemon wedged in a way
/// that never answers, where hanging the launch on it would be worse than a
/// second window briefly coexisting with the one that was coming up.
const RELAY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// The id the one-shot relay asks and answers under.
const RELAY_ID: u64 = 1;

/// Hand a click-to-chat intent to the window that is already up, if there is
/// one, and say whether it was handed over.
///
/// The process desktop activation started for a `whatsapp://send` link has no
/// window yet and must not open a second one beside the first, so before
/// GPUI starts it asks the daemon — on a short-lived control connection that
/// claims no window of its own, which is what keeps the daemon's count honest
/// — and the daemon answers `Accepted` only when a window was attached to
/// hear the relay. Every other outcome (no daemon listening, a refusal, a
/// wedged answer) is `false`, and the caller proceeds to open its window and
/// act on the intent there. The probe never starts a daemon: with none
/// listening there is no window to hand anything to, and the window this
/// process is about to open starts one as usual.
pub(crate) fn relay_open_chat(intent: &oxidezap_core::SendIntent) -> bool {
    match Endpoint::connect() {
        Ok(endpoint) => relay_over(endpoint, intent),
        Err(_) => false,
    }
}

/// [`relay_open_chat`] over an endpoint already connected, split so a test
/// can stand its own listener up — the decision worth exercising is what the
/// daemon's answer means, not where the socket lives.
fn relay_over(endpoint: Endpoint, intent: &oxidezap_core::SendIntent) -> bool {
    let Ok((reader, writer)) = endpoint.split() else {
        return false;
    };
    let Ok(hangup) = reader.hangup() else {
        return false;
    };
    let (answered, reply) = std::sync::mpsc::channel::<bool>();
    std::thread::spawn(move || {
        use std::io::BufRead as _;
        let mut reader = BufReader::new(reader);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => {
                    let _ = answered.send(false);
                    return;
                }
                Ok(_) => {}
            }
            match super::frames::parse(&line) {
                Some(oxidezap_ipc::DaemonMessage::Accepted { id: Some(RELAY_ID) }) => {
                    let _ = answered.send(true);
                    return;
                }
                Some(oxidezap_ipc::DaemonMessage::Error {
                    id: Some(RELAY_ID), ..
                }) => {
                    let _ = answered.send(false);
                    return;
                }
                // The control hello and anything else the daemon sends
                // unsolicited: not the answer this probe is waiting on.
                _ => {}
            }
        }
    });
    let link = Link::over_stream(writer);
    let hello = oxidezap_ipc::Request::bare(oxidezap_ipc::ClientRequest::Hello {
        protocol: oxidezap_ipc::PROTOCOL_VERSION,
        scope: oxidezap_ipc::ClientScope::Control,
        session_events: false,
        owns_window: false,
        call_video: false,
    });
    let ask = oxidezap_ipc::Request {
        id: Some(RELAY_ID),
        request: oxidezap_ipc::ClientRequest::OpenChat {
            phone: intent.phone.clone(),
            text: intent.text.clone(),
        },
    };
    let sent = serde_json::to_vec(&hello)
        .ok()
        .and_then(|frame| link.send_line(&frame).ok())
        .is_some()
        && serde_json::to_vec(&ask)
            .ok()
            .and_then(|frame| link.send_line(&frame).ok())
            .is_some();
    if !sent {
        hangup.hang_up();
        return false;
    }
    match reply.recv_timeout(RELAY_TIMEOUT) {
        Ok(relayed) => relayed,
        Err(_) => {
            hangup.hang_up();
            false
        }
    }
}

/// Everything after the connection: split it, say hello, and start a reader.
///
/// Taken apart from [`connect`] so an endpoint can come from somewhere other
/// than the daemon's own name — which is what lets a test stand a listener up
/// of its own and watch what dropping the session does to a *real* reader.
/// The alternative is asserting that `Drop` was called, which is the one
/// thing that was never in doubt.
#[cfg(test)]
#[cfg_attr(not(unix), allow(dead_code))]
fn connect_over(endpoint: Endpoint) -> std::io::Result<(Session, Events)> {
    connect_over_account(endpoint, oxidezap_core::AccountId::LEGACY)
}

fn connect_over_account(
    endpoint: Endpoint,
    account: oxidezap_core::AccountId,
) -> std::io::Result<(Session, Events)> {
    let (reader, writer) = endpoint.split()?;
    // Taken before the reader is handed to its thread, because after that
    // there is nothing left to ask.
    let hangup = reader.hangup()?;

    let attach::Attached {
        mut session,
        events,
        sink,
        pending,
        outbox,
        pictures,
        recover,
    } = attach::begin_for_account(
        Link::over_stream(writer),
        Arc::new(Directory),
        account,
        // Said rather than left to the default: this is the client the
        // daemon's `ShowWindow` is for, and a front end that stays quiet
        // about it is one the daemon has to guess about.
        true,
        true,
    )?;

    start_reader(
        reader,
        sink,
        pending,
        outbox,
        pictures,
        recover,
        hangup,
        &mut session,
    )?;

    Ok((session, events))
}

/// Park a thread in the connection's read and hang the teardown on the
/// session.
///
/// Shared by the account connection and the control one: both are the same
/// socket, the same framing and the same [`Frames`], and the only difference
/// is the hello that went out before this. The thread is dropped when it ends,
/// whichever way it ends, so the wait is over the thread's whole life rather
/// than over a message it might not reach.
///
/// The sink, the request table and the video slots move rather than being
/// borrowed: the reader owns them for its whole life, and `ReaderSink` is
/// deliberately not `Clone` so there is exactly one holder of the end that
/// may wait for room.
#[allow(clippy::too_many_arguments)]
fn start_reader(
    reader: oxidezap_ipc::Reader,
    sink: ReaderSink,
    pending: Pending,
    outbox: super::Sending,
    pictures: crate::video::LatestFrames,
    recover: crate::video::RecoverySink,
    hangup: oxidezap_ipc::Hangup,
    session: &mut Session,
) -> std::io::Result<()> {
    let (alive, until_gone) = std::sync::mpsc::channel::<()>();
    // Propagated, not discarded: a thread that could not be created is a
    // connection with nobody reading it, which the caller must not be handed
    // as a working session.
    std::thread::Builder::new()
        .name("oxidezap-ipc".to_string())
        .spawn(move || {
            let _alive = alive;
            read_frames(reader, &sink, &pending, &outbox, &pictures, recover);
        })?;

    session.ends_with(Teardown::new(move || {
        hangup.hang_up();
        // Off the dropping thread: waiting here used to block whoever
        // dropped the session — on window close, the UI thread — for up to
        // `READER_PATIENCE` while the window was going away, which on
        // Windows surfaced as the window going invalid under a close it was
        // still tearing down. The wait only reaps the reader, so it keeps a
        // thread of its own the way `reap` keeps one for the child.
        let _ = std::thread::Builder::new()
            .name("oxidezap-ipc-wait".to_string())
            .spawn(move || {
                let _ = until_gone.recv_timeout(READER_PATIENCE);
            });
    }));

    Ok(())
}

/// Read frames until the daemon goes away.
///
/// A loop of its own, and not [`super::attach::read_frames`]: that one is for
/// a reader handed its frames on a task, and this one *is* the read — parked
/// in a blocking call, framing the bytes itself, and wrapped in the
/// `catch_unwind` a thread needs and a task does not. What the two share is
/// [`Frames`], which is the whole of what a frame means.
///
/// Whatever ends the loop, the reporting has to run: draining `pending` and
/// failing every request in it, and telling the window the connection is
/// gone. That block used to sit at the end of the loop and be reached only by
/// a `break`, so a panic anywhere inside unwound straight past it — leaving a
/// window that still reads as connected, with no events arriving, every send
/// spinning on an answer nothing will produce, and no reconnect scheduled.
fn read_frames(
    stream: oxidezap_ipc::Reader,
    events: &ReaderSink,
    pending: &Pending,
    outbox: &super::Sending,
    pictures: &crate::video::LatestFrames,
    recover: crate::video::RecoverySink,
) {
    let cache = Directory;
    let mut frames = Frames::new(events, pending, outbox, &cache, pictures, recover);
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        read_loop(stream, &mut frames);
    }))
    .is_err();
    if panicked {
        log::error!("the thread reading the daemon connection panicked");
    }
    frames.finish();
}

fn read_loop(stream: oxidezap_ipc::Reader, frames: &mut Frames<'_>) {
    let mut reader = BufReader::new(stream);
    // Bounded, through the same framing the daemon's own reader is bounded
    // by: reading a frame into a `String` with nothing stopping it means a
    // peer that never sends a newline grows this thread until the window is
    // killed.
    let mut buf = Vec::new();
    loop {
        let frame = oxidezap_ipc::read_frame_with(
            &mut reader,
            &mut buf,
            oxidezap_ipc::MAX_DAEMON_FRAME_BYTES,
            |line| {
                super::frames::parse(line).is_some_and(|message| frames.apply(message).is_break())
            },
        );
        let stop = match frame {
            Ok(Some(oxidezap_ipc::FrameResult::Line(stop))) => stop,
            Ok(Some(oxidezap_ipc::FrameResult::NotUtf8)) => {
                log::warn!("the daemon sent a frame that is not text; ignoring it");
                continue;
            }
            Ok(Some(oxidezap_ipc::FrameResult::TooLong)) => {
                // Named rather than left to the outage screen: this ending
                // arms no countdown, because the frame that overran is one
                // the daemon rebuilds on every attach and reconnecting meets
                // the same one.
                log::error!(
                    "the daemon sent a frame past {} bytes with no end to it",
                    oxidezap_ipc::MAX_DAEMON_FRAME_BYTES
                );
                frames.fault(oxidezap_core::Fault::oversized(format!(
                    "the background service sent a frame larger than {} bytes",
                    oxidezap_ipc::MAX_DAEMON_FRAME_BYTES
                )));
                break;
            }
            Ok(None) => break,
            Err(e) => {
                log::error!("lost the daemon connection: {e}");
                break;
            }
        };

        if stop {
            break;
        }
    }
}

/// How long to keep trying before giving the user an error instead.
const START_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// How long to leave a daemon we started to take its lock and bind.
const START_ATTEMPT: std::time::Duration = std::time::Duration::from_secs(2);

/// Connect, starting `oxidezapd` for as long as nothing is listening.
///
/// The front end no longer owns a session, so there has to be one: a first run
/// on a fresh machine would otherwise show an error where it should show a QR
/// code.
///
/// Starting one is safe to race, because the daemon takes a per-user lock and
/// the loser exits. That is also why one attempt is not enough. A daemon
/// started while another is still tearing down loses the lock and exits, and
/// the socket was unlinked before that lock was released — so there is a
/// window where nothing is listening, nothing is starting, and a single-shot
/// spawn has already given up. Retrying until the deadline is what closes it,
/// and it is why nothing here watches the socket to decide the old daemon has
/// gone: the socket goes first.
fn connect_or_start() -> std::io::Result<Endpoint> {
    // Only for the message: connecting is the endpoint's business, and on
    // Windows this is a pipe name rather than anything on disk.
    let path = oxidezap_ipc::endpoint_path()
        .ok_or_else(|| std::io::Error::other("no per-user directory to look for the daemon in"))?;
    let program = daemon_program().ok_or_else(|| {
        std::io::Error::other(
            "no daemon beside this binary to start; the two ship in one directory",
        )
    })?;
    let deadline = wacore::time::Instant::now() + START_TIMEOUT;
    loop {
        match Endpoint::connect() {
            Ok(stream) => return Ok(stream),
            Err(e) if wacore::time::Instant::now() >= deadline => {
                return Err(std::io::Error::other(format!(
                    "no daemon listening on {} after {START_TIMEOUT:?}: {e}",
                    path.display()
                )));
            }
            Err(_) => {}
        }

        {
            let mut startup = DAEMON_STARTUP.lock().unwrap_or_else(|e| e.into_inner());
            if startup.closing {
                return Err(std::io::Error::other("the window is closing"));
            }
            let active = startup.child.as_ref().is_some_and(|child| {
                matches!(
                    child.lock().unwrap_or_else(|e| e.into_inner()).try_wait(),
                    Ok(None)
                )
            });
            if !active {
                info!("no daemon on {}; starting one", path.display());
                let child = detached_command(&program).spawn().map_err(|e| {
                    std::io::Error::other(format!("could not start {}: {e}", program.display()))
                })?;
                let child = Arc::new(std::sync::Mutex::new(child));
                startup.child = Some(child.clone());
                reap(child);
            }
        }

        // Polled rather than waited on: the daemon binds after it has taken
        // its lock and prepared its directory, and there is no signal for that
        // short of the socket answering.
        let attempt = wacore::time::Instant::now() + START_ATTEMPT;
        while wacore::time::Instant::now() < attempt {
            if let Ok(stream) = Endpoint::connect() {
                return Ok(stream);
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

/// Wait for a daemon this process started, in a thread of its own.
///
/// The connection succeeding is not the end of the child: on Unix a process
/// nobody waits on is a zombie from the moment it exits until its parent
/// does, and the daemon outliving the window is the ordinary case — so the
/// wait belongs somewhere that can outlive the connect loop. One parked
/// thread per daemon this process started, which is at most one.
fn reap(child: DaemonChild) {
    let _ = std::thread::Builder::new()
        .name("oxidezap-daemon-wait".to_string())
        .spawn(move || {
            loop {
                let running = matches!(
                    child.lock().unwrap_or_else(|e| e.into_inner()).try_wait(),
                    Ok(None)
                );
                if !running {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            let mut startup = DAEMON_STARTUP.lock().unwrap_or_else(|e| e.into_inner());
            if startup
                .child
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &child))
            {
                startup.child = None;
            }
        });
}

/// Where to find the daemon.
///
/// Beside this binary, and nowhere else: the two ship together and a release
/// directory is not on anybody's `PATH`.
///
/// `None` rather than a bare name, which `PATH` would resolve — the same
/// reason the daemon's `front_end_program` gives for the other direction: a
/// window started from an arranged environment would start whatever that
/// environment calls `oxidezapd`, and there is no session more sensitive
/// than the one that holds the account.
fn daemon_program() -> Option<std::path::PathBuf> {
    const NAME: &str = if cfg!(windows) {
        "oxidezapd.exe"
    } else {
        "oxidezapd"
    };
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(NAME)))
        .filter(|path| path.exists())
}

/// How the daemon is launched: detached, on every platform.
///
/// The mirror of the daemon's own `detached_command` for the other
/// direction — same name and same split, one per binary rather than one
/// shared, because the two launches differ in what they inherit: the
/// daemon's log belongs in the daemon's, not interleaved into this window's,
/// while a front end started from a terminal keeps the terminal's.
#[cfg(windows)]
fn detached_command(program: &std::path::Path) -> std::process::Command {
    use std::os::windows::process::CommandExt as _;

    // A console-subsystem child pops a console window of its own unless told
    // not to: opening the GUI popped a terminal with the daemon in it. A
    // GUI-subsystem parent still spawns a console child visibly, so the flag
    // is needed regardless of our own subsystem.
    let mut command = std::process::Command::new(program);
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    command
}

/// Everywhere else a spawn is an ordinary spawn with quiet stdio.
#[cfg(not(windows))]
fn detached_command(program: &std::path::Path) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    command
}

/// What dropping a connection does to the daemon at the other end.
///
/// Unix, and that is a statement about this box rather than about the code:
/// the endpoint's platform split is `oxidezap_ipc`'s, a listener of our own is
/// a `UnixListener` here and a named pipe there, and CI's `cross` job is what
/// runs the pipe. What these prove is the half that is written *here* — that
/// the owner ends the connection, that a handle does not, and in which order
/// the two halves of the ending happen — and that half is one program on
/// either platform.
#[cfg(all(test, unix))]
mod tests {
    use std::io::{BufRead as _, BufReader};
    use std::sync::Arc;
    use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};

    use oxidezap_ipc::{ClientRequest, Endpoint, Link};

    use super::Teardown;
    use super::{Session, connect_over};

    /// Long enough for a local socket to carry a line and a close, short
    /// enough that a test that is going to fail does it now.
    const SOON: std::time::Duration = std::time::Duration::from_secs(5);

    /// Long enough that a connection which was going to end would have.
    ///
    /// Only ever used to prove a *negative*, so it is a floor on the waiting
    /// rather than a deadline: a slow box makes this test slower and never
    /// makes it wrong.
    const A_MOMENT: std::time::Duration = std::time::Duration::from_millis(300);

    /// A daemon-shaped peer for the relay probe: reads the hello, answers it
    /// with the control hello every control connection gets, then answers the
    /// link request as told and hands back the line it arrived on.
    fn relay_peer(
        name: &str,
        accepted: bool,
    ) -> (std::path::PathBuf, std::thread::JoinHandle<String>) {
        use std::io::Write as _;

        let path =
            std::env::temp_dir().join(format!("oxidezap-relay-{}-{name}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let heard = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            let hello = lines.next().expect("the hello").unwrap();
            assert!(hello.contains("\"request\":\"hello\""), "{hello}");
            let control = oxidezap_ipc::DaemonMessage::ControlHello {
                protocol: oxidezap_ipc::PROTOCOL_VERSION,
                accounts: oxidezap_ipc::AccountsSnapshot {
                    accounts: Vec::new(),
                },
            };
            writeln!(stream, "{}", serde_json::to_string(&control).unwrap()).unwrap();
            let ask = lines.next().expect("the link request").unwrap();
            let answer = if accepted {
                oxidezap_ipc::DaemonMessage::Accepted { id: Some(1) }
            } else {
                oxidezap_ipc::DaemonMessage::Error {
                    id: Some(1),
                    error: oxidezap_ipc::ProtocolError::Refused {
                        detail: "no window is attached".into(),
                    },
                }
            };
            writeln!(stream, "{}", serde_json::to_string(&answer).unwrap()).unwrap();
            ask
        });
        (path, heard)
    }

    /// Accepted is the daemon saying a window was attached to hear the link:
    /// the probe that started this process exits, and no second window opens.
    #[test]
    fn a_relayed_link_intent_says_so() {
        let (path, heard) = relay_peer("accepted", true);
        let intent = oxidezap_core::SendIntent {
            phone: "12025550123".into(),
            text: Some("hi".into()),
        };

        assert!(super::relay_over(
            Endpoint::connect_at(&path).unwrap(),
            &intent
        ));

        let ask = heard.join().unwrap();
        assert!(ask.contains("\"request\":\"open_chat\""), "{ask}");
        assert!(ask.contains("12025550123"), "{ask}");
    }

    /// Refused is the daemon saying nobody is attached: the caller opens its
    /// own window and acts on the intent there.
    #[test]
    fn an_unrelayed_link_intent_says_so() {
        let (path, heard) = relay_peer("refused", false);
        let intent = oxidezap_core::SendIntent {
            phone: "12025550123".into(),
            text: None,
        };

        assert!(!super::relay_over(
            Endpoint::connect_at(&path).unwrap(),
            &intent
        ));
        heard.join().unwrap();
    }

    /// A daemon, to the extent these tests need one: something that accepts a
    /// connection and says what it reads.
    struct Peer {
        /// One item per frame the client sent, and `None` when the client's
        /// end of the connection closed.
        heard: Receiver<Option<String>>,
        path: std::path::PathBuf,
    }

    impl Peer {
        /// Listen, accept one client, and report every line until it ends.
        fn listening(name: &str) -> std::io::Result<Self> {
            let path = std::env::temp_dir().join(format!(
                "oxidezap-session-{}-{name}.sock",
                std::process::id()
            ));
            let _ = std::fs::remove_file(&path);
            let listener = std::os::unix::net::UnixListener::bind(&path)?;
            let (told, heard) = channel();
            std::thread::Builder::new()
                .name(format!("peer-{name}"))
                .spawn(move || {
                    let Ok((stream, _)) = listener.accept() else {
                        return;
                    };
                    let mut lines = BufReader::new(stream).lines();
                    while let Some(Ok(line)) = lines.next() {
                        if told.send(Some(line)).is_err() {
                            return;
                        }
                    }
                    // Read returned nothing: the client's write half is gone,
                    // which is the ending this whole exercise is about.
                    let _ = told.send(None);
                })?;
            Ok(Self { heard, path })
        }

        /// The client this peer is listening for.
        fn client(&self) -> std::io::Result<(Session, super::Events)> {
            connect_over(Endpoint::connect_at(&self.path)?)
        }

        /// The next frame, which every connection begins with: the hello.
        fn hello(&self) {
            assert!(
                matches!(self.heard.recv_timeout(SOON), Ok(Some(line)) if line.contains("\"request\":\"hello\"")),
                "a connection says hello before anything else"
            );
        }

        /// Whether the connection ended, waiting for it if it has not.
        fn ended(&self) -> bool {
            loop {
                match self.heard.recv_timeout(SOON) {
                    // A frame in flight is not the ending; keep reading.
                    Ok(Some(_)) => continue,
                    Ok(None) | Err(RecvTimeoutError::Disconnected) => return true,
                    Err(RecvTimeoutError::Timeout) => return false,
                }
            }
        }

        /// Whether the connection is still up a moment later, with nothing
        /// having been said on it.
        ///
        /// Both halves, because both are assertions the callers want: an
        /// ending would arrive as `None`, and a frame that should never have
        /// been written would arrive as a line. Answering `true` to a stray
        /// frame would make this the assertion that cannot fail.
        fn quiet(&self) -> bool {
            matches!(
                self.heard.recv_timeout(A_MOMENT),
                Err(RecvTimeoutError::Timeout)
            )
        }
    }

    impl Drop for Peer {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    /// The owner is what ends the connection, and it ends it for good.
    ///
    /// The reader is a thread parked in a blocking read that nothing wakes,
    /// so this is not a fact about `Drop` running — it is a fact about the
    /// daemon at the other end seeing the connection close, which is the only
    /// thing that stops it counting a client. Asserted on the peer, because
    /// asserting that a destructor ran would prove the part nobody doubted.
    #[test]
    fn dropping_the_session_ends_the_connection() {
        let peer = Peer::listening("dropped").expect("a listener of our own");
        let (session, _events) = peer.client().expect("connect to it");
        peer.hello();

        // Held across the drop on purpose: a part of the window that kept a
        // handle must not keep the connection.
        let stale = session.handle();
        drop(session);

        assert!(peer.ended(), "the daemon's end of the connection closed");
        assert!(
            stale.send(ClientRequest::ReloadHistory).is_err(),
            "and a handle that outlived it sends nowhere"
        );
    }

    /// A handle is a refcount, not an owner: dropping one ends nothing.
    #[test]
    fn dropping_a_handle_leaves_the_connection_alone() {
        let peer = Peer::listening("handle").expect("a listener of our own");
        let (session, _events) = peer.client().expect("connect to it");
        peer.hello();

        drop(session.handle());

        assert!(
            peer.quiet(),
            "the connection outlives a handle, and nothing was said on it"
        );
        session
            .send(ClientRequest::ReloadHistory)
            .expect("and still sends");
        assert!(
            matches!(peer.heard.recv_timeout(SOON), Ok(Some(_))),
            "the request arrived"
        );
    }

    #[test]
    fn recovery_stays_on_its_connection_after_reconnect() {
        let old_peer = Peer::listening("recovery-old").unwrap();
        let (old, _events) = old_peer.client().unwrap();
        old_peer.hello();
        let recover = super::super::recovery::sink(old.conn.wire.clone()).unwrap();
        assert!(recover("original-call", oxidezap_core::VideoStream::Remote));
        let line = old_peer.heard.recv_timeout(SOON).unwrap().unwrap();
        let request: oxidezap_ipc::Request = serde_json::from_str(&line).unwrap();
        assert!(matches!(
            request.request,
            ClientRequest::Call(oxidezap_ipc::CallAction::RequestVideoKeyframe { call_id, stream })
                if call_id == "original-call" && stream == oxidezap_core::VideoStream::Remote
        ));
        drop(old);
        assert!(old_peer.ended());

        let new_peer = Peer::listening("recovery-new").unwrap();
        let (_new, _events) = new_peer.client().unwrap();
        new_peer.hello();
        let _ = recover("original-call", oxidezap_core::VideoStream::Local);
        assert!(new_peer.quiet());
    }

    #[test]
    fn recovery_admission_is_bounded_and_does_not_wait_for_the_wire() {
        let peer = Peer::listening("recovery-busy").unwrap();
        let (session, _events) = peer.client().unwrap();
        peer.hello();
        let recover = super::super::recovery::sink(session.conn.wire.clone()).unwrap();
        let held = session.conn.wire.0.lock().unwrap();
        let (sent, received) = channel();
        std::thread::spawn(move || {
            let admitted = (0..16)
                .filter(|_| recover("busy-call", oxidezap_core::VideoStream::Remote))
                .count();
            let _ = sent.send(admitted);
        });
        let admitted = received.recv_timeout(SOON);
        drop(held);
        assert!(matches!(admitted, Ok(2..=3)), "{admitted:?}");
    }

    /// The write half is given up before the hangup runs.
    ///
    /// The order matters on a named pipe, where cancelling the read
    /// disconnects nothing — the pipe breaks when the last handle to it
    /// closes — and it cannot be observed on a Unix socket, whose shutdown
    /// ends the read either way. So it is observed from inside the teardown
    /// instead: the closure that would hang up asks a handle to send, and
    /// what it gets back says whether the link was already gone. That
    /// question has one answer on both platforms.
    #[test]
    fn the_link_is_released_before_the_hangup_runs() {
        let peer = Peer::listening("order").expect("a listener of our own");
        let (_reader, writer) = Endpoint::connect_at(&peer.path)
            .expect("connect to it")
            .split()
            .expect("two halves");
        let attached =
            super::attach::begin(Link::over_stream(writer), Arc::new(super::Directory), true)
                .expect("say hello");
        peer.hello();

        let mut session = attached.session;
        let handle = session.handle();
        let (told, what_the_hangup_saw) = channel();
        session.ends_with(Teardown::new(move || {
            told.send(handle.send(ClientRequest::ReloadHistory).is_err())
                .expect("the test is still standing here");
        }));

        drop(session);
        assert_eq!(
            what_the_hangup_saw.recv_timeout(SOON),
            Ok(true),
            "the link was already given up when the hangup ran"
        );
        assert!(
            peer.quiet(),
            "and the request the hangup tried to make never reached the daemon"
        );
    }
}

type DaemonChild = Arc<std::sync::Mutex<std::process::Child>>;

struct DaemonStartup {
    closing: bool,
    child: Option<DaemonChild>,
}

static DAEMON_STARTUP: std::sync::Mutex<DaemonStartup> = std::sync::Mutex::new(DaemonStartup {
    closing: false,
    child: None,
});

pub fn terminate_started_daemon() {
    let mut startup = DAEMON_STARTUP.lock().unwrap_or_else(|e| e.into_inner());
    startup.closing = true;
    let Some(child) = startup.child.take() else {
        return;
    };
    let mut child = child.lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(child.try_wait(), Ok(None)) {
        return;
    }
    // Hold the child lock until the signal is sent so the reaper cannot
    // release the PID between checking the child and signalling it.
    #[cfg(unix)]
    let result = std::process::Command::new("kill")
        .arg("-TERM")
        .arg(child.id().to_string())
        .status()
        .and_then(|status| {
            if status.success() {
                Ok(())
            } else {
                Err(std::io::Error::other(status.to_string()))
            }
        });
    #[cfg(windows)]
    let result = child.kill();
    if let Err(error) = result {
        log::warn!("could not stop the daemon this window started: {error}");
    }
}
