//! Click-to-chat links, as an intent to open a conversation.
//!
//! A `whatsapp://send?phone=…&text=…` link (and the `https://wa.me/…` spelling
//! of the same request) names exactly two things: whom to talk to and the line
//! typed beside that button. Parsing it is a property of the text, not of a
//! window or a socket, so it lives here beside the other text rules — every
//! front end that can be handed a link parses it the same way, and the daemon
//! relay carries the result rather than the URL.
//!
//! Strict and total: a link that is not a send-to-number link parses to
//! `None` and the caller falls back to opening its window. Nothing here
//! panics, guesses a country code, or invents a number — a phone without its
//! country code is not a phone this client can address, and `wa.me` links
//! carry the full international number for the same reason.

use serde::{Deserialize, Serialize};
use wacore_binary::jid::Jid;

use crate::Chat;

/// One click-to-chat request: a number, and the line to offer in its composer.
///
/// `phone` is digits only, country code included — the normalization the rest
/// of the codebase already applies before a number becomes a JID (see
/// `format_phone_jid` for the same 7–15 digit, no-leading-zero bounds).
/// `text` is never sent anywhere by construction: it is a draft the window
/// puts in front of the person, who sends it or not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendIntent {
    pub phone: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// The first click-to-chat link among `args`, if there is one.
///
/// The desktop entry passes the link as one argument (`Exec=oxidezap %u`), so
/// this scans rather than taking a position: argument zero is the program,
/// and anything that is not a link is a flag or a filename this binary does
/// not otherwise read. First match wins, which is also the order a shell
/// would have handed them over in.
pub fn send_intent_from_args<I, S>(args: I) -> Option<SendIntent>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    args.into_iter()
        .find_map(|arg| send_intent_from_link(arg.as_ref()))
}

/// Parse one argument as a click-to-chat link.
///
/// Accepts `whatsapp://send?phone=…&text=…`, the path spelling
/// `whatsapp://send/<phone>`, and — for the times one is passed as an
/// argument by hand — `https://wa.me/<phone>?text=…` and
/// `https://api.whatsapp.com/send?phone=…`. The https forms claim nothing:
/// no desktop entry registers them, so a browser keeps them and only an
/// explicit argument reaches this parser.
///
/// `None` for everything else, unknown actions included: `whatsapp://chat`
/// group invites are a confirmation flow this intent cannot express, so they
/// fall back to a plain window rather than opening on the wrong chat.
pub fn send_intent_from_link(arg: &str) -> Option<SendIntent> {
    let head = arg.trim().split('#').next()?;
    let (scheme, rest) = head.split_once("://")?;
    let (authority_and_path, query) = match rest.split_once('?') {
        Some((before, query)) => (before, Some(query)),
        None => (rest, None),
    };
    let (host, path) = match authority_and_path.split_once('/') {
        Some((host, path)) => (host, Some(path)),
        None => (authority_and_path, None),
    };
    let params = Query::parse(query.unwrap_or_default());
    let raw_phone = if scheme.eq_ignore_ascii_case("whatsapp") {
        if !host.eq_ignore_ascii_case("send") {
            return None;
        }
        // `whatsapp://send/<phone>` carries the number in the path; the query
        // spelling is the common one and wins when both are present.
        params
            .get("phone")
            .or_else(|| path.map(|p| percent_decode(p, false)))
    } else if scheme.eq_ignore_ascii_case("https") && host.eq_ignore_ascii_case("wa.me") {
        path.map(|p| percent_decode(p, false))
    } else if scheme.eq_ignore_ascii_case("https")
        && host.eq_ignore_ascii_case("api.whatsapp.com")
        && path.is_some_and(|p| p.eq_ignore_ascii_case("send"))
    {
        params.get("phone")
    } else {
        return None;
    };
    let phone = normalize_phone(raw_phone?.as_str())?;
    let text = params.get("text").filter(|text| !text.trim().is_empty());
    Some(SendIntent { phone, text })
}

/// A query string reduced to the pairs anybody reads.
///
/// First occurrence wins: a link is written by one site, and a second
/// `phone=` appended by a tracker is not a correction to the first.
struct Query<'a> {
    pairs: Vec<(String, &'a str)>,
}

impl<'a> Query<'a> {
    fn parse(query: &'a str) -> Self {
        let pairs = query
            .split('&')
            .filter(|pair| !pair.is_empty())
            .map(|pair| {
                let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
                (percent_decode(key, true).to_lowercase(), value)
            })
            .collect();
        Self { pairs }
    }

    fn get(&self, key: &str) -> Option<String> {
        self.pairs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, value)| percent_decode(value, true))
    }
}

/// Percent-decode, lossily and totally.
///
/// A malformed escape is data, not an error: `%ZZ` stays `%ZZ` in the draft
/// rather than sinking the whole link, because the number beside it may
/// still be perfectly good. `plus_as_space` is the query-string convention —
/// a raw `+` there means a space, and a literal plus arrives as `%2B`.
fn percent_decode(input: &str, plus_as_space: bool) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'%' if at + 2 < bytes.len() => match (hex(bytes[at + 1]), hex(bytes[at + 2])) {
                (Some(hi), Some(lo)) => {
                    out.push(hi << 4 | lo);
                    at += 3;
                }
                _ => {
                    out.push(b'%');
                    at += 1;
                }
            },
            b'+' if plus_as_space => {
                out.push(b' ');
                at += 1;
            }
            other => {
                out.push(other);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// The fewest digits a click-to-chat number may carry.
///
/// One bound for every side that accepts an international number: the link
/// parser here, `format_phone_jid`, and the session's registration lookup
/// all hold a PN address to the same 7-to-15 digit shape, so a number one
/// side accepts never fails at another for its length alone.
pub const MIN_PHONE_DIGITS: usize = 7;

/// The most digits a click-to-chat number may carry. See [`MIN_PHONE_DIGITS`].
pub const MAX_PHONE_DIGITS: usize = 15;

/// Digits only, or nothing: separators a human wrote (`+55 11 …`, dashes,
/// parentheses) come out, letters refuse the whole number rather than being
/// silently dropped out of it. The bounds are the ones `format_phone_jid`
/// already holds a PN JID to — never a leading zero, which is the difference
/// between an international number and a national one missing its trunk
/// prefix.
fn normalize_phone(raw: &str) -> Option<String> {
    let mut digits = String::new();
    let mut saw_plus = false;
    for ch in raw.trim().chars() {
        match ch {
            '0'..='9' => digits.push(ch),
            '+' if digits.is_empty() && !saw_plus => saw_plus = true,
            ' ' | '-' | '.' | '(' | ')' => {}
            _ => return None,
        }
    }
    if !(MIN_PHONE_DIGITS..=MAX_PHONE_DIGITS).contains(&digits.len()) || digits.starts_with('0') {
        return None;
    }
    Some(digits)
}

/// The PN address a normalized number is keyed by.
///
/// The address `check_contact` asks about and the one an empty conversation
/// is opened under when the daemon names no other.
#[must_use]
pub fn pn_jid(phone: &str) -> String {
    format!("{phone}@s.whatsapp.net")
}

/// Whether `jid` addresses the phone number `phone`, device suffix aside.
fn is_phone_address(jid: &str, phone: &str) -> bool {
    jid.parse::<Jid>().is_ok_and(|parsed| {
        parsed.is_pn() && parsed.user_base() == phone && !parsed.user_base().is_empty()
    })
}

/// The chat this window already holds for `phone`, if it holds one.
///
/// The exact PN address first, over every chat. Only then the two places a
/// private phone-number chat can hide behind a LID key — a sender address in
/// its history and a participant key — and only in a private LID chat: in a
/// group, a channel or the status broadcast a matching sender names somebody
/// in the room, not the conversation with that person, and opening the room
/// would put the link's text in front of all of them. An empty LID chat with
/// neither matches nothing, which is the window's existing blind spot for
/// LID-keyed rows rather than one this link introduces; the lookup that
/// follows still answers with a PN address the history load merges by JID.
#[must_use]
pub fn existing_chat_for_phone<C: std::borrow::Borrow<Chat>>(
    chats: &[C],
    phone: &str,
) -> Option<String> {
    let pn = pn_jid(phone);
    let has_sender = |chat: &Chat| {
        chat.messages
            .iter()
            .any(|message| is_phone_address(&message.sender, phone))
            || chat
                .participants
                .keys()
                .any(|sender| is_phone_address(sender, phone))
    };
    let is_private_lid = |jid: &str| jid.parse::<Jid>().is_ok_and(|parsed| parsed.is_lid());
    let chats: Vec<&Chat> = chats.iter().map(std::borrow::Borrow::borrow).collect();
    chats
        .iter()
        .find(|chat| chat.jid == pn)
        .or_else(|| {
            chats
                .iter()
                .find(|chat| is_private_lid(&chat.jid) && has_sender(chat))
        })
        .map(|chat| chat.jid.clone())
}

/// What a registration answer settled about a number.
///
/// `phone` is the normalized digits the answer belongs to — echoed by the
/// daemon, and the only way a window holding a newer intent can tell this
/// answer from the stale one for the link it replaced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckedNumber {
    pub phone: String,
    pub registered: bool,
    /// The address the daemon resolved the number to, when it gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jid: Option<String>,
}

/// The window's choice for a click-to-chat number: the chat it has, the empty
/// one it may open, or the notice it owes instead.
///
/// `checked` is `None` until the daemon has answered whether the number is on
/// WhatsApp at all — the one fact a front end cannot know from its own rows —
/// and an existing chat needs no answer, so it wins over every other arm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenChatChoice {
    Existing(String),
    New(String),
    NotOnWhatsApp,
    NeedsLookup,
}

/// Choose between an existing conversation, a new empty one, and a notice.
///
/// The new conversation's JID is the one the lookup resolved when it named a
/// usable user address (PN or LID, device suffix dropped), and the plain PN
/// address otherwise: opening under an address the daemon never confirmed
/// would be guessing at the identity the lookup exists to settle.
#[must_use]
pub fn open_chat_choice<C: std::borrow::Borrow<Chat>>(
    chats: &[C],
    phone: &str,
    checked: Option<&CheckedNumber>,
) -> OpenChatChoice {
    if let Some(jid) = existing_chat_for_phone(chats, phone) {
        return OpenChatChoice::Existing(jid);
    }
    let Some(checked) = checked else {
        return OpenChatChoice::NeedsLookup;
    };
    if !checked.registered {
        return OpenChatChoice::NotOnWhatsApp;
    }
    let jid = checked
        .jid
        .as_deref()
        .and_then(|raw| raw.parse::<Jid>().ok())
        .filter(|parsed| parsed.is_pn() || parsed.is_lid())
        .map(|parsed| parsed.to_non_ad_string())
        .unwrap_or_else(|| pn_jid(phone));
    OpenChatChoice::New(jid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn intent(phone: &str, text: Option<&str>) -> SendIntent {
        SendIntent {
            phone: phone.into(),
            text: text.map(str::to_owned),
        }
    }

    #[test]
    fn a_send_link_with_text_parses() {
        assert_eq!(
            send_intent_from_link("whatsapp://send?phone=5355512345&text=hello"),
            Some(intent("5355512345", Some("hello")))
        );
    }

    #[test]
    fn a_send_link_without_text_parses() {
        assert_eq!(
            send_intent_from_link("whatsapp://send?phone=5355512345"),
            Some(intent("5355512345", None))
        );
        assert_eq!(
            send_intent_from_link("whatsapp://send?phone=5355512345&text="),
            Some(intent("5355512345", None))
        );
        assert_eq!(
            send_intent_from_link("whatsapp://send?phone=5355512345&text=%20%20"),
            Some(intent("5355512345", None))
        );
    }

    #[test]
    fn encoded_text_is_decoded() {
        for (link, text) in [
            (
                "whatsapp://send?phone=12025550123&text=hello%20world",
                "hello world",
            ),
            (
                "whatsapp://send?phone=12025550123&text=hello+world",
                "hello world",
            ),
            ("whatsapp://send?phone=12025550123&text=a%2Bb", "a+b"),
            ("whatsapp://send?phone=12025550123&text=caf%C3%A9", "café"),
            (
                "whatsapp://send?phone=12025550123&text=line1%0Aline2",
                "line1\nline2",
            ),
        ] {
            assert_eq!(
                send_intent_from_link(link),
                Some(intent("12025550123", Some(text))),
                "{link}"
            );
        }
    }

    #[test]
    fn a_malformed_escape_stays_literal_rather_than_sinking_the_link() {
        assert_eq!(
            send_intent_from_link("whatsapp://send?phone=12025550123&text=100%ZZ%"),
            Some(intent("12025550123", Some("100%ZZ%")))
        );
    }

    #[test]
    fn phone_separators_and_a_leading_plus_are_normalized() {
        for link in [
            "whatsapp://send?phone=%2B1%20202-555-0123",
            "whatsapp://send?phone=+1+(202)+555.0123",
            "whatsapp://send?phone=12025550123",
        ] {
            assert_eq!(
                send_intent_from_link(link),
                Some(intent("12025550123", None)),
                "{link}"
            );
        }
    }

    #[test]
    fn scheme_and_action_case_do_not_matter() {
        assert_eq!(
            send_intent_from_link("WHATSAPP://SEND?phone=12025550123&TEXT=hi"),
            Some(intent("12025550123", Some("hi")))
        );
    }

    #[test]
    fn path_and_https_spellings_parse() {
        for link in [
            "whatsapp://send/12025550123?text=hi",
            "https://wa.me/12025550123?text=hi",
            "https://api.whatsapp.com/send?phone=12025550123&text=hi",
        ] {
            assert_eq!(
                send_intent_from_link(link),
                Some(intent("12025550123", Some("hi"))),
                "{link}"
            );
        }
    }

    #[test]
    fn unknown_actions_and_other_schemes_do_not_parse() {
        for link in [
            "whatsapp://chat?code=abc123",
            "whatsapp://sendtext?phone=12025550123",
            "https://example.com/send?phone=12025550123",
            "https://wa.me.evil.example/12025550123",
            "mailto:12025550123@example.com",
            "tel:+12025550123",
        ] {
            assert_eq!(send_intent_from_link(link), None, "{link}");
        }
    }

    /// Seven digits is the floor every side shares: the registration lookup
    /// asks about the same shape, so the shortest accepted number must not
    /// fail there for its length (pinned on the session side too).
    #[test]
    fn a_seven_digit_number_parses() {
        assert_eq!(
            send_intent_from_link("whatsapp://send?phone=1234567&text=hi"),
            Some(intent("1234567", Some("hi")))
        );
        assert_eq!(send_intent_from_link("whatsapp://send?phone=123456"), None);
    }

    #[test]
    fn malformed_links_do_not_parse() {
        for link in [
            "",
            "whatsapp://",
            "whatsapp://send",
            "whatsapp://send?text=hi",
            "whatsapp://send?phone=",
            "whatsapp://send?phone=123456",
            "whatsapp://send?phone=1234567890123456",
            "whatsapp://send?phone=0123456789",
            "whatsapp://send?phone=1202-CALL-NOW",
            "whatsapp://send?phone=%2B%2B12025550123",
            "whatsapp:send?phone=12025550123",
            "12025550123",
            "send?phone=12025550123",
        ] {
            assert_eq!(send_intent_from_link(link), None, "{link}");
        }
    }

    #[test]
    fn the_first_phone_wins_and_unknown_params_are_ignored() {
        assert_eq!(
            send_intent_from_link(
                "whatsapp://send?utm_source=x&phone=12025550123&phone=999&text=hi#frag"
            ),
            Some(intent("12025550123", Some("hi")))
        );
    }

    #[test]
    fn args_are_scanned_for_the_first_link() {
        assert_eq!(
            send_intent_from_args([
                "oxidezap",
                "--flag",
                "not-a-link",
                "whatsapp://send?phone=12025550123&text=hi",
                "whatsapp://send?phone=9999999999",
            ]),
            Some(intent("12025550123", Some("hi")))
        );
        assert_eq!(send_intent_from_args(["oxidezap"]), None);
    }

    fn chat_with_sender(jid: &str, sender: &str) -> Chat {
        let mut chat = Chat::new(jid.into());
        chat.add_message(crate::ChatMessage::new_incoming(
            "m1".into(),
            sender.into(),
            "ping".into(),
        ));
        chat
    }

    #[test]
    fn an_existing_pn_chat_wins_without_a_lookup() {
        let chats = vec![Chat::new("12025550123@s.whatsapp.net".into())];
        assert_eq!(
            open_chat_choice(&chats, "12025550123", None),
            OpenChatChoice::Existing("12025550123@s.whatsapp.net".into())
        );
    }

    #[test]
    fn a_lid_chat_with_a_pn_sender_is_the_existing_chat() {
        let chats = vec![chat_with_sender(
            "111000011112222@lid",
            "12025550123:7@s.whatsapp.net",
        )];
        assert_eq!(
            open_chat_choice(&chats, "12025550123", None),
            OpenChatChoice::Existing("111000011112222@lid".into())
        );
    }

    /// A group the contact has spoken in is not the conversation with them:
    /// the private chat wins even when the group sits first in the list, and
    /// the link text must never land in a group composer.
    #[test]
    fn a_group_with_the_contact_is_not_their_private_chat() {
        let group = chat_with_sender("120363000000000001@g.us", "12025550123@s.whatsapp.net");
        let private = Chat::new("12025550123@s.whatsapp.net".into());
        let chats = vec![group, private];
        assert_eq!(
            open_chat_choice(&chats, "12025550123", None),
            OpenChatChoice::Existing("12025550123@s.whatsapp.net".into())
        );
    }

    #[test]
    fn a_group_alone_does_not_count_as_an_existing_chat() {
        let mut group = Chat::new("120363000000000001@g.us".into());
        group
            .participants
            .insert("12025550123@s.whatsapp.net".into(), "Ana".into());
        assert_eq!(
            open_chat_choice(&[group], "12025550123", None),
            OpenChatChoice::NeedsLookup
        );
    }

    #[test]
    fn no_chat_and_no_answer_needs_the_lookup() {
        assert_eq!(
            open_chat_choice::<Chat>(&[], "12025550123", None),
            OpenChatChoice::NeedsLookup
        );
    }

    #[test]
    fn an_unregistered_number_is_a_notice_not_a_chat() {
        let checked = CheckedNumber {
            phone: "12025550123".into(),
            registered: false,
            jid: None,
        };
        assert_eq!(
            open_chat_choice::<Chat>(&[], "12025550123", Some(&checked)),
            OpenChatChoice::NotOnWhatsApp
        );
    }

    #[test]
    fn a_registered_number_opens_under_the_resolved_jid() {
        let checked = CheckedNumber {
            phone: "12025550123".into(),
            registered: true,
            jid: Some("111000011112222:3@lid".into()),
        };
        assert_eq!(
            open_chat_choice::<Chat>(&[], "12025550123", Some(&checked)),
            OpenChatChoice::New("111000011112222@lid".into())
        );
    }

    #[test]
    fn a_registered_number_without_a_usable_jid_opens_under_its_pn() {
        for jid in [
            None,
            Some("not-a-jid".into()),
            Some("120363000000000001@g.us".into()),
        ] {
            let checked = CheckedNumber {
                phone: "12025550123".into(),
                registered: true,
                jid,
            };
            assert_eq!(
                open_chat_choice::<Chat>(&[], "12025550123", Some(&checked)),
                OpenChatChoice::New("12025550123@s.whatsapp.net".into())
            );
        }
    }
}
