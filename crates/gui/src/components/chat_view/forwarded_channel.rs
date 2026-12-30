use gpui::App;
use oxidezap_core::{ChannelInfo, ChannelRole, Chat, ForwardedChannel};

use crate::{hooks, stores};

pub(super) fn title(source: &ForwardedChannel) -> &str {
    source
        .newsletter_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| crate::tr!(Channel))
}

pub(super) fn open(source: &ForwardedChannel, cx: &mut App) {
    let jid = source.newsletter_jid.clone();
    stores::nav(cx).update(cx, |nav, cx| nav.open_page(stores::NavPage::Channels, cx));
    let existing = stores::chats(cx).read(cx).chat_by_jid(&jid);
    if existing
        .as_ref()
        .and_then(|chat| chat.channel_info.as_ref())
        .is_some_and(|info| {
            info.following || matches!(info.role, ChannelRole::Admin | ChannelRole::Owner)
        })
    {
        hooks::select_chat(Some(jid), cx);
        return;
    }
    let mut channel = Chat::new(jid);
    channel.name = existing
        .as_ref()
        .map_or_else(|| title(source).to_owned(), |chat| chat.name.clone());
    channel.channel_info = Some(ChannelInfo {
        role: ChannelRole::Guest,
        ..Default::default()
    });
    hooks::preview_channel(channel, cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn channel_forward_opens_a_guest_preview_and_preserves_known_channels(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            stores::init(cx);
            hooks::init(cx);
            let mut source = ForwardedChannel {
                newsletter_jid: "2@newsletter".into(),
                newsletter_name: Some("News".into()),
                server_message_id: None,
            };
            open(&source, cx);
            let chats = stores::chats(cx);
            assert_eq!(
                stores::nav(cx).read(cx).active_page(),
                stores::NavPage::Channels
            );
            assert_eq!(chats.read(cx).selected_jid(), Some("2@newsletter"));
            let first = chats.read(cx).chat_by_jid(&source.newsletter_jid).unwrap();
            assert_eq!(first.name, "News");
            assert_eq!(
                first.channel_info.as_ref().unwrap().role,
                ChannelRole::Guest
            );
            source.newsletter_name = Some("Different".into());
            open(&source, cx);
            assert_eq!(
                chats
                    .read(cx)
                    .chat_by_jid(&source.newsletter_jid)
                    .unwrap()
                    .name,
                "News"
            );
        });
    }
}
