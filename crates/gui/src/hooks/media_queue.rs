//! Low-CPU sequential media download queue hook.
//!
//! Processes at most one media download at a time with a brief yield between
//! items so opening a media-heavy conversation keeps frame rendering smooth.

use std::sync::Arc;
use std::time::Duration;

use gpui::{App, AppContext as _};
use oxidezap_core::DownloadableMedia;

use super::HooksRuntime;
use crate::stores;
use crate::stores::timeline::DownloadFailure;

const INTER_DOWNLOAD_DELAY: Duration = Duration::from_millis(80);
const MAX_POSTER_VIDEO_BYTES: usize = 128 * 1024 * 1024;

/// Extract frame 0 from a cached video payload off-thread and store it as a
/// crisp `ImageSource` poster in `TimelineStore` for bubbles and filmstrips.
pub fn ensure_video_poster(
    message_id: String,
    cache_key: Option<String>,
    cached_bytes: Option<Arc<Vec<u8>>>,
    cx: &mut App,
) {
    let timeline = stores::timeline(cx);
    if !timeline.read(cx).needs_video_poster(&message_id) {
        return;
    }

    let read_rx = if cached_bytes.is_none() {
        cache_key.as_deref().and_then(|key| {
            stores::session(cx)
                .read(cx)
                .client_arc()
                .map(|c| c.media_cache().read_deferred(key, MAX_POSTER_VIDEO_BYTES))
        })
    } else {
        None
    };

    if cached_bytes.is_none() && read_rx.is_none() {
        return;
    }

    let request = timeline.update(cx, |tl, _| tl.mark_video_poster_requested(&message_id));
    cx.spawn(async move |cx| {
        let bytes = if let Some(b) = cached_bytes {
            b
        } else if let Some(rx) = read_rx {
            match rx.await {
                Ok(Ok(b)) => b,
                _ => return,
            }
        } else {
            return;
        };

        let Ok(decoder) = crate::video::build_decoder(cx, bytes).await else {
            return;
        };
        let Some(poster) = decoder.current_frame().and_then(|frame| frame.poster()) else {
            return;
        };
        cx.update(|cx| {
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.finish_video_poster(message_id, request, poster, cx);
            });
        });
    })
    .detach();
}

pub(crate) struct QueuedDownload {
    pub message_id: String,
    pub media: DownloadableMedia,
    pub priority: bool,
}

/// Enqueue a message media download if it is neither downloaded nor queued.
pub fn enqueue(message_id: String, media: DownloadableMedia, cx: &mut App) {
    let should_queue = stores::timeline(cx).update(cx, |tl, _| {
        if tl.needs_media_download(&message_id) {
            tl.mark_media_download_requested(&message_id);
            true
        } else {
            false
        }
    });
    if !should_queue {
        return;
    }

    let start_worker = {
        let rt = cx.global_mut::<HooksRuntime>();
        rt.media_queue.push_back(QueuedDownload {
            message_id,
            media,
            priority: false,
        });
        rt.media_worker_task.is_none()
    };
    if start_worker {
        spawn_worker(cx);
    }
}

/// Prioritize a user-clicked media download at the front of the queue.
///
/// Re-orders an already-queued item to the front, skips items already
/// downloaded or actively in-flight, and wakes the worker immediately.
pub fn enqueue_priority(message_id: String, media: DownloadableMedia, cx: &mut App) {
    let already_have = stores::timeline(cx)
        .read(cx)
        .downloaded_media_for(&message_id)
        .is_some();
    if already_have {
        return;
    }

    let is_in_flight = stores::timeline(cx)
        .read(cx)
        .is_downloading_media(&message_id);
    if is_in_flight {
        return;
    }

    stores::timeline(cx).update(cx, |tl, _| {
        tl.mark_media_download_requested(&message_id);
    });

    let start_worker = {
        let rt = cx.global_mut::<HooksRuntime>();
        rt.media_queue.retain(|q| q.message_id != message_id);
        rt.media_queue.push_front(QueuedDownload {
            message_id,
            media,
            priority: true,
        });
        rt.media_worker_task.is_none()
    };
    if start_worker {
        spawn_worker(cx);
    }
}

fn spawn_worker(cx: &mut App) {
    let task = cx.spawn(async move |cx| {
        loop {
            let next = cx.update(|cx| {
                let item = cx.global_mut::<HooksRuntime>().media_queue.pop_front();
                if item.is_none() {
                    cx.global_mut::<HooksRuntime>().media_worker_task = None;
                }
                item
            });
            let Some(item) = next else {
                break;
            };

            let content_hash = item.media.content_hash().to_vec();
            if !content_hash.is_empty()
                && let Ok(Some(cached)) =
                    crate::session::read_persistent_media_async(content_hash.clone()).await
            {
                let cached_arc = std::sync::Arc::new(cached);
                let decode_ref = cached_arc.clone();
                cx.background_spawn(async move {
                    crate::utils::predecode_photo_buffer_sync(&decode_ref);
                })
                .await;
                log::info!("[media:cache] disk hit msg={}", item.message_id);
                cx.update(|cx| {
                    stores::timeline(cx).update(cx, |tl, cx| {
                        tl.apply_media_downloaded(item.message_id, cached_arc, cx);
                    });
                });
                continue;
            }

            let is_priority = item.priority;
            let rx = cx.update(|cx| {
                let Some(client) = stores::session(cx).read(cx).client_arc() else {
                    stores::timeline(cx).update(cx, |tl, cx| {
                        tl.fail_media_download(
                            &item.message_id,
                            DownloadFailure::Transient,
                            tl.download_epoch(),
                            cx,
                        )
                    });
                    return None;
                };
                if is_priority {
                    stores::timeline(cx).update(cx, |tl, cx| {
                        tl.set_media_downloading(&item.message_id, true, cx);
                    });
                }
                Some((
                    client.download_downloadable_media(item.media),
                    stores::timeline(cx).read(cx).download_epoch(),
                ))
            });

            let Some((rx, epoch)) = rx else {
                continue;
            };

            match rx.await {
                Ok(Ok(bytes)) => {
                    if !content_hash.is_empty() {
                        crate::session::write_persistent_media_async(content_hash, bytes.to_vec());
                    }
                    let decode_ref = bytes.clone();
                    cx.background_spawn(async move {
                        crate::utils::predecode_photo_buffer_sync(&decode_ref);
                    })
                    .await;
                    log::info!(
                        "[media:cache] downloaded & cached msg={} bytes={}",
                        item.message_id,
                        bytes.len()
                    );
                    cx.update(|cx| {
                        stores::timeline(cx).update(cx, |tl, cx| {
                            tl.apply_media_downloaded(item.message_id, bytes, cx);
                        });
                    });
                }
                failure => {
                    let kind = if matches!(failure, Ok(Err(ref e)) if !e.retryable) {
                        DownloadFailure::Permanent
                    } else {
                        DownloadFailure::Transient
                    };
                    cx.update(|cx| {
                        stores::timeline(cx).update(cx, |tl, cx| {
                            tl.fail_media_download(&item.message_id, kind, epoch, cx);
                        });
                    });
                }
            }

            if !is_priority {
                crate::platform::sleep(INTER_DOWNLOAD_DELAY).await;
            }
        }
    });
    cx.global_mut::<HooksRuntime>().media_worker_task = Some(task);
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;

    #[gpui::test]
    fn poster_without_a_source_can_be_requested_after_download(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            ensure_video_poster("clip".into(), None, None, cx);
            assert!(stores::timeline(cx).read(cx).needs_video_poster("clip"));
        });
    }

    #[gpui::test]
    fn fresh_download_can_replace_an_unreadable_cached_video(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            ensure_video_poster("clip".into(), None, Some(Arc::new(vec![])), cx);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let bytes = Arc::new(crate::video::synthetic_video());
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.apply_video_downloaded("clip".into(), bytes.clone(), cx)
            });
            ensure_video_poster("clip".into(), None, Some(bytes), cx);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(
                stores::timeline(cx)
                    .read(cx)
                    .video_poster_for("clip")
                    .is_some()
            )
        });
    }

    #[gpui::test]
    fn late_poster_cannot_repopulate_a_cleared_timeline(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            ensure_video_poster(
                "clip".into(),
                None,
                Some(Arc::new(crate::video::synthetic_video())),
                cx,
            );
            stores::timeline(cx).update(cx, |tl, cx| tl.clear(cx));
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(
                stores::timeline(cx)
                    .read(cx)
                    .video_poster_for("clip")
                    .is_none()
            )
        });
    }
}
