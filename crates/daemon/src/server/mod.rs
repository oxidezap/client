//! The local socket front ends connect to.
//!
//! One task per connection, each owning its own writer. Nothing here mutates
//! daemon state directly: requests go to the session, changes come back
//! through [`StateHub`], which is what keeps two clients from racing each
//! other into an inconsistent view.
//!
//! # What is here and what is next door
//!
//! This file is the part every platform has: the caps a connection is
//! admitted under, the loop that serves one, and the frames every answer is
//! built out of. Beside it,
//!
//! * `handshake` reads frames and decides whether a peer may proceed,
//! * `requests` turns an accepted frame into an action and an answer,
//! * `accept` is the half that needs an operating system — a directory to
//!   claim, a lock to hold, a listener to accept on — and is the only code
//!   here a page does not compile.
//!
//! A page reaches `serve_client` with a duplex rather than a socket, so it
//! compiles everything except that last file and nothing here has to know
//! which of the two it is serving.

// The whole of the platform gate, and there is no web half to pair it with: a
// page has no listener to accept on, and everything below is what it runs
// instead. Re-exported rather than made a public module because the binary
// asks for `server::claim` and `server::run`, which is where they read best.
#[cfg(not(target_family = "wasm"))]
mod accept;
#[cfg(not(target_family = "wasm"))]
pub use accept::{Claim, claim, run};
// Not `pub`: the only caller is the web bridge, one directory over.
#[cfg(not(target_family = "wasm"))]
pub(crate) use accept::too_many_clients_frame;

mod handshake;
mod requests;

// Gated the same way, and the only other thing in the module that is: they
// drive a connection end to end, which needs `tokio::spawn` and a filesystem.
// Their own header says why a page cannot run them.
#[cfg(all(test, not(target_family = "wasm")))]
mod tests;

use std::sync::Arc;

use anyhow::{Context, Result};
use oxidezap_ipc::{
    ClientRequest, DaemonMessage, PROTOCOL_VERSION, ProtocolError, Request, RequestId,
};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, ReadHalf, WriteHalf};
use tokio::sync::broadcast::error::RecvError;

use crate::account::AccountRegistry;
#[cfg(test)]
use crate::account::AccountRuntime;
#[cfg(test)]
use crate::session_bridge::Commands;
use crate::session_bridge::{Action, Outbox};
#[cfg(test)]
use crate::state::StateHub;

use handshake::{handshake, read_frame};
use requests::{answer, answer_later, dispatch, handle_request, handle_wire_request, install};

/// How long a client has to send its hello.
///
/// A connection that never speaks holds a task and a file descriptor for as
/// long as it stays open, and the accept loop keeps taking more. A front end
/// on the same machine that cannot manage its opening frame in this long is
/// not going to manage it at all.
const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// How many front ends may be connected at once.
///
/// Far above any real desktop, which runs one window and perhaps a notifier,
/// and low enough that a reconnect loop in a broken client cannot exhaust the
/// daemon's descriptors. Turned away with an error frame rather than a
/// silently dropped connection, so the client can tell why.
pub const MAX_CLIENTS: usize = 32;

/// The admission cap, shared by every transport that serves front ends.
///
/// One count across all of them, not one each: the descriptors, the tasks and
/// the per-connection buffers come out of the same process however a client
/// arrived. A second endpoint with a cap of its own would double what a
/// reconnect loop can hold open.
pub type ClientSlots = Arc<tokio::sync::Semaphore>;

/// A fresh set of them.
#[must_use]
pub fn client_slots() -> ClientSlots {
    Arc::new(tokio::sync::Semaphore::new(MAX_CLIENTS))
}

/// How many frames may queue for one connection's own answers.
///
/// Only answers to requests land here, and a front end asks for as many as it
/// has visible media. Past this the frame is *not* dropped: see
/// `session_bridge::answer_now`, which hands a full outbox to a task that
/// waits on the connection's own writer, because a dropped answer leaves the
/// view that asked waiting forever and it never asks again.
///
/// The price is that answers past this point are delivered by request id and
/// not in order: a frame parked on a full outbox can be overtaken by the next
/// one, if that one fits. Every answer names the `RequestId` it belongs to, so
/// nothing is lost, but two pages of one paged `LoadMessages` can arrive the
/// wrong way round.
const OUTBOX_CAPACITY: usize = 64;

/// One front end, from the handshake to the close.
///
/// Generic over the stream, and reached from two places: the local endpoint's
/// accept loop, and the web bridge — which hands it one end of an in-process
/// duplex and moves the lines across a WebSocket. Everything about the
/// protocol lives here, so the second transport adds no second copy of it.
///
/// # Errors
///
/// The connection ended, or the peer said something unrecoverable.
#[cfg(test)]
pub(crate) async fn serve_client<S>(
    stream: S,
    hub: Arc<StateHub>,
    plugins: Arc<oxidezap_plugin_host::Plugins>,
    commands: Commands,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    // Kept for the focused server tests and small embedded callers that build
    // a single service by hand. Production listeners use the registry-aware
    // entry point below so an account hello is resolved by its immutable id.
    let registry = AccountRegistry::new();
    let runtime = Arc::new(AccountRuntime::new(
        hub.account_id(),
        hub,
        plugins,
        commands,
    ));
    assert!(registry.insert(runtime));
    serve_client_with_registry(Box::new(stream), registry).await
}

/// Serve a connection against the daemon's account registry.
///
/// The registry lookup happens after the handshake and before subscribing to
/// any account channels. A stale or forged account id therefore cannot attach
/// to another account's hub by accident.
///
/// The stream arrives boxed rather than generic: Unix sockets, in-process
/// duplex pairs and the web bridge's channels would otherwise monomorphize
/// everything below — the handshake, every write, the control plane — once
/// per transport. One allocation per connection, which lives as long as the
/// connection does; the per-read cost is a vtable hop the socket dwarfs.
///
/// A trait rather than `Box<dyn AsyncRead + AsyncWrite + ...>` inline, which
/// the language refuses — one non-auto trait per object, so the conjunction
/// gets a name and the name gets the blanket impl below.
pub(crate) trait AsyncStream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> AsyncStream for T {}
pub(crate) type ClientStream = Box<dyn AsyncStream>;

pub(crate) async fn serve_client_with_registry(
    stream: ClientStream,
    registry: Arc<AccountRegistry>,
) -> Result<()> {
    let (reader, mut writer) = tokio::io::split(stream);
    let mut reader = BufReader::new(reader);
    let mut buf = Vec::with_capacity(1024);

    // Version first, state second. A client that cannot parse this daemon's
    // frames should never be handed a snapshot, and a daemon that cannot parse
    // that client's commands must not act on them.
    //
    // Bounded, because until this succeeds the connection has cost the daemon
    // a task and a descriptor and given nothing back. A peer that connects
    // and says nothing would otherwise sit here for as long as it liked, and
    // a reconnect loop doing it would take the listener down with it.
    let mut attached = match oxidezap_session::with_timeout(
        handshake(&mut reader, &mut writer, &mut buf),
        HANDSHAKE_TIMEOUT,
    )
    .await
    {
        Some(result) => match result? {
            Some(attached) => attached,
            None => return Ok(()),
        },
        None => {
            log::debug!("client never completed its handshake within {HANDSHAKE_TIMEOUT:?}");
            let frame = malformed("no hello within the handshake window")?;
            // Best effort: a peer that never spoke may not be reading either.
            let _ = write_line(&mut writer, &frame).await;
            return Ok(());
        }
    };

    let mut retirements = registry.watch_retirements();
    if attached.is_wire && (attached.account_selection || attached.wire_account.is_some()) {
        match registry.resolve_wire_account(attached.wire_account) {
            Ok(account) => attached.scope = oxidezap_ipc::ClientScope::Account { account },
            Err(detail) => {
                let response = oxidezap_wire::envelope::ResponseEnvelope {
                    id: attached.wire_hello_id,
                    result: oxidezap_wire::envelope::ResponseResult::Error {
                        error: oxidezap_wire::error::ApiError::invalid_request(detail),
                    },
                };
                write_line(&mut writer, &serde_json::to_string(&response)?).await?;
                return Ok(());
            }
        }
    }

    let (hub, plugins, commands) = match attached.scope {
        oxidezap_ipc::ClientScope::Control => {
            return serve_control_client(reader, writer, registry, attached.owns_window).await;
        }
        oxidezap_ipc::ClientScope::Account { account } => {
            if let Some(successor) = registry.retirement_target(account) {
                if !attached.is_wire {
                    write_line(
                        &mut writer,
                        &serde_json::to_string(&DaemonMessage::AccountRetired {
                            account,
                            successor,
                        })?,
                    )
                    .await?;
                }
                return Ok(());
            }
            let Some(runtime) = registry.get(account) else {
                // No runtime is not yet the whole story. An account between
                // a reset and its respawn under the same id is absent here
                // too, and refusing it as gone would move a front end off
                // an account that is about to be attachable again. The
                // store is the authority that separates the two, so it is
                // asked before this refusal claims the account is gone.
                if let Some(absent) = registry.permanent_absence(account).await {
                    if let Some(successor) = absent.successor {
                        if !attached.is_wire {
                            write_line(
                                &mut writer,
                                &serde_json::to_string(&DaemonMessage::AccountRetired {
                                    account,
                                    successor,
                                })?,
                            )
                            .await?;
                        }
                        return Ok(());
                    }
                    // Wire clients name their account on the hello and hold
                    // no saved selection to reconcile, and
                    // `resolve_wire_account` above already refused an
                    // unknown one in wire terms. The typed refusal is for
                    // line-protocol front ends, which are the ones that
                    // persist a selection across restarts.
                    if !attached.is_wire {
                        let frame = error_frame(
                            None,
                            ProtocolError::AccountUnavailable {
                                account,
                                available: absent.available,
                            },
                        )?;
                        write_line(&mut writer, &frame).await?;
                        return Ok(());
                    }
                }
                let frame = error_frame(
                    None,
                    ProtocolError::NoSession {
                        detail: format!("account {} is not available", account.get()),
                    },
                )?;
                write_line(&mut writer, &frame).await?;
                return Ok(());
            };
            // A runtime that has accepted a stop/reset/remove is between that
            // acceptance and its own removal from the registry. Attaching a
            // front end in that window would bind it to a hub whose session,
            // plugin host and command channel are all being torn down, and it
            // would watch a connection that can never answer it. Refused here
            // rather than allowed and then starved.
            if runtime.is_stopping() {
                let frame = error_frame(
                    None,
                    ProtocolError::NoSession {
                        detail: format!(
                            "account {} is stopping and cannot accept new connections",
                            account.get()
                        ),
                    },
                )?;
                write_line(&mut writer, &frame).await?;
                return Ok(());
            }
            (runtime.hub(), runtime.plugins(), runtime.commands())
        }
    };

    // Subscribe BEFORE snapshotting. Anything published in the window between
    // the two arrives on `updates` and is also in the snapshot; the version on
    // each frame lets the client drop the overlap. Snapshotting first would
    // lose that window instead.
    let mut updates = hub.subscribe();
    // Never resubscribed and never paused, unlike `updates`: a window request
    // dropped here is gone for good, since it carries no version and no
    // snapshot contains it.
    let mut signals = hub.subscribe_signals();
    // Subscribed before the reload is asked for, and for the same reason the
    // snapshot is taken after subscribing: the load must not land in the
    // window between the two.
    // Only for a client that asked. The count of these receivers is what
    // tells the bridge whether to prepare session events at all — writing
    // every photo in the account to the cache and serializing its whole
    // traffic — so a tray holding one it never reads would make it do all of
    // that for nobody. An `Option` rather than a receiver whose sender is
    // already gone, because that looks exactly like a closed channel and the
    // branch below ends the connection on one.
    let mut sessions = attached.session_events.then(|| hub.subscribe_sessions());
    // Gated on having a window, not on wanting events. This is the one
    // channel whose cost is measured in megabits: a notifier or a tray asks
    // for session events and has nowhere to put a picture, and subscribing it
    // would spend a call's whole bitrate serializing frames it parses and
    // throws away — while delaying the events it did ask for. The count of
    // these receivers is also what tells the session whether to publish at
    // all, so a client that draws nothing must not hold one.
    let mut video = attached.call_video.then(|| hub.subscribe_video());
    if video.is_some() {
        // A subscriber that arrives mid-call starts wherever the stream is,
        // which is a P-frame referencing units published before it was
        // listening — so its decoders draw nothing until the encoder's own
        // periodic IDR, seconds after somebody opened a window to look. Asked
        // for here, where the subscription is, rather than left to the
        // session: this is the moment a decoder is born, and the session has
        // no way to see it happen. Nothing waits on the answer — there is no
        // call to ask about most of the time, and a keyframe that cannot be
        // requested changes nothing about serving this client.
        let _ = dispatch(&hub, &commands, Action::RefreshVideo).await;
    }

    // Held for the connection's whole life, so the count falls again however
    // this task ends. What it answers is "is there a window to raise": see
    // `crate::window::show`.
    let _window = attached.owns_window.then(|| hub.attach_window());

    // Frames addressed to this connection alone: a download's answer belongs
    // to whoever asked, and the ids are client-chosen.
    let (outbox, mut inbox) = tokio::sync::mpsc::channel::<String>(OUTBOX_CAPACITY);

    if attached.is_wire {
        let resp = oxidezap_wire::envelope::ResponseEnvelope {
            id: attached.wire_hello_id,
            result: oxidezap_wire::envelope::ResponseResult::Ok {
                payload: Box::new(if attached.account_selection {
                    oxidezap_wire::response::DaemonResponse::AccountSelected {
                        local_account: hub.account_id().get(),
                    }
                } else {
                    oxidezap_wire::response::DaemonResponse::Ack
                }),
            },
        };
        write_line(&mut writer, &serde_json::to_string(&resp)?).await?;
    } else {
        let hello = hub.hello_frame().context("serializing the snapshot")?;
        write_line(&mut writer, &hello).await?;
    }

    if attached.session_events {
        // Nothing in the store has changed, so the session's invalidation
        // stream has nothing to say and this client would sit empty until the
        // next message arrived. Asked for after the subscription so the load
        // it produces cannot be missed.
        let _ = dispatch(&hub, &commands, Action::ReloadHistory).await;
    }

    // Set once the client has been told to resync. Until it asks for a
    // snapshot its view is known-stale, so further updates are worthless to it
    // and the request side takes priority: otherwise a continuous backlog
    // keeps `updates` ready forever and the recovery request is never read.
    let mut awaiting_resync = false;

    loop {
        if let Some(successor) = registry.retirement_target(hub.account_id()) {
            if !attached.is_wire {
                write_line(
                    &mut writer,
                    &serde_json::to_string(&DaemonMessage::AccountRetired {
                        account: hub.account_id(),
                        successor,
                    })?,
                )
                .await?;
            }
            return Ok(());
        }
        tokio::select! {
            // Normally drain published state before reading more requests, so
            // a client that floods the socket cannot starve its own event
            // stream. After a lag that inverts, because recovery comes first.
            //
            // The reverse starvation is bounded rather than prevented: a
            // request is read only once every branch above it is `Pending`,
            // so a call with video or a hydration burst delays one. It cannot
            // accumulate, because every producer above is slower than a local
            // socket write is: a camera leaves tens of milliseconds between
            // frames and a burst is finite, so the loop empties them and
            // reaches the read. The delay is a frame interval, not a
            // conversation, and a `Hangup` waiting that long is waiting
            // less than the stanza it turns into.
            biased;

            changed = retirements.changed() => {
                if changed.is_err() { return Ok(()); }
            }


            // A replacement has a new hub and sender. End this attachment so
            // every frontend reconnects to the registered runtime.
            _ = commands.closed() => return Ok(()),

            update = updates.recv(), if !awaiting_resync => match update {
                Ok(frame) => {
                    if attached.is_wire {
                        // Translated, not forwarded: a wire client speaks
                        // events, and frames without a wire spelling are
                        // skipped rather than approximated.
                        if let Some(line) =
                            crate::session_bridge::translate_wire_frame(&frame, &hub)
                        {
                            write_line(&mut writer, &line).await?;
                        }
                    } else {
                        write_line(&mut writer, &frame).await?;
                    }
                }
                Err(RecvError::Lagged(missed)) => {
                    // The stream was truncated, so whatever the client holds is
                    // no longer trustworthy. Telling it to resync is the only
                    // correct answer; silently continuing would leave it with a
                    // state that never converges.
                    log::debug!("client fell {missed} frames behind");
                    if attached.is_wire {
                        // A wire client has no snapshot flow: `Resync` has no
                        // wire spelling, `Snapshot` is a legacy request, and
                        // gating this stream on an answer that can never come
                        // stops its events for good. Ending the connection is
                        // the whole recovery — the client reconnects and
                        // re-reads, which is the only convergence it has.
                        log::debug!("wire client cannot resync; closing so it reconnects");
                        return Ok(());
                    }
                    log::debug!("asking it to resync");
                    let frame = serde_json::to_string(&DaemonMessage::Resync)?;
                    write_line(&mut writer, &frame).await?;
                    awaiting_resync = true;
                }
                Err(RecvError::Closed) => return Ok(()),
            },

            // Neither of these is gated on `awaiting_resync`: a session
            // event is not a summary, and a download this client asked for is
            // its own answer. Both are lost for good if dropped.
            // The guard is what makes the `expect` safe: `select!` evaluates
            // it before the future.
            session = async { sessions.as_mut().expect("guarded").recv().await },
                if sessions.is_some() => match session {
                Ok(frame) => {
                    if attached.is_wire {
                        if let Some(line) =
                            crate::session_bridge::translate_wire_frame(&frame, &hub)
                        {
                            write_line(&mut writer, &line).await?;
                        }
                    } else {
                        write_line(&mut writer, &frame).await?;
                    }
                }
                // A front end that overruns cannot patch the gap from a
                // snapshot: it holds messages, not summaries. Telling it to
                // resync is the only answer, and it reloads history when it
                // reattaches.
                Err(RecvError::Lagged(missed)) => {
                    log::debug!("front end fell {missed} session events behind");
                    if attached.is_wire {
                        // Same answer as the summary stream, and for the same
                        // reason: a `Resync` frame is a legacy shape with no
                        // wire spelling, so sending it to a wire client is a
                        // frame it silently drops and a gap it never learns
                        // about. Closing makes the reconnect the recovery.
                        log::debug!("wire client cannot resync; closing so it reconnects");
                        return Ok(());
                    }
                    let frame = serde_json::to_string(&DaemonMessage::Resync)?;
                    write_line(&mut writer, &frame).await?;
                }
                Err(RecvError::Closed) => return Ok(()),
            },

            Some(frame) = inbox.recv() => write_line(&mut writer, &frame).await?,

            // Not gated on `awaiting_resync`. A client recovering its state
            // is exactly when the tray's Open item is most likely to be
            // clicked, and there is nothing here for a snapshot to restore.
            signal = signals.recv() => match signal {
                Ok(frame) => write_line(&mut writer, &frame).await?,
                // Nothing to converge: these are news, not state, and a
                // client that missed one has missed one. Said out loud so it
                // is not mistaken for a state gap.
                Err(RecvError::Lagged(missed)) => {
                    log::debug!("client missed {missed} pass-through frames");
                }
                Err(RecvError::Closed) => return Ok(()),
            },

            // Lossy on purpose, and the only branch that is. A video frame
            // carries no version and nothing recovers it, but unlike a window
            // request it is *worthless* a moment later: a client that fell
            // behind wants the newest frame, not the backlog, and telling it
            // to resync would throw its whole history away to catch up on a
            // picture that has already moved on.
            picture = async { video.as_mut().expect("guarded").recv().await },
                if video.is_some() => match picture {
                Ok(frame) => write_line(&mut writer, &frame).await?,
                Err(RecvError::Lagged(missed)) => {
                    // Debug, not trace: this is the one event that blanks both
                    // panes. The client answers it by dropping every reference
                    // it holds and waiting for a keyframe -- on BOTH streams,
                    // since the channel that lagged carries both -- so a call
                    // whose video "does not work" looks from every other log
                    // line like a call whose video is fine. At trace it was
                    // absent from the level a page is actually left at.
                    log::debug!("client missed {missed} video frames");
                    // Said out loud, unlike a state gap: the client's decoder
                    // is holding references to units it will never get, and
                    // the frames that follow are built on them. It has no
                    // other way to know — what did not arrive leaves nothing
                    // behind to notice.
                    let frame = serde_json::to_string(&DaemonMessage::CallVideoGap)?;
                    write_line(&mut writer, &frame).await?;
                    // And asked for a point it can start from. Telling the
                    // decoders to stop is half an answer: what they hold is
                    // useless either way, and without this the picture stays
                    // blank until another IDR. Refresh asks both the local
                    // cameras and the remote peers, with upstream throttling.
                    let _ = dispatch(&hub, &commands, Action::RefreshVideo).await;
                }
                Err(RecvError::Closed) => return Ok(()),
            },

            // Cancellation-safe: `read_frame` carries a partial frame in
            // `buf` across losing this race. See its documentation.
            frame = read_frame(&mut reader, &mut buf) => match frame? {
                Some(oxidezap_ipc::FrameRead::Line(line)) => {
                    if attached.is_wire {
                        let env: oxidezap_wire::envelope::RequestEnvelope = match serde_json::from_str(&line) {
                            Ok(env) => env,
                            Err(e) => {
                                let err_resp = oxidezap_wire::envelope::ResponseEnvelope {
                                    id: None,
                                    result: oxidezap_wire::envelope::ResponseResult::Error {
                                        error: oxidezap_wire::error::ApiError::invalid_request(e.to_string()),
                                    },
                                };
                                write_line(&mut writer, &serde_json::to_string(&err_resp)?).await?;
                                continue;
                            }
                        };

                        if attached.read_only && env.request.is_mutation() {
                            let err_resp = oxidezap_wire::envelope::ResponseEnvelope {
                                id: Some(env.id),
                                result: oxidezap_wire::envelope::ResponseResult::Error {
                                    error: oxidezap_wire::error::ApiError::permission_denied(
                                        "read-only connection cannot mutate state",
                                    ),
                                },
                            };
                            write_line(&mut writer, &serde_json::to_string(&err_resp)?).await?;
                            continue;
                        }

                        let answer = handle_wire_request(env, &hub, &plugins, &commands, &outbox).await;
                        let written = match answer.frame {
                            Some(frame) => write_line(&mut writer, &frame).await,
                            None => Ok(()),
                        };
                        // Honoured even when the answer could not be written:
                        // a client that asks and leaves, as a closing window
                        // does, must not turn its own departure into a
                        // refusal.
                        if answer.shutdown {
                            crate::shutdown::request("ipc client");
                            return Ok(());
                        }
                        written?;
                        continue;
                    }

                    // Parsed once, here: gating update delivery and answering
                    // are two decisions about one frame, and reading it twice
                    // is how they drift apart.
                    let request: Request = match serde_json::from_str(&line) {
                        Ok(request) => request,
                        Err(e) => {
                            // The client's bug, not a reason to drop the
                            // connection: it gets told and the stream stays
                            // usable. Without an id, because the frame that
                            // would have carried one is the one that did not
                            // parse.
                            write_line(&mut writer, &malformed(&e.to_string())?).await?;
                            continue;
                        }
                    };

                    // A hello is the opening frame and only that. Told apart
                    // from the plane fallback below so a client that sends a
                    // second one is answered about the mistake it made rather
                    // than handed a plane it never asked for.
                    if matches!(request.request, ClientRequest::Hello { .. }) {
                        let frame = error_frame(
                            request.id,
                            ProtocolError::Refused {
                                detail: "a hello is only valid as the first frame".to_string(),
                            },
                        )?;
                        write_line(&mut writer, &frame).await?;
                        continue;
                    }

                    if request.request.is_control_request()
                        || !request.request.is_account_request()
                    {
                        let frame = error_frame(
                            request.id,
                            ProtocolError::Refused {
                                detail: "this request belongs to the control plane".to_string(),
                            },
                        )?;
                        write_line(&mut writer, &frame).await?;
                        continue;
                    }

                    if matches!(request.request, ClientRequest::Snapshot) {
                        // Resubscribe BEFORE snapshotting, the same ordering
                        // the connection opened with. Reusing the old receiver
                        // would leave it at the cursor that already lagged, so
                        // a client recovering during heavy traffic would lag
                        // again immediately on events the new snapshot already
                        // covers, and loop through `Resync` forever.
                        updates = hub.subscribe();
                        awaiting_resync = false;
                    }
                    let answer = handle_request(request, &hub, &plugins, &commands, &outbox).await;
                    let written = match answer.frame {
                        Some(frame) => write_line(&mut writer, &frame).await,
                        None => Ok(()),
                    };
                    if answer.shutdown {
                        // After the write, not before: signalling first lets
                        // the daemon tear this task down mid-answer, and a
                        // client that asked politely to stop the daemon would
                        // see EOF where the protocol promised it a reply. But
                        // not *because of* the write either: a window that
                        // closes the moment it asks has no one to read the
                        // answer, and a failed write must not cancel the stop.
                        crate::shutdown::request("ipc client");
                        return Ok(());
                    }
                    written?;
                }
                Some(oxidezap_ipc::FrameRead::NotUtf8) => {
                    write_line(&mut writer, &not_utf8()?).await?;
                }
                Some(oxidezap_ipc::FrameRead::TooLong) => {
                    // Unlike the other two this ends the connection: with no
                    // newline there is no way to know where the frame was meant
                    // to end, so the stream cannot be resynchronized.
                    let frame = malformed(&format!(
                    "frame exceeded {} bytes",
                    oxidezap_ipc::MAX_REQUEST_BYTES
                ))?;
                    write_line(&mut writer, &frame).await?;
                    return Ok(());
                }
                None => return Ok(()),
            },
        }
    }
}

#[derive(Default)]
struct ControlWindows {
    attached: usize,
    stopping: bool,
}

impl ControlWindows {
    fn attach(&mut self) -> bool {
        if self.stopping {
            return false;
        }
        self.attached += 1;
        true
    }

    fn detach(&mut self, stop_on_close: bool) -> bool {
        self.attached -= 1;
        self.stopping = self.attached == 0 && stop_on_close;
        self.stopping
    }
}

static CONTROL_WINDOWS: std::sync::Mutex<ControlWindows> = std::sync::Mutex::new(ControlWindows {
    attached: 0,
    stopping: false,
});

struct ControlWindow {
    stop_on_close: bool,
}

impl ControlWindow {
    fn attach() -> Option<Self> {
        CONTROL_WINDOWS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .attach()
            .then(|| Self {
                stop_on_close: false,
            })
    }
}

impl Drop for ControlWindow {
    fn drop(&mut self) {
        if CONTROL_WINDOWS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .detach(self.stop_on_close && !crate::window::keeps_daemon_running())
        {
            crate::shutdown::request("last window closed");
        }
    }
}

/// Serve the control plane without subscribing to any account state.
///
/// The control plane lists the registry and carries the account lifecycle:
/// `CreateAccount` allocates and spawns through the supervisor, and
/// `ResetAccount`/`RemoveAccount` dispatch the same teardown self-service uses
/// to the named account's command channel. A lifecycle request is only refused
/// when the registry has no supervisor attached — `embedded.rs` and the web
/// host, which build their one runtime by hand — and a request that is control
/// but not one of these is refused with its own message rather than acted on.
async fn serve_control_client<S>(
    mut reader: BufReader<ReadHalf<S>>,
    mut writer: WriteHalf<S>,
    registry: Arc<AccountRegistry>,
    owns_window: bool,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut window = if owns_window {
        Some(ControlWindow::attach().context("daemon is shutting down")?)
    } else {
        None
    };
    let mut accounts = registry.subscribe();
    let mut retirements = registry.watch_retirements();
    let hello = serde_json::to_string(&DaemonMessage::ControlHello {
        protocol: PROTOCOL_VERSION,
        accounts: (*registry.snapshot()).clone(),
    })?;
    write_line(&mut writer, &hello).await?;
    let redirects = retirements.borrow_and_update().clone();
    for (account, _) in redirects {
        if let Some(successor) = registry.retirement_target(account) {
            write_line(
                &mut writer,
                &serde_json::to_string(&DaemonMessage::AccountRetired { account, successor })?,
            )
            .await?;
        }
    }
    let mut buf = Vec::with_capacity(1024);
    // The control plane's own out-of-band answers — a plugin install, listing
    // or removal is disk work, and a control connection still pushes
    // `AccountsChanged`, so parking this loop on a slow disk would delay a
    // lifecycle update the user is watching for.
    let (outbox, mut inbox) = tokio::sync::mpsc::channel::<String>(OUTBOX_CAPACITY);

    loop {
        tokio::select! {
            // Out-of-band answers first, so a plugin install/removal/listing
            // lands as soon as it is ready rather than behind a state push.
            Some(frame) = inbox.recv() => write_line(&mut writer, &frame).await?,
            changed = retirements.changed() => {
                if changed.is_err() { return Ok(()); }
                let redirects = retirements.borrow_and_update().clone();
                for (account, _) in redirects {
                    if let Some(successor) = registry.retirement_target(account) {
                        write_line(&mut writer, &serde_json::to_string(&DaemonMessage::AccountRetired { account, successor })?).await?;
                    }
                }
            }
            changed = accounts.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
                let frame = serde_json::to_string(&DaemonMessage::AccountsChanged {
                    snapshot: (**accounts.borrow_and_update()).clone(),
                })?;
                write_line(&mut writer, &frame).await?;
            }
            frame = read_frame(&mut reader, &mut buf) => match frame? {
                Some(oxidezap_ipc::FrameRead::Line(line)) => {
                    let request: Request = match serde_json::from_str(&line) {
                        Ok(request) => request,
                        Err(error) => {
                            write_line(&mut writer, &malformed(&error.to_string())?).await?;
                            continue;
                        }
                    };
                    let id = request.id;
                    // A hello opened this connection; a second one is not a
                    // request this plane can answer as if it were ordinary
                    // control traffic, so it is refused for what it is before
                    // the plane match below.
                    let response = match request.request {
                        ClientRequest::Hello { .. } => Some(error_frame(
                            id,
                            ProtocolError::Refused {
                                detail: "a hello is only valid as the first frame".to_string(),
                            },
                        )?),
                        ClientRequest::ListAccounts => Some(match id {
                            Some(id) => serde_json::to_string(&DaemonMessage::Accounts {
                                id,
                                snapshot: (*registry.snapshot()).clone(),
                            })?,
                            None => error_frame(
                                None,
                                ProtocolError::Malformed {
                                    detail: "an account listing needs an id to answer under".to_string(),
                                },
                            )?,
                        }),
                        ClientRequest::CreateAccount => Some(create_account(&registry, id).await?),
                        ClientRequest::RelinkAccount { account } => Some(match id {
                            Some(id) => match registry.relink(account).await {
                                Ok(account) => serde_json::to_string(&DaemonMessage::AccountCreated { id, account })?,
                                Err(error) => error_frame(Some(id), ProtocolError::Refused { detail: error.to_string() })?,
                            },
                            None => error_frame(None, ProtocolError::Malformed { detail: "relinking needs a request id".into() })?,
                        }),
                        ClientRequest::ResetAccount { account } => Some(
                            change_account(
                                &registry,
                                id,
                                account,
                                crate::session_bridge::AccountDisposition::Reset,
                            )
                            .await?,
                        ),
                        ClientRequest::RemoveAccount { account } => Some(
                            change_account(
                                &registry,
                                id,
                                account,
                                crate::session_bridge::AccountDisposition::Remove,
                            )
                            .await?,
                        ),
                        ClientRequest::Shutdown => {
                            let frame = answer_shutdown(id)?;
                            write_line(&mut writer, &frame).await?;
                            crate::shutdown::request("ipc client");
                            return Ok(());
                        }
                        ClientRequest::ShutdownUnlessOtherWindows => {
                            if let Some(window) = window.as_mut() {
                                window.stop_on_close = true;
                                write_line(&mut writer, &answer_shutdown(id)?).await?;
                                return Ok(());
                            }
                            Some(error_frame(id, ProtocolError::Refused {
                                detail: "only a window can request shutdown on close".into(),
                            })?)
                        }
                        // The log level is the process's, not an account's:
                        // one daemon logs once, so a control connection is
                        // where the request belongs.
                        ClientRequest::SetLogLevel { level } => {
                            Some(set_log_level(id, level).await)
                        }
                        // A window is global even though ownership is counted
                        // per account: ask every account's front ends, launch
                        // only when none has one.
                        ClientRequest::ShowWindow => {
                            crate::window::show_every(
                                registry.runtimes().into_iter().map(|runtime| runtime.hub()),
                            );
                            Some(answer_acted(id))
                        }
                        // The link's relay, decided here because only the
                        // daemon counts attached windows: accepted means a
                        // window was asked and the sender exits, refused
                        // means it starts as usual and opens the chat itself.
                        ClientRequest::OpenChat { phone, text } => {
                            if crate::window::open_chat_every(
                                registry.runtimes().into_iter().map(|runtime| runtime.hub()),
                                &phone,
                                text.as_deref(),
                            ) {
                                Some(answer_acted(id))
                            } else {
                                Some(error_frame(
                                    id,
                                    ProtocolError::Refused {
                                        detail: "no window is attached to open the chat in"
                                            .to_string(),
                                    },
                                )?)
                            }
                        }
                        // Reload is per account: the catalogue is global, but
                        // what runs and what state it keeps are the account's,
                        // so each runtime reloads its own.
                        ClientRequest::ReloadPlugins => {
                            for runtime in registry.runtimes() {
                                crate::plugins::reload_in_background(
                                    &runtime.plugins(),
                                    runtime.id(),
                                );
                            }
                            Some(answer_acted(id))
                        }
                        // Installing, removing and listing touch the shared
                        // `.wasm` catalogue, which is the daemon's rather than
                        // any account's — see `plugins::account_state_dir` for
                        // what *is* per account. Each answers on the outbox,
                        // so this loop is not parked on a disk.
                        ClientRequest::InstallPlugin(request) => {
                            install_plugin(id, request, &outbox);
                            None
                        }
                        ClientRequest::RemovePlugin { plugin } => {
                            remove_plugin(id, plugin, &outbox);
                            None
                        }
                        ClientRequest::ListInstalledPlugins => {
                            list_plugins(id, &outbox);
                            None
                        }
                        other if other.is_control_request() => Some(error_frame(
                            id,
                            ProtocolError::Refused {
                                detail: format!(
                                    "this control request is not available on the control plane yet ({})",
                                    request_name(&other)
                                ),
                            },
                        )?),
                        _ => Some(error_frame(
                            id,
                            ProtocolError::Refused {
                                detail: "account requests require an account-scoped connection".to_string(),
                            },
                        )?),
                    };
                    if let Some(response) = response {
                        write_line(&mut writer, &response).await?;
                    }
                }
                Some(oxidezap_ipc::FrameRead::NotUtf8) => write_line(&mut writer, &not_utf8()?).await?,
                Some(oxidezap_ipc::FrameRead::TooLong) => {
                    write_line(&mut writer, &malformed(&format!("frame exceeded {} bytes", oxidezap_ipc::MAX_REQUEST_BYTES))?).await?;
                    return Ok(());
                }
                None => return Ok(()),
            }
        }
    }
}

fn answer_shutdown(id: Option<RequestId>) -> Result<String> {
    Ok(serde_json::to_string(&DaemonMessage::Accepted { id })?)
}

/// An immediate `Accepted`, for a control request that hands work off.
fn answer_acted(id: Option<RequestId>) -> String {
    serde_json::to_string(&DaemonMessage::Accepted { id })
        .unwrap_or_else(|_| unanswerable(id, "the acknowledgement could not be encoded"))
}

/// Apply a log level, and remember it for the next start.
///
/// At `error` when the remembering fails, deliberately: the level has already
/// taken effect, so a person quieting the daemon to `error` should still see
/// the one line that says the choice was not stored.
async fn set_log_level(id: Option<RequestId>, level: oxidezap_logging::LogLevel) -> String {
    oxidezap_logging::apply(level);
    log::info!("logging at {level}, asked for by a control client");
    match oxidezap_session::unblock(oxidezap_logging::remember).await {
        Ok(Ok(())) => answer_acted(id),
        Ok(Err(e)) => {
            log::error!("the log level was changed but not stored: {e}");
            answer_acted(id)
        }
        Err(_) => {
            log::error!("the log level was changed but the store was not reached");
            answer_acted(id)
        }
    }
}

/// Install a module from a staged payload, answering on the outbox.
///
/// Off the connection's loop: this is a thirty-two megabyte read, a listing, a
/// write and two flushes, and the control loop also pushes `AccountsChanged`.
fn install_plugin(id: Option<RequestId>, request: oxidezap_ipc::InstallPlugin, outbox: &Outbox) {
    let Some(id) = id else {
        answer_later(
            outbox,
            always(None, malformed("an install needs an id to answer under")),
        );
        return;
    };
    let answer_to = outbox.clone();
    oxidezap_session::spawn(async move {
        let frame = match install(&request).await {
            Ok(plugin) => always(
                Some(id),
                serde_json::to_string(&DaemonMessage::PluginInstalled { id, plugin })
                    .map_err(anyhow::Error::from),
            ),
            Err(error) => always(Some(id), error_frame(Some(id), error)),
        };
        answer_later(&answer_to, frame);
    });
}

/// Remove a module from the shared catalogue, answering on the outbox.
fn remove_plugin(id: Option<RequestId>, plugin: String, outbox: &Outbox) {
    let answer_to = outbox.clone();
    oxidezap_session::spawn(async move {
        let removed = crate::plugins::uninstall(&plugin).await;
        let frame = match removed {
            Ok(()) => answer(id, Ok(())),
            Err(detail) => answer(id, Err(ProtocolError::Refused { detail })),
        };
        answer_later(&answer_to, frame);
    });
}

/// List the shared catalogue, answering on the outbox.
fn list_plugins(id: Option<RequestId>, outbox: &Outbox) {
    let Some(id) = id else {
        answer_later(
            outbox,
            always(
                None,
                malformed("a plugin listing needs an id to answer under"),
            ),
        );
        return;
    };
    let answer_to = outbox.clone();
    oxidezap_session::spawn(async move {
        let frame = match crate::plugins::names().await {
            Ok(plugins) => always(
                Some(id),
                serde_json::to_string(&DaemonMessage::InstalledPlugins { id, plugins })
                    .map_err(anyhow::Error::from),
            ),
            Err(detail) => always(
                Some(id),
                error_frame(Some(id), ProtocolError::Refused { detail }),
            ),
        };
        answer_later(&answer_to, frame);
    });
}

/// A frame that arrived on the plane but has no handler, named for the log.
fn request_name(request: &ClientRequest) -> &'static str {
    match request {
        ClientRequest::PluginAction { .. } => "plugin_action",
        ClientRequest::PluginApproval { .. } => "plugin_approval",
        ClientRequest::Snapshot => "snapshot",
        _ => "request",
    }
}

/// Answer `ClientRequest::CreateAccount`: allocate a new local account and
/// start its runtime, naming the id in `DaemonMessage::AccountCreated`.
///
/// Needs an id to answer under, like `ListAccounts` and every other request
/// whose answer names something the client cannot already predict.
async fn create_account(registry: &AccountRegistry, id: Option<RequestId>) -> Result<String> {
    let Some(id) = id else {
        return error_frame(
            None,
            ProtocolError::Malformed {
                detail: "creating an account needs an id to answer under".to_string(),
            },
        );
    };
    #[cfg(not(target_family = "wasm"))]
    {
        match registry.supervisor() {
            Some(supervisor) => match supervisor.create_and_spawn().await {
                Ok(account) => Ok(serde_json::to_string(&DaemonMessage::AccountCreated {
                    id,
                    account,
                })?),
                Err(e) => error_frame(
                    Some(id),
                    ProtocolError::Failed {
                        detail: e.to_string(),
                        retryable: false,
                    },
                ),
            },
            None => error_frame(
                Some(id),
                ProtocolError::Refused {
                    detail: "account lifecycle is not available on this listener".to_string(),
                },
            ),
        }
    }
    #[cfg(target_family = "wasm")]
    {
        let _ = registry; // no `AccountSupervisor` exists to reach on this target yet.
        error_frame(
            Some(id),
            ProtocolError::Refused {
                detail: "account lifecycle is not available on web yet".to_string(),
            },
        )
    }
}

/// Answer `ClientRequest::ResetAccount`/`RemoveAccount` by asking the
/// supervisor, which owns the account lifecycle.
///
/// Not a command blindly forwarded to the target runtime's command channel: an
/// account whose session logged out, whose recovery attempts are spent, or
/// which is between a failure and a scheduled restart has no live receiver, so
/// a forwarded command answered `NoSession` and left the account terminal with
/// no way out. The supervisor knows which accounts still have a task and can
/// finish a storage mutation directly when none does.
///
/// A live account answers `Accepted` and completes in the background; the
/// client watches `DaemonMessage::AccountsChanged` for that, as it always has.
async fn change_account(
    registry: &AccountRegistry,
    id: Option<RequestId>,
    account: oxidezap_core::AccountId,
    disposition: crate::session_bridge::AccountDisposition,
) -> Result<String> {
    #[cfg(not(target_family = "wasm"))]
    {
        let Some(supervisor) = registry.supervisor() else {
            return error_frame(
                id,
                ProtocolError::Refused {
                    detail: "account lifecycle is not available on this listener".to_string(),
                },
            );
        };
        match disposition {
            crate::session_bridge::AccountDisposition::Reset => {
                supervisor.reset_account(account).await
            }
            crate::session_bridge::AccountDisposition::Remove => {
                supervisor.remove_account(account).await
            }
        }
        .into_answer(id)
    }
    #[cfg(target_family = "wasm")]
    {
        let _ = (registry, account, disposition);
        error_frame(
            id,
            ProtocolError::Refused {
                detail: "account lifecycle is not available on web yet".to_string(),
            },
        )
    }
}

/// The wire answer for a [`LifecycleOutcome`].
#[cfg(not(target_family = "wasm"))]
impl crate::account::LifecycleOutcome {
    fn into_answer(self, id: Option<RequestId>) -> Result<String> {
        match self {
            Self::Accepted => Ok(serde_json::to_string(&DaemonMessage::Accepted { id })?),
            Self::NoAccount => error_frame(
                id,
                ProtocolError::NoSession {
                    detail: "that account is not available".to_string(),
                },
            ),
            Self::Incomplete => error_frame(
                id,
                ProtocolError::Failed {
                    detail: "the account operation did not finish; try again".to_string(),
                    retryable: true,
                },
            ),
        }
    }
}

/// An error frame, naming the request it answers when there is one.
fn error_frame(id: Option<RequestId>, error: ProtocolError) -> Result<String> {
    Ok(serde_json::to_string(&DaemonMessage::Error { id, error })?)
}

/// The answer to send when there is no answer left to encode.
///
/// Every request gets exactly one answer, the ones that fail included, and
/// `serde_json` failing is not an exception to that: dropping the frame
/// leaves the view that asked waiting on it forever, with nothing logged.
/// This value is a fixed shape with nothing in it that can fail to encode,
/// and the literal behind it is the same one the bridge falls back to.
fn unanswerable(id: Option<RequestId>, detail: &str) -> String {
    log::warn!("a daemon answer could not be encoded: {detail}");
    error_frame(
        id,
        ProtocolError::Malformed {
            detail: "the answer could not be encoded".to_string(),
        },
    )
    .unwrap_or_else(|_| r#"{"type":"error","error":"malformed","detail":"unanswerable"}"#.into())
}

/// One answer, whatever happened to the encoder.
fn always(id: Option<RequestId>, frame: Result<String>) -> Option<String> {
    Some(frame.unwrap_or_else(|e| unanswerable(id, &e.to_string())))
}

fn malformed(detail: &str) -> Result<String> {
    error_frame(
        None,
        ProtocolError::Malformed {
            detail: detail.into(),
        },
    )
}

fn not_utf8() -> Result<String> {
    malformed("frame was not valid UTF-8")
}

async fn write_line<W: AsyncWrite + Unpin>(writer: &mut W, line: &str) -> Result<()> {
    writer.write_all(line.as_bytes()).await?;
    // Newline-delimited framing: the reader above splits on it, so a frame
    // containing one would desynchronize the stream. serde_json never emits a
    // bare newline inside a value, which the protocol tests pin.
    writer.write_all(b"\n").await?;
    Ok(())
}
