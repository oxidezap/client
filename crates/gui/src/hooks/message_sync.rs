//! Low-CPU background message prefetch and scroll-top auto-pagination hook.

use std::time::Duration;

use gpui::App;
use oxidezap_core::AppState;

use super::HooksRuntime;
use crate::stores;

const MAX_PREFETCH_CHATS: usize = 3;
const PREFETCH_INTERVAL: Duration = Duration::from_millis(450);
const SCROLL_TOP_TRIGGER_PX: f32 = 140.0;

/// Gradually prefetch the initial message page for the top visible standard chats
/// so switching conversations feels instant without spiking daemon CPU.
pub fn start_background_prefetch(cx: &mut App) {
    if cx.global::<HooksRuntime>().message_prefetch_task.is_some() {
        return;
    }

    let targets: Vec<String> = {
        let own_jid = stores::session(cx)
            .read(cx)
            .account()
            .and_then(|a| a.jid.clone());
        let own_lid = stores::session(cx)
            .read(cx)
            .account()
            .and_then(|a| a.lid.clone());
        let c_store = stores::chats(cx);
        let tl_store = stores::timeline(cx);
        let chats = c_store.read(cx);
        let tl = tl_store.read(cx);
        chats
            .visible_chats(own_jid.as_deref(), own_lid.as_deref())
            .into_iter()
            .filter(|c| !tl.has_loaded_chat(&c.jid))
            .take(MAX_PREFETCH_CHATS)
            .map(|c| c.jid.clone())
            .collect()
    };

    if targets.is_empty() {
        return;
    }

    let task = cx.spawn(async move |cx| {
        for jid in targets {
            let should_load = cx.update(|cx| {
                let sess = stores::session(cx);
                let s = sess.read(cx);
                if !matches!(s.app_state(), AppState::Connected) {
                    return None;
                }
                let client = s.client_arc()?;
                let already_loaded = stores::timeline(cx).read(cx).has_loaded_chat(&jid);
                if already_loaded { None } else { Some(client) }
            });

            if let Some(client) = should_load {
                cx.update(|cx| super::daemon_sync::request_messages(&client, jid, None, cx));
            }
            crate::platform::sleep(PREFETCH_INTERVAL).await;
        }
        cx.update(|cx| {
            cx.global_mut::<HooksRuntime>().message_prefetch_task = None;
        });
    });

    cx.global_mut::<HooksRuntime>().message_prefetch_task = Some(task);
}

/// Trigger loading an older page of messages when the user scrolls near the top.
pub fn maybe_load_older_on_scroll(jid: &str, scroll_y: f32, max_y: f32, cx: &mut App) {
    if max_y <= 0.0 || scroll_y >= SCROLL_TOP_TRIGGER_PX {
        return;
    }
    let (has_older, is_loading) = {
        let tl = stores::timeline(cx);
        let t = tl.read(cx);
        (t.has_older(jid), t.is_loading(jid))
    };
    if has_older && !is_loading {
        super::daemon_sync::load_older_messages(jid.to_string(), cx);
    }
}
