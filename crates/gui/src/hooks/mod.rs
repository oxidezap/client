//! Continuous background hooks, daemon event pumps, and self-healing sync logic.
//!
//! Keeping runtime loops and daemon side effects here leaves `stores/` as pure
//! headless state slices and `components/` / `screens/` focused strictly on UI.

pub mod attention;
pub mod daemon_pump;
pub mod daemon_sync;
pub mod media_queue;
pub mod message_sync;
pub mod perf_monitor;
pub mod theme_watch;

use std::collections::VecDeque;

use gpui::{App, Global, Task};

#[allow(unused_imports)]
pub use daemon_pump::dispatch_ui_event;
#[allow(unused_imports)]
pub use daemon_sync::{
    archive_chat, check_and_open_phone, clear_chat, connect_session, create_channel,
    create_chat_list, create_community, delete_channel, delete_chat, discover_channels,
    download_message_media, ensure_message_media_downloaded, invite_channel_admin, join_channel,
    leave_channel, leave_group, load_archived_chats, load_channel_admin_info, load_chat_info,
    load_more_chats, load_older_messages, load_pinned_messages, load_shared_media,
    load_starred_messages, load_status_viewers, load_synced_stickers, logout_session,
    mark_status_watched, mute_chat, pair_again, pick_status_media_and_open_composer, pin_chat,
    pin_message, preview_channel, publish_media_status, publish_text_status,
    reload_status_messages, reply_to_status, request_pair_code, reshare_status,
    resolve_avatar_image, retry_connection, revoke_channel_admin_invite, revoke_message,
    save_status_privacy, schedule_text, select_chat, send_picked_files, send_picker_sticker,
    send_reaction, send_text, send_voice_note, set_channel_mute, set_chat_list_member,
    set_chat_unread, star_message, sync_contact_avatars, sync_sender_avatars, sync_status_data,
    sync_unresolved_lids, sync_visible_chat_avatars, toggle_favorite, unschedule_message,
    update_channel, vote_poll,
};
#[allow(unused_imports)]
pub use media_queue::{enqueue_priority as enqueue_media_priority, ensure_video_poster};

/// Active continuous tasks owned outside UI entities and pure state stores.
#[derive(Default)]
pub struct HooksRuntime {
    pub(crate) focused: bool,
    pub(crate) window: Option<gpui::AnyWindowHandle>,
    pub(crate) pending_links: VecDeque<oxidezap_core::SendIntent>,
    pub(crate) failed_links: VecDeque<oxidezap_core::SendIntent>,
    pending_dial: Option<daemon_sync::PendingDial>,
    pub(crate) phone_lookup: Option<Task<()>>,
    pub(crate) link_lookup: Option<Task<()>>,
    pub(crate) alerts: indexmap::IndexMap<(String, String, String), String>,
    pub(crate) alert_seq: u64,
    pub(crate) account_pump: Option<Task<()>>,
    pub(crate) control_pump: Option<Task<()>>,
    pub(crate) retry_task: Option<Task<()>>,
    pub(crate) pairing_tick_task: Option<Task<()>>,
    theme_write: Option<Task<()>>,
    pub(crate) theme_watch_task: Option<Task<()>>,
    posters: media_queue::PosterQueue,
    pub(crate) media_queue: VecDeque<media_queue::QueuedDownload>,
    pub(crate) media_worker_task: Option<Task<()>>,
    pub(crate) message_prefetch_task: Option<Task<()>>,
    pub(crate) perf_monitor_task: Option<Task<()>>,
    pub(crate) avatar_epoch_task: Option<Task<()>>,
}

impl Global for HooksRuntime {}

/// Install the [`HooksRuntime`] global once during app or test initialization.
pub fn init(cx: &mut App) {
    cx.set_global(HooksRuntime::default());
    let nav = crate::stores::nav(cx);
    let mut page = nav.read(cx).active_page();
    cx.observe(&nav, move |nav, cx| {
        let nav = nav.read(cx);
        if nav.active_page() != page || nav.viewer_open() || nav.is_media_modal_open() {
            page = nav.active_page();
            crate::stores::status(cx).update(cx, |s, _| s.pending_avatar = None);
        }
    })
    .detach();
    let chats = crate::stores::chats(cx);
    let mut selected = chats.read(cx).selected_jid().map(str::to_owned);
    let mut sub_page = chats.read(cx).sub_page_seq();
    cx.observe(&chats, move |chats, cx| {
        if chats.read(cx).sub_page_seq() != sub_page
            || chats.read(cx).selected_jid() != selected.as_deref()
        {
            sub_page = chats.read(cx).sub_page_seq();
            crate::stores::status(cx).update(cx, |s, _| s.pending_avatar = None);
        }
        if chats.read(cx).selected_jid() != selected.as_deref() {
            selected = chats.read(cx).selected_jid().map(str::to_owned);
            media_queue::retain_visible_posters(selected.as_deref(), cx);
        }
    })
    .detach();
}

/// Start all top-level continuous hooks after the main window is created.
pub fn start_all(cx: &mut App) {
    perf_monitor::start(cx);
    theme_watch::start(cx);
    daemon_sync::connect_session(cx);
}
