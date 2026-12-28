//! Status has its own place in the window.

use gpui::{AppContext as _, Context, Entity, Window};
use gpui_component::input::{InputEvent, InputState};
use oxidezap_core::{
    ChatMessage, MediaType, QuotedKind, QuotedMessage, STATUS_BROADCAST_JID, StatusFeed,
};

use super::notices::Tone;
use super::{MediaKey, ReadBound, WhatsAppApp, read_bound};
use crate::ui::MobilePanel;

pub(super) struct StatusReply {
    feed_id: String,
    feed_author: String,
    quote: QuotedMessage,
    input: Entity<InputState>,
}

pub struct StatusPost {
    pub text: Entity<InputState>,
    pub search: Entity<InputState>,
    pub recipients: std::collections::BTreeSet<String>,
    pub pending: bool,
    pub media: Option<StatusMediaDraft>,
}

/// A photo or video waiting to be posted as a status.
#[derive(Clone)]
pub struct StatusMediaDraft {
    pub file: crate::platform::picker::Picked,
    pub preview: Option<std::sync::Arc<gpui::Image>>,
}

/// Which of the sidebar's destinations is on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Destination {
    #[default]
    Chats,
    Calls,
    Status,
    Channels,
    Communities,
    Archived,
    Media,
}

impl Destination {
    /// The primary top-section destinations shown in the navigation rail.
    pub const ALL: [Self; 5] = [
        Self::Chats,
        Self::Calls,
        Self::Status,
        Self::Channels,
        Self::Communities,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Chats => crate::tr!(Chats),
            Self::Calls => "Calls",
            Self::Status => crate::tr!(Status),
            Self::Channels => crate::tr!(Channels),
            Self::Communities => crate::tr!(Communities),
            Self::Archived => "Archived",
            Self::Media => "Media",
        }
    }

    pub fn order(self) -> usize {
        match self {
            Self::Chats => 0,
            Self::Calls => 1,
            Self::Status => 2,
            Self::Channels => 3,
            Self::Communities => 4,
            Self::Archived => 5,
            Self::Media => 6,
        }
    }

    pub fn has_conversations(self) -> bool {
        matches!(
            self,
            Self::Chats | Self::Channels | Self::Communities | Self::Archived
        )
    }

    pub fn matches(self, chat: &oxidezap_core::Chat) -> bool {
        use oxidezap_core::GroupHierarchy;
        if chat.is_status {
            return self == Self::Status;
        }
        let channel = chat.jid.ends_with("@newsletter");
        match self {
            Self::Channels => {
                channel
                    && chat.channel_info.as_ref().is_some_and(|info| {
                        info.following
                            || matches!(
                                info.role,
                                oxidezap_core::ChannelRole::Owner
                                    | oxidezap_core::ChannelRole::Admin
                            )
                    })
            }
            Self::Communities => {
                !channel
                    && matches!(
                        chat.group_hierarchy,
                        Some(GroupHierarchy::Community | GroupHierarchy::Subgroup { .. })
                    )
            }
            Self::Chats => {
                !channel && !matches!(chat.group_hierarchy, Some(GroupHierarchy::Community))
            }
            Self::Archived => !channel && chat.archived,
            Self::Calls | Self::Status | Self::Media => false,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Chats => "nav-chats",
            Self::Calls => "nav-calls",
            Self::Status => "nav-status",
            Self::Channels => "nav-channels",
            Self::Communities => "nav-communities",
            Self::Archived => "nav-archived",
            Self::Media => "nav-media",
        }
    }
}

/// Whose updates are open, and which one of them.
#[derive(Debug, Clone, Default)]
pub struct StatusPane {
    author: Option<String>,
    index: usize,
    shown: Option<String>,
    playback_revision: u64,
}

impl StatusPane {
    pub fn author(&self) -> Option<&str> {
        self.author.as_deref()
    }

    pub fn is_open(&self) -> bool {
        self.author.is_some()
    }

    pub fn open(&mut self, author: String) {
        self.author = Some(author);
        self.index = 0;
        self.shown = None;
    }

    pub fn close(&mut self) {
        self.author = None;
        self.index = 0;
        self.shown = None;
    }

    pub fn shown(&self) -> Option<&str> {
        self.shown.as_deref()
    }

    pub fn follow(&mut self, message_id: Option<String>) {
        self.playback_revision = self.playback_revision.wrapping_add(1);
        self.shown = message_id;
    }

    pub fn playback_revision(&self) -> u64 {
        self.playback_revision
    }

    pub fn seek(&mut self, index: usize) {
        self.index = index;
    }

    pub fn index_in(&self, len: usize) -> usize {
        self.index.min(len.saturating_sub(1))
    }

    pub fn step(&mut self, forward: bool, len: usize) -> bool {
        let at = self.index_in(len);
        let next = if forward {
            (at + 1).min(len.saturating_sub(1))
        } else {
            at.saturating_sub(1)
        };
        if next == self.index {
            return false;
        }
        self.index = next;
        true
    }
}

fn apply_watched(
    chat: &mut oxidezap_core::Chat,
    watched: &std::collections::HashSet<String>,
) -> usize {
    let mut marked = 0;
    for message in &mut chat.messages {
        if message.is_from_me || message.is_read || !watched.contains(&message.id) {
            continue;
        }
        message.is_read = true;
        marked += 1;
    }
    marked
}

impl WhatsAppApp {
    pub fn destination(&self) -> Destination {
        self.destination
    }

    pub fn is_channel_info_open(&self) -> bool {
        self.channel_info_open
    }

    pub fn is_channel_info_desc_expanded(&self) -> bool {
        self.channel_info_desc_expanded
    }

    pub fn toggle_channel_info_desc(&mut self, cx: &mut Context<Self>) {
        self.channel_info_desc_expanded = !self.channel_info_desc_expanded;
        cx.notify();
    }

    pub fn open_channel_info(&mut self, cx: &mut Context<Self>) {
        self.close_conversation_search(cx);
        self.channel_info_open = true;
        self.channel_info_desc_expanded = false;
        if let Some(jid) = self.selected_chat.clone()
            && jid.ends_with("@newsletter")
            && let Some(client) = &self.client
        {
            drop(client.load_channel_messages(jid, 1, None));
        }
        cx.notify();
    }

    pub fn open_channel_info_for(&mut self, jid: String, cx: &mut Context<Self>) {
        self.close_conversation_search(cx);
        self.destination_selections
            .insert(Destination::Channels.id(), Some(jid.clone()));
        self.selected_chat = Some(jid.clone());
        self.navigate_to_chat();
        self.channel_info_open = true;
        self.channel_info_desc_expanded = false;
        if jid.ends_with("@newsletter")
            && let Some(client) = &self.client
        {
            drop(client.load_channel_messages(jid, 1, None));
        }
        cx.notify();
    }

    pub fn close_channel_info(&mut self, cx: &mut Context<Self>) {
        self.channel_info_open = false;
        self.channel_info_desc_expanded = false;
        cx.notify();
    }

    /// Optimistic chat actions must not apply locally when no request
    /// can be sent; the user is told instead of seeing a phantom change.
    fn require_client(&mut self, cx: &mut Context<Self>) -> bool {
        if self.client.is_some() {
            return true;
        }
        self.notify_user(
            "Not connected to the daemon.",
            super::notices::Tone::Problem,
            cx,
        );
        cx.notify();
        false
    }

    pub fn toggle_chat_pin(&mut self, jid: String, cx: &mut Context<Self>) {
        if !self.require_client(cx) {
            return;
        }
        let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) else {
            return;
        };
        let chat = std::sync::Arc::make_mut(chat);
        let previous = chat.pinned_at;
        let new_pinned = chat.pinned_at.is_none();
        chat.pinned_at = if new_pinned {
            Some(oxidezap_core::time::now_utc())
        } else {
            None
        };
        let diag_before = format!(
            "jid={} name={:?} action={} prev_pinned_at={:?} new_pinned_at={:?} archived={} muted_until={:?} fav={} labels={:?} msgs={} last_ts={:?} last_msg={:?}",
            chat.jid,
            chat.name,
            if new_pinned { "pin" } else { "unpin" },
            previous.map(|t| t.to_rfc3339()),
            chat.pinned_at.map(|t| t.to_rfc3339()),
            chat.archived,
            chat.muted_until.map(|t| t.to_rfc3339()),
            chat.is_favorite,
            chat.label_ids,
            chat.messages.len(),
            chat.last_message_time.map(|t| t.to_rfc3339()),
            chat.last_message.as_deref().map(|s| s
                .chars()
                .take(60)
                .collect::<String>()
                .replace('\n', "\\n")),
        );
        crate::platform::diag_log("pin_request", &diag_before);
        self.chats
            .sort_by(|a, b| super::chats::chat_list_order(a, b));
        self.invalidate_chat_cache();
        cx.notify();

        if let Some(client) = &self.client {
            let reply = client.pin_chat(jid.clone(), new_pinned);
            cx.spawn(async move |entity: gpui::WeakEntity<Self>, cx| {
                let res = reply.await;
                let _ = entity.update(cx, |app, cx| match res {
                    Ok(Ok(())) => {
                        crate::platform::diag_log(
                            "pin_result",
                            &format!("jid={jid} pin={new_pinned} status=ok"),
                        );
                        app.log_chat_list_snapshot(&format!(
                            "after_pin_ok(jid={jid},pin={new_pinned})"
                        ));
                    }
                    Ok(Err(err)) => {
                        crate::platform::diag_log(
                            "pin_result",
                            &format!("jid={jid} pin={new_pinned} status=err error={err:?}"),
                        );
                        if let Some(chat) = app.chats.iter_mut().find(|c| c.jid == jid) {
                            std::sync::Arc::make_mut(chat).pinned_at = previous;
                            app.chats
                                .sort_by(|a, b| super::chats::chat_list_order(a, b));
                            app.invalidate_chat_cache();
                        }
                        app.notify_user(
                            super::notices::what_went_wrong("Could not update pin", &err),
                            super::notices::Tone::Problem,
                            cx,
                        );
                        cx.notify();
                    }
                    Err(_) => {
                        crate::platform::diag_log(
                            "pin_result",
                            &format!("jid={jid} pin={new_pinned} status=no_response"),
                        );
                        if let Some(chat) = app.chats.iter_mut().find(|c| c.jid == jid) {
                            std::sync::Arc::make_mut(chat).pinned_at = previous;
                            app.chats
                                .sort_by(|a, b| super::chats::chat_list_order(a, b));
                            app.invalidate_chat_cache();
                        }
                        app.notify_user(
                            "Could not update pin: the daemon did not respond.",
                            super::notices::Tone::Problem,
                            cx,
                        );
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    pub fn toggle_chat_favorite(&mut self, jid: String, cx: &mut Context<Self>) {
        if !self.require_client(cx) {
            return;
        }
        // A sender's drawer can be open with no direct chat loaded; the
        // favourite acts on the JID, so materialise the row it reflects in.
        let jid = self.ensure_chat_row(&jid);
        let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) else {
            return;
        };
        let chat = std::sync::Arc::make_mut(chat);
        let previous = chat.is_favorite;
        let new_fav = !previous;
        chat.is_favorite = new_fav;
        self.invalidate_chat_cache();
        cx.notify();

        if let Some(client) = &self.client {
            let reply = client.set_chat_list_member("favorites".to_string(), jid.clone(), new_fav);
            cx.spawn(async move |entity: gpui::WeakEntity<Self>, cx| {
                let res = reply.await;
                let _ = entity.update(cx, |app, cx| {
                    let failure = match res {
                        Ok(Ok(())) => return,
                        Ok(Err(err)) => {
                            super::notices::what_went_wrong("Could not update Favourites", &err)
                        }
                        Err(_) => {
                            "Could not update Favourites: the daemon did not respond.".to_string()
                        }
                    };
                    if let Some(chat) = app.chats.iter_mut().find(|c| c.jid == jid) {
                        std::sync::Arc::make_mut(chat).is_favorite = previous;
                        app.invalidate_chat_cache();
                    }
                    app.notify_user(failure, super::notices::Tone::Problem, cx);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    pub fn toggle_chat_label(&mut self, jid: String, label_id: String, cx: &mut Context<Self>) {
        if !self.require_client(cx) {
            return;
        }
        let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) else {
            return;
        };
        let chat = std::sync::Arc::make_mut(chat);
        let was_member = chat.label_ids.iter().any(|l| l == &label_id);
        let now_member = !was_member;
        if now_member {
            chat.label_ids.push(label_id.clone());
        } else {
            chat.label_ids.retain(|l| l != &label_id);
        }
        self.invalidate_chat_cache();
        cx.notify();

        if let Some(client) = &self.client {
            let reply = client.set_chat_list_member(label_id.clone(), jid.clone(), now_member);
            cx.spawn(async move |entity: gpui::WeakEntity<Self>, cx| {
                let res = reply.await;
                let _ = entity.update(cx, |app, cx| {
                    let failure = match res {
                        Ok(Ok(())) => return,
                        Ok(Err(err)) => {
                            super::notices::what_went_wrong("Could not update list", &err)
                        }
                        Err(_) => "Could not update list: the daemon did not respond.".to_string(),
                    };
                    if let Some(chat) = app.chats.iter_mut().find(|c| c.jid == jid) {
                        let chat = std::sync::Arc::make_mut(chat);
                        if was_member && !chat.label_ids.iter().any(|l| l == &label_id) {
                            chat.label_ids.push(label_id.clone());
                        } else if !was_member {
                            chat.label_ids.retain(|l| l != &label_id);
                        }
                        app.invalidate_chat_cache();
                    }
                    app.notify_user(failure, super::notices::Tone::Problem, cx);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    pub fn copy_channel_link(&mut self, jid: &str, cx: &mut Context<Self>) {
        self.copy_channel_message_link(jid, None, cx);
    }

    pub fn copy_channel_message_link(
        &mut self,
        jid: &str,
        server_id: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let code = self
            .chats
            .iter()
            .find(|c| c.jid == jid)
            .and_then(|c| c.channel_info.as_ref())
            .and_then(|info| info.invite_code.as_deref());
        if let Some(code) = code.filter(|c| !c.is_empty()) {
            let url = match server_id {
                Some(sid) => format!("https://whatsapp.com/channel/{code}/{sid}"),
                None => format!("https://whatsapp.com/channel/{code}"),
            };
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(url));
        }
    }

    pub fn toggle_star_message(&mut self, jid: &str, message_id: &str, cx: &mut Context<Self>) {
        self.request_star_change(jid, message_id, false, cx);
    }

    /// Star one message, sending nothing when it already
    /// displays starred. The bulk gallery action reaches this
    /// state for its whole selection instead of toggling.
    pub fn star_message(&mut self, jid: &str, message_id: &str, cx: &mut Context<Self>) {
        self.request_star_change(jid, message_id, true, cx);
    }

    fn request_star_change(
        &mut self,
        jid: &str,
        message_id: &str,
        star_only: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.require_client(cx) {
            return;
        }
        // The record decides what changes, what is displayed while
        // the request is in flight, and what a failure reverts to;
        // this only carries the request and reports its outcome.
        let begun = if star_only {
            self.begin_star_set(jid, message_id, cx)
        } else {
            self.begin_star_toggle(jid, message_id, cx)
        };
        let Some(toggle) = begun else {
            return;
        };
        let new_starred = toggle.target;
        let Some(client) = &self.client else {
            self.resolve_star_toggle(jid, message_id, toggle, false, cx);
            self.notify_user(
                "Not connected to the daemon.",
                super::notices::Tone::Problem,
                cx,
            );
            cx.notify();
            return;
        };
        let jid_owned = jid.to_owned();
        let id_owned = message_id.to_owned();
        let reply = client.star_message(jid_owned.clone(), id_owned.clone(), new_starred);
        cx.spawn(async move |entity: gpui::WeakEntity<Self>, cx| {
            let res = reply.await;
            let _ = entity.update(cx, |app, cx| {
                // `false` means the account changed under the
                // request: no record was written and no toast from
                // the old account lands in the new one.
                match res {
                    Ok(Ok(())) => {
                        if app.resolve_star_toggle(&jid_owned, &id_owned, toggle, true, cx) {
                            log::info!(
                                target: "gpui_diag",
                                "star_message ok: jid={jid_owned} msg={id_owned} starred={new_starred}"
                            );
                        }
                    }
                    Ok(Err(err)) => {
                        log::warn!(
                            target: "gpui_diag",
                            "star_message failed: jid={jid_owned} msg={id_owned} err={err}"
                        );
                        if app.resolve_star_toggle(&jid_owned, &id_owned, toggle, false, cx) {
                            app.notify_user(
                                super::notices::what_went_wrong("Could not update star", &err),
                                super::notices::Tone::Problem,
                                cx,
                            );
                            cx.notify();
                        }
                    }
                    Err(_) => {
                        log::warn!(target: "gpui_diag", "star_message cancelled: jid={jid_owned}");
                        if app.resolve_star_toggle(&jid_owned, &id_owned, toggle, false, cx) {
                            app.notify_user(
                                "Could not update star: the daemon did not respond.",
                                super::notices::Tone::Problem,
                                cx,
                            );
                            cx.notify();
                        }
                    }
                }
            });
        })
        .detach();
    }

    pub fn close_selected_chat(&mut self, cx: &mut Context<Self>) {
        self.channel_info_open = false;
        self.selected_chat = None;
        cx.notify();
    }

    pub fn unfollow_channel(&mut self, jid: String, cx: &mut Context<Self>) {
        // Confirmation first; the row goes only on the
        // daemon's ack (see `request_unfollow_channel`).
        self.request_unfollow_channel(jid, cx);
    }

    pub fn toggle_chat_archive(&mut self, jid: String, cx: &mut Context<Self>) {
        if !self.require_client(cx) {
            return;
        }
        let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) else {
            return;
        };
        let chat = std::sync::Arc::make_mut(chat);
        let previous = chat.archived;
        let new_archived = !chat.archived;
        chat.archived = new_archived;
        self.invalidate_chat_cache();
        cx.notify();

        if let Some(client) = &self.client {
            let reply = client.archive_chat(jid.clone(), new_archived);
            cx.spawn(async move |entity: gpui::WeakEntity<Self>, cx| {
                let res = reply.await;
                let _ = entity.update(cx, |app, cx| match res {
                    Ok(Ok(())) => {
                        log::info!(target: "gpui_diag", "archive_chat ok: jid={jid} archive={new_archived}");
                    }
                    Ok(Err(err)) => {
                        log::warn!(target: "gpui_diag", "archive_chat failed: jid={jid} err={err}");
                        if let Some(chat) = app.chats.iter_mut().find(|c| c.jid == jid) {
                            std::sync::Arc::make_mut(chat).archived = previous;
                            app.invalidate_chat_cache();
                        }
                        app.notify_user(
                            super::notices::what_went_wrong("Could not update archive", &err),
                            super::notices::Tone::Problem,
                            cx,
                        );
                        cx.notify();
                    }
                    Err(_) => {
                        log::warn!(target: "gpui_diag", "archive_chat cancelled: jid={jid}");
                        if let Some(chat) = app.chats.iter_mut().find(|c| c.jid == jid) {
                            std::sync::Arc::make_mut(chat).archived = previous;
                            app.invalidate_chat_cache();
                        }
                        app.notify_user(
                            "Could not update archive: the daemon did not respond.",
                            super::notices::Tone::Problem,
                            cx,
                        );
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    pub fn toggle_chat_unread(&mut self, jid: String, cx: &mut Context<Self>) {
        if !self.require_client(cx) {
            return;
        }
        let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) else {
            return;
        };
        let chat = std::sync::Arc::make_mut(chat);
        let previous_unread = chat.unread_count;
        let previous_manual = chat.manually_unread;
        // The same bound opening the chat would use. An empty
        // chat (marked unread by hand, nothing behind it) has
        // no newest message to name, and naming none is the
        // read the daemon accepts for it; skipping the request
        // left the badge to return on the next hydration.
        let bound = read_bound(chat);
        let mark_unread = if chat.unread_count > 0 || chat.manually_unread {
            chat.unread_count = 0;
            chat.manually_unread = false;
            false
        } else {
            chat.unread_count = 1;
            chat.manually_unread = true;
            true
        };
        self.invalidate_chat_cache();
        cx.notify();

        if let Some(client) = &self.client {
            if mark_unread {
                let reply = client.mark_chat_unread(jid.clone());
                cx.spawn(async move |entity: gpui::WeakEntity<Self>, cx| {
                    let res = reply.await;
                    let _ = entity.update(cx, |app, cx| match res {
                        Ok(Ok(())) => {
                            log::info!(target: "gpui_diag", "mark_unread ok: jid={jid}");
                        }
                        Ok(Err(err)) => {
                            log::warn!(target: "gpui_diag", "mark_unread failed: jid={jid} err={err}");
                            if let Some(chat) = app.chats.iter_mut().find(|c| c.jid == jid) {
                                let c = std::sync::Arc::make_mut(chat);
                                c.unread_count = previous_unread;
                                c.manually_unread = previous_manual;
                                app.invalidate_chat_cache();
                            }
                            app.notify_user(
                                super::notices::what_went_wrong("Could not mark chat unread", &err),
                                super::notices::Tone::Problem,
                                cx,
                            );
                            cx.notify();
                        }
                        Err(_) => {
                            log::warn!(target: "gpui_diag", "mark_unread cancelled: jid={jid}");
                            if let Some(chat) = app.chats.iter_mut().find(|c| c.jid == jid) {
                                let c = std::sync::Arc::make_mut(chat);
                                c.unread_count = previous_unread;
                                c.manually_unread = previous_manual;
                                app.invalidate_chat_cache();
                            }
                            app.notify_user(
                                "Could not mark chat unread: the daemon did not respond.",
                                super::notices::Tone::Problem,
                                cx,
                            );
                            cx.notify();
                        }
                    });
                })
                .detach();
            } else {
                match bound {
                    ReadBound::Now(through) => {
                        client.mark_chat_read(&jid, through);
                        log::info!(target: "gpui_diag", "mark_read sent: jid={jid}");
                    }
                    ReadBound::WhenLoaded => {
                        // A preview but no loaded message to
                        // bound the read by: owe it until the
                        // page lands, like opening the chat.
                        self.owed_reads.insert(jid.clone());
                        self.ensure_timeline_page(&jid, cx);
                    }
                }
            }
        }
    }

    pub fn toggle_channel_mute(&mut self, jid: String, muted: bool, cx: &mut Context<Self>) {
        if !self.require_client(cx) {
            return;
        }
        // Same as favourites: a sender's drawer may have no direct chat
        // loaded, and the mute acts on the JID either way.
        let jid = self.ensure_chat_row(&jid);
        let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) else {
            return;
        };
        let chat = std::sync::Arc::make_mut(chat);
        let previous = chat.muted_until;
        chat.muted_until = if muted {
            Some(chrono::DateTime::<chrono::Utc>::MAX_UTC)
        } else {
            None
        };
        self.invalidate_chat_cache();
        cx.notify();

        if let Some(client) = &self.client {
            let is_newsletter = jid.ends_with("@newsletter");
            // Channels mute through their own request; chats and groups
            // through App State. Sending a newsletter down `MuteChat`
            // never muted the channel.
            let reply = if is_newsletter {
                client.set_channel_mute(jid.clone(), muted)
            } else {
                client.mute_chat(jid.clone(), if muted { None } else { Some(0) })
            };
            cx.spawn(async move |entity: gpui::WeakEntity<Self>, cx| {
                let res = reply.await;
                let _ = entity.update(cx, |app, cx| match res {
                    Ok(Ok(())) => {
                        log::info!(
                            target: "gpui_diag",
                            "mute ok: jid={jid} newsletter={is_newsletter} muted={muted}"
                        );
                    }
                    Ok(Err(err)) => {
                        log::warn!(
                            target: "gpui_diag",
                            "mute failed: jid={jid} newsletter={is_newsletter} muted={muted} err={err}"
                        );
                        if let Some(chat) = app.chats.iter_mut().find(|c| c.jid == jid) {
                            std::sync::Arc::make_mut(chat).muted_until = previous;
                            app.invalidate_chat_cache();
                        }
                        app.notify_user(
                            super::notices::what_went_wrong(
                                if muted {
                                    "Could not mute"
                                } else {
                                    "Could not unmute"
                                },
                                &err,
                            ),
                            super::notices::Tone::Problem,
                            cx,
                        );
                        cx.notify();
                    }
                    Err(_) => {
                        log::warn!(target: "gpui_diag", "mute cancelled: jid={jid}");
                        if let Some(chat) = app.chats.iter_mut().find(|c| c.jid == jid) {
                            std::sync::Arc::make_mut(chat).muted_until = previous;
                            app.invalidate_chat_cache();
                        }
                        app.notify_user(
                            if muted {
                                "Could not mute: the daemon did not respond."
                            } else {
                                "Could not unmute: the daemon did not respond."
                            },
                            super::notices::Tone::Problem,
                            cx,
                        );
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    pub fn set_destination(
        &mut self,
        destination: Destination,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if self.destination == destination {
            return;
        }
        self.cancel_hidden_media_autoplay();
        if self.destination == Destination::Status {
            self.cancel_status_post(cx);
            self.leave_shown_status();
        }
        if destination == Destination::Status {
            self.refresh_status_mutes(cx);
        }
        if self.destination.has_conversations() {
            self.destination_selections
                .insert(self.destination.id(), self.selected_destination_jid());
        }
        self.destination_selections
            .entry(destination.id())
            .or_insert(None);
        self.destination = destination;
        self.channel_info_open = false;
        self.contact_info = None;
        self.group_info = None;
        self.new_community_open = false;
        self.sidebar_action_panel = None;
        if destination == Destination::Status {
            self.ensure_timeline_page(STATUS_BROADCAST_JID, cx);
        }
        if destination == Destination::Channels {
            self.demand_avatars_for_channels();
            if self.recommended_channels.is_empty() && !self.discover_channels_loading {
                self.load_recommended_channels(cx);
            }
        }
        if destination == Destination::Archived {
            self.set_chat_filter(super::ChatFilter::Archived, cx);
        } else if destination == Destination::Chats {
            self.set_chat_filter(super::ChatFilter::All, cx);
        }
        self.search.update(cx, |search, cx| {
            search.clear_list_query(window, cx);
            search.update_list_placeholder(destination, window, cx);
        });
        self.chat_list_scroll
            .scroll_to_item(0, gpui::ScrollStrategy::Top);
        self.invalidate_chat_cache();
        if let Some(jid) = self
            .destination_selections
            .get(destination.id())
            .cloned()
            .flatten()
            && self
                .chat_named(&jid)
                .is_some_and(|chat| destination.matches(chat))
        {
            self.select_chat(jid, super::ChatOpen::Restore, window, cx);
        }
        self.mobile_panel = MobilePanel::ChatList;
        cx.notify();
    }

    pub fn status_feed(&self) -> StatusFeed {
        let mut feed = self.unfiltered_status_feed();
        feed.retain_authors(|author| !self.status_muted.contains(&author.jid));
        feed
    }

    pub fn refresh_status_mutes(&mut self, cx: &mut Context<Self>) {
        let Some(client) = &self.client else {
            return;
        };
        let answer = client.status_mutes();
        cx.spawn(async move |app, cx| {
            match answer.await {
                Ok(Ok(jids)) => {
                    let _ = app.update(cx, |app, cx| {
                        app.status_muted = jids.into_iter().collect();
                        cx.notify();
                    });
                }
                Ok(Err(failure)) => log::debug!("status mutes unavailable: {failure}"),
                Err(_) => {}
            };
        })
        .detach();
    }

    fn unfiltered_status_feed(&self) -> StatusFeed {
        let chat = self.chats.iter().find(|chat| chat.is_status);
        let count = chat.map_or(0, |chat| chat.messages.len());

        let now = oxidezap_core::time::now_utc();
        let mut cache = self.status_feed_cache.borrow_mut();
        if let Some((cached_count, feed)) = cache.as_ref()
            && *cached_count == count
            && feed.next_expiry().is_none_or(|when| now < when)
        {
            return feed.clone();
        }

        let feed = chat
            .map(|chat| {
                StatusFeed::from_chat_with_names(chat, now, |jid| {
                    self.chat_named(jid).map(|chat| chat.name.clone())
                })
            })
            .unwrap_or_default();
        *cache = Some((count, feed.clone()));
        feed
    }

    pub(super) fn ensure_status_tick(&mut self, cx: &mut Context<Self>) {
        let Some(when) = self.status_feed().next_expiry() else {
            return;
        };
        if self.status_tick.is_some() && self.status_tick_at.is_some_and(|armed| armed <= when) {
            return;
        }
        let wait = (when - oxidezap_core::time::now_utc())
            .to_std()
            .unwrap_or(std::time::Duration::ZERO)
            .max(std::time::Duration::from_secs(1));

        self.status_tick_at = Some(when);
        self.status_tick = Some(cx.spawn(async move |entity: gpui::WeakEntity<Self>, cx| {
            crate::platform::sleep(wait).await;
            let _ = entity.update(cx, |app, cx| {
                app.status_tick = None;
                app.status_tick_at = None;
                let holding = app
                    .status_feed_cache
                    .borrow()
                    .as_ref()
                    .map(|(_, feed)| feed.clone());
                let shown = holding.as_ref().and_then(|feed| app.shown_status_in(feed));
                app.status_feed_cache.borrow_mut().take();
                app.invalidate_chat_cache();
                if let Some(id) = shown
                    && app.shown_status_message_id().as_deref() != Some(id.as_str())
                {
                    app.shown_status_changed(Some(id), cx);
                }
                if app.status_pane.is_open() && app.shown_status_message_id().is_none() {
                    app.close_status(cx);
                }
                app.ensure_status_tick(cx);
                cx.notify();
            });
        }));
    }

    pub fn status_pane(&self) -> &StatusPane {
        &self.status_pane
    }

    pub fn status_unseen(&self) -> usize {
        self.status_feed().unseen_authors()
    }

    pub fn status_reply_input(
        &mut self,
        author: &str,
        author_name: &str,
        message: &ChatMessage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<InputState>> {
        if author.is_empty() || message.is_from_me {
            self.status_reply = None;
            return None;
        }
        if let Some(reply) = &self.status_reply
            && reply.feed_id == message.id
            && reply.feed_author == author
        {
            return Some(reply.input.clone());
        }

        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder(crate::tr!(ReplyPrivately)));
        cx.subscribe_in(
            &input,
            window,
            |app, source, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    app.send_status_reply(source, window, cx);
                }
            },
        )
        .detach();

        let key = oxidezap_core::StatusPostKey::wire_key(&message.id, author, message.is_from_me);
        self.status_reply = Some(StatusReply {
            feed_id: message.id.clone(),
            feed_author: author.to_owned(),
            quote: QuotedMessage {
                remote_jid: Some(key.origin),
                message_id: key.id,
                sender: key.sender,
                sender_name: message.sender_name.clone().unwrap_or_else(|| {
                    if message.sender == author {
                        author_name.to_owned()
                    } else {
                        oxidezap_core::fallback_sender_name(&message.sender).into_owned()
                    }
                }),
                preview: message.content.clone(),
                kind: message
                    .media
                    .as_ref()
                    .and_then(|media| QuotedKind::of(&media.media_type)),
                ..Default::default()
            },
            input: input.clone(),
        });
        Some(input)
    }

    pub fn send_status_reply(
        &mut self,
        input: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(reply) = &self.status_reply else {
            return;
        };
        if self.destination != Destination::Status
            || &reply.input != input
            || self.status_pane.author() != Some(reply.feed_author.as_str())
            || self.shown_status_message_id().as_deref() != Some(reply.feed_id.as_str())
        {
            return;
        }
        let value = input.read(cx).value();
        let text = value.trim();
        if text.is_empty() {
            return;
        }
        let quote = reply.quote.clone();
        let jid = quote.sender.clone();
        if self.send_text_to(&jid, text, Some(quote), cx) {
            self.status_reply = None;
            self.select_chat(jid, super::ChatOpen::ToPreview, window, cx);
            self.scroll_to_last_message();
        }
    }

    pub fn status_post(&self) -> Option<&StatusPost> {
        self.status_post.as_ref()
    }

    pub fn status_recipients(&self, query: &str) -> impl Iterator<Item = (&str, &str)> {
        let query = query.trim().to_lowercase();
        self.chats.iter().filter_map(move |chat| {
            let (number, server) = chat.jid.split_once('@')?;
            if !matches!(server, "s.whatsapp.net" | "lid")
                || self.account_jid.as_deref() == Some(chat.jid.as_str())
                || self.account_lid.as_deref() == Some(chat.jid.as_str())
            {
                return None;
            }
            (query.is_empty()
                || chat.name.to_lowercase().contains(&query)
                || number.contains(&query))
            .then_some((chat.jid.as_str(), chat.name.as_str()))
        })
    }

    pub fn begin_status_post(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_send() || self.status_post.is_some() {
            return;
        }
        self.close_status(cx);
        let text = cx.new(|cx| InputState::new(window, cx).placeholder(crate::tr!(WriteAStatus)));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(crate::tr!(SearchChats)));
        for field in [&text, &search] {
            cx.subscribe(field, |_, _, _: &InputEvent, cx| cx.notify())
                .detach();
        }
        text.update(cx, |input, cx| input.focus(window, cx));
        self.status_post = Some(StatusPost {
            text,
            search,
            recipients: Default::default(),
            pending: false,
            media: None,
        });
        self.navigate_to_chat();
        cx.notify();
    }

    pub fn choose_status_media(&mut self, cx: &mut Context<Self>) {
        if !self.can_send() || self.status_post.as_ref().is_none_or(|post| post.pending) {
            return;
        }
        let origin = self.status_post.as_ref().map(|post| post.text.downgrade());
        let chosen = crate::platform::picker::choose_category(
            cx,
            crate::platform::picker::AttachmentCategory::PhotosVideos,
        );
        cx.spawn(async move |app, cx| {
            let chosen = chosen.await;
            let _ = app.update(cx, |app, cx| {
                let Some(post) = &mut app.status_post else {
                    return;
                };
                if post.pending
                    || origin.as_ref().and_then(|origin| origin.upgrade()).as_ref()
                        != Some(&post.text)
                {
                    return;
                }
                match chosen {
                    Ok(chosen) => {
                        for refusal in chosen.refused {
                            app.notify_user(refusal, Tone::Problem, cx);
                        }
                        let Some(post) = &mut app.status_post else {
                            return;
                        };
                        if let Some(file) = chosen.files.into_iter().find(|file| {
                            matches!(
                                file.kind,
                                oxidezap_core::OutgoingMedia::Image
                                    | oxidezap_core::OutgoingMedia::Video
                            )
                        }) {
                            const PREVIEW_LIMIT: usize = 16 * 1024 * 1024;
                            let preview = (file.kind == oxidezap_core::OutgoingMedia::Image
                                && file.bytes.len() <= PREVIEW_LIMIT)
                                .then(|| crate::utils::mime_to_image_format(&file.mime_type))
                                .flatten()
                                .map(|format| {
                                    std::sync::Arc::new(gpui::Image::from_bytes(
                                        format,
                                        file.bytes.clone(),
                                    ))
                                });
                            post.media = Some(StatusMediaDraft { file, preview });
                        }
                    }
                    Err(error) => {
                        let _ = post;
                        app.notify_user(error, Tone::Problem, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn clear_status_media(&mut self, cx: &mut Context<Self>) {
        if let Some(post) = &mut self.status_post
            && !post.pending
        {
            post.media = None;
            cx.notify();
        }
    }

    pub fn cancel_status_post(&mut self, cx: &mut Context<Self>) {
        if self.status_post.as_ref().is_some_and(|post| !post.pending) {
            self.status_post = None;
            if !self.status_pane.is_open() {
                self.mobile_panel = MobilePanel::ChatList;
            }
            cx.notify();
        }
    }

    pub fn set_status_recipient(&mut self, jid: &str, selected: bool, cx: &mut Context<Self>) {
        let Some(post) = &mut self.status_post else {
            return;
        };
        if post.pending {
            return;
        }
        if selected {
            post.recipients.insert(jid.to_owned());
        } else {
            post.recipients.remove(jid);
        }
        cx.notify();
    }

    pub fn publish_status(&mut self, cx: &mut Context<Self>) {
        if !self.can_send() {
            return;
        }
        let Some(client) = &self.client else {
            return;
        };
        let Some(post) = &mut self.status_post else {
            return;
        };
        let text = post.text.read(cx).value();
        let text = text.trim();
        if post.pending || (text.is_empty() && post.media.is_none()) {
            return;
        }
        post.pending = true;
        let draft = post.text.downgrade();
        let recipients = post.recipients.iter().cloned().collect();
        let result = match &post.media {
            Some(media) => {
                let crate::platform::picker::Picked {
                    file_name,
                    mime_type,
                    kind,
                    bytes,
                } = media.file.clone();
                client.publish_status_media(
                    crate::session::Attachment {
                        bytes,
                        kind,
                        mime_type,
                        file_name,
                        caption: (!text.is_empty()).then(|| text.to_owned()),
                    },
                    recipients,
                )
            }
            None => client.publish_status(text.to_owned(), recipients),
        };
        cx.spawn(async move |app, cx| {
            let result = result
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| result.map_err(|error| error.to_string()));
            let _ = app.update(cx, |app, cx| {
                let Some(post) = &mut app.status_post else {
                    return;
                };
                if draft.upgrade().as_ref() != Some(&post.text) {
                    return;
                }
                post.pending = false;
                match result {
                    Ok(()) => {
                        app.status_post = None;
                        app.notify_user(crate::tr!(StatusPublished), Tone::Info, cx);
                    }
                    Err(error) => app.notify_user(error, Tone::Problem, cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn open_quoted_status(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let feed = self.status_feed();
        let target = feed
            .mine()
            .into_iter()
            .chain(feed.authors())
            .find_map(|author| {
                let index = feed
                    .updates_of(author)
                    .position(|message| message.id == id)?;
                Some((author.jid.clone(), index))
            });
        let Some((author, index)) = target else {
            self.notify_user(crate::tr!(OriginalStatusUnavailable), Tone::Info, cx);
            return;
        };
        self.set_destination(Destination::Status, window, cx);
        let leaving = self.shown_status_message_id();
        self.status_pane.open(author);
        self.status_pane.seek(index);
        self.navigate_to_chat();
        self.shown_status_changed(leaving, cx);
        cx.notify();
    }

    pub fn open_status(&mut self, author: String, cx: &mut Context<Self>) {
        if self.status_post.as_ref().is_some_and(|post| post.pending) {
            return;
        }
        self.cancel_status_post(cx);
        let leaving = self.shown_status_message_id();
        self.status_reply = None;
        self.status_pane.open(author);
        self.navigate_to_chat();
        self.shown_status_changed(leaving, cx);
        cx.notify();
    }

    pub fn open_author_status(
        &mut self,
        jid: &str,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_timeline_page(STATUS_BROADCAST_JID, cx);
        self.set_destination(Destination::Status, window, cx);
        self.open_status(jid.to_string(), cx);
    }

    pub fn close_status(&mut self, cx: &mut Context<Self>) {
        if !self.status_pane.is_open() {
            return;
        }
        self.leave_shown_status();
        self.status_pane.close();
        cx.notify();
    }

    pub fn step_status(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(author) = self.status_pane.author().map(str::to_string) else {
            return;
        };
        let feed = self.status_feed();
        let Some(author) = feed.author(&author) else {
            return;
        };
        let leaving = self.shown_status_message_id();
        if self.status_pane.step(forward, author.count()) {
            self.shown_status_changed(leaving, cx);
            cx.notify();
        }
    }

    fn shown_status_changed(&mut self, leaving: Option<String>, cx: &mut Context<Self>) {
        self.status_reply = None;
        self.stop_status_media(leaving);
        self.mark_shown_status_seen();
        self.fetch_shown_status(cx);
        let arrived = self.shown_status_message_id();
        self.status_pane.follow(arrived);
    }

    pub fn reconcile_status_pane(&mut self, cx: &mut Context<Self>) {
        let Some(author_jid) = self.status_pane.author().map(str::to_string) else {
            return;
        };
        let anchor = self.status_pane.shown().map(str::to_string);
        let feed = self.status_feed();
        let Some(author) = feed.author(&author_jid) else {
            self.status_pane.follow(None);
            self.stop_status_media(anchor);
            self.close_status(cx);
            return;
        };
        let Some(anchor) = anchor else {
            self.shown_status_changed(None, cx);
            return;
        };
        match feed.updates_of(author).position(|m| m.id == anchor) {
            Some(at) => self.status_pane.seek(at),
            None => {
                self.status_pane.follow(None);
                self.shown_status_changed(Some(anchor), cx);
            }
        }
    }

    pub(super) fn leave_shown_status(&mut self) {
        self.status_reply = None;
        let shown = self.shown_status_message_id();
        self.stop_status_media(shown);
    }

    fn stop_status_media(&mut self, message_id: Option<String>) {
        let Some(id) = message_id else {
            return;
        };
        let key = MediaKey::new(STATUS_BROADCAST_JID, &id);
        if self.active_media.is_playing_video(&key)
            || (self.active_media.is_audio() && self.active_media.message_id() == Some(id.as_str()))
        {
            self.stop_hidden_media();
        } else if let Some(player) = self.video_players.get_mut(&key) {
            player.stop_hidden();
        }
        if self
            .pending_media_request
            .as_ref()
            .is_some_and(|pending| pending.is_video(&key) || pending.is_audio(&id))
        {
            self.pending_media_request = None;
        }
    }

    fn shown_status_message_id(&self) -> Option<String> {
        self.shown_status_in(&self.status_feed())
    }

    fn shown_status_in(&self, feed: &StatusFeed) -> Option<String> {
        let author_jid = self.status_pane.author()?;
        let author = feed.author(author_jid)?;
        let at = self.status_pane.index_in(author.count());
        feed.updates_of(author).nth(at).map(|m| m.id.clone())
    }

    fn mark_shown_status_seen(&mut self) {
        let Some(author_jid) = self.status_pane.author().map(str::to_string) else {
            return;
        };
        let feed = self.status_feed();
        let Some(author) = feed.author(&author_jid) else {
            return;
        };
        let at = self.status_pane.index_in(author.count());
        let Some(message_id) = feed.updates_of(author).nth(at).map(|m| m.id.clone()) else {
            return;
        };

        let Some(chat) = self
            .chats
            .iter_mut()
            .find(|chat| chat.is_status)
            .map(std::sync::Arc::make_mut)
        else {
            return;
        };
        let Some(message) = chat
            .messages
            .iter_mut()
            .find(|message| message.id == message_id)
        else {
            return;
        };
        if message.is_from_me || message.is_read {
            return;
        }
        message.is_read = true;
        self.watched_status.insert(message_id.clone());
        if let Some(client) = &self.client {
            client.mark_status_watched(vec![message_id]);
        }
        self.invalidate_chat_cache();
    }

    pub(super) fn forget_status_views(&mut self, message_ids: &[String], cx: &mut Context<Self>) {
        let mut taken_back = false;
        for id in message_ids {
            taken_back |= self.watched_status.remove(id);
        }
        if !taken_back {
            return;
        }
        if let Some(client) = &self.client {
            client.reload_history();
        }
        self.invalidate_chat_cache();
        cx.notify();
    }

    pub(super) fn restore_watched_status(&mut self, agreed: &std::collections::HashSet<String>) {
        if self.watched_status.is_empty() {
            return;
        }
        self.watched_status.retain(|id| !agreed.contains(id));
        let watched = &self.watched_status;
        let Some(chat) = self
            .chats
            .iter_mut()
            .find(|chat| chat.is_status)
            .map(std::sync::Arc::make_mut)
        else {
            return;
        };
        apply_watched(chat, watched);
    }

    fn fetch_shown_status(&mut self, cx: &mut Context<Self>) {
        if self.shown_status_awaits_cache() {
            return;
        }
        self.fetch_shown_status_after_cache(cx);
    }

    pub fn shown_status_awaits_cache(&self) -> bool {
        let Some(id) = self.shown_status_message_id() else {
            return false;
        };
        self.chat_named(STATUS_BROADCAST_JID)
            .and_then(|chat| chat.messages.iter().find(|message| message.id == id))
            .is_some_and(|message| self.awaiting_cached_media(STATUS_BROADCAST_JID, message))
    }

    pub(super) fn fetch_shown_status_after_cache(&mut self, cx: &mut Context<Self>) {
        let Some((message_id, media)) = self.shown_status_media() else {
            return;
        };
        if self.is_downloading(&message_id) {
            return;
        }
        let Some(downloadable) = media.downloadable else {
            log::debug!("the update on screen offers no way to fetch it");
            return;
        };
        let needs_bytes = media.data.is_empty() || media.data_is_preview;
        match media.media_type {
            MediaType::Image if needs_bytes => {
                self.download_image(STATUS_BROADCAST_JID.into(), message_id, downloadable, cx)
            }
            MediaType::Image => {}
            MediaType::Video => {
                self.toggle_video(STATUS_BROADCAST_JID.into(), message_id, downloadable, cx)
            }
            other => log::debug!("a status update of type {other:?} has nothing to show"),
        }
    }

    fn shown_status_media(&self) -> Option<(String, oxidezap_core::MediaContent)> {
        let author_jid = self.status_pane.author()?.to_string();
        let feed = self.status_feed();
        let author = feed.author(&author_jid)?;
        let at = self.status_pane.index_in(author.count());
        let message = feed.updates_of(author).nth(at)?;
        Some((message.id.clone(), message.media.clone()?))
    }

    pub fn is_status_jid(jid: &str) -> bool {
        jid == STATUS_BROADCAST_JID
    }
}
