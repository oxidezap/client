//! OxideZap CLI: A lightweight, scriptable command-line interface for WhatsApp.
//!
//! One contract for every command: a result crosses [`output`], a failure
//! exits nonzero, and `--json` never carries a human sentence. The daemon
//! holds the session; this process holds a socket, and starts the daemon
//! beside it when nothing is listening, exactly as the window does.

// `std::time::Instant` is banned across the tree so a wait goes through the
// pluggable clock, which is what `wacore::time::Instant` is. This binary has
// no session and no clock provider to install: the only instant it reads is a
// spawn deadline for the daemon beside it, and pulling `wacore` in to read it
// would put the whole session graph behind the 2 MiB budget this crate exists
// to stay under. Scoped to this file, and to that one concern.
#![allow(clippy::disallowed_methods)]
#![allow(clippy::print_stdout, clippy::print_stderr)]

mod args;
mod output;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use args::{Commands, OxidezapCli};
use output::{
    OutputMode, print_action, print_error, print_event, print_paged_result, print_result,
};
use oxidezap_ipc::IpcClient;
use oxidezap_wire::envelope::CURRENT_PROTOCOL_VERSION;
use oxidezap_wire::request::ClientRequest;
use oxidezap_wire::response::DaemonResponse;

/// How long to keep trying before giving up on a daemon we started.
const START_TIMEOUT: Duration = Duration::from_secs(10);
/// How long to leave a daemon we started to take its lock and bind.
const START_ATTEMPT: Duration = Duration::from_secs(2);

fn main() -> ExitCode {
    let cli = OxidezapCli::parse();

    let output_mode = if cli.json {
        OutputMode::Json
    } else if cli.events {
        OutputMode::Events
    } else {
        OutputMode::Human
    };

    let command = match cli.command {
        Some(cmd) => cmd,
        None => {
            eprintln!("No command specified. Run `oxidezap-cli --help` for available commands.");
            return ExitCode::from(1);
        }
    };

    // Commands that execute locally without a daemon connection. Three of
    // them emit raw text meant for a shell to consume — a completion script,
    // the usage spec, an `export` line for `eval` — which is not a DTO and
    // cannot be wrapped in `{"ok": true, "data": ...}` without breaking the
    // thing that reads it. So `--json`/`--events` are refused for those
    // rather than silently ignored: a script that asked for JSON gets a
    // structured error and a nonzero exit, not a shell fragment on stdout.
    match command {
        Commands::Completion(comp) => {
            if !machine_output_allowed(output_mode, "completion", "a shell script") {
                return ExitCode::from(1);
            }
            let shell = match comp.shell.as_str() {
                "bash" => usage_rs::complete::Shell::Bash,
                "zsh" => usage_rs::complete::Shell::Zsh,
                _ => usage_rs::complete::Shell::Fish,
            };
            print!("{}", OxidezapCli::completion_script(shell));
            return ExitCode::SUCCESS;
        }
        Commands::Mcp(_mcp) => {
            if !machine_output_allowed(output_mode, "mcp", "a usage spec") {
                return ExitCode::from(1);
            }
            print!("{}", OxidezapCli::to_kdl());
            return ExitCode::SUCCESS;
        }
        Commands::Accounts(ref accounts)
            if matches!(accounts.command, Some(args::AccountsSubcommand::Use(_))) =>
        {
            if !machine_output_allowed(output_mode, "accounts use", "an `eval` line") {
                return ExitCode::from(1);
            }
            if let Some(args::AccountsSubcommand::Use(u)) = &accounts.command {
                match resolve_account_arg(&u.id, output_mode) {
                    Ok(Some(id)) => println!("export OXIDEZAP_ACCOUNT={id}"),
                    Ok(None) => println!("unset OXIDEZAP_ACCOUNT"),
                    Err(code) => return code,
                }
            }
            return ExitCode::SUCCESS;
        }
        _ => {}
    }

    // A named account profile owns its socket; without one this is the default
    // profile on the historic path. An explicit socket always wins. Rejected,
    // never sanitized, before the endpoint is derived: `wo/rk` must not
    // converge onto `work`, and the same value is echoed by `accounts use`
    // into a shell, so it must not carry a quote either.
    let account = match cli.account.as_deref() {
        Some(id) => match oxidezap_wire::validate_account_id(id) {
            Some(clean) => Some(clean),
            None => {
                print_error(
                    output_mode,
                    "invalid_account_id",
                    &format!("--account must match [A-Za-z0-9][A-Za-z0-9_-]*, got {id:?}"),
                );
                return ExitCode::from(2);
            }
        },
        None => None,
    };
    if let Some(id) = account.as_deref() {
        // Unconditionally, so the flag is a stronger word than the
        // environment it was inherited alongside — a script that exports a
        // default profile and passes `--account` for one command must get the
        // one it named.
        //
        // Single-threaded startup, before any thread exists: no thread can
        // observe the environment changing under it.
        unsafe {
            std::env::set_var("OXIDEZAP_ACCOUNT", id);
        }
    }
    if let Some(raw) = std::env::var_os("OXIDEZAP_ACCOUNT")
        && oxidezap_wire::validate_account_id(&raw.to_string_lossy()).is_none()
    {
        print_error(
            output_mode,
            "invalid_account_id",
            &format!(
                "OXIDEZAP_ACCOUNT must match [A-Za-z0-9][A-Za-z0-9_-]*, got {:?}",
                raw.to_string_lossy()
            ),
        );
        return ExitCode::from(2);
    }

    // Local-only account management, which owns its own connection semantics.
    if let Commands::Accounts(accounts) = &command {
        // Refused here, before anything is spawned or wiped. These run their
        // own local operations and never reach a daemon, so neither
        // `ClientRequest::access` nor the daemon-side gate can see them:
        // `accounts remove` would otherwise delete a store under a read-only
        // connection. A mutation the client performs itself is a mutation the
        // client has to refuse itself.
        if cli.read_only
            && matches!(
                accounts.command,
                Some(args::AccountsSubcommand::Add(_) | args::AccountsSubcommand::Remove(_))
            )
        {
            let what = if matches!(accounts.command, Some(args::AccountsSubcommand::Remove(_))) {
                "accounts remove"
            } else {
                "accounts add"
            };
            print_error(
                output_mode,
                "read_only_violation",
                &format!("{what} mutates local state and is refused by --read-only"),
            );
            return ExitCode::from(1);
        }
        match &accounts.command {
            Some(args::AccountsSubcommand::Add(add)) => {
                return match account_add(&add.id, output_mode) {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(err) => {
                        print_error(output_mode, &err.code, &err.message);
                        ExitCode::from(1)
                    }
                };
            }
            Some(args::AccountsSubcommand::Remove(remove)) => {
                return match account_remove(&remove.id, output_mode) {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(err) => {
                        print_error(output_mode, &err.code, &err.message);
                        ExitCode::from(1)
                    }
                };
            }
            _ => {}
        }
    }

    let local_account = match cli.local_account.as_deref().map(str::parse::<i32>) {
        Some(Ok(id)) if id > 0 => Some(id),
        None => None,
        _ => {
            print_error(
                output_mode,
                "invalid_local_account",
                "--local-account must be a positive SQLite account id",
            );
            return ExitCode::from(2);
        }
    };

    // Connect, starting the daemon beside this binary when nothing is
    // listening. An explicit socket never spawns: the caller named a daemon it
    // expects to exist.
    let client = if let Some(socket_path) = cli.socket.as_deref() {
        match IpcClient::connect_at(&PathBuf::from(socket_path)) {
            Ok(c) => c,
            Err(e) => {
                print_error(
                    output_mode,
                    "socket_connect_failed",
                    &format!("failed to connect to daemon at {socket_path}: {e}"),
                );
                return ExitCode::from(2);
            }
        }
    } else {
        match connect_or_start() {
            Ok(c) => c,
            Err(e) => {
                print_error(
                    output_mode,
                    "daemon_not_running",
                    &format!("could not reach or start oxidezapd: {e}"),
                );
                return ExitCode::from(2);
            }
        }
    };
    let mut client = client;

    // The session stream is opt-in and must be asked for in the handshake, so
    // `sync --follow` has to say so here rather than when it starts reading:
    // `--events` is the flag that names it, but a follower that did not also
    // pass it would otherwise subscribe to summaries and wait forever for
    // events the daemon was never asked to publish.
    let session_events = cli.events || matches!(&command, Commands::Sync(sync) if sync.follow);

    // Perform handshake
    let handshake_req = ClientRequest::Hello {
        protocol: CURRENT_PROTOCOL_VERSION,
        client_name: "oxidezap-cli".into(),
        local_account,
        account_selection: true,
        read_only: cli.read_only,
        session_events,
    };

    match client.request(handshake_req) {
        Ok(DaemonResponse::AccountSelected {
            local_account: selected,
        }) if local_account.is_none_or(|requested| requested == selected) => {}
        Ok(_) => {
            print_error(
                output_mode,
                "account_selection_unsupported",
                "daemon did not confirm local account selection; update the daemon before retrying",
            );
            return ExitCode::from(3);
        }
        Err(err) => {
            print_error(output_mode, &err.code, &err.message);
            return ExitCode::from(3);
        }
    }

    // Execute command
    match execute_command(&mut client, command, output_mode) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            print_error(output_mode, &err.code, &err.message);
            ExitCode::from(1)
        }
    }
}

/// Whether a command whose output is raw text may run under the requested
/// output mode.
///
/// `completion`, `mcp` and `accounts use` write something a shell or a tool
/// consumes directly, so there is no DTO to wrap. Refusing is the honest
/// answer under `--json`/`--events`: the alternative is machine output that
/// is not JSON, which is what a script would choke on.
fn machine_output_allowed(mode: OutputMode, command: &str, what: &str) -> bool {
    if mode == OutputMode::Human {
        return true;
    }
    print_error(
        mode,
        "output_mode_unsupported",
        &format!("`{command}` writes {what}, not a JSON DTO; drop --json/--events"),
    );
    false
}

/// Validate an id a user named, or resolve `default` to "unset".
fn resolve_account_arg(id: &str, output_mode: OutputMode) -> Result<Option<String>, ExitCode> {
    if id == "default" {
        return Ok(None);
    }
    match oxidezap_wire::validate_account_id(id) {
        Some(clean) => Ok(Some(clean)),
        None => {
            print_error(
                output_mode,
                "invalid_account_id",
                &format!("an account id must match [A-Za-z0-9][A-Za-z0-9_-]*, got {id:?}"),
            );
            Err(ExitCode::from(2))
        }
    }
}

/// Connect to a daemon for the profile in force, starting one when nothing is
/// listening.
///
/// One daemon per profile takes a per-user lock and the loser exits, so
/// starting one is safe to race and one attempt is not enough: a daemon
/// started while another is tearing down loses the lock, and the socket was
/// unlinked before that lock was released. Retrying until the deadline closes
/// that window.
fn connect_or_start() -> std::io::Result<IpcClient> {
    let Some(path) = oxidezap_ipc::endpoint_path() else {
        return Err(std::io::Error::other(
            "no per-user directory to look for the daemon in",
        ));
    };
    let program = match daemon_program() {
        Some(program) => program,
        None => {
            // No daemon to start, but one may still be running: try to connect
            // and report the endpoint the profile resolved to if there is not.
            // The path is the point of the message: with `--account work` it
            // says which socket was looked for, so a script can tell which
            // profile it reached.
            return match IpcClient::connect() {
                Ok(client) => Ok(client),
                Err(e) => Err(std::io::Error::other(format!(
                    "no daemon listening on {}: {e}",
                    path.display()
                ))),
            };
        }
    };
    let deadline = std::time::Instant::now() + START_TIMEOUT;
    let mut started: Option<std::process::Child> = None;

    loop {
        if let Ok(client) = IpcClient::connect() {
            reap(started.take());
            return Ok(client);
        }
        if std::time::Instant::now() >= deadline {
            reap(started.take());
            return Err(std::io::Error::other(format!(
                "no daemon listening on {} after {START_TIMEOUT:?}",
                path.display()
            )));
        }

        // Only when the last one is not still coming up, for the same reason
        // the window waits: a connect can fail for reasons that are not
        // "nobody is listening", and spawning per turn would start several
        // daemons, all but one losing the lock.
        match started.as_mut().map(std::process::Child::try_wait) {
            Some(Ok(None)) => {}
            _ => {
                started = Some(spawn_daemon(&program)?);
            }
        }

        let attempt = std::time::Instant::now() + START_ATTEMPT;
        while std::time::Instant::now() < attempt {
            if let Ok(client) = IpcClient::connect() {
                reap(started.take());
                return Ok(client);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Where to find the daemon, beside this binary and nowhere else: the two ship
/// together and a release directory is not on anybody's `PATH`.
fn daemon_program() -> Option<PathBuf> {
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

/// Launch the daemon for the profile in force, detached and quiet.
fn spawn_daemon(program: &Path) -> std::io::Result<std::process::Child> {
    let mut command = std::process::Command::new(program);
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    if let Ok(account) = std::env::var("OXIDEZAP_ACCOUNT")
        && !account.is_empty()
    {
        command.arg("--account").arg(account);
    }
    command.spawn()
}

/// Wait for a daemon this process started, in a thread of its own, so it does
/// not become a zombie while the CLI exits.
fn reap(child: Option<std::process::Child>) {
    let Some(mut child) = child else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("oxidezap-daemon-wait".to_string())
        .spawn(move || {
            let _ = child.wait();
        });
}

/// Register a profile: validate the id and bring its daemon up.
fn account_add(id: &str, output_mode: OutputMode) -> Result<(), oxidezap_wire::ApiError> {
    let Some(clean) = oxidezap_wire::validate_account_id(id) else {
        return Err(oxidezap_wire::ApiError::invalid_argument(format!(
            "an account id must match [A-Za-z0-9][A-Za-z0-9_-]*, got {id:?}"
        )));
    };
    if clean == "default" {
        return Err(oxidezap_wire::ApiError::invalid_argument(
            "the default profile exists already; add a named one",
        ));
    }
    if let Some(path) = oxidezap_ipc::endpoint_path_for_account(&clean)
        && oxidezap_ipc::Endpoint::connect_at(&path).is_ok()
    {
        print_action(output_mode, "account_exists", || {
            println!("Account {clean} is already running.");
        });
        return Ok(());
    }
    unsafe {
        std::env::set_var("OXIDEZAP_ACCOUNT", &clean);
    }
    let Some(program) = daemon_program() else {
        return Err(oxidezap_wire::ApiError::not_connected(
            "no daemon beside this binary to start; the two ship in one directory",
        ));
    };
    let child = spawn_daemon(&program)
        .map_err(|e| oxidezap_wire::ApiError::internal(format!("could not start it: {e}")))?;
    let Some(path) = oxidezap_ipc::endpoint_path() else {
        return Err(oxidezap_wire::ApiError::internal(
            "no per-user directory to look for the daemon in",
        ));
    };
    let deadline = std::time::Instant::now() + START_TIMEOUT;
    while std::time::Instant::now() < deadline {
        match oxidezap_ipc::Endpoint::connect_at(&path) {
            Ok(_) => {
                reap(Some(child));
                print_action(output_mode, "account_added", || {
                    println!("Account {clean} is up.");
                });
                return Ok(());
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
    reap(Some(child));
    Err(oxidezap_wire::ApiError::timeout(format!(
        "the daemon for {clean} did not come up"
    )))
}

/// Delete a profile: stop its daemon and wipe its store.
///
/// The wipe is the daemon's own `ForgetSession`, which is the one process that
/// holds the database; the media cache lives in the runtime directory beside
/// the socket, so it is removed here once the daemon is gone.
fn account_remove(id: &str, output_mode: OutputMode) -> Result<(), oxidezap_wire::ApiError> {
    let Some(clean) = oxidezap_wire::validate_account_id(id) else {
        return Err(oxidezap_wire::ApiError::invalid_argument(format!(
            "an account id must match [A-Za-z0-9][A-Za-z0-9_-]*, got {id:?}"
        )));
    };
    if clean == "default" {
        return Err(oxidezap_wire::ApiError::invalid_argument(
            "the default profile shares the historic paths; use `auth --logout` for it",
        ));
    }
    let path = oxidezap_ipc::endpoint_path_for_account(&clean).ok_or_else(|| {
        oxidezap_wire::ApiError::internal("no per-user directory to look for the daemon in")
    })?;
    let mut client = IpcClient::connect_at(&path).map_err(|e| {
        oxidezap_wire::ApiError::not_connected(format!(
            "no daemon for {clean} on {}: {e}",
            path.display()
        ))
    })?;
    client.request(ClientRequest::ForgetSession)?;
    client.request(ClientRequest::Shutdown)?;
    // Wait for the daemon to release the endpoint. Probed by connecting, not
    // by a path: on Windows the endpoint is a named pipe, which never exists
    // as a file, so `Path::exists` would wait out the deadline every time.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if oxidezap_ipc::Endpoint::connect_at(&path).is_err() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // The media cache is per-profile and lives beside the socket.
    unsafe {
        std::env::set_var("OXIDEZAP_ACCOUNT", &clean);
    }
    if let Some(media) = oxidezap_ipc::media_dir()
        && let Err(e) = std::fs::remove_dir_all(&media)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(oxidezap_wire::ApiError::internal(format!(
            "the store was wiped but the media cache at {} was not: {e}",
            media.display()
        )));
    }
    print_action(output_mode, "account_removed", || {
        println!("Account {clean} removed.");
    });
    Ok(())
}

fn execute_command(
    client: &mut IpcClient,
    command: Commands,
    output_mode: OutputMode,
) -> Result<(), oxidezap_wire::ApiError> {
    match command {
        Commands::Status(_) => {
            let resp = client.request(ClientRequest::GetStatus)?;
            if let DaemonResponse::Status(status) = resp {
                print_result(output_mode, &status, |s| {
                    println!("Connection: {}", s.state);
                    if let Some(name) = &s.name {
                        println!("Name:       {name}");
                    }
                    if let Some(phone) = &s.phone {
                        println!("Phone:      {phone}");
                    }
                    if let Some(jid) = &s.jid {
                        println!("JID:        {jid}");
                    }
                });
            }
            Ok(())
        }
        Commands::Auth(auth) => {
            if auth.logout {
                client.request(ClientRequest::ForgetSession)?;
                print_action(output_mode, "logged_out", || {
                    println!("Logged out successfully.");
                });
            } else if let Some(phone) = auth.phone {
                let resp = client.request(ClientRequest::RequestPairCode { phone })?;
                if let DaemonResponse::PairCode {
                    code,
                    expires_at_ms,
                } = resp
                {
                    print_result(
                        output_mode,
                        &serde_json::json!({ "code": code, "expires_at_ms": expires_at_ms }),
                        |_| println!("Pairing Code: {code}"),
                    );
                }
            } else {
                let resp = client.request(ClientRequest::GetStatus)?;
                if let DaemonResponse::Status(s) = resp {
                    print_result(output_mode, &s, |status| {
                        if let Some(code) = &status.pair_code {
                            println!("Pairing Code: {code}");
                        } else if let Some(qr) = &status.qr_ascii {
                            println!("{qr}");
                        } else {
                            println!("Status: {}", status.state);
                        }
                    });
                }
            }
            Ok(())
        }
        Commands::Chats(chats) => match chats.command {
            Some(args::ChatsSubcommand::List(list)) => {
                let chats = fetch_chats(client, list.limit, list.query, list.archived)?;
                print_result(output_mode, &chats, |items| print_chats(items));
                Ok(())
            }
            Some(args::ChatsSubcommand::Show(show)) => {
                let resp = client.request(ClientRequest::GetChat { jid: show.jid })?;
                if let DaemonResponse::Chat(c) = resp {
                    print_result(output_mode, &c, |chat| {
                        println!("JID:     {}", chat.jid);
                        println!("Name:    {}", chat.name);
                        println!("Unread:  {}", chat.unread_count);
                        println!("Pinned:  {}", chat.is_pinned);
                        println!("Muted:   {}", chat.is_muted);
                    });
                }
                Ok(())
            }
            Some(args::ChatsSubcommand::MarkRead(arg)) => {
                let through_message_id = match client.request(ClientRequest::ListMessages {
                    chat_jid: arg.jid.clone(),
                    limit: 1,
                    before: None,
                    after: None,
                }) {
                    Ok(DaemonResponse::Messages { messages, .. }) => {
                        messages.first().map(|m| m.id.clone())
                    }
                    _ => None,
                };
                client.request(ClientRequest::MarkRead {
                    chat_jid: arg.jid,
                    through_message_id,
                })?;
                print_action(output_mode, "chat_marked_read", || {
                    println!("Chat marked as read.");
                });
                Ok(())
            }
            Some(args::ChatsSubcommand::MarkUnread(arg)) => {
                client.request(ClientRequest::MarkUnread { chat_jid: arg.jid })?;
                print_action(output_mode, "chat_marked_unread", || {
                    println!("Chat marked as unread.");
                });
                Ok(())
            }
            Some(args::ChatsSubcommand::Pin(arg)) => {
                client.request(ClientRequest::PinChat {
                    chat_jid: arg.jid,
                    pin: true,
                })?;
                print_action(output_mode, "chat_pinned", || println!("Chat pinned."));
                Ok(())
            }
            Some(args::ChatsSubcommand::Clear(arg)) => {
                client.request(ClientRequest::ClearChat {
                    chat_jid: arg.jid,
                    delete_starred: false,
                })?;
                print_action(output_mode, "chat_cleared", || println!("Chat cleared."));
                Ok(())
            }
            Some(args::ChatsSubcommand::Delete(arg)) => {
                client.request(ClientRequest::DeleteChat { chat_jid: arg.jid })?;
                print_action(output_mode, "chat_deleted", || println!("Chat deleted."));
                Ok(())
            }
            Some(args::ChatsSubcommand::Unpin(arg)) => {
                client.request(ClientRequest::PinChat {
                    chat_jid: arg.jid,
                    pin: false,
                })?;
                print_action(output_mode, "chat_unpinned", || println!("Chat unpinned."));
                Ok(())
            }
            Some(args::ChatsSubcommand::Mute(arg)) => {
                client.request(ClientRequest::MuteChat {
                    chat_jid: arg.jid,
                    mute_duration_seconds: None,
                })?;
                print_action(output_mode, "chat_muted", || println!("Chat muted."));
                Ok(())
            }
            Some(args::ChatsSubcommand::Unmute(arg)) => {
                client.request(ClientRequest::MuteChat {
                    chat_jid: arg.jid,
                    mute_duration_seconds: Some(0),
                })?;
                print_action(output_mode, "chat_unmuted", || println!("Chat unmuted."));
                Ok(())
            }
            Some(args::ChatsSubcommand::Archive(arg)) => {
                client.request(ClientRequest::ArchiveChat {
                    chat_jid: arg.jid,
                    archive: true,
                })?;
                print_action(output_mode, "chat_archived", || println!("Chat archived."));
                Ok(())
            }
            Some(args::ChatsSubcommand::Unarchive(arg)) => {
                client.request(ClientRequest::ArchiveChat {
                    chat_jid: arg.jid,
                    archive: false,
                })?;
                print_action(output_mode, "chat_unarchived", || {
                    println!("Chat unarchived.");
                });
                Ok(())
            }
            Some(args::ChatsSubcommand::Cleanup(_)) => {
                let resp = client.request(ClientRequest::CleanupChats)?;
                if let DaemonResponse::ChatsCleaned { removed } = resp {
                    print_result(
                        output_mode,
                        &serde_json::json!({ "removed": removed }),
                        |_| println!("Cleaned {removed} empty chats."),
                    );
                }
                Ok(())
            }
            Some(args::ChatsSubcommand::Disappearing(arg)) => {
                client.request(ClientRequest::SetChatDisappearing {
                    chat_jid: arg.jid,
                    duration_seconds: arg.seconds,
                })?;
                print_action(output_mode, "chat_disappearing_updated", || {
                    println!("Chat disappearing timer updated.");
                });
                Ok(())
            }
            None => {
                let chats = fetch_chats(client, 50, None, false)?;
                print_result(output_mode, &chats, |items| print_chats(items));
                Ok(())
            }
        },
        Commands::Messages(msgs) => match msgs.command {
            Some(args::MessagesSubcommand::List(list)) => {
                let resp = client.request(ClientRequest::ListMessages {
                    chat_jid: list.chat,
                    limit: list.limit,
                    before: list.before,
                    after: list.after,
                })?;
                if let DaemonResponse::Messages { messages, .. } = resp {
                    print_result(output_mode, &messages, |items| {
                        for m in items {
                            println!("{}", message_line(m));
                        }
                    });
                }
                Ok(())
            }
            Some(args::MessagesSubcommand::Show(show)) => {
                let resp = client.request(ClientRequest::GetMessage {
                    chat_jid: show.chat,
                    message_id: show.id,
                })?;
                if let DaemonResponse::Message(m) = resp {
                    print_result(output_mode, &m, |msg| {
                        println!("ID:        {}", msg.id);
                        println!("Chat:      {}", msg.chat_jid);
                        println!("Sender:    {}", msg.sender_jid);
                        println!("Timestamp: {}", msg.timestamp_ms);
                        println!("Text:      {}", msg.text.as_deref().unwrap_or(""));
                    });
                }
                Ok(())
            }
            Some(args::MessagesSubcommand::Context(ctx)) => {
                let resp = client.request(ClientRequest::GetMessageContext {
                    chat_jid: ctx.chat,
                    message_id: ctx.id,
                    limit: ctx.limit,
                })?;
                if let DaemonResponse::Messages { messages, .. } = resp {
                    print_result(output_mode, &messages, |items| {
                        for m in items {
                            println!("{}", message_line(m));
                        }
                    });
                }
                Ok(())
            }
            Some(args::MessagesSubcommand::Search(s)) => {
                let resp = client.request(ClientRequest::SearchMessages {
                    query: s.query,
                    chat_jid: s.chat,
                    has_media: s.has_media,
                    limit: s.limit,
                })?;
                if let DaemonResponse::Messages { messages, .. } = resp {
                    print_result(output_mode, &messages, |items| {
                        println!("Found {} results:", items.len());
                        for m in items {
                            let text = m.text.as_deref().unwrap_or(&m.kind);
                            println!("[{}] in {}: {text}", m.id, m.chat_jid);
                        }
                    });
                }
                Ok(())
            }
            Some(args::MessagesSubcommand::Starred(s)) => {
                let resp = client.request(ClientRequest::ListStarredMessages {
                    limit: s.limit,
                    before: s.before,
                })?;
                if let DaemonResponse::Messages {
                    messages,
                    next_cursor,
                } = resp
                {
                    print_paged_result(
                        output_mode,
                        &messages,
                        next_cursor.as_ref().map(|cursor| cursor.as_str()),
                        |items| {
                            for m in items {
                                let text = m.text.as_deref().unwrap_or(&m.kind);
                                println!("[{}] in {}: {text}", m.id, m.chat_jid);
                            }
                            if let Some(cursor) = &next_cursor {
                                println!("Next cursor (--before): {}", cursor.0);
                            }
                        },
                    );
                }
                Ok(())
            }
            Some(args::MessagesSubcommand::Star(s)) => {
                client.request(ClientRequest::StarMessage {
                    chat_jid: s.chat,
                    message_id: s.id,
                    starred: true,
                })?;
                print_action(output_mode, "message_starred", || {
                    println!("Message starred.");
                });
                Ok(())
            }
            Some(args::MessagesSubcommand::Unstar(s)) => {
                client.request(ClientRequest::StarMessage {
                    chat_jid: s.chat,
                    message_id: s.id,
                    starred: false,
                })?;
                print_action(output_mode, "message_unstarred", || {
                    println!("Message unstarred.");
                });
                Ok(())
            }
            Some(args::MessagesSubcommand::Pin(p)) => {
                let duration_seconds = pin_duration(p.duration.as_deref())?;
                client.request(ClientRequest::PinMessage {
                    chat_jid: p.chat,
                    message_id: p.id,
                    pin: true,
                    duration_seconds,
                })?;
                print_action(output_mode, "message_pinned", || {
                    println!("Message pinned.");
                });
                Ok(())
            }
            Some(args::MessagesSubcommand::Unpin(p)) => {
                client.request(ClientRequest::PinMessage {
                    chat_jid: p.chat,
                    message_id: p.id,
                    pin: false,
                    duration_seconds: None,
                })?;
                print_action(output_mode, "message_unpinned", || {
                    println!("Message unpinned.");
                });
                Ok(())
            }
            Some(args::MessagesSubcommand::Receipts(r)) => {
                let resp = client.request(ClientRequest::GetMessageReceipts {
                    chat_jid: r.chat,
                    message_id: r.id,
                })?;
                if let DaemonResponse::MessageReceipts {
                    receipts,
                    reactions,
                } = resp
                {
                    print_result(
                        output_mode,
                        &serde_json::json!({ "receipts": receipts, "reactions": reactions }),
                        |_| {
                            println!("Receipts ({}):", receipts.len());
                            for item in &receipts {
                                let label = item.name.as_deref().unwrap_or(&item.user_jid);
                                println!("  [{:<9}] {} ({})", item.status, label, item.user_jid);
                            }
                            if !reactions.is_empty() {
                                println!("Reactions ({}):", reactions.len());
                                for rx in &reactions {
                                    if let Some(author) = rx.target_author.as_deref() {
                                        let label = if author.is_empty() { "you" } else { author };
                                        println!(
                                            "  {} from {} on message by {label}",
                                            rx.emoji, rx.sender_jid
                                        );
                                    } else {
                                        println!("  {} from {}", rx.emoji, rx.sender_jid);
                                    }
                                }
                            }
                        },
                    );
                }
                Ok(())
            }
            Some(args::MessagesSubcommand::Edit(e)) => {
                client.request(ClientRequest::EditMessage {
                    chat_jid: e.chat,
                    message_id: e.id,
                    new_text: e.text,
                })?;
                print_action(output_mode, "message_edited", || {
                    println!("Message edited.");
                });
                Ok(())
            }
            Some(args::MessagesSubcommand::Revoke(r)) => {
                client.request(ClientRequest::RevokeMessage {
                    chat_jid: r.chat,
                    message_id: r.id,
                    for_everyone: r.for_everyone,
                })?;
                print_action(output_mode, "message_revoked", || {
                    println!("Message revoked.");
                });
                Ok(())
            }
            Some(args::MessagesSubcommand::Forward(f)) => {
                let resp = client.request(ClientRequest::ForwardMessage {
                    source_chat_jid: f.from,
                    message_id: f.id,
                    target_chat_jid: recipient_jid(f.to),
                })?;
                if let DaemonResponse::MessageSent { id, .. } = resp {
                    print_result(output_mode, &serde_json::json!({ "id": id }), |_| {
                        println!("Message forwarded with ID: {id}")
                    });
                }
                Ok(())
            }
            Some(args::MessagesSubcommand::Export(e)) => {
                let mut exported = Vec::new();
                let mut before: Option<String> = None;
                while exported.len() < e.limit {
                    let want = (e.limit - exported.len()).min(200);
                    let resp = client.request(ClientRequest::ListMessages {
                        chat_jid: e.chat.clone(),
                        limit: want,
                        before: before.clone(),
                        after: None,
                    })?;
                    let DaemonResponse::Messages {
                        messages,
                        next_cursor,
                    } = resp
                    else {
                        break;
                    };
                    if messages.is_empty() {
                        break;
                    }
                    exported.extend(messages);
                    // The cursor the daemon wrote, never a message id: the two
                    // are different strings, and the id does not parse back
                    // into the position a page was read from. `None` is the
                    // start of the conversation, and an export that has what it
                    // asked for stops regardless.
                    match next_cursor {
                        Some(cursor) if exported.len() < e.limit => {
                            before = Some(cursor.as_str().to_string());
                        }
                        _ => break,
                    }
                }
                exported.reverse();
                if let Some(path) = e.output {
                    let json = serde_json::to_string_pretty(&exported).unwrap_or_default();
                    if let Err(err) = std::fs::write(&path, json) {
                        return Err(oxidezap_wire::ApiError::internal(format!(
                            "could not write {path}: {err}"
                        )));
                    }
                    print_result(
                        output_mode,
                        &serde_json::json!({ "path": path, "count": exported.len() }),
                        |_| println!("Exported {} messages to {path}.", exported.len()),
                    );
                } else {
                    print_result(output_mode, &exported, |items| {
                        for m in items {
                            let text = m.text.as_deref().unwrap_or(&m.kind);
                            println!("[{}] {text}", m.id);
                        }
                    });
                }
                Ok(())
            }
            Some(args::MessagesSubcommand::Unschedule(u)) => {
                let resp = client.request(ClientRequest::UnscheduleMessage {
                    chat_jid: u.chat,
                    message_id: u.id,
                    reveal_key_id: u.reveal_key_id,
                })?;
                if let DaemonResponse::MessageSent { id, .. } = resp {
                    print_result(output_mode, &serde_json::json!({ "id": id }), |_| {
                        println!("Scheduled message cancelled (ID: {id})");
                    });
                }
                Ok(())
            }
            Some(args::MessagesSubcommand::Purge(p)) => {
                let resp = client.request(ClientRequest::PurgeMessages { chat_jid: p.chat })?;
                if let DaemonResponse::MessagesPurged { purged } = resp {
                    print_result(
                        output_mode,
                        &serde_json::json!({ "purged": purged }),
                        |_| println!("Purged payload of {purged} revoked messages."),
                    );
                }
                Ok(())
            }
            None => Ok(()),
        },
        Commands::Send(send) => match send.command {
            Some(args::SendSubcommand::Text(t)) => {
                let to = resolve_recipient(client, t.to)?;
                let resp = client.request(ClientRequest::SendText {
                    view_once: t.view_once,
                    to,
                    message: t.message,
                    reply_to: t.reply_to,
                    mentions: t.mentions.into_iter().map(recipient_jid).collect(),
                    enqueue_only: t.enqueue,
                })?;
                if let DaemonResponse::MessageSent { id, enqueued, .. } = resp {
                    print_result(
                        output_mode,
                        &serde_json::json!({ "id": id, "enqueued": enqueued }),
                        |_| {
                            if enqueued {
                                println!("Message enqueued with ID: {id}");
                            } else {
                                println!("Message sent with ID: {id}");
                            }
                        },
                    );
                }
                Ok(())
            }
            Some(args::SendSubcommand::File(f)) => {
                let to = resolve_recipient(client, f.to)?;
                let resp = client.request(ClientRequest::SendMedia {
                    view_once: f.view_once,
                    to,
                    file_path: absolutize_path(f.file),
                    caption: f.caption,
                    mime_type: None,
                    as_document: f.as_document,
                })?;
                if let DaemonResponse::MessageSent { id, .. } = resp {
                    print_result(output_mode, &serde_json::json!({ "id": id }), |_| {
                        println!("File sent with ID: {id}")
                    });
                }
                Ok(())
            }
            Some(args::SendSubcommand::Voice(v)) => {
                let to = resolve_recipient(client, v.to)?;
                let resp = client.request(ClientRequest::SendAudio {
                    view_once: v.view_once,
                    to,
                    file_path: absolutize_path(v.file),
                    ptt: true,
                })?;
                if let DaemonResponse::MessageSent { id, .. } = resp {
                    print_result(output_mode, &serde_json::json!({ "id": id }), |_| {
                        println!("Voice note sent with ID: {id}")
                    });
                }
                Ok(())
            }
            Some(args::SendSubcommand::React(r)) => {
                let resp = client.request(ClientRequest::SendReaction {
                    chat_jid: r.chat,
                    message_id: r.id,
                    emoji: r.emoji,
                })?;
                if let DaemonResponse::MessageSent { id, .. } = resp {
                    print_result(output_mode, &serde_json::json!({ "id": id }), |_| {
                        println!("Reaction sent with ID: {id}")
                    });
                }
                Ok(())
            }
            Some(args::SendSubcommand::Buttons(args)) => {
                let request = ClientRequest::SendButtons {
                    to: resolve_recipient(client, args.to)?,
                    body: args.body,
                    buttons: args.buttons,
                };
                print_business_send(client.request(request)?, output_mode)
            }
            Some(args::SendSubcommand::List(args)) => {
                let request = ClientRequest::SendList {
                    to: resolve_recipient(client, args.to)?,
                    body: args.body,
                    sections: serde_json::from_str(&args.sections).map_err(|e| {
                        oxidezap_wire::ApiError::invalid_argument(format!(
                            "invalid --sections JSON ({e})"
                        ))
                    })?,
                };
                print_business_send(client.request(request)?, output_mode)
            }
            Some(args::SendSubcommand::Interactive(args)) => {
                let request = ClientRequest::SendInteractive {
                    to: resolve_recipient(client, args.to)?,
                    body: args.body,
                    content: serde_json::from_str(&args.content).map_err(|e| {
                        oxidezap_wire::ApiError::invalid_argument(format!(
                            "invalid --content JSON ({e})"
                        ))
                    })?,
                };
                print_business_send(client.request(request)?, output_mode)
            }
            Some(args::SendSubcommand::Form(args)) => {
                let request = ClientRequest::SendForm {
                    to: resolve_recipient(client, args.to)?,
                    body: args.body,
                    form: serde_json::from_str(&args.form).map_err(|e| {
                        oxidezap_wire::ApiError::invalid_argument(format!(
                            "invalid --form JSON ({e})"
                        ))
                    })?,
                };
                print_business_send(client.request(request)?, output_mode)
            }
            Some(args::SendSubcommand::Question(args)) => {
                let request = ClientRequest::SendQuestion {
                    to: resolve_recipient(client, args.to)?,
                    question: args.question,
                };
                print_business_send(client.request(request)?, output_mode)
            }
            Some(args::SendSubcommand::Answer(args)) => {
                let chat_jid = resolve_recipient(client, args.to)?;
                let message_id = args.reply_to;
                let request = match (args.button, args.text, args.response) {
                    (Some(id), None, None) => ClientRequest::SendButtonReply {
                        chat_jid,
                        message_id,
                        id,
                    },
                    (None, Some(text), None) => ClientRequest::SendQuestionResponse {
                        chat_jid,
                        message_id,
                        text,
                    },
                    (None, None, Some(json)) => ClientRequest::SendInteractiveResponse {
                        chat_jid,
                        message_id,
                        response: serde_json::from_str(&json).map_err(|e| {
                            oxidezap_wire::ApiError::invalid_argument(format!(
                                "invalid --response JSON ({e})"
                            ))
                        })?,
                    },
                    _ => {
                        return Err(oxidezap_wire::ApiError::invalid_argument(
                            "supply exactly one of --button, --text or --response",
                        ));
                    }
                };
                print_business_send(client.request(request)?, output_mode)
            }
            Some(args::SendSubcommand::Poll(p)) => {
                let to = resolve_recipient(client, p.to)?;
                let resp = client.request(ClientRequest::SendPoll {
                    to,
                    question: p.question,
                    options: p.options,
                    selectable_count: p.selectable,
                    correct_index: p.correct,
                })?;
                if let DaemonResponse::MessageSent { id, .. } = resp {
                    print_result(output_mode, &serde_json::json!({ "id": id }), |_| {
                        println!("Poll sent with ID: {id}")
                    });
                }
                Ok(())
            }
            Some(args::SendSubcommand::StickerReact(sr)) => {
                let resp = client.request(ClientRequest::SendStickerReaction {
                    chat_jid: sr.chat,
                    message_id: sr.id,
                    file_path: absolutize_path(sr.file),
                })?;
                if let DaemonResponse::MessageSent { id, .. } = resp {
                    print_result(output_mode, &serde_json::json!({ "id": id }), |_| {
                        println!("Sticker reaction sent with ID: {id}")
                    });
                }
                Ok(())
            }
            Some(args::SendSubcommand::Location(loc)) => {
                let to = resolve_recipient(client, loc.to)?;
                let resp = client.request(ClientRequest::SendLocation {
                    to,
                    latitude: loc.lat,
                    longitude: loc.lng,
                    name: loc.name,
                })?;
                if let DaemonResponse::MessageSent { id, .. } = resp {
                    print_result(output_mode, &serde_json::json!({ "id": id }), |_| {
                        println!("Location sent with ID: {id}")
                    });
                }
                Ok(())
            }
            Some(args::SendSubcommand::Contact(c)) => {
                let to = resolve_recipient(client, c.to)?;
                let resp = client.request(ClientRequest::SendContact {
                    to,
                    name: c.name,
                    phone: c.phone,
                    org: c.org,
                })?;
                if let DaemonResponse::MessageSent { id, .. } = resp {
                    print_result(output_mode, &serde_json::json!({ "id": id }), |_| {
                        println!("Contact sent with ID: {id}")
                    });
                }
                Ok(())
            }
            Some(args::SendSubcommand::Event(e)) => {
                let (recipient, name) = match (e.to, e.legacy_title) {
                    (Some(to), None) => (to, e.title),
                    (None, Some(name)) => (e.title, name),
                    _ => {
                        return Err(oxidezap_wire::ApiError::invalid_argument(
                            "expected send event --to RECIPIENT TITLE",
                        ));
                    }
                };
                let to = resolve_recipient(client, recipient)?;
                let resp = client.request(ClientRequest::SendEvent {
                    to,
                    name,
                    description: e.description,
                    start_time: e.start_time,
                    end_time: e.end_time,
                    join_link: e.join_link,
                    extra_guests_allowed: e.extra_guests,
                })?;
                if let DaemonResponse::MessageSent { id, .. } = resp {
                    print_result(output_mode, &serde_json::json!({ "id": id }), |_| {
                        println!("Event sent with ID: {id}")
                    });
                }
                Ok(())
            }
            Some(args::SendSubcommand::Scheduled(s)) => {
                let to = resolve_recipient(client, s.to)?;
                let resp = client.request(ClientRequest::ScheduleMessage {
                    to,
                    text: s.text,
                    send_at: s.at,
                })?;
                if let DaemonResponse::ScheduledMessage {
                    id,
                    chat_jid,
                    scheduled_at,
                    reveal_key_id,
                    acknowledgement,
                } = resp
                {
                    print_result(
                        output_mode,
                        &serde_json::json!({
                            "id": id,
                            "chat_jid": chat_jid,
                            "scheduled_at": scheduled_at,
                            "reveal_key_id": reveal_key_id,
                            "acknowledgement": acknowledgement,
                        }),
                        |_| {
                            println!("Scheduled message ID: {id}");
                            println!("Reveal key ID: {reveal_key_id}");
                            println!("Scheduled at:  {scheduled_at}");
                            println!("Ack:           {acknowledgement}");
                        },
                    );
                }
                Ok(())
            }
            Some(args::SendSubcommand::Status(st)) => {
                let resp = client.request(ClientRequest::SendStatus {
                    text: st.text,
                    group_jid: st.channel.or(st.group),
                    media_path: st.media.map(absolutize_path),
                    mentions: st.mention.into_iter().map(recipient_jid).collect(),
                })?;
                if let DaemonResponse::MessageSent { id, .. } = resp {
                    print_result(output_mode, &serde_json::json!({ "id": id }), |_| {
                        println!("Status broadcast sent with ID: {id}")
                    });
                }
                Ok(())
            }
            Some(args::SendSubcommand::Sticker(s)) => {
                let to = resolve_recipient(client, s.to)?;
                let resp = client.request(ClientRequest::SendSticker {
                    audio_path: s.audio.map(absolutize_path),
                    to,
                    file_path: absolutize_path(s.file),
                })?;
                if let DaemonResponse::MessageSent { id, .. } = resp {
                    print_result(output_mode, &serde_json::json!({ "id": id }), |_| {
                        println!("Sticker sent with ID: {id}")
                    });
                }
                Ok(())
            }
            Some(args::SendSubcommand::ChannelForward(post)) => {
                let to = resolve_recipient(client, post.to)?;
                let resp = client.request(ClientRequest::SendChannelForward {
                    to,
                    channel_jid: post.channel,
                    channel_name: post.name,
                    server_message_id: post.server_message_id,
                    message: post.message,
                })?;
                print_business_send(resp, output_mode)
            }
            Some(args::SendSubcommand::Album(a)) => {
                let to = resolve_recipient(client, a.to)?;
                let resp = client.request(ClientRequest::SendAlbum {
                    to,
                    file_paths: a.files.into_iter().map(absolutize_path).collect(),
                    caption: a.caption,
                })?;
                if let DaemonResponse::MessageSent { id, .. } = resp {
                    print_result(output_mode, &serde_json::json!({ "id": id }), |_| {
                        println!("Album sent with parent ID: {id}")
                    });
                }
                Ok(())
            }
            Some(args::SendSubcommand::StickerPack(p)) => {
                let to = resolve_recipient(client, p.to)?;
                let resp = client.request(ClientRequest::SendStickerPack {
                    to,
                    name: p.name,
                    publisher: p.publisher,
                    files: p.files.into_iter().map(absolutize_path).collect(),
                    description: p.description,
                    caption: p.caption,
                })?;
                if let DaemonResponse::MessageSent { id, .. } = resp {
                    print_result(output_mode, &serde_json::json!({ "id": id }), |_| {
                        println!("Sticker pack sent with ID: {id}")
                    });
                }
                Ok(())
            }
            Some(args::SendSubcommand::Select(s)) => {
                let to = resolve_recipient(client, s.to)?;
                let resp = client.request(ClientRequest::SendListResponse {
                    to,
                    title: s.title,
                    row_id: s.row_id,
                    reply_to: s.reply_to,
                })?;
                if let DaemonResponse::MessageSent { id, .. } = resp {
                    print_result(output_mode, &serde_json::json!({ "id": id }), |_| {
                        println!("Selection sent with ID: {id}")
                    });
                }
                Ok(())
            }
            None => Ok(()),
        },
        Commands::Contacts(contacts) => match contacts.command {
            Some(args::ContactsSubcommand::Search(s)) => {
                let resp = client.request(ClientRequest::ListContacts {
                    query: s.query,
                    limit: s.limit,
                })?;
                if let DaemonResponse::Contacts { contacts } = resp {
                    print_result(output_mode, &contacts, |items| {
                        for c in items {
                            let name = c.name.as_deref().or(c.push_name.as_deref()).unwrap_or("");
                            println!("{:<32} {name}", c.jid);
                        }
                    });
                }
                Ok(())
            }
            Some(args::ContactsSubcommand::Check(chk)) => {
                let resp = client.request(ClientRequest::CheckContact { phone: chk.phone })?;
                if let DaemonResponse::ContactCheck {
                    phone,
                    is_registered,
                    jid,
                } = resp
                {
                    print_result(
                        output_mode,
                        &serde_json::json!({ "phone": phone, "registered": is_registered, "jid": jid }),
                        |_| {
                            println!(
                                "Phone {phone}: registered={is_registered} (JID: {})",
                                jid.as_deref().unwrap_or("none")
                            );
                        },
                    );
                }
                Ok(())
            }
            Some(args::ContactsSubcommand::Show(s)) => {
                let resp = client.request(ClientRequest::GetContact { jid: s.jid })?;
                if let DaemonResponse::Contact(c) = resp {
                    print_result(output_mode, &c, print_contact);
                }
                Ok(())
            }
            Some(args::ContactsSubcommand::Refresh(r)) => {
                let resp = client.request(ClientRequest::RefreshContacts { jid: r.jid })?;
                if let DaemonResponse::Contacts { contacts } = resp {
                    print_result(output_mode, &contacts, |items| {
                        for c in items {
                            print_contact(c);
                        }
                    });
                }
                Ok(())
            }
            Some(args::ContactsSubcommand::Alias(a)) => {
                let resp = client.request(ClientRequest::SetContactAlias {
                    jid: a.jid,
                    alias: a.alias,
                })?;
                if let DaemonResponse::Contact(c) = resp {
                    print_result(output_mode, &c, print_contact);
                }
                Ok(())
            }
            Some(args::ContactsSubcommand::Tag(t)) => {
                let resp = client.request(ClientRequest::TagContact {
                    jid: t.jid,
                    tag: t.tag,
                })?;
                if let DaemonResponse::Contact(c) = resp {
                    print_result(output_mode, &c, print_contact);
                }
                Ok(())
            }
            Some(args::ContactsSubcommand::Untag(u)) => {
                let resp = client.request(ClientRequest::UntagContact {
                    jid: u.jid,
                    tag: u.tag,
                })?;
                if let DaemonResponse::Contact(c) = resp {
                    print_result(output_mode, &c, print_contact);
                }
                Ok(())
            }
            None => Ok(()),
        },
        Commands::Groups(groups) => match groups.command {
            Some(args::GroupsSubcommand::List(_)) => {
                let resp = client.request(ClientRequest::ListGroups)?;
                if let DaemonResponse::Groups { groups } = resp {
                    print_result(output_mode, &groups, |items| {
                        println!("{:<32} {:<8} SUBJECT", "JID", "MEMBERS");
                        for g in items {
                            println!("{:<32} {:<8} {}", g.jid, g.participant_count, g.subject);
                        }
                    });
                }
                Ok(())
            }
            Some(args::GroupsSubcommand::Info(i)) => {
                let resp = client.request(ClientRequest::GetGroupInfo { group_jid: i.jid })?;
                if let DaemonResponse::Group(g) = resp {
                    print_result(output_mode, &g, |grp| {
                        println!("Subject:      {}", grp.subject);
                        println!("JID:          {}", grp.jid);
                        println!(
                            "Owner:        {}",
                            grp.owner_jid.as_deref().unwrap_or("none")
                        );
                        println!("Participants: {}", grp.participant_count);
                        println!("Description:  {}", grp.description.as_deref().unwrap_or(""));
                    });
                }
                Ok(())
            }
            Some(args::GroupsSubcommand::Create(c)) => {
                let resp = client.request(ClientRequest::CreateGroup {
                    subject: c.subject,
                    participants: c.participants,
                })?;
                if let DaemonResponse::GroupCreated { jid } = resp {
                    print_result(output_mode, &serde_json::json!({ "jid": jid }), |_| {
                        println!("Group created: {jid}")
                    });
                }
                Ok(())
            }
            Some(args::GroupsSubcommand::Rename(r)) => {
                client.request(ClientRequest::SetGroupTopic {
                    group_jid: r.jid,
                    topic: r.title,
                })?;
                print_action(output_mode, "group_renamed", || {
                    println!("Group renamed.");
                });
                Ok(())
            }
            Some(args::GroupsSubcommand::Description(d)) => {
                client.request(ClientRequest::SetGroupDescription {
                    group_jid: d.jid,
                    description: d.description,
                })?;
                print_action(output_mode, "group_description_updated", || {
                    println!("Group description updated.");
                });
                Ok(())
            }
            Some(args::GroupsSubcommand::Add(p)) => {
                client.request(ClientRequest::ManageGroupParticipant {
                    group_jid: p.group,
                    participant_jid: p.participant,
                    action: oxidezap_wire::dto::GroupParticipantAction::Add,
                })?;
                print_action(output_mode, "participant_added", || {
                    println!("Participant added.");
                });
                Ok(())
            }
            Some(args::GroupsSubcommand::Remove(p)) => {
                client.request(ClientRequest::ManageGroupParticipant {
                    group_jid: p.group,
                    participant_jid: p.participant,
                    action: oxidezap_wire::dto::GroupParticipantAction::Remove,
                })?;
                print_action(output_mode, "participant_removed", || {
                    println!("Participant removed.");
                });
                Ok(())
            }
            Some(args::GroupsSubcommand::Promote(p)) => {
                client.request(ClientRequest::ManageGroupParticipant {
                    group_jid: p.group,
                    participant_jid: p.participant,
                    action: oxidezap_wire::dto::GroupParticipantAction::Promote,
                })?;
                print_action(output_mode, "participant_promoted", || {
                    println!("Participant promoted to admin.");
                });
                Ok(())
            }
            Some(args::GroupsSubcommand::Demote(p)) => {
                client.request(ClientRequest::ManageGroupParticipant {
                    group_jid: p.group,
                    participant_jid: p.participant,
                    action: oxidezap_wire::dto::GroupParticipantAction::Demote,
                })?;
                print_action(output_mode, "participant_demoted", || {
                    println!("Admin demoted to regular participant.");
                });
                Ok(())
            }
            Some(args::GroupsSubcommand::Leave(l)) => {
                client.request(ClientRequest::LeaveGroup { group_jid: l.jid })?;
                print_action(output_mode, "left_group", || {
                    println!("Left group successfully.");
                });
                Ok(())
            }
            Some(args::GroupsSubcommand::Setting(s)) => {
                client.request(ClientRequest::SetGroupSetting {
                    group_jid: s.jid,
                    setting: s.setting,
                    value: s.value,
                })?;
                print_action(output_mode, "group_setting_updated", || {
                    println!("Group setting updated.");
                });
                Ok(())
            }
            Some(args::GroupsSubcommand::Invite(i)) => {
                let resp = client.request(ClientRequest::GetGroupInviteLink {
                    group_jid: i.jid,
                    reset: i.reset,
                })?;
                if let DaemonResponse::GroupInviteLink { link } = resp {
                    print_result(output_mode, &serde_json::json!({ "link": link }), |_| {
                        println!("{link}")
                    });
                }
                Ok(())
            }
            Some(args::GroupsSubcommand::InviteInfo(info)) => {
                let resp = client.request(ClientRequest::GetGroupInviteInfo {
                    invite_code: info.code,
                })?;
                if let DaemonResponse::Group(g) = resp {
                    print_result(output_mode, &g, |group| {
                        println!("Subject:      {}", group.subject);
                        println!("JID:          {}", group.jid);
                        println!("Participants: {}", group.participant_count);
                        println!(
                            "Admins:       {}",
                            group
                                .admin_count
                                .map_or_else(|| "unknown".to_string(), |c| c.to_string())
                        );
                        println!(
                            "Owner:        {}",
                            group.owner_jid.as_deref().unwrap_or("(unknown)")
                        );
                        println!(
                            "Description:  {}",
                            group.description.as_deref().unwrap_or("")
                        );
                        println!("Community:    {}", group.is_community);
                        println!("Approval:     {}", group.membership_approval);
                    });
                }
                Ok(())
            }
            Some(args::GroupsSubcommand::AcceptInviteV4(a)) => {
                let resp = client.request(ClientRequest::AcceptGroupInviteV4 {
                    chat_jid: a.chat,
                    message_id: a.id,
                    group_jid: a.group,
                    invite_code: a.code,
                    expiration: a.expiration,
                    admin_jid: a.admin,
                })?;
                if let DaemonResponse::GroupJoined {
                    jid,
                    pending_approval,
                } = resp
                {
                    print_result(
                        output_mode,
                        &serde_json::json!({ "jid": jid, "pending_approval": pending_approval }),
                        |_| {
                            if pending_approval {
                                println!("V4 invite accepted for {jid}, awaiting admin approval.");
                            } else {
                                println!("Joined group via V4 invite: {jid}");
                            }
                        },
                    );
                }
                Ok(())
            }
            Some(args::GroupsSubcommand::SetPicture(p)) => {
                client.request(ClientRequest::SetGroupPicture {
                    group_jid: p.jid,
                    file_path: absolutize_path(p.file),
                })?;
                print_action(output_mode, "group_picture_set", || {
                    println!("Group picture updated.");
                });
                Ok(())
            }
            Some(args::GroupsSubcommand::RemovePicture(r)) => {
                client.request(ClientRequest::RemoveGroupPicture { group_jid: r.jid })?;
                print_action(output_mode, "group_picture_removed", || {
                    println!("Group picture removed.");
                });
                Ok(())
            }
            Some(args::GroupsSubcommand::Join(j)) => {
                let resp = client.request(ClientRequest::JoinGroup {
                    invite_code: j.code,
                })?;
                if let DaemonResponse::GroupJoined {
                    jid,
                    pending_approval,
                } = resp
                {
                    print_result(
                        output_mode,
                        &serde_json::json!({ "jid": jid, "pending_approval": pending_approval }),
                        |_| {
                            if pending_approval {
                                println!("Join requested for {jid}, awaiting admin approval.");
                            } else {
                                println!("Joined group: {jid}");
                            }
                        },
                    );
                }
                Ok(())
            }
            Some(args::GroupsSubcommand::Permissions(p)) => {
                client.request(ClientRequest::SetGroupPermissions {
                    group_jid: p.jid,
                    announce_only: p.announce_only,
                    locked: p.locked,
                })?;
                print_action(output_mode, "group_permissions_updated", || {
                    println!("Group permissions updated.");
                });
                Ok(())
            }
            Some(args::GroupsSubcommand::Requests(r)) => {
                let resp =
                    client.request(ClientRequest::ListGroupJoinRequests { group_jid: r.jid })?;
                if let DaemonResponse::GroupJoinRequests { requests } = resp {
                    print_result(output_mode, &requests, |items| {
                        for req in items {
                            println!("{}", req.jid);
                        }
                    });
                }
                Ok(())
            }
            Some(args::GroupsSubcommand::Approve(a)) => {
                client.request(ClientRequest::ManageGroupJoinRequest {
                    group_jid: a.group,
                    participant_jid: a.participant,
                    approve: true,
                })?;
                print_action(output_mode, "membership_request_approved", || {
                    println!("Membership request approved.");
                });
                Ok(())
            }
            Some(args::GroupsSubcommand::Reject(r)) => {
                client.request(ClientRequest::ManageGroupJoinRequest {
                    group_jid: r.group,
                    participant_jid: r.participant,
                    approve: false,
                })?;
                print_action(output_mode, "membership_request_rejected", || {
                    println!("Membership request rejected.");
                });
                Ok(())
            }
            Some(args::GroupsSubcommand::Prune(_)) => {
                let resp = client.request(ClientRequest::CleanupChats)?;
                if let DaemonResponse::ChatsCleaned { removed } = resp {
                    print_result(
                        output_mode,
                        &serde_json::json!({ "removed": removed }),
                        |_| println!("Pruned {removed} empty chats."),
                    );
                }
                Ok(())
            }
            None => Ok(()),
        },
        Commands::Poll(poll) => match poll.command {
            Some(args::PollSubcommand::List(l)) => {
                let resp = client.request(ClientRequest::ListPolls {
                    chat_jid: l.chat,
                    limit: l.limit,
                })?;
                if let DaemonResponse::Polls { polls } = resp {
                    print_result(output_mode, &polls, |items| {
                        for p in items {
                            println!("[{}] in {}: {}", p.id, p.chat_jid, p.question);
                        }
                    });
                }
                Ok(())
            }
            Some(args::PollSubcommand::Show(s)) => {
                let resp = client.request(ClientRequest::GetPoll {
                    chat_jid: s.chat,
                    poll_id: s.poll,
                })?;
                if let DaemonResponse::Poll(p) = resp {
                    print_result(output_mode, &p, |poll| {
                        println!(
                            "Question: {}{}",
                            poll.question,
                            if poll.is_quiz { " [quiz]" } else { "" }
                        );
                        for opt in &poll.options {
                            // Unknown tallies print as unknown, never as
                            // zero votes or zero anonymous voters.
                            let votes = opt.vote_count.map_or_else(
                                || "votes unknown".to_string(),
                                |c| format!("{c} votes"),
                            );
                            let mut detail = votes;
                            if !opt.voters.is_empty() {
                                detail.push_str(": ");
                                detail.push_str(&opt.voters.join(", "));
                            }
                            match opt.anonymous_votes {
                                Some(anon) if anon > 0 => {
                                    detail.push_str(&format!(", +{anon} anonymous"));
                                }
                                None if opt.vote_count.is_some() => {
                                    detail.push_str(", anonymous unknown");
                                }
                                _ => {}
                            }
                            println!("  [{}] {} ({detail})", opt.index, opt.name);
                        }
                    });
                }
                Ok(())
            }
            Some(args::PollSubcommand::Vote(v)) => {
                client.request(ClientRequest::VotePoll {
                    chat_jid: v.chat,
                    poll_id: v.poll,
                    selected_option_indices: v.options,
                })?;
                print_action(output_mode, "vote_registered", || {
                    println!("Vote registered.");
                });
                Ok(())
            }
            None => Ok(()),
        },
        Commands::Lists(lists) => match lists.command {
            Some(args::ListsSubcommand::List(_)) | None => {
                let resp = client.request(ClientRequest::ListChatLists)?;
                if let DaemonResponse::ChatLists { lists } = resp {
                    print_result(output_mode, &lists, |items| {
                        println!(
                            "{:<6} {:<14} {:<8} {:<24} CHATS",
                            "ID", "TYPE", "CUSTOM", "NAME"
                        );
                        println!("{:-<6} {:-<14} {:-<8} {:-<24} {:-<10}", "", "", "", "", "");
                        for l in items {
                            println!(
                                "{:<6} {:<14} {:<8} {:<24} {}",
                                l.id,
                                l.list_type,
                                l.is_custom,
                                l.name,
                                l.chat_jids.len()
                            );
                        }
                    });
                }
                Ok(())
            }
            Some(args::ListsSubcommand::Create(c)) => {
                let resp = client.request(ClientRequest::CreateChatList {
                    name: c.name,
                    color: c.color,
                })?;
                if let DaemonResponse::ChatList(list) = resp {
                    print_result(output_mode, &list, |l| {
                        println!("Created list [{}] {}", l.id, l.name);
                    });
                }
                Ok(())
            }
            Some(args::ListsSubcommand::Delete(d)) => {
                client.request(ClientRequest::DeleteChatList { label_id: d.id })?;
                print_action(output_mode, "list_deleted", || println!("List deleted."));
                Ok(())
            }
            Some(args::ListsSubcommand::Add(m)) => {
                client.request(ClientRequest::SetChatListMember {
                    label_id: m.label,
                    chat_jid: m.chat,
                    member: true,
                })?;
                print_action(output_mode, "list_member_added", || {
                    println!("Chat added to list.");
                });
                Ok(())
            }
            Some(args::ListsSubcommand::Remove(m)) => {
                client.request(ClientRequest::SetChatListMember {
                    label_id: m.label,
                    chat_jid: m.chat,
                    member: false,
                })?;
                print_action(output_mode, "list_member_removed", || {
                    println!("Chat removed from list.");
                });
                Ok(())
            }
        },
        Commands::Privacy(privacy) => match privacy.command {
            Some(args::PrivacySubcommand::Get(_)) | None => {
                let resp = client.request(ClientRequest::GetPrivacySettings)?;
                if let DaemonResponse::PrivacySettings(p) = resp {
                    print_result(output_mode, &p, |s| {
                        println!(
                            "Last seen:             {}",
                            s.last_seen.as_deref().unwrap_or("unknown")
                        );
                        println!(
                            "Online:                {}",
                            s.online.as_deref().unwrap_or("unknown")
                        );
                        println!(
                            "Profile photo:         {}",
                            s.profile_photo.as_deref().unwrap_or("unknown")
                        );
                        println!(
                            "About:                 {}",
                            s.about.as_deref().unwrap_or("unknown")
                        );
                        println!(
                            "Groups:                {}",
                            s.groups.as_deref().unwrap_or("unknown")
                        );
                        println!(
                            "Read receipts:         {}",
                            s.read_receipts.as_deref().unwrap_or("unknown")
                        );
                        println!(
                            "Call add:              {}",
                            s.call_add.as_deref().unwrap_or("unknown")
                        );
                        println!(
                            "Messages:              {}",
                            s.messages.as_deref().unwrap_or("unknown")
                        );
                        println!(
                            "Defense (unknown):     {}",
                            s.defense.as_deref().unwrap_or("unknown")
                        );
                        println!(
                            "Disable link previews: {}",
                            s.disable_link_previews
                                .map(|b| b.to_string())
                                .unwrap_or_else(|| "unset".into())
                        );
                    });
                }
                Ok(())
            }
            Some(args::PrivacySubcommand::Set(s)) => {
                client.request(ClientRequest::SetPrivacySetting {
                    category: s.category,
                    value: s.value,
                })?;
                print_action(output_mode, "privacy_updated", || {
                    println!("Privacy setting updated.");
                });
                Ok(())
            }
        },
        Commands::Statuses(statuses) => match statuses.command {
            Some(args::StatusesSubcommand::Privacy(_)) => {
                let resp = client.request(ClientRequest::GetStatusPrivacy)?;
                if let DaemonResponse::StatusPrivacy(p) = resp {
                    print_result(output_mode, &p, |s| {
                        println!("Mode:         {}", s.mode);
                        println!(
                            "Recipients:   {} ({})",
                            s.user_jids.len(),
                            s.user_jids.join(", ")
                        );
                        for list in &s.custom_lists {
                            println!(
                                "Custom list:  {} {} ({}) selected={} members={}",
                                list.emoji.as_deref().unwrap_or(""),
                                list.name.as_deref().unwrap_or(""),
                                list.list_id.as_deref().unwrap_or(""),
                                list.is_selected,
                                list.user_jids.len()
                            );
                        }
                    });
                }
                Ok(())
            }
            Some(args::StatusesSubcommand::SetPrivacy(s)) => {
                let user_jids = s
                    .jids
                    .map(|raw| {
                        raw.split(',')
                            .map(str::trim)
                            .filter(|v| !v.is_empty())
                            .map(ToOwned::to_owned)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                client.request(ClientRequest::SetStatusPrivacy {
                    mode: s.mode,
                    user_jids,
                })?;
                print_action(output_mode, "status_privacy_updated", || {
                    println!("Status privacy updated.");
                });
                Ok(())
            }
            Some(args::StatusesSubcommand::List(l)) => {
                let resp = client.request(ClientRequest::ListStatuses {
                    origin_jid: l.origin,
                    reshared_only: l.reshared,
                })?;
                if let DaemonResponse::Statuses { statuses } = resp {
                    print_result(output_mode, &statuses, |items| {
                        for s in items {
                            let who = s.sender_name.as_deref().unwrap_or(&s.sender_jid);
                            let tag = if s.is_reshared { " [reshared]" } else { "" };
                            let music = s
                                .music
                                .as_ref()
                                .map(|m| {
                                    format!(
                                        " [music: {} - {}]",
                                        m.title.as_deref().unwrap_or("?"),
                                        m.artist.as_deref().unwrap_or("?")
                                    )
                                })
                                .unwrap_or_default();
                            println!(
                                "[{}] {} ({}) {}: {}{}{}",
                                s.id,
                                s.origin_jid,
                                s.kind,
                                who,
                                s.text.as_deref().unwrap_or(""),
                                tag,
                                music
                            );
                        }
                    });
                }
                Ok(())
            }
            Some(args::StatusesSubcommand::Reshare(r)) => {
                let resp = client.request(ClientRequest::ReshareStatus {
                    origin_jid: r.origin,
                    status_id: r.id,
                })?;
                if let DaemonResponse::MessageSent { id, .. } = resp {
                    print_result(output_mode, &serde_json::json!({ "id": id }), |_| {
                        println!("Status reshared with ID: {id}");
                    });
                }
                Ok(())
            }
            Some(args::StatusesSubcommand::Delete(d)) => {
                client.request(ClientRequest::DeleteStatus { status_id: d.id })?;
                print_action(output_mode, "status_deleted", || {
                    println!("Status deleted.");
                });
                Ok(())
            }
            Some(args::StatusesSubcommand::View(v)) => {
                client.request(ClientRequest::ViewStatus {
                    origin_jid: v.origin,
                    status_id: v.id,
                })?;
                print_action(output_mode, "status_viewed", || {
                    println!("Status marked as viewed.");
                });
                Ok(())
            }
            None => Ok(()),
        },
        Commands::Bots(bots) => match bots.command {
            Some(args::BotsSubcommand::List(_)) | None => {
                let resp = client.request(ClientRequest::ListBots)?;
                if let DaemonResponse::Bots { bots } = resp {
                    print_result(output_mode, &bots, |items| {
                        println!("{:<28} {:<10} {:<16} TITLE", "JID", "DEFAULT", "PERSONA");
                        println!("{:-<28} {:-<10} {:-<16} {:-<20}", "", "", "", "");
                        for b in items {
                            println!(
                                "{:<28} {:<10} {:<16} {}",
                                b.jid,
                                b.is_default,
                                b.persona_id,
                                b.card_title.as_deref().unwrap_or("")
                            );
                        }
                    });
                }
                Ok(())
            }
        },
        Commands::Communities(comm) => match comm.command {
            Some(args::CommunitiesSubcommand::Create(c)) => {
                let resp = client.request(ClientRequest::CreateCommunity {
                    name: c.name,
                    description: c.description,
                })?;
                if let DaemonResponse::GroupCreated { jid } = resp {
                    print_result(output_mode, &serde_json::json!({ "jid": jid }), |_| {
                        println!("Community created: {jid}");
                    });
                }
                Ok(())
            }
            Some(args::CommunitiesSubcommand::Subgroups(s)) => {
                let resp = client.request(ClientRequest::ListCommunitySubgroups {
                    community_jid: s.jid,
                })?;
                if let DaemonResponse::CommunitySubgroups { subgroups } = resp {
                    print_result(output_mode, &subgroups, |items| {
                        for sg in items {
                            let role = if sg.is_announcement {
                                " [announcement]"
                            } else if sg.is_general_chat {
                                " [general]"
                            } else {
                                ""
                            };
                            println!(
                                "{:<32} {} ({} members){}",
                                sg.jid, sg.subject, sg.participant_count, role
                            );
                        }
                    });
                }
                Ok(())
            }
            Some(args::CommunitiesSubcommand::Link(l)) => {
                client.request(ClientRequest::LinkCommunityGroup {
                    community_jid: l.community,
                    group_jid: l.group,
                    unlink: l.unlink,
                })?;
                let action = if l.unlink {
                    "community_group_unlinked"
                } else {
                    "community_group_linked"
                };
                print_action(output_mode, action, || {
                    println!(
                        "{}",
                        if l.unlink {
                            "Group unlinked from community."
                        } else {
                            "Group linked to community."
                        }
                    );
                });
                Ok(())
            }
            Some(args::CommunitiesSubcommand::Announce(a)) => {
                let resp = client.request(ClientRequest::SendCommunityAnnouncement {
                    community_jid: a.community,
                    text: a.text,
                })?;
                if let DaemonResponse::MessageSent { id, .. } = resp {
                    print_result(output_mode, &serde_json::json!({ "id": id }), |_| {
                        println!("Community announcement sent with ID: {id}");
                    });
                }
                Ok(())
            }
            Some(args::CommunitiesSubcommand::AllowSuggestions(a)) => {
                let enabled = match a.enabled.trim().to_ascii_lowercase().as_str() {
                    "on" | "true" | "1" | "yes" | "all" => true,
                    "off" | "false" | "0" | "no" | "admins" => false,
                    other => {
                        return Err(oxidezap_wire::ApiError::invalid_argument(format!(
                            "expected on/off or true/false, got {other:?}"
                        )));
                    }
                };
                client.request(ClientRequest::SetCommunityAllowSuggestions {
                    community_jid: a.jid,
                    enabled,
                })?;
                print_action(output_mode, "community_suggestions_updated", || {
                    println!(
                        "Community subgroup suggestions: {}.",
                        if enabled { "enabled" } else { "disabled" }
                    );
                });
                Ok(())
            }
            Some(args::CommunitiesSubcommand::TransferOwner(t)) => {
                client.request(ClientRequest::TransferCommunityOwnership {
                    community_jid: t.community,
                    new_owner_jid: t.new_owner,
                })?;
                print_action(output_mode, "community_ownership_transferred", || {
                    println!("Community ownership transferred.");
                });
                Ok(())
            }
            Some(args::CommunitiesSubcommand::Leave(l)) => {
                client.request(ClientRequest::LeaveCommunity {
                    community_jid: l.jid,
                })?;
                print_action(output_mode, "community_left", || {
                    println!("Left community.");
                });
                Ok(())
            }
            Some(args::CommunitiesSubcommand::Invite(i)) => {
                let resp = client.request(ClientRequest::GetGroupInviteLink {
                    group_jid: i.jid,
                    reset: i.reset,
                })?;
                if let DaemonResponse::GroupInviteLink { link } = resp {
                    print_result(output_mode, &serde_json::json!({ "link": link }), |_| {
                        println!("{link}");
                    });
                }
                Ok(())
            }
            Some(args::CommunitiesSubcommand::Deactivate(d)) => {
                client.request(ClientRequest::DeactivateCommunity {
                    community_jid: d.jid,
                })?;
                print_action(output_mode, "community_deactivated", || {
                    println!("Community deactivated.");
                });
                Ok(())
            }
            None => Ok(()),
        },
        Commands::Profile(profile) => match profile.command {
            Some(args::ProfileSubcommand::Get(g)) => {
                let resp = client.request(ClientRequest::GetProfile { jid: g.jid })?;
                if let DaemonResponse::Profile(p) = resp {
                    print_result(output_mode, &p, |prof| {
                        print!("{}", output::profile_text(prof));
                    });
                }
                Ok(())
            }
            Some(args::ProfileSubcommand::SetAbout(a)) => {
                client.request(ClientRequest::SetProfileAbout { about: a.text })?;
                print_action(output_mode, "profile_about_updated", || {
                    println!("Profile about updated.");
                });
                Ok(())
            }
            Some(args::ProfileSubcommand::SetName(n)) => {
                client.request(ClientRequest::SetProfileName { name: n.name })?;
                print_action(output_mode, "profile_name_updated", || {
                    println!("Profile name updated.");
                });
                Ok(())
            }
            Some(args::ProfileSubcommand::SetPicture(p)) => {
                client.request(ClientRequest::SetProfilePicture {
                    file_path: absolutize_path(p.file),
                })?;
                print_action(output_mode, "profile_picture_updated", || {
                    println!("Profile picture updated.");
                });
                Ok(())
            }
            Some(args::ProfileSubcommand::RemovePicture(_)) => {
                client.request(ClientRequest::RemoveProfilePicture)?;
                print_action(output_mode, "profile_picture_removed", || {
                    println!("Profile picture removed.");
                });
                Ok(())
            }
            Some(args::ProfileSubcommand::Business(b)) => {
                // No JID means this account: resolve it from the status.
                let jid = match b.jid {
                    Some(jid) => jid,
                    None => match client.request(ClientRequest::GetStatus)? {
                        DaemonResponse::Status(status) => status.jid.unwrap_or_default(),
                        _ => String::new(),
                    },
                };
                if jid.is_empty() {
                    return Err(oxidezap_wire::ApiError::not_connected(
                        "no account JID available; the account is not linked",
                    ));
                }
                let resp = client.request(ClientRequest::GetBusinessProfile { jid })?;
                if let DaemonResponse::Profile(p) = resp {
                    print_result(output_mode, &p, |prof| {
                        print!("{}", output::profile_text(prof));
                    });
                }
                Ok(())
            }
            None => Ok(()),
        },
        Commands::Presence(presence) => match presence.command {
            Some(args::PresenceSubcommand::Typing(t)) => {
                client.request(ClientRequest::SetPresence {
                    chat_jid: t.chat,
                    state: oxidezap_wire::dto::PresenceState::Composing,
                })?;
                print_action(output_mode, "composing_sent", || {
                    println!("Sent composing indicator.");
                });
                Ok(())
            }
            Some(args::PresenceSubcommand::Paused(p)) => {
                client.request(ClientRequest::SetPresence {
                    chat_jid: p.chat,
                    state: oxidezap_wire::dto::PresenceState::Paused,
                })?;
                print_action(output_mode, "paused_sent", || {
                    println!("Sent paused indicator.");
                });
                Ok(())
            }
            Some(args::PresenceSubcommand::Recording(r)) => {
                client.request(ClientRequest::SetPresence {
                    chat_jid: r.chat,
                    state: oxidezap_wire::dto::PresenceState::Recording,
                })?;
                print_action(output_mode, "recording_sent", || {
                    println!("Sent recording indicator.");
                });
                Ok(())
            }
            Some(args::PresenceSubcommand::Online(_)) => {
                client.request(ClientRequest::SetPresence {
                    chat_jid: None,
                    state: oxidezap_wire::dto::PresenceState::Available,
                })?;
                print_action(output_mode, "online", || println!("Appearing online."));
                Ok(())
            }
            Some(args::PresenceSubcommand::Offline(_)) => {
                client.request(ClientRequest::SetPresence {
                    chat_jid: None,
                    state: oxidezap_wire::dto::PresenceState::Unavailable,
                })?;
                print_action(output_mode, "offline", || println!("Appearing offline."));
                Ok(())
            }
            None => Ok(()),
        },
        Commands::History(history) => match history.command {
            Some(args::HistorySubcommand::Coverage(c)) => {
                let resp = client.request(ClientRequest::HistoryCoverage {
                    chat_jid: c.chat.clone(),
                })?;
                if let DaemonResponse::HistoryCoverage {
                    stored_count,
                    oldest_ts,
                    newest_ts,
                    ..
                } = resp
                {
                    print_result(
                        output_mode,
                        &serde_json::json!({
                            "stored_count": stored_count,
                            "oldest_ts": oldest_ts,
                            "newest_ts": newest_ts,
                        }),
                        |_| {
                            println!("Stored messages: {stored_count}");
                            println!(
                                "Oldest: {}",
                                oldest_ts
                                    .map(|t| t.to_string())
                                    .as_deref()
                                    .unwrap_or("none")
                            );
                            println!(
                                "Newest: {}",
                                newest_ts
                                    .map(|t| t.to_string())
                                    .as_deref()
                                    .unwrap_or("none")
                            );
                        },
                    );
                }
                Ok(())
            }
            Some(args::HistorySubcommand::Backfill(b)) => {
                let resp = client.request(ClientRequest::HistoryBackfill {
                    chat_jid: b.chat,
                    count: b.count,
                })?;
                if let DaemonResponse::HistoryCoverage { stored_count, .. } = resp {
                    print_result(
                        output_mode,
                        &serde_json::json!({ "stored_count": stored_count }),
                        |_| println!("Backfilled history ({stored_count} messages stored)."),
                    );
                }
                Ok(())
            }
            None => Ok(()),
        },
        Commands::Channels(channels) => match channels.command {
            Some(args::ChannelsSubcommand::List(_)) => {
                let resp = client.request(ClientRequest::ListChannels)?;
                if let DaemonResponse::Channels { channels } = resp {
                    print_result(output_mode, &channels, |items| {
                        for c in items {
                            println!("{:<32} {} ({})", c.jid, c.name, c.subscriber_count);
                        }
                    });
                }
                Ok(())
            }
            Some(args::ChannelsSubcommand::Discover(d)) => {
                let resp = client.request(ClientRequest::DiscoverChannels {
                    query: d.query,
                    view: d.view,
                    limit: Some(d.limit as u32),
                })?;
                if let DaemonResponse::Channels { channels } = resp {
                    print_result(output_mode, &channels, |items| {
                        for c in items {
                            println!(
                                "{:<32} {} ({} followers)",
                                c.jid, c.name, c.subscriber_count
                            );
                        }
                    });
                }
                Ok(())
            }
            Some(args::ChannelsSubcommand::Pin(p)) => {
                client.request(ClientRequest::PinChat {
                    chat_jid: p.jid,
                    pin: true,
                })?;
                print_action(output_mode, "channel_pinned", || {
                    println!("Channel pinned.");
                });
                Ok(())
            }
            Some(args::ChannelsSubcommand::Unpin(p)) => {
                client.request(ClientRequest::PinChat {
                    chat_jid: p.jid,
                    pin: false,
                })?;
                print_action(output_mode, "channel_unpinned", || {
                    println!("Channel unpinned.");
                });
                Ok(())
            }
            Some(args::ChannelsSubcommand::Question(q)) => {
                let resp = client.request(ClientRequest::SendChannelQuestion {
                    channel_jid: q.jid,
                    question: q.question,
                })?;
                if let DaemonResponse::MessageSent { id, .. } = resp {
                    print_result(output_mode, &serde_json::json!({ "id": id }), |_| {
                        println!("Channel question posted with ID: {id}");
                    });
                }
                Ok(())
            }
            Some(args::ChannelsSubcommand::Show(s)) => {
                let resp = client.request(ClientRequest::GetChannelInfo { channel_jid: s.jid })?;
                if let DaemonResponse::Channel(c) = resp {
                    print_result(output_mode, &c, |channel| {
                        println!("Name:        {}", channel.name);
                        println!("JID:         {}", channel.jid);
                        println!("Subscribers: {}", channel.subscriber_count);
                        println!(
                            "Description: {}",
                            channel.description.as_deref().unwrap_or("")
                        );
                        if let Some(rc) = channel.reaction_codes.as_deref() {
                            println!("Reactions:   {rc}");
                        }
                    });
                }
                Ok(())
            }
            Some(args::ChannelsSubcommand::Join(j)) => {
                let resp = client.request(ClientRequest::JoinChannel { channel_jid: j.jid })?;
                if let DaemonResponse::Channel(c) = resp {
                    print_result(
                        output_mode,
                        &serde_json::json!({ "jid": c.jid, "name": c.name }),
                        |_| println!("Following channel: {}", c.name),
                    );
                }
                Ok(())
            }
            Some(args::ChannelsSubcommand::Leave(l)) => {
                client.request(ClientRequest::LeaveChannel { channel_jid: l.jid })?;
                print_action(output_mode, "channel_unfollowed", || {
                    println!("Unfollowed channel.");
                });
                Ok(())
            }
            Some(args::ChannelsSubcommand::Create(c)) => {
                let resp = client.request(ClientRequest::CreateChannel {
                    name: c.name,
                    description: c.description,
                    picture: None,
                })?;
                if let DaemonResponse::Channel(ch) = resp {
                    print_result(output_mode, &ch, |channel| {
                        println!("Created channel: {} ({})", channel.name, channel.jid);
                    });
                }
                Ok(())
            }
            Some(args::ChannelsSubcommand::Edit(e)) => {
                let resp = client.request(ClientRequest::UpdateChannel {
                    channel_jid: e.jid,
                    name: e.name,
                    description: e.description,
                    reaction_codes: e.reactions,
                })?;
                if let DaemonResponse::Channel(ch) = resp {
                    print_result(output_mode, &ch, |channel| {
                        println!("Updated channel: {} ({})", channel.name, channel.jid);
                        if let Some(desc) = channel.description.as_deref() {
                            println!("Description: {desc}");
                        }
                        if let Some(rc) = channel.reaction_codes.as_deref() {
                            println!("Reactions:   {rc}");
                        }
                    });
                }
                Ok(())
            }
            Some(args::ChannelsSubcommand::Delete(d)) => {
                client.request(ClientRequest::DeleteChannel { channel_jid: d.jid })?;
                print_action(output_mode, "channel_deleted", || {
                    println!("Channel deleted.");
                });
                Ok(())
            }
            Some(args::ChannelsSubcommand::InviteAdmin(i)) => {
                let resp = client.request(ClientRequest::InviteChannelAdmin {
                    channel_jid: i.channel,
                    user_jid: i.user,
                    caption: i.caption,
                })?;
                if let DaemonResponse::ChannelAdminInvite {
                    channel_jid,
                    user_jid,
                    message_id,
                    invite_expiration,
                } = resp
                {
                    print_result(
                        output_mode,
                        &serde_json::json!({
                            "channel_jid": channel_jid,
                            "user_jid": user_jid,
                            "message_id": message_id,
                            "invite_expiration": invite_expiration,
                        }),
                        |_| {
                            println!("Admin invite sent to {user_jid} (ID: {message_id})");
                            if let Some(exp) = invite_expiration {
                                println!("Expires at: {exp}");
                            }
                        },
                    );
                }
                Ok(())
            }
            Some(args::ChannelsSubcommand::RevokeAdminInvite(r)) => {
                client.request(ClientRequest::RevokeChannelAdminInvite {
                    channel_jid: r.channel,
                    user_jid: r.user,
                })?;
                print_action(output_mode, "channel_admin_invite_revoked", || {
                    println!("Channel admin invite revoked.");
                });
                Ok(())
            }
            Some(args::ChannelsSubcommand::Admins(a)) => {
                let resp =
                    client.request(ClientRequest::GetChannelAdminInfo { channel_jid: a.jid })?;
                if let DaemonResponse::ChannelAdminInfo {
                    channel_jid,
                    admin_count,
                    admin_profiles_enabled,
                    admins,
                    pending_invites,
                } = resp
                {
                    print_result(
                        output_mode,
                        &serde_json::json!({
                            "channel_jid": channel_jid,
                            "admin_count": admin_count,
                            "admin_profiles_enabled": admin_profiles_enabled,
                            "admins": admins,
                            "pending_invites": pending_invites,
                        }),
                        |_| {
                            println!("Channel:     {channel_jid}");
                            println!(
                                "Admin count: {}",
                                admin_count.map_or_else(|| "unknown".into(), |c| c.to_string())
                            );
                            if !admins.is_empty() {
                                println!("Admins:");
                                for adm in &admins {
                                    println!("  - {adm}");
                                }
                            }
                            if !pending_invites.is_empty() {
                                println!("Pending invites:");
                                for p in &pending_invites {
                                    println!("  - {p}");
                                }
                            }
                        },
                    );
                }
                Ok(())
            }
            Some(args::ChannelsSubcommand::Mute(m)) => {
                client.request(ClientRequest::SetChannelMute {
                    channel_jid: m.jid,
                    muted: true,
                })?;
                print_action(output_mode, "channel_muted", || {
                    println!("Channel muted.");
                });
                Ok(())
            }
            Some(args::ChannelsSubcommand::Unmute(u)) => {
                client.request(ClientRequest::SetChannelMute {
                    channel_jid: u.jid,
                    muted: false,
                })?;
                print_action(output_mode, "channel_unmuted", || {
                    println!("Channel unmuted.");
                });
                Ok(())
            }
            Some(args::ChannelsSubcommand::Messages(m)) => {
                let resp = client.request(ClientRequest::LoadChannelMessages {
                    channel_jid: m.jid,
                    count: m.limit.clamp(1, 50),
                    before_server_id: m.before,
                })?;
                if let DaemonResponse::Messages {
                    messages,
                    next_cursor,
                } = resp
                {
                    let payload = serde_json::json!({
                        "messages": messages,
                        "next_cursor": next_cursor,
                    });
                    print_result(output_mode, &payload, |_| {
                        for msg in &messages {
                            let sid = msg
                                .channel_server_id
                                .map(|s| format!("#{s}"))
                                .unwrap_or_else(|| "-".into());
                            let text = msg.text.as_deref().unwrap_or("");
                            println!("{:<8} {:<24} [{}] {}", sid, msg.id, msg.kind, text);
                        }
                        if let Some(cursor) = &next_cursor {
                            println!("Next cursor (--before): {}", cursor.0);
                        }
                    });
                }
                Ok(())
            }
            None => Ok(()),
        },
        Commands::Accounts(accounts) => match accounts.command {
            Some(args::AccountsSubcommand::List(_)) => {
                let resp = client.request(ClientRequest::ListAccounts)?;
                if let DaemonResponse::Accounts { accounts } = resp {
                    print_result(output_mode, &accounts, |items| {
                        println!("{:<16} {:<8} SOCKET", "ID", "ACTIVE");
                        for a in items {
                            println!(
                                "{:<16} {:<8} {}",
                                a.id,
                                if a.active { "yes" } else { "no" },
                                a.socket_path
                            );
                        }
                    });
                }
                Ok(())
            }
            // Handled locally before connecting; unreachable here.
            Some(args::AccountsSubcommand::Use(_)) => Ok(()),
            Some(args::AccountsSubcommand::Add(_)) | Some(args::AccountsSubcommand::Remove(_)) => {
                Ok(())
            }
            None => Ok(()),
        },
        Commands::Events(ev) => match ev.command {
            Some(args::EventsSubcommand::Rsvp(r)) => {
                let resp = client.request(ClientRequest::RespondEvent {
                    chat_jid: r.chat,
                    event_id: r.event_id,
                    response: r.response,
                    extra_guests: r.extra_guests,
                })?;
                if let DaemonResponse::MessageSent { id, .. } = resp {
                    print_result(output_mode, &serde_json::json!({ "id": id }), |_| {
                        println!("RSVP sent with ID: {id}");
                    });
                }
                Ok(())
            }
            None => Ok(()),
        },
        Commands::Calls(c) => match c.command {
            Some(args::CallsSubcommand::Status | args::CallsSubcommand::Active) => {
                let resp = client.request(ClientRequest::GetCallStatus)?;
                if let DaemonResponse::CallStatus(status) = resp {
                    print_result(output_mode, &status, |s| {
                        println!("Stage: {}", s.stage);
                        if let Some(id) = s.call_id.as_deref() {
                            println!("Call ID: {id}");
                        }
                        if let Some(peer) = s.peer_jid.as_deref() {
                            println!("Peer: {peer}");
                        }
                        if s.stage != "idle" {
                            println!("Video: {}  Muted: {}", s.is_video, s.muted);
                        }
                        if let Some(w) = s.waiting_call_id.as_deref() {
                            println!("Waiting call: {w}");
                        }
                    });
                }
                Ok(())
            }
            Some(args::CallsSubcommand::List(list)) => {
                let resp = client.request(ClientRequest::ListCalls { limit: list.limit })?;
                if let DaemonResponse::Calls { calls } = resp {
                    print_result(output_mode, &calls, |items| {
                        println!("{:<24} {:<10} DURATION", "CALLER", "OUTCOME");
                        for call in items {
                            println!(
                                "{:<24} {:<10} {}s",
                                call.caller_jid,
                                call.outcome,
                                call.duration_seconds.unwrap_or(0)
                            );
                        }
                    });
                }
                Ok(())
            }
            None => {
                let resp = client.request(ClientRequest::ListCalls { limit: c.limit })?;
                if let DaemonResponse::Calls { calls } = resp {
                    print_result(output_mode, &calls, |items| {
                        println!("{:<24} {:<10} DURATION", "CALLER", "OUTCOME");
                        for call in items {
                            println!(
                                "{:<24} {:<10} {}s",
                                call.caller_jid,
                                call.outcome,
                                call.duration_seconds.unwrap_or(0)
                            );
                        }
                    });
                }
                Ok(())
            }
        },
        Commands::Media(media) => match media.command {
            Some(args::MediaSubcommand::Download(d)) => {
                let resp = client.request(ClientRequest::DownloadMedia {
                    chat_jid: d.chat,
                    message_id: d.id,
                    destination: d.output.map(absolutize_path),
                })?;
                if let DaemonResponse::MediaDownloaded {
                    local_path,
                    size_bytes,
                    ..
                } = resp
                {
                    print_result(
                        output_mode,
                        &serde_json::json!({ "path": local_path, "size_bytes": size_bytes }),
                        |_| {
                            println!("Media downloaded to {local_path} ({size_bytes} bytes).");
                        },
                    );
                }
                Ok(())
            }
            Some(args::MediaSubcommand::Retry(r)) => {
                client.request(ClientRequest::RetryMedia {
                    chat_jid: r.chat,
                    message_id: r.id,
                })?;
                print_action(output_mode, "media_retry_requested", || {
                    println!("Requested media re-upload from primary device.");
                });
                Ok(())
            }
            Some(args::MediaSubcommand::Backfill(b)) => {
                let resp = client.request(ClientRequest::BackfillMedia {
                    chat_jid: b.chat,
                    limit: b.limit,
                })?;
                if let DaemonResponse::MediaBackfilled {
                    requested,
                    downloaded,
                } = resp
                {
                    print_result(
                        output_mode,
                        &serde_json::json!({ "requested": requested, "downloaded": downloaded }),
                        |_| {
                            println!("Backfilled {downloaded} of {requested} media files.");
                        },
                    );
                }
                Ok(())
            }
            None => Ok(()),
        },
        Commands::Store(store) => match store.command {
            Some(args::StoreSubcommand::Stats(_)) => {
                let resp = client.request(ClientRequest::GetStorageUsage)?;
                if let DaemonResponse::Storage(s) = resp {
                    print_result(output_mode, &s, |storage| {
                        println!(
                            "Database:    {:.2} MB",
                            storage.database_bytes as f64 / 1_048_576.0
                        );
                        println!(
                            "Media cache: {:.2} MB ({} files)",
                            storage.media_bytes as f64 / 1_048_576.0,
                            storage.media_files
                        );
                    });
                }
                Ok(())
            }
            Some(args::StoreSubcommand::Cleanup(_)) => {
                client.request(ClientRequest::ClearMediaCache)?;
                print_action(output_mode, "media_cache_cleaned", || {
                    println!("Media cache cleaned.");
                });
                Ok(())
            }
            None => Ok(()),
        },
        Commands::Doctor(_) => {
            let resp = client.request(ClientRequest::DoctorCheck)?;
            if let DaemonResponse::Doctor(d) = resp {
                print_result(output_mode, &d, |doctor| {
                    println!(
                        "Daemon:      {}",
                        if doctor.daemon_running {
                            "running"
                        } else {
                            "stopped"
                        }
                    );
                    println!("Socket:      {}", doctor.socket_path);
                    println!("Connection:  {}", doctor.connection_state);
                    println!(
                        "Database:    {}",
                        if doctor.database_ok {
                            "healthy"
                        } else {
                            "error"
                        }
                    );
                    println!(
                        "DB size:     {:.2} MB",
                        doctor.database_bytes as f64 / 1_048_576.0
                    );
                    println!("Media cache: {}", doctor.media_cache_dir);
                });
            }
            Ok(())
        }
        Commands::Sync(sync) => {
            if !sync.follow {
                // The documented contract: `sync` reports where the account
                // stands and exits. It used to print nothing and return
                // success, which is the one thing a status command must not
                // do — a script cannot tell "connected" from "did nothing".
                let resp = client.request(ClientRequest::GetStatus)?;
                if let DaemonResponse::Status(status) = resp {
                    print_result(output_mode, &status, |s| {
                        println!("Connection: {}", s.state);
                        if let Some(name) = &s.name {
                            println!("Name:       {name}");
                        }
                        if let Some(jid) = &s.jid {
                            println!("JID:        {jid}");
                        }
                    });
                }
                return Ok(());
            }
            if output_mode == OutputMode::Human {
                eprintln!("Following events stream (Ctrl+C to stop)...");
            }
            // A transport error is not the end of the stream: EOF ends it, and
            // a failed read is a failure to report. Collapsing the two into
            // "stop, exit zero" told a script its follow had finished cleanly
            // when the daemon had in fact gone away under it.
            loop {
                match client.next_event() {
                    Ok(Some(event)) => print_event(&event),
                    Ok(None) => break,
                    Err(e) => {
                        return Err(oxidezap_wire::ApiError::not_connected(format!(
                            "event stream ended: {e}"
                        )));
                    }
                }
            }
            Ok(())
        }
        Commands::Completion(_) | Commands::Mcp(_) => Ok(()),
    }
}

fn matching_recipient<'a>(
    name: &str,
    candidates: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Result<String, oxidezap_wire::ApiError> {
    use oxidezap_wire::ApiError;
    let name = name.trim().to_lowercase();
    let mut found = None;
    for (jid, label) in candidates {
        if name.is_empty() || label.trim().to_lowercase() != name {
            continue;
        }
        if found.is_some_and(|other| other != jid) {
            return Err(ApiError::invalid_argument(
                "ambiguous recipient name, specify a JID",
            ));
        }
        found = Some(jid);
    }
    found
        .map(str::to_owned)
        .ok_or_else(|| ApiError::invalid_argument("no chat or contact with that name"))
}

fn print_business_send(
    response: DaemonResponse,
    mode: OutputMode,
) -> Result<(), oxidezap_wire::ApiError> {
    let DaemonResponse::MessageSent { id, .. } = response else {
        return Err(oxidezap_wire::ApiError::internal(
            "expected a sent message ID",
        ));
    };
    print_result(mode, &serde_json::json!({ "id": id }), |_| {
        println!("Sent {id}")
    });
    Ok(())
}

fn resolve_recipient(
    client: &mut IpcClient,
    raw: String,
) -> Result<String, oxidezap_wire::ApiError> {
    use oxidezap_wire::ApiError;
    let name = recipient_jid(raw.trim().to_owned());
    if name.contains('@') {
        return Ok(name);
    }
    if name.is_empty() {
        return Err(ApiError::invalid_argument("empty recipient"));
    }
    const LIMIT: usize = 200;
    let mut chats = Vec::new();
    for archived in [false, true] {
        let page = fetch_chats(client, LIMIT, Some(name.clone()), archived)?;
        if page.len() == LIMIT {
            return Err(ApiError::invalid_argument(
                "too many matching chats, specify a JID",
            ));
        }
        chats.extend(page);
    }
    let DaemonResponse::Contacts { contacts } = client.request(ClientRequest::ListContacts {
        query: Some(name.clone()),
        limit: LIMIT,
    })?
    else {
        return Err(ApiError::internal("contact lookup failed"));
    };
    if contacts.len() == LIMIT {
        return Err(ApiError::invalid_argument(
            "too many matching contacts, specify a JID",
        ));
    }
    matching_recipient(
        &name,
        chats
            .iter()
            .map(|chat| (chat.jid.as_str(), chat.name.as_str()))
            .chain(contacts.iter().flat_map(|c| {
                [
                    c.alias.as_deref(),
                    c.name.as_deref(),
                    c.push_name.as_deref(),
                ]
                .into_iter()
                .flatten()
                .map(move |label| (c.canonical_jid.as_deref().unwrap_or(&c.jid), label))
            })),
    )
}

/// A recipient as the daemon's protocol spells it. The send commands
/// promise a phone number or a JID; a bare number (with the punctuation
/// people type) becomes the user JID here, and anything already carrying
/// a domain — or not phone-shaped at all — crosses unchanged for the
/// daemon to judge.
fn recipient_jid(raw: String) -> String {
    if raw.contains('@') {
        return raw;
    }
    let phone_shaped = raw
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | ' ' | '-' | '(' | ')'));
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    if phone_shaped && digits.len() >= 8 {
        format!("{digits}@s.whatsapp.net")
    } else {
        raw
    }
}

/// A path as the daemon must receive it: absolute, resolved against this
/// process's working directory. The daemon opens what it is sent from its
/// own directory, so a relative path crossing IPC names a different file
/// — or none — whenever the two were started apart. Lexical only: the
/// file need not exist yet (a download destination), and a missing input
/// stays the daemon's error to report.
fn absolutize_path(path: String) -> String {
    absolutize_in(&std::env::current_dir().unwrap_or_default(), &path)
}

fn absolutize_in(base: &Path, path: &str) -> String {
    let path = Path::new(path);
    if path.is_absolute() {
        return path.to_string_lossy().into_owned();
    }
    base.join(path).to_string_lossy().into_owned()
}

/// The pin durations WhatsApp offers, by the spellings the CLI accepts.
/// Anything else is refused here: an unrecognised duration used to cross
/// as `None` (or an unsupported number) and land as seven days.
fn pin_duration(raw: Option<&str>) -> Result<Option<u32>, oxidezap_wire::ApiError> {
    match raw {
        None | Some("7d" | "604800") => Ok(Some(604_800)),
        Some("24h" | "86400") => Ok(Some(86_400)),
        Some("30d" | "2592000") => Ok(Some(2_592_000)),
        Some("always" | "0") => Ok(Some(0)),
        Some(other) => Err(oxidezap_wire::ApiError::invalid_argument(format!(
            "unsupported pin duration {other:?}; use 24h, 7d, 30d or always"
        ))),
    }
}

/// One table cell: a single line, no wider than its column. Whitespace
/// runs (newlines included) collapse to one space, and an overlong cell
/// ends in an ellipsis instead of pushing every later column off screen.
fn table_cell(text: &str, width: usize) -> String {
    let mut cell = String::new();
    for word in text.split_whitespace() {
        if !cell.is_empty() {
            cell.push(' ');
        }
        cell.push_str(word);
    }
    if cell.chars().count() > width {
        cell = cell.chars().take(width.saturating_sub(1)).collect();
        cell.push('…');
    }
    cell
}

/// The chat table. The preview is the daemon's text as it stands: the
/// wire carries no preview kind, so guessing "[call]" from the opening
/// words tagged ordinary messages and missed real ones.
fn print_chats(items: &[oxidezap_wire::dto::ChatDto]) {
    println!("{:<32} {:<6} {:<24} LAST", "JID", "UNREAD", "NAME");
    println!("{:-<32} {:-<6} {:-<24} {:-<24}", "", "", "", "");
    for c in items {
        println!(
            "{:<32} {:<6} {:<24} {}",
            table_cell(&c.jid, 32),
            c.unread_count,
            table_cell(&c.name, 24),
            table_cell(c.last_message_preview.as_deref().unwrap_or(""), 60)
        );
    }
}

/// Merge one daemon page into the chats collected so far: duplicates by
/// JID dropped (alias rows can repeat a chat across pages), never past
/// the limit the user asked for.
fn merge_chat_page(
    collected: &mut Vec<oxidezap_wire::dto::ChatDto>,
    page: Vec<oxidezap_wire::dto::ChatDto>,
    limit: usize,
) {
    for chat in page {
        if collected.len() >= limit {
            break;
        }
        if !collected.iter().any(|held| held.jid == chat.jid) {
            collected.push(chat);
        }
    }
}

/// Chats up to `limit`, following the daemon's cursor. A page is read
/// before the daemon filters it, so even an empty page may have a
/// successor. A partial directory cannot prove a recipient is unique.
fn fetch_chats(
    client: &mut IpcClient,
    limit: usize,
    query: Option<String>,
    archived: bool,
) -> Result<Vec<oxidezap_wire::dto::ChatDto>, oxidezap_wire::ApiError> {
    let mut collected = Vec::new();
    let mut offset: Option<String> = None;
    let mut seen_cursors = std::collections::HashSet::new();
    while collected.len() < limit {
        let page_limit = (limit - collected.len()).clamp(50, 100);
        let resp = client.request(ClientRequest::ListChats {
            limit: page_limit,
            offset: offset.take(),
            query: query.clone(),
            archived,
        })?;
        let DaemonResponse::Chats { chats, next_cursor } = resp else {
            return Err(oxidezap_wire::ApiError::internal("expected a chat page"));
        };
        merge_chat_page(&mut collected, chats, limit);
        let Some(cursor) = next_cursor else { break };
        if !seen_cursors.insert(cursor.0.clone()) {
            return Err(oxidezap_wire::ApiError::internal(
                "chat directory cursor repeated",
            ));
        }
        offset = Some(cursor.0);
    }
    Ok(collected)
}

/// One message as a human line, captions included: an album item's text
/// is its caption, and a sticker pack's caption and description ride its
/// structured metadata — printing only the kind dropped all three.
fn message_line(m: &oxidezap_wire::dto::MessageDto) -> String {
    let prefix = if m.from_me { "You: " } else { "" };
    let caption = m
        .text
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(|text| format!(" {text}"))
        .unwrap_or_default();
    if !m.contacts.is_empty() {
        let names: Vec<String> = m
            .contacts
            .iter()
            .map(|c| {
                if c.phones.is_empty() {
                    c.display_name.clone()
                } else {
                    format!("{} ({})", c.display_name, c.phones.join(", "))
                }
            })
            .collect();
        format!("[{}] {prefix}[contact] {}", m.id, names.join("; "))
    } else if let Some(ev) = &m.event {
        let canceled = if ev.is_canceled { " [canceled]" } else { "" };
        let location = ev
            .location_name
            .as_deref()
            .map(|l| format!(" · {l}"))
            .unwrap_or_default();
        format!(
            "[{}] {prefix}[event{canceled}] {}{location} · {} responses",
            m.id,
            ev.name,
            ev.rsvps.len()
        )
    } else if let Some(sched) = &m.scheduled {
        let key = sched.reveal_key_id.as_deref().unwrap_or("unknown");
        format!("[{}] {prefix}[scheduled key={key}]", m.id)
    } else if let Some(album) = &m.album {
        if let Some(parent) = &album.parent_album_id {
            format!(
                "[{}] {prefix}[album item parent={parent}] {}{caption}",
                m.id, m.kind
            )
        } else {
            format!(
                "[{}] {prefix}[album {} img / {} vid]{caption}",
                m.id, album.expected_image_count, album.expected_video_count
            )
        }
    } else if let Some(pack) = &m.sticker_pack {
        let mut line = format!(
            "[{}] {prefix}[sticker_pack] {} by {} ({} stickers)",
            m.id, pack.name, pack.publisher, pack.sticker_count
        );
        if let Some(description) = pack.description.as_deref().filter(|d| !d.trim().is_empty()) {
            line.push_str(&format!(" — {description}"));
        }
        if let Some(pack_caption) = pack.caption.as_deref().filter(|c| !c.trim().is_empty()) {
            line.push_str(&format!(": {pack_caption}"));
        }
        line
    } else {
        let text = m.text.as_deref().unwrap_or(&m.kind);
        format!("[{}] {prefix}{text}", m.id)
    }
}

/// One contact as a human line: name, address, and local labels.
fn print_contact(contact: &oxidezap_wire::dto::ContactDto) {
    let name = contact
        .alias
        .as_deref()
        .or(contact.name.as_deref())
        .or(contact.push_name.as_deref())
        .unwrap_or("");
    let tags = if contact.tags.is_empty() {
        String::new()
    } else {
        format!(" [{}]", contact.tags.join(", "))
    };
    println!("{:<32} {name}{tags}", contact.jid);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipient_names_must_match_exactly_one_address() {
        let a = "test-a@example.invalid";
        let b = "test-b@example.invalid";
        assert_eq!(
            matching_recipient(" João ", [(a, "joão"), (a, "JOÃO"), (b, "João Paulo")]).unwrap(),
            a
        );
        assert!(matching_recipient("name", [(a, "name"), (b, "name")]).is_err());
        assert!(matching_recipient("name", [(a, "not name")]).is_err());
        assert!(matching_recipient("", [(a, "")]).is_err());
    }

    #[test]
    fn bare_phone_numbers_become_user_jids() {
        assert_eq!(
            recipient_jid("559900000001".into()),
            "559900000001@s.whatsapp.net"
        );
        assert_eq!(
            recipient_jid("+55 (99) 90000-0001".into()),
            "5599900000001@s.whatsapp.net"
        );
        // Already a JID, or not phone-shaped: unchanged for the daemon.
        assert_eq!(
            recipient_jid("120363000000000099@g.us".into()),
            "120363000000000099@g.us"
        );
        assert_eq!(recipient_jid("not-a-chat".into()), "not-a-chat");
        assert_eq!(recipient_jid("123".into()), "123");
    }

    #[test]
    fn relative_paths_resolve_against_the_cli_directory() {
        let base = Path::new("/home/someone/pictures");
        assert_eq!(
            absolutize_in(base, "cat.jpg"),
            "/home/someone/pictures/cat.jpg"
        );
        assert_eq!(
            absolutize_in(base, "../cat.jpg"),
            "/home/someone/pictures/../cat.jpg"
        );
        assert_eq!(
            absolutize_in(base, "/elsewhere/cat.jpg"),
            "/elsewhere/cat.jpg"
        );
    }

    #[test]
    fn invalid_pin_durations_are_refused() {
        assert_eq!(pin_duration(None).unwrap(), Some(604_800));
        assert_eq!(pin_duration(Some("24h")).unwrap(), Some(86_400));
        assert_eq!(pin_duration(Some("always")).unwrap(), Some(0));
        for bad in ["1d", "3600", "7", "forever", ""] {
            assert!(pin_duration(Some(bad)).is_err(), "{bad:?} accepted");
        }
    }

    #[test]
    fn table_cells_stay_on_one_line_within_their_column() {
        assert_eq!(table_cell("Voice call\nme back", 60), "Voice call me back");
        assert_eq!(table_cell("a  b\t c", 60), "a b c");
        let long = table_cell(&"word ".repeat(30), 60);
        assert_eq!(long.chars().count(), 60);
        assert!(long.ends_with('…'));
        assert!(!long.contains('\n'));
    }

    #[test]
    fn chat_pages_merge_past_a_page_of_filtered_rows() {
        let chat = |jid: &str| oxidezap_wire::dto::ChatDto {
            jid: jid.into(),
            ..Default::default()
        };
        let mut collected = Vec::new();
        // A page the daemon filtered down to nothing, then the real rows,
        // one of them repeated by an alias row.
        merge_chat_page(&mut collected, Vec::new(), 2);
        merge_chat_page(
            &mut collected,
            vec![
                chat("1@s.whatsapp.net"),
                chat("1@s.whatsapp.net"),
                chat("2@s.whatsapp.net"),
                chat("3@s.whatsapp.net"),
            ],
            2,
        );
        let jids: Vec<&str> = collected.iter().map(|c| c.jid.as_str()).collect();
        assert_eq!(jids, ["1@s.whatsapp.net", "2@s.whatsapp.net"]);
    }

    #[test]
    fn album_and_sticker_pack_lines_keep_their_captions() {
        let mut item = oxidezap_wire::dto::MessageDto {
            id: "m1".into(),
            kind: "image".into(),
            text: Some("beach day".into()),
            ..Default::default()
        };
        item.album = Some(Box::new(oxidezap_wire::dto::MessageAlbumDto {
            parent_album_id: Some("album1".into()),
            ..Default::default()
        }));
        assert!(
            message_line(&item).contains("beach day"),
            "{}",
            message_line(&item)
        );

        let mut pack_msg = oxidezap_wire::dto::MessageDto {
            id: "m2".into(),
            kind: "sticker_pack".into(),
            ..Default::default()
        };
        pack_msg.sticker_pack = Some(Box::new(oxidezap_wire::dto::MessageStickerPackDto {
            name: "Cats".into(),
            publisher: "Ana".into(),
            description: Some("every cat".into()),
            caption: Some("new pack".into()),
            sticker_count: 3,
            ..Default::default()
        }));
        let line = message_line(&pack_msg);
        assert!(line.contains("every cat"), "{line}");
        assert!(line.contains("new pack"), "{line}");
    }
}
