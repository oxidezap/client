use whatsapp_rust::protobuf::MessageField;
use whatsapp_rust::wacore::proto_helpers::MessageBuilderExt as _;
use whatsapp_rust::wacore_binary::jid::{Jid, JidExt as _};
use whatsapp_rust::waproto::whatsapp as wa;

use super::WhatsAppClient;
use crate::exec::Task;

pub(super) fn channel_address(raw: &str) -> Option<&str> {
    let raw = raw.trim();
    let user = raw.strip_suffix("@newsletter")?;
    (!user.is_empty() && user.bytes().all(|b| b.is_ascii_digit())).then_some(raw)
}

fn channel_post(
    channel_jid: &str,
    channel_name: Option<String>,
    server_message_id: Option<i32>,
    message: String,
) -> Result<wa::Message, String> {
    let channel = channel_address(channel_jid).ok_or("invalid channel JID")?;
    if server_message_id.is_some_and(|id| id <= 0) {
        return Err("channel post ID must be positive".into());
    }
    if message.trim().is_empty() {
        return Err("channel post text must not be empty".into());
    }
    let mut info = wa::context_info::ForwardedNewsletterMessageInfo::default();
    info.newsletter_jid = Some(channel.into());
    info.newsletter_name = channel_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    info.server_message_id = server_message_id;
    info.content_type =
        Some(wa::context_info::forwarded_newsletter_message_info::ContentType::Update);
    let mut context = wa::ContextInfo::default();
    context.is_forwarded = Some(true);
    context.forwarding_score = Some(1);
    context.forwarded_newsletter_message_info = MessageField::some(info);
    Ok(wa::Message::text_with_context(message, context))
}

impl WhatsAppClient {
    pub fn send_channel_forward(
        &self,
        to: String,
        channel_jid: String,
        channel_name: Option<String>,
        server_message_id: Option<i32>,
        message: String,
    ) -> Task<Result<(String, i64), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = to.parse().map_err(|_| "not a chat address")?;
            if chat.is_empty() || !(chat.is_pn() || chat.is_lid() || chat.is_group()) {
                return Err("channel posts require a direct or group chat".into());
            }
            let post = channel_post(&channel_jid, channel_name, server_message_id, message)?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".into());
            };
            let sent = live
                .client
                .send_message(chat.clone(), post)
                .await
                .map_err(|e| e.to_string())?;
            live.remember_sent(&chat, sent.message_id.as_str(), &sent.message)
                .await;
            log::info!("[send:channel_forward] sent");
            Ok((
                sent.message_id.to_string(),
                whatsapp_rust::wacore::time::now_millis(),
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::convert::{forwarded_channel_of, is_forwarded_of};
    use super::*;
    use whatsapp_rust::wacore::proto_helpers::MessageExt as _;

    #[test]
    fn channel_forward_preserves_body_and_source() {
        let msg = channel_post(
            "2@newsletter",
            Some(" News ".into()),
            Some(42),
            "Today\n".into(),
        )
        .unwrap();
        assert!(is_forwarded_of(&msg));
        assert_eq!(msg.text_content(), Some("Today\n"));
        let source = forwarded_channel_of(&msg).unwrap();
        assert_eq!(source.newsletter_jid, "2@newsletter");
        assert_eq!(source.newsletter_name.as_deref(), Some("News"));
        assert_eq!(source.server_message_id, Some(42));
    }

    #[test]
    fn rejects_invalid_channel_or_post() {
        for channel in ["1@g.us", "@newsletter", "1:2@newsletter", "a @newsletter"] {
            assert!(channel_post(channel, None, None, "post".into()).is_err());
        }
        for id in [0, -1] {
            assert!(channel_post("2@newsletter", None, Some(id), "post".into()).is_err());
        }
        assert!(channel_post("2@newsletter", None, None, " ".into()).is_err());
    }

    #[test]
    fn attribution_survives_rich_payloads() {
        let post = channel_post("2@newsletter", None, None, "post".into()).unwrap();
        let source = forwarded_channel_of(&post).unwrap();
        let mut photo = wa::Message::default();
        photo.image_message = MessageField::some(Default::default());
        let mut poll = wa::Message::default();
        poll.poll_creation_message_v3 = MessageField::some(Default::default());
        let mut buttons = wa::Message::default();
        buttons.interactive_message = MessageField::some(Default::default());
        for mut payload in [photo, poll, buttons] {
            assert!(payload.set_context_info(post.context_info().unwrap().clone()));
            assert_eq!(forwarded_channel_of(&payload).as_ref(), Some(&source));
        }
    }
}
