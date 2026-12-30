//! Naming the people a message `@`-mentions.
//!
//! The text carries `@` plus the address's user part; the mention list beside
//! it carries the full JIDs. Rewriting the one with the other's names is what
//! stops a bubble reading `@111222333444555`: the digits of a LID, which no
//! reader can dial and no contact is known by.
//!
//! Resolution is the same order every other label uses — the address book,
//! then the number — so a mention reads "Ana" over bubbles from "Ana" rather
//! than naming a second person. A mention is baked into the text it stands
//! in, which is why the answer is written onto the content rather than kept
//! beside it the way `sender_name` is: there is nowhere later for it to
//! arrive from.

use std::sync::Arc;

use oxidezap_chat_store::StoredMessage;
use oxidezap_core::ChatMessage;
use whatsapp_rust::client::Client;
use whatsapp_rust::wacore_binary::jid::Jid;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::names::NameBook;

/// Read the mention lists off stored rows, in order.
///
/// Split from [`hydrate_mention_lists`] because the conversion between them
/// consumes the rows the lists are read off.
pub(crate) fn mention_lists_of(stored: &[StoredMessage]) -> Vec<Vec<String>> {
    stored
        .iter()
        .map(|row| mentioned_jids(row.message.as_deref()))
        .collect()
}

/// Rewrite the `@`-mentions in hydrated rows to the names the book has.
///
/// Stored text is the wire's verbatim `@`-plus-digits; the mention lists read
/// off the protos before conversion say which digits are mentions. The live
/// path rewrites before publishing while the store keeps the verbatim text,
/// so without this every reloaded bubble shows the digits the live one had
/// just replaced. `mention_lists` runs parallel to `msgs`.
pub(crate) async fn hydrate_mention_lists(
    client: &Arc<Client>,
    names: &NameBook,
    mention_lists: &[Vec<String>],
    msgs: &mut [ChatMessage],
) {
    for (jids, msg) in mention_lists.iter().zip(msgs.iter_mut()) {
        if jids.is_empty() {
            continue;
        }
        let pairs = mention_names(client, names, jids, None).await;
        if pairs.is_empty() {
            continue;
        }
        msg.content = apply_to(&pairs, std::mem::take(&mut msg.content));
        if let Some(business) = msg.business.as_mut() {
            apply_business_to(&pairs, business, &msg.content);
        }
        if let Some(media) = msg.media.as_mut()
            && let Some(caption) = media.caption.take()
        {
            media.caption = Some(apply_to(&pairs, caption));
        }
    }
}

/// Rewrite the `@`-mentions in hydrated quote bars to the names the book has.
///
/// A reply's preview is built verbatim from its nested `quoted_message`
/// proto, whose own mention list the outer rewrite never touches — so without
/// this a reloaded quote bar shows the digits the live one had just replaced.
/// `quoted_lists` runs parallel to `msgs`, like `mention_lists` does; read
/// them off with [`quoted_mention_lists_of`].
pub(crate) async fn hydrate_quoted_mention_lists(
    client: &Arc<Client>,
    names: &NameBook,
    quoted_lists: &[Vec<String>],
    msgs: &mut [ChatMessage],
) {
    for (jids, msg) in quoted_lists.iter().zip(msgs.iter_mut()) {
        if jids.is_empty() {
            continue;
        }
        let pairs = mention_names(client, names, jids, None).await;
        if pairs.is_empty() {
            continue;
        }
        if let Some(quoted) = msg.quoted.as_mut() {
            quoted.preview = apply_to(&pairs, std::mem::take(&mut quoted.preview));
        }
    }
}

/// Read the nested quoted mention lists off stored rows, in order.
///
/// Split from [`hydrate_quoted_mention_lists`] for the same reason
/// [`mention_lists_of`] is split from [`hydrate_mention_lists`]: the
/// conversion between them consumes the rows the lists are read off.
pub(crate) fn quoted_mention_lists_of(stored: &[StoredMessage]) -> Vec<Vec<String>> {
    stored
        .iter()
        .map(|row| mentioned_jids(nested_quoted(row.message.as_deref())))
        .collect()
}

/// The JIDs `message` mentions, as written in its mention list.
///
/// Read off the unwrapped body, whatever kind it is — a mention can stand in
/// a caption as well as in the text — so text and media captions share this.
/// Empty when the message is absent or names nobody, which is most messages.
pub(crate) fn mentioned_jids(message: Option<&wa::Message>) -> Vec<String> {
    let Some(message) = message else {
        return Vec::new();
    };
    let base = peel(message);
    let mut jids = Vec::new();
    macro_rules! collect {
        ($($field:ident),+ $(,)?) => {$(
            if let Some(body) = base.$field.as_option()
                && let Some(context) = body.context_info.as_option()
            {
                jids.extend(context.mentioned_jid.iter().cloned());
            }
        )+};
    }
    // The bodies a mention is ever sent as: text first, then the captioned
    // media kinds. The same set a reply is read off in `crate::quoting`.
    collect!(
        extended_text_message,
        image_message,
        video_message,
        ptv_message,
        audio_message,
        document_message,
        sticker_message,
    );
    jids.extend(
        oxidezap_chat_store::business_contexts(base)
            .flat_map(|context| context.mentioned_jid.iter().cloned()),
    );
    jids.sort();
    jids.dedup();
    jids
}

/// Whether the wire's explicit mention list names this account under either
/// its phone-number or LID address. A literal `@` in the text is not enough:
/// it may be prose, a price, or a mention of somebody else.
pub(crate) fn mentions_own_account(message: Option<&wa::Message>, own_jids: &[String]) -> bool {
    if own_jids.is_empty() {
        return false;
    }
    mentioned_jids(message).iter().any(|raw| {
        raw.parse::<Jid>()
            .ok()
            .is_some_and(|jid| own_jids.iter().any(|own| *own == jid.to_non_ad_string()))
    })
}

/// Rewrite the `@`-mentions in `text` to the names the book has for them.
///
/// `message` is the proto the text was read off, or `None` where no proto
/// survived — without the mention list there is nothing to rename by, and the
/// text stands as typed. Every JID the list names gets the book's answer or
/// the same last resort every other surface falls back to, so a stranger
/// reads in a mention the way they read over their own bubble.
///
/// `sender_offer` is the live envelope's `(sender, push name)`: an otherwise
/// unknown group sender mentioning themselves would otherwise cache a miss
/// and read as a number while their own bubble is already named. It is used
/// only for the mentioned JID that identifies the sender, and only where the
/// address book has nothing — the same order the bubble label uses.
///
/// Most messages mention nobody, and those cost nothing here: the list is
/// read synchronously first, and the book is only asked when it names
/// someone.
pub(crate) async fn resolve_for(
    client: &Arc<Client>,
    names: &NameBook,
    message: Option<&wa::Message>,
    sender_offer: Option<(&Jid, &str)>,
) -> Vec<(String, String)> {
    let jids = mentioned_jids(message);
    if jids.is_empty() {
        return Vec::new();
    }
    mention_names(client, names, &jids, sender_offer).await
}

/// Rewrite the `@`-mentions in a reply's nested quoted preview.
///
/// The quote bar renders the original's text verbatim from its nested
/// `quoted_message` proto, whose own mention list the outer rewrite never
/// touches. For the live path; hydration reads the lists up front with
/// [`quoted_mention_lists_of`] instead.
pub(crate) async fn resolve_quoted_for(
    client: &Arc<Client>,
    names: &NameBook,
    message: &wa::Message,
) -> Vec<(String, String)> {
    let jids = mentioned_jids(nested_quoted(Some(message)));
    if jids.is_empty() {
        return Vec::new();
    }
    mention_names(client, names, &jids, None).await
}

/// Apply resolved `(user part, display name)` pairs to `text.
///
/// Split from [`resolve_for`] because a message carries two texts that can
/// mention someone — the body and a media caption — and both are drawn from
/// the same pairs.
pub(crate) fn apply_to(pairs: &[(String, String)], text: String) -> String {
    if pairs.is_empty() {
        return text;
    }
    let refs: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(user, name)| (user.as_str(), name.as_str()))
        .collect();
    oxidezap_core::format_mentions(&text, &refs)
}

/// What each mentioned JID is called, as `(user part, display name)` pairs.
///
/// The book's answer where it has one, the number where the address carries
/// one, and the generic label otherwise. A JID that will not even parse names
/// nothing and is skipped: its token stays as typed rather than gaining a
/// name guessed from digits.
///
/// `sender_offer` carries the live sender's push name through to their own
/// mention: it is offered only to the JID that identifies the sender —
/// matched on the canonical identity, so a PN mention of a LID-addressed
/// sender still counts — and `known` still prefers the address book over it.
async fn mention_names(
    client: &Arc<Client>,
    names: &NameBook,
    jids: &[String],
    sender_offer: Option<(&Jid, &str)>,
) -> Vec<(String, String)> {
    let sender_identity = match sender_offer {
        Some((sender, _)) => Some(names.identity(client, sender).await),
        None => None,
    };
    let mut out = Vec::with_capacity(jids.len());
    for jid in jids {
        let Ok(parsed) = jid.parse::<Jid>() else {
            continue;
        };
        let identity = names.identity(client, &parsed).await;
        let offered = match (&sender_offer, &sender_identity) {
            (Some((_, push)), Some(sender)) if identity.canonical_jid == sender.canonical_jid => {
                Some(*push)
            }
            _ => None,
        };
        let name = names
            .known(client, &parsed, offered)
            .await
            .unwrap_or_else(|| identity.fallback_name.clone());
        let user = parsed.user_base().to_string();
        if out.iter().all(|(known, _)| *known != user) {
            out.push((user, name));
        }
    }
    out
}

pub(crate) fn apply_business_to(
    pairs: &[(String, String)],
    business: &mut oxidezap_core::BusinessContent,
    body: &str,
) {
    business.body = body.to_owned();
    if let Some(prompt) = &mut business.question_prompt {
        prompt.clone_from(&business.body);
    }
    for card in &mut business.cards {
        for text in [&mut card.header, &mut card.body, &mut card.footer] {
            *text = apply_to(pairs, std::mem::take(text));
        }
        for button in &mut card.buttons {
            button.label = apply_to(pairs, std::mem::take(&mut button.label));
        }
    }
    for section in &mut business.sections {
        section.title = apply_to(pairs, std::mem::take(&mut section.title));
        for row in &mut section.rows {
            row.title = apply_to(pairs, std::mem::take(&mut row.title));
            row.description = apply_to(pairs, std::mem::take(&mut row.description));
        }
    }
    business.header = apply_to(pairs, std::mem::take(&mut business.header));
    business.footer = apply_to(pairs, std::mem::take(&mut business.footer));
    for button in &mut business.buttons {
        button.label = apply_to(pairs, std::mem::take(&mut button.label));
    }
}

/// The nested original a reply quotes, if it quoted one.
///
/// The linkage lives on the reply body's context while the original's text
/// and its own mention list live on the proto beside it — which is what the
/// quote bar draws and what [`resolve_quoted_for`] renames by.
fn nested_quoted(message: Option<&wa::Message>) -> Option<&wa::Message> {
    let base = peel(message?);
    macro_rules! quoted {
        ($($field:ident),+ $(,)?) => {$(
            if let Some(body) = base.$field.as_option()
                && let Some(context) = body.context_info.as_option()
                && let Some(quoted) = context.quoted_message.as_option()
            {
                return Some(oxidezap_chat_store::normalized_message(quoted));
            }
        )+};
    }
    // The bodies a reply is ever sent as: the same set `crate::quoting`
    // reads the quote itself off.
    quoted!(
        extended_text_message,
        image_message,
        video_message,
        ptv_message,
        audio_message,
        document_message,
        sticker_message,
    );
    oxidezap_chat_store::business_contexts(base)
        .find_map(|context| context.quoted_message.as_option())
        .map(oxidezap_chat_store::normalized_message)
}

/// The message under its envelopes.
///
/// The same wrappers the store peels before classifying a row: a mention
/// inside one is still a mention, and the mention list lives on the inner
/// body's context rather than the envelope's.
fn peel(message: &wa::Message) -> &wa::Message {
    oxidezap_chat_store::normalized_message(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::waproto::protobuf;
    use whatsapp_rust::waproto::whatsapp::message;

    fn text_message(text: &str, mentioned: &[&str]) -> wa::Message {
        {
            let mut constructed: wa::Message = Default::default();
            constructed.extended_text_message = protobuf::MessageField::some({
                let mut constructed: message::ExtendedTextMessage = Default::default();
                constructed.text = Some(text.to_string());
                constructed.context_info = protobuf::MessageField::some({
                    let mut constructed: wa::ContextInfo = Default::default();
                    constructed.mentioned_jid = mentioned.iter().map(ToString::to_string).collect();
                    constructed
                });
                constructed
            });
            constructed
        }
    }

    #[test]
    fn no_proto_names_nothing() {
        assert!(mentioned_jids(None).is_empty());
    }

    #[test]
    fn a_text_mention_lists_its_jids() {
        let message = text_message("oi @559900000002", &["559900000002@s.whatsapp.net"]);
        assert_eq!(
            mentioned_jids(Some(&message)),
            vec!["559900000002@s.whatsapp.net".to_string()]
        );
    }

    #[test]
    fn only_an_explicit_own_pn_or_lid_mention_counts() {
        let own = vec![
            "559900000001@s.whatsapp.net".to_string(),
            "123456789@lid".to_string(),
        ];
        assert!(mentions_own_account(
            Some(&text_message(
                "oi @559900000001",
                &["559900000001@s.whatsapp.net"]
            )),
            &own
        ));
        assert!(mentions_own_account(
            Some(&text_message("oi @123456789", &["123456789@lid"])),
            &own
        ));
        assert!(!mentions_own_account(
            Some(&text_message("oi @559900000001", &[])),
            &own
        ));
        assert!(!mentions_own_account(
            Some(&text_message(
                "oi @559900000002",
                &["559900000002@s.whatsapp.net"]
            )),
            &own
        ));
        assert!(!mentions_own_account(
            Some(&text_message("oi @123456789", &["not-a-jid"])),
            &own
        ));
    }

    #[test]
    fn a_caption_mention_lists_its_jids() {
        let message = {
            let mut constructed: wa::Message = Default::default();
            constructed.image_message = protobuf::MessageField::some({
                let mut constructed: message::ImageMessage = Default::default();
                constructed.caption = Some("olha @559900000002".to_string());
                constructed.context_info = protobuf::MessageField::some({
                    let mut constructed: wa::ContextInfo = Default::default();
                    constructed.mentioned_jid = vec!["559900000002@s.whatsapp.net".to_string()];
                    constructed
                });
                constructed
            });
            constructed
        };
        assert_eq!(
            mentioned_jids(Some(&message)),
            vec!["559900000002@s.whatsapp.net".to_string()]
        );
    }

    #[test]
    fn a_message_naming_nobody_lists_nothing() {
        let message = {
            let mut constructed: wa::Message = Default::default();
            constructed.conversation = Some("bom dia".to_string());
            constructed
        };
        assert!(mentioned_jids(Some(&message)).is_empty());
    }

    #[test]
    fn repeated_jids_are_listed_once() {
        let message = text_message("oi @1 e @1", &["1@s.whatsapp.net", "1@s.whatsapp.net"]);
        assert_eq!(
            mentioned_jids(Some(&message)),
            vec!["1@s.whatsapp.net".to_string()]
        );
    }

    #[test]
    fn a_mention_inside_a_wrapper_is_still_listed() {
        let inner = text_message("oi @559900000002", &["559900000002@s.whatsapp.net"]);
        let message = {
            let mut constructed: wa::Message = Default::default();
            constructed.group_mentioned_message = protobuf::MessageField::some({
                let mut constructed: message::FutureProofMessage = Default::default();
                constructed.message = protobuf::MessageField::some(inner);
                constructed
            });
            constructed
        };
        assert_eq!(
            mentioned_jids(Some(&message)),
            vec!["559900000002@s.whatsapp.net".to_string()]
        );
    }
}
