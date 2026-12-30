//! Continuous watcher reloading `theme.json` on external edits.

use std::time::Duration;

use gpui::App;

use super::HooksRuntime;
use crate::stores::{self, UiStore};
use crate::theme;

pub fn persist_preferences(cx: &mut App) {
    let current = cx.global::<theme::ProductTheme>();
    let mode = current.mode.id();
    let language = current.language().code();
    // A slower first write must not replace the user's last selection.
    let previous = cx.global_mut::<HooksRuntime>().theme_write.take();
    let write = cx.spawn(async move |_| {
        if let Some(previous) = previous {
            previous.await;
        }
        if let Err(error) = crate::platform::prefs::persist_preferences(mode, language).await {
            log::warn!("Cannot save appearance preference: {error}");
        }
    });
    cx.global_mut::<HooksRuntime>().theme_write = Some(write);
}

/// Start watching `theme.json` if the active configuration tracks a file.
pub fn start(cx: &mut App) {
    if !theme::watches_a_file(cx) {
        return;
    }
    if cx.global::<HooksRuntime>().theme_watch_task.is_some() {
        return;
    }

    let task = cx.spawn(async move |cx| {
        loop {
            crate::platform::sleep(Duration::from_secs(2)).await;
            let keep_going = cx.update(|cx| {
                if !theme::watches_a_file(cx) {
                    cx.global_mut::<HooksRuntime>().theme_watch_task = None;
                    return false;
                }
                if cx
                    .global::<HooksRuntime>()
                    .theme_write
                    .as_ref()
                    .is_some_and(|write| !write.is_ready())
                {
                    return true;
                }
                let previous = UiStore::snapshot_colors(cx);
                if theme::reload_if_changed(cx) {
                    stores::ui(cx).update(cx, |ui, cx| {
                        ui.apply_reloaded_theme(previous, cx);
                    });
                }
                true
            });
            if !keep_going {
                break;
            }
        }
    });

    cx.global_mut::<HooksRuntime>().theme_watch_task = Some(task);
}
