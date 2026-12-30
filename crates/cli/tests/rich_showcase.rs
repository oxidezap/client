#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use oxidezap_wire::{
    CURRENT_PROTOCOL_VERSION, ChatDto, ClientRequest, ContactDto, DaemonResponse, PageCursor,
    RequestEnvelope, ResponseEnvelope, ResponseResult,
};
use serde_json::{Value, json};

const NAME: &str = "orion";
const JID: &str = "10001@lid";
const OTHER: &str = "10002@lid";

#[derive(Default)]
struct Directory {
    active: Option<&'static str>,
    archived: Option<&'static str>,
    alias: Option<&'static str>,
    repeat_cursor: bool,
    canonical: Option<&'static str>,
}

fn chat(jid: &str, name: &str, is_archived: bool) -> ChatDto {
    ChatDto {
        jid: jid.into(),
        name: name.into(),
        is_archived,
        ..Default::default()
    }
}

fn serve(listener: UnixListener, directory: Option<Directory>) -> Option<Value> {
    let (stream, _) = listener.accept().unwrap();
    drop(listener);
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(stream);
    let mut mutation = None;
    let mut pages = [(false, None), (true, None), (true, Some("more"))].into_iter();
    let mut selected = false;
    let mut resolved = directory.is_none();
    let mut line = String::new();
    while reader.read_line(&mut line).unwrap() != 0 {
        let RequestEnvelope { id, request } = serde_json::from_str(&line).unwrap();
        assert_eq!(matches!(request, ClientRequest::Hello { .. }), !selected);
        let response = match request {
            ClientRequest::Hello {
                protocol: CURRENT_PROTOCOL_VERSION,
                account_selection: true,
                local_account: Some(2),
                read_only: false,
                ..
            } => {
                selected = true;
                DaemonResponse::AccountSelected { local_account: 2 }
            }
            ClientRequest::Hello { .. } => panic!("invalid handshake"),
            ClientRequest::ListChats {
                query,
                archived,
                offset,
                ..
            } => {
                let directory = directory.as_ref().expect("unexpected chat lookup");
                assert_eq!(query.as_deref(), Some(NAME));
                assert_eq!(pages.next(), Some((archived, offset.as_deref())));
                // The daemon filters each page after loading it, so a cursor can follow zero matches.
                if archived && (offset.is_none() || directory.repeat_cursor) {
                    DaemonResponse::Chats {
                        chats: vec![],
                        next_cursor: Some(PageCursor::new("more")),
                    }
                } else {
                    let mut chats = Vec::new();
                    if !archived {
                        chats.push(chat("10003@lid", "Orion Club", false));
                    }
                    if let Some(jid) = if archived {
                        directory.archived
                    } else {
                        directory.active
                    } {
                        chats.push(chat(jid, "Orion", archived));
                    }
                    DaemonResponse::Chats {
                        chats,
                        next_cursor: None,
                    }
                }
            }
            ClientRequest::ListContacts { query, .. } => {
                assert_eq!(query.as_deref(), Some(NAME));
                assert_eq!(pages.next(), None);
                assert!(!resolved, "unexpected contact lookup");
                resolved = true;
                let contacts = directory
                    .as_ref()
                    .unwrap()
                    .alias
                    .into_iter()
                    .map(|jid| ContactDto {
                        canonical_jid: directory.as_ref().unwrap().canonical.map(str::to_owned),
                        jid: jid.into(),
                        alias: Some("ORION".into()),
                        name: Some("Star".into()),
                        ..Default::default()
                    })
                    .collect();
                DaemonResponse::Contacts { contacts }
            }
            action => {
                assert!(
                    resolved && mutation.is_none(),
                    "unexpected request {action:?}"
                );
                let mut raw: Value = serde_json::from_str(&line).unwrap();
                let message_id = format!("sent-{}", raw["action"].as_str().unwrap());
                raw.as_object_mut().unwrap().remove("id");
                mutation = Some(raw);
                match action {
                    ClientRequest::VotePoll { .. } => DaemonResponse::Ack,
                    _ => DaemonResponse::MessageSent {
                        id: message_id,
                        timestamp_ms: 1_800_000_000_000,
                        enqueued: false,
                    },
                }
            }
        };
        let answer = ResponseEnvelope {
            id: Some(id),
            result: ResponseResult::Ok {
                payload: Box::new(response),
            },
        };
        writeln!(
            reader.get_mut(),
            "{}",
            serde_json::to_string(&answer).unwrap()
        )
        .unwrap();
        line.clear();
    }
    if directory.is_some_and(|d| d.repeat_cursor) {
        assert!(selected && !resolved && mutation.is_none());
        assert_eq!(pages.next(), None);
    } else {
        assert!(!selected || resolved, "incomplete recipient lookup");
    }
    mutation
}

struct Cli {
    dir: PathBuf,
}

impl Cli {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("oz-{}-{n}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        Self {
            dir: dir.canonicalize().unwrap(),
        }
    }

    fn run(&self, args: &[&str], directory: Option<Directory>) -> (Output, Option<Value>) {
        let socket = self.dir.join("cli.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = std::thread::spawn(move || serve(listener, directory));
        let output = Command::new(env!("CARGO_BIN_EXE_oxidezap-cli"))
            .env_clear()
            .env("HOME", &self.dir)
            .env("XDG_CONFIG_HOME", &self.dir)
            .env("XDG_RUNTIME_DIR", &self.dir)
            .env("XDG_DATA_HOME", &self.dir)
            .current_dir(&self.dir)
            .args(["--json", "--local-account", "2", "--socket"])
            .arg(&socket)
            .args(args)
            .output();
        // A parser failure exits before connect. Wake accept so that failure can't hang the suite.
        drop(UnixStream::connect(&socket));
        let mutation = server.join().unwrap();
        std::fs::remove_file(socket).unwrap();
        (output.unwrap(), mutation)
    }

    fn check(
        &self,
        args: &[&str],
        directory: Option<Directory>,
        action: &str,
        params: Value,
    ) -> Value {
        let id = format!("sent-{action}");
        let (out, mutation) = self.run(args, directory);
        assert!(
            out.status.success() && out.stderr.is_empty(),
            "{args:?} {out:?}"
        );
        assert_eq!(
            mutation,
            Some(json!({"action": action, "params": params})),
            "{args:?}"
        );
        let data = match action {
            "vote_poll" => json!({"action": "vote_registered"}),
            "send_text" => json!({"id": id, "enqueued": false}),
            _ => json!({"id": id}),
        };
        let stdout: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(stdout, json!({"ok": true, "data": data}), "{args:?}");
        stdout
    }

    fn send(&self, command: &str, flags: &[&str], action: &str, mut params: Value) -> String {
        let mut args = vec!["send", command, "--to", NAME];
        args.extend_from_slice(flags);
        params["to"] = json!(JID);
        self.check(
            &args,
            Some(Directory {
                active: Some(JID),
                alias: Some(JID),
                ..Default::default()
            }),
            action,
            params,
        )["data"]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn reject(&self, args: &[&str], directory: Option<Directory>, reason: &str) {
        let (out, mutation) = self.run(args, directory);
        assert_eq!(mutation, None, "{args:?}");
        assert_eq!(out.status.code(), Some(1), "{args:?} {out:?}");
        assert!(out.stdout.is_empty());
        let stderr: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(stderr["ok"], false);
        assert_eq!(stderr["error"]["code"], "invalid_argument");
        assert!(
            stderr["error"]["message"]
                .as_str()
                .unwrap()
                .contains(reason),
            "{stderr}"
        );
    }
}

impl Drop for Cli {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn only_one_distinct_exact_match_can_receive_a_message() {
    let cli = Cli::new();
    let args = ["send", "text", "--to", " orion ", "hello"];
    for directory in [
        Directory {
            active: Some(JID),
            ..Default::default()
        },
        Directory {
            archived: Some(JID),
            ..Default::default()
        },
        Directory {
            alias: Some(JID),
            ..Default::default()
        },
    ] {
        cli.check(
            &args,
            Some(directory),
            "send_text",
            json!({"to": JID, "message": "hello", "enqueue_only": false}),
        );
    }
    for directory in [
        Directory {
            active: Some(JID),
            archived: Some(OTHER),
            ..Default::default()
        },
        Directory {
            active: Some(JID),
            alias: Some(OTHER),
            ..Default::default()
        },
    ] {
        cli.reject(&args, Some(directory), "ambiguous");
    }
    cli.reject(&args, Some(Directory::default()), "no chat or contact");
}

#[test]
fn poll_vote_uses_the_created_poll_and_zero_based_options() {
    let cli = Cli::new();
    let poll = cli.send(
        "poll",
        &[
            "When?",
            "--option",
            "Mon",
            "--option",
            "Tue",
            "--option",
            "Wed",
            "--selectable",
            "2",
        ],
        "send_poll",
        json!({"question": "When?", "options": ["Mon", "Tue", "Wed"], "selectable_count": 2}),
    );
    cli.check(
        &["poll", "vote", "--chat", JID, "--poll", &poll, "0", "2"],
        None,
        "vote_poll",
        json!({"chat_jid": JID, "poll_id": poll, "selected_option_indices": [0,2]}),
    );
}

#[test]
fn event_rsvp_carries_the_created_event_id_and_guest_count() {
    let cli = Cli::new();
    cli.check(
        &["send", "event", NAME, "Meet"],
        Some(Directory {
            archived: Some(JID),
            ..Default::default()
        }),
        "send_event",
        json!({"to": JID, "name": "Meet", "extra_guests_allowed": false}),
    );
    cli.reject(
        &["send", "event", "--to", NAME, "other", "Meet"],
        None,
        "send event",
    );
    let event = cli.send(
        "event",
        &[
            "Meet",
            "--description",
            "Open day",
            "--start-time",
            "1900000000",
            "--end-time",
            "1900003600",
            "--join-link",
            "https://example.invalid/meet",
            "--extra-guests",
        ],
        "send_event",
        json!({
            "name": "Meet", "description": "Open day", "start_time": 1900000000,
            "end_time": 1900003600, "join_link": "https://example.invalid/meet",
            "extra_guests_allowed": true
        }),
    );
    cli.check(
        &[
            "events",
            "rsvp",
            JID,
            &event,
            "going",
            "--extra-guests",
            "2",
        ],
        None,
        "respond_event",
        json!({"chat_jid": JID, "event_id": event, "response": "going", "extra_guests": 2}),
    );
}

#[test]
fn view_once_preserves_the_payload_and_media_mode() {
    let cli = Cli::new();
    cli.send(
        "text",
        &["--view-once", "one look"],
        "send_text",
        json!({"message": "one look", "view_once": true, "enqueue_only": false}),
    );
    for file in ["sky.jpg", "clip.mp4", "map.pdf"] {
        let document = file == "map.pdf";
        let mut flags = vec!["--view-once", "--caption", "Sky", file];
        if document {
            flags.push("--as-document");
        }
        cli.send(
            "file",
            &flags,
            "send_media",
            json!({
                "file_path": cli.dir.join(file), "caption": "Sky",
                "view_once": true, "as_document": document
            }),
        );
    }
    cli.send(
        "voice",
        &["--view-once", "memo.ogg"],
        "send_audio",
        json!({"file_path": cli.dir.join("memo.ogg"), "ptt": true, "view_once": true}),
    );
}

#[test]
fn ordinary_media_to_a_jid_skips_lookup_and_omits_view_once() {
    let cli = Cli::new();
    cli.check(
        &["send", "file", "--to", JID, "sky.jpg"],
        None,
        "send_media",
        json!({"to": JID, "file_path": cli.dir.join("sky.jpg"), "as_document": false}),
    );
    cli.check(
        &["send", "voice", "--to", JID, "memo.ogg"],
        None,
        "send_audio",
        json!({"to": JID, "file_path": cli.dir.join("memo.ogg"), "ptt": true}),
    );
}

#[test]
fn album_and_channel_forward_keep_order_and_source_metadata() {
    let cli = Cli::new();
    cli.send(
        "album",
        &[
            "--caption",
            "Sky",
            "one.jpg",
            "two.mp4",
            "three.png",
            "four.jpg",
        ],
        "send_album",
        json!({"caption": "Sky", "file_paths": [
            cli.dir.join("one.jpg"), cli.dir.join("two.mp4"),
            cli.dir.join("three.png"), cli.dir.join("four.jpg")
        ]}),
    );
    cli.send(
        "channel-forward",
        &[
            "--channel",
            "100@newsletter",
            "--name",
            "Sky",
            "--server-message-id",
            "42",
            "Post",
        ],
        "send_channel_forward",
        json!({
            "channel_jid": "100@newsletter", "channel_name": "Sky",
            "server_message_id": 42, "message": "Post"
        }),
    );
}

#[test]
fn stickers_reactions_and_pack_preserve_paths_and_cover_order() {
    let cli = Cli::new();
    let sticker = cli.send(
        "sticker",
        &["animated.webp"],
        "send_sticker",
        json!({"file_path": cli.dir.join("animated.webp")}),
    );
    cli.send(
        "sticker",
        &["--audio", "sound track.ogg", "animated.webp"],
        "send_sticker",
        json!({
            "file_path": cli.dir.join("animated.webp"),
            "audio_path": cli.dir.join("sound track.ogg")
        }),
    );
    cli.check(
        &["send", "react", "--chat", JID, "--id", &sticker, "🌟"],
        None,
        "send_reaction",
        json!({"chat_jid": JID, "message_id": sticker, "emoji": "🌟"}),
    );
    for file in ["still.webp", "animated.webp"] {
        cli.check(
            &["send", "sticker-react", JID, &sticker, file],
            None,
            "send_sticker_reaction",
            json!({"chat_jid": JID, "message_id": sticker, "file_path": cli.dir.join(file)}),
        );
    }
    cli.send(
        "sticker-pack",
        &[
            "--name",
            "Sky",
            "--publisher",
            "Club",
            "--description",
            "Night",
            "--caption",
            "Stars",
            "still.webp",
            "animated.webp",
        ],
        "send_sticker_pack",
        json!({"name": "Sky", "publisher": "Club", "description": "Night", "caption": "Stars",
            "files": [cli.dir.join("still.webp"),cli.dir.join("animated.webp")]}),
    );
}

#[test]
fn buttons_list_selection_and_question_keep_ids_and_labels() {
    let cli = Cli::new();
    cli.send(
        "buttons",
        &["Ready?", "--button", "Sim", "--button", "Não"],
        "send_buttons",
        json!({"body": "Ready?", "buttons": ["Sim", "Não"]}),
    );
    let sections =
        json!([{"title": "Drinks", "rows": [{"id": "t", "title": "Tea", "description": "Hot"}]}]);
    let list = cli.send(
        "list",
        &["Menu", "--sections", &sections.to_string()],
        "send_list",
        json!({"body": "Menu", "sections": sections}),
    );
    cli.send(
        "select",
        &["--row-id", "t", "--title", "Menu", "--reply-to", &list],
        "send_list_response",
        json!({"row_id": "t", "title": "Menu", "reply_to": list}),
    );
    cli.send(
        "question",
        &["What next?"],
        "send_question",
        json!({"question": "What next?"}),
    );
}

#[test]
fn interactive_and_form_keep_structured_fields() {
    let cli = Cli::new();
    let buttons = json!([{"type": "quick_reply", "id": "yes", "display_text": "Yes"},
        {"type": "cta_url", "url": "https://example.invalid/", "display_text": "Open"}]);
    let carousel = json!([
        {"body": "One", "buttons": buttons},
        {"body": "Two", "buttons": [{"type": "cta_copy", "copy_code": "SKY", "display_text": "Copy"}]}
    ]);
    for content in [json!({"buttons": buttons}), json!({"carousel": carousel})] {
        cli.send(
            "interactive",
            &["Choose", "--content", &content.to_string()],
            "send_interactive",
            json!({"body": "Choose", "content": content}),
        );
    }
    let form = json!({"title": "Booking", "fields": [
        {"id": "name", "label": "Name", "required": true, "input": "text"},
        {"id": "time", "label": "Time", "required": true, "input": {"single_choice": ["AM", "PM"]}},
        {"id": "days", "label": "Days", "required": false, "input": {"multi_choice": ["Mon", "Tue"]}},
        {"id": "notify", "label": "Notify", "required": false, "input": "toggle"}
    ]});
    cli.send(
        "form",
        &["Join", "--form", &form.to_string()],
        "send_form",
        json!({"body": "Join", "form": form}),
    );
}

#[test]
fn malformed_business_payloads_do_not_send() {
    let cli = Cli::new();
    for (command, flag) in [
        ("list", "--sections"),
        ("interactive", "--content"),
        ("form", "--form"),
    ] {
        cli.reject(
            &["send", command, "--to", JID, "Choose", flag, "{}"],
            None,
            flag,
        );
    }
}

#[test]
fn answers_keep_the_target_and_require_exactly_one_response() {
    let cli = Cli::new();
    for (flag, value, action, params) in [
        ("--button", "b1", "send_button_reply", json!({"id":"b1"})),
        (
            "--text",
            "Tomorrow",
            "send_question_response",
            json!({"text":"Tomorrow"}),
        ),
        (
            "--response",
            r#"{"quick_reply":{"card":1,"id":"tea"}}"#,
            "send_interactive_response",
            json!({"response":{"quick_reply":{"card":1,"id":"tea"}}}),
        ),
    ] {
        let mut expected = params;
        expected["chat_jid"] = json!(JID);
        expected["message_id"] = json!("item");
        cli.check(
            &[
                "send",
                "answer",
                "--to",
                NAME,
                "--reply-to",
                "item",
                flag,
                value,
            ],
            Some(Directory {
                active: Some(JID),
                ..Default::default()
            }),
            action,
            expected,
        );
    }
    cli.reject(
        &[
            "send",
            "answer",
            "--to",
            JID,
            "--reply-to",
            "item",
            "--text",
            "No",
            "--button",
            "b1",
        ],
        None,
        "exactly one",
    );
}

#[test]
fn an_incomplete_chat_directory_cannot_authorize_a_named_send() {
    let cli = Cli::new();
    let (output, mutation) = cli.run(
        &["send", "text", "--to", NAME, "hello"],
        Some(Directory {
            active: Some(JID),
            repeat_cursor: true,
            ..Default::default()
        }),
    );
    assert!(!output.status.success());
    assert!(mutation.is_none());
    let result: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(result["error"]["code"], "internal_error");
}

#[test]
fn mapped_contact_and_lid_chat_are_one_recipient() {
    let cli = Cli::new();
    let args = ["send", "text", "--to", NAME, "hello"];
    let directory = |canonical| {
        Some(Directory {
            active: Some(JID),
            alias: Some("12345678@s.whatsapp.net"),
            canonical,
            ..Default::default()
        })
    };
    cli.check(
        &args,
        directory(Some(JID)),
        "send_text",
        json!({"to":JID,"message":"hello","enqueue_only":false}),
    );
    cli.reject(&args, directory(None), "ambiguous");
    cli.reject(&args, directory(Some(OTHER)), "ambiguous");
}
