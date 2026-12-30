//! Low-CPU sequential media download queue hook.
//!
//! Processes at most one media download at a time with a brief yield between
//! items so opening a media-heavy conversation keeps frame rendering smooth.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, AppContext as _};
use oxidezap_core::DownloadableMedia;

use super::HooksRuntime;
use crate::stores;
use crate::stores::timeline::DownloadFailure;
use crate::video::{LoadStage, StreamingVideoDecoder};

const INTER_DOWNLOAD_DELAY: Duration = Duration::from_millis(80);
pub(crate) const MAX_VIDEO_BYTES: usize = 128 * 1024 * 1024;

type VideoBytes = Arc<Vec<u8>>;

pub(crate) async fn decode_video_sources(
    cx: &mut gpui::AsyncApp,
    mut progress: impl FnMut(&mut gpui::AsyncApp, LoadStage) -> bool,
    local: impl IntoIterator<Item = VideoBytes>,
    refill: impl AsyncFnOnce(&mut gpui::AsyncApp) -> Option<(String, VideoBytes)>,
    persistent: impl AsyncFnOnce() -> Option<VideoBytes>,
    download: impl AsyncFnOnce(&mut gpui::AsyncApp, Option<String>) -> anyhow::Result<VideoBytes>,
) -> anyhow::Result<(StreamingVideoDecoder, VideoBytes)> {
    let mut playback_error = None;
    for bytes in local {
        anyhow::ensure!(progress(cx, LoadStage::Decoding), "viewer closed");
        match crate::video::build_decoder(cx, bytes.clone()).await {
            Ok(decoder) => return Ok((decoder, bytes)),
            Err(error) if !crate::video::damaged_container(&error, &bytes) => {
                playback_error = Some(error)
            }
            Err(_) => {}
        }
    }
    anyhow::ensure!(progress(cx, LoadStage::Fetching), "viewer closed");
    let mut rejected = None;
    if let Some((key, bytes)) = refill(cx).await {
        anyhow::ensure!(progress(cx, LoadStage::Decoding), "viewer closed");
        match crate::video::build_decoder(cx, bytes.clone()).await {
            Ok(decoder) => return Ok((decoder, bytes)),
            Err(error) if crate::video::damaged_container(&error, &bytes) => rejected = Some(key),
            Err(error) => playback_error = Some(error),
        }
    }
    anyhow::ensure!(progress(cx, LoadStage::Fetching), "viewer closed");
    if let Some(bytes) = persistent().await {
        anyhow::ensure!(progress(cx, LoadStage::Decoding), "viewer closed");
        match crate::video::build_decoder(cx, bytes.clone()).await {
            Ok(decoder) => return Ok((decoder, bytes)),
            Err(error) if !crate::video::damaged_container(&error, &bytes) => {
                playback_error = Some(error)
            }
            Err(_) => {}
        }
    }
    // A codec failure on a different copy cannot restore a known broken daemon entry.
    if rejected.is_none()
        && let Some(error) = playback_error
    {
        return Err(error);
    }
    anyhow::ensure!(progress(cx, LoadStage::Fetching), "viewer closed");
    let bytes = download(cx, rejected).await?;
    anyhow::ensure!(progress(cx, LoadStage::Decoding), "viewer closed");
    let decoder = crate::video::build_decoder(cx, bytes.clone()).await?;
    Ok((decoder, bytes))
}

pub(crate) async fn load_video(
    cx: &mut gpui::AsyncApp,
    local: impl IntoIterator<Item = VideoBytes>,
    key: Option<String>,
    media: Option<DownloadableMedia>,
    client: Option<Arc<crate::session::Session>>,
    mut progress: impl FnMut(&mut gpui::AsyncApp, LoadStage) -> bool,
) -> anyhow::Result<(StreamingVideoDecoder, VideoBytes)> {
    let hash = media
        .as_ref()
        .map(|m| m.content_hash().to_vec())
        .unwrap_or_default();
    let mut fetched = false;
    let result = decode_video_sources(
        cx,
        &mut progress,
        local,
        async |_| {
            let key = key?;
            let bytes = client
                .as_ref()?
                .media_cache()
                .read_deferred(&key, MAX_VIDEO_BYTES)
                .await
                .ok()?
                .ok()?;
            Some((key, bytes))
        },
        async || {
            if hash.is_empty() {
                return None;
            }
            crate::session::read_persistent_media_async(hash.clone())
                .await
                .ok()?
                .map(Arc::new)
        },
        async |_, rejected| {
            let (Some(client), Some(media)) = (&client, media) else {
                anyhow::bail!(crate::tr!(CouldNotDownloadThatVideo));
            };
            fetched = true;
            client
                .download_after_cache_read(media, rejected)
                .await
                .ok()
                .and_then(Result::ok)
                .ok_or_else(|| anyhow::anyhow!(crate::tr!(CouldNotDownloadThatVideo)))
        },
    )
    .await?;
    if fetched && !hash.is_empty() && progress(cx, LoadStage::Decoding) {
        crate::session::write_persistent_media_async(hash, result.1.clone());
    }
    Ok(result)
}

#[derive(Default)]
pub(super) struct PosterQueue {
    jobs: std::collections::VecDeque<PosterJob>,
    active: Option<Rc<PosterJob>>,
    worker: Option<gpui::Task<()>>,
}

struct PosterJob {
    jid: String,
    message_id: String,
    request: u64,
    cache_key: Option<String>,
    bytes: std::sync::Weak<Vec<u8>>,
}

impl PosterJob {
    fn current(&self, cx: &App) -> bool {
        stores::timeline(cx)
            .read(cx)
            .poster_is_current(&self.message_id, self.request)
    }

    async fn extract(&self, cx: &mut gpui::AsyncApp) -> Option<gpui::ImageSource> {
        let (mut sources, client) = cx.update(|cx| {
            let timeline = stores::timeline(cx);
            let tl = timeline.read(cx);
            let mut sources = smallvec::SmallVec::<[VideoBytes; 3]>::new();
            if let Some(row) = tl.media_message(&self.jid, &self.message_id)
                && let Some(media) = &row.media
            {
                sources.extend(tl.video_sources(&self.message_id, media));
            }
            (sources, stores::session(cx).read(cx).client_arc())
        });
        if sources.is_empty()
            && let Some(bytes) = self.bytes.upgrade()
        {
            sources.push(bytes);
        }
        #[cfg(all(test, not(target_family = "wasm")))]
        let _guard = tests::DecoderGuard::enter();
        let (decoder, _) = load_video(
            cx,
            sources,
            self.cache_key.clone(),
            None,
            client,
            |cx, _| cx.update(|cx| self.current(cx)),
        )
        .await
        .ok()?;
        decoder.current_frame()?.poster()
    }
}

/// Serialize thumbnail reads and decodes. Foreground playback bypasses this
/// worker and queued jobs never pin the gallery's full video buffers.
pub fn ensure_video_poster(
    jid: &str,
    message_id: String,
    cache_key: Option<String>,
    cached_bytes: Option<Arc<Vec<u8>>>,
    cx: &mut App,
) {
    let timeline = stores::timeline(cx);
    if !timeline.read(cx).needs_video_poster(&message_id)
        || (cached_bytes.is_none()
            && (cache_key.is_none() || stores::session(cx).read(cx).client_arc().is_none()))
    {
        return;
    }
    let request = timeline.update(cx, |tl, _| tl.mark_video_poster_requested(&message_id));
    let queue = &mut cx.global_mut::<HooksRuntime>().posters;
    queue.jobs.push_back(PosterJob {
        jid: jid.to_owned(),
        message_id,
        request,
        cache_key,
        bytes: cached_bytes
            .as_ref()
            .map(Arc::downgrade)
            .unwrap_or_default(),
    });
    if queue.jobs.len() > stores::timeline::MAX_VIDEO_POSTERS
        && let Some(displaced) = queue.jobs.pop_front()
    {
        timeline.update(cx, |tl, _| {
            tl.cancel_video_poster(&displaced.message_id, displaced.request)
        });
    }
    start_poster_worker(cx);
}

pub(super) fn retain_visible_posters(selected: Option<&str>, cx: &mut App) {
    let timeline = stores::timeline(cx);
    timeline.update(cx, |tl, cx| {
        let queue = &mut cx.global_mut::<HooksRuntime>().posters;
        let mut keep = |job: &PosterJob| {
            if job.jid == oxidezap_core::STATUS_BROADCAST_JID || Some(job.jid.as_str()) == selected
            {
                return true;
            }
            tl.cancel_video_poster(&job.message_id, job.request);
            false
        };
        queue.jobs.retain(&mut keep);
        if queue.active.as_deref().is_some_and(|job| !keep(job)) {
            queue.worker = None;
            queue.active = None;
        }
    });
    start_poster_worker(cx);
}

fn start_poster_worker(cx: &mut App) {
    let queue = &cx.global::<HooksRuntime>().posters;
    if queue.worker.is_some() || queue.jobs.is_empty() {
        return;
    }
    let worker = cx.spawn(async move |cx| {
        loop {
            let job = cx.update(|cx| {
                let queue = &mut cx.global_mut::<HooksRuntime>().posters;
                queue.active = queue.jobs.pop_front().map(Rc::new);
                if queue.active.is_none() {
                    queue.worker = None;
                }
                queue.active.clone()
            });
            let Some(job) = job else { break };
            if !cx.update(|cx| job.current(cx)) {
                continue;
            }
            let poster = job.extract(cx).await;
            cx.update(|cx| {
                stores::timeline(cx).update(cx, |tl, cx| {
                    tl.finish_video_poster(job.message_id.clone(), job.request, poster, cx);
                });
            });
        }
    });
    cx.global_mut::<HooksRuntime>().posters.worker = Some(worker);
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
                        crate::session::write_persistent_media_async(content_hash, bytes.clone());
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

    std::thread_local! {
        static ACTIVE: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
        static PEAK: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }

    pub(super) struct DecoderGuard;

    impl DecoderGuard {
        pub(super) fn enter() -> Self {
            ACTIVE.set(ACTIVE.get() + 1);
            PEAK.set(PEAK.get().max(ACTIVE.get()));
            Self
        }
    }
    impl Drop for DecoderGuard {
        fn drop(&mut self) {
            ACTIVE.set(ACTIVE.get() - 1);
        }
    }

    #[gpui::test]
    async fn cached_video_with_missing_sample_data_or_an_oversized_box_is_replaced_once(
        cx: &mut gpui::TestAppContext,
    ) {
        let valid = Arc::new(crate::video::synthetic_video());
        for tag in [b"stco", b"mdat"] {
            let mut bad = valid.as_ref().clone();
            let at = bad.windows(4).position(|bytes| bytes == tag).unwrap();
            let past_end = u32::try_from(bad.len() + 100).unwrap().to_be_bytes();
            if tag == b"stco" {
                bad[at + 12..at + 16].copy_from_slice(&past_end);
                let mut reader =
                    mp4::Mp4Reader::read_header(std::io::Cursor::new(&bad), bad.len() as u64)
                        .unwrap();
                assert!(
                    matches!(reader.read_sample(1, 1), Err(mp4::Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof)
                );
            } else {
                bad[at - 4..at].copy_from_slice(&past_end);
            }
            let mut downloads = 0;
            let (_, recovered) = decode_video_sources(
                &mut cx.to_async(),
                |_, _| true,
                None,
                async |_| Some(("broken".into(), Arc::new(bad))),
                async || None,
                async |_, rejected| {
                    assert_eq!(rejected.as_deref(), Some("broken"));
                    downloads += 1;
                    Ok(valid.clone())
                },
            )
            .await
            .unwrap();
            assert_eq!(downloads, 1);
            assert!(Arc::ptr_eq(&valid, &recovered));
        }
    }

    #[gpui::test]
    async fn an_unsupported_copy_does_not_hide_other_local_video_sources(
        cx: &mut gpui::TestAppContext,
    ) {
        let valid = Arc::new(crate::video::synthetic_video());
        let mut bad = valid.as_ref().clone();
        let at = bad.windows(4).rposition(|bytes| bytes == b"avc1").unwrap();
        bad[at..at + 4].copy_from_slice(b"zzzz");
        for source in ["inline", "disk", "persistent"] {
            let local = std::iter::once(Arc::new(bad.clone()))
                .chain((source == "inline").then(|| valid.clone()));
            let (_, recovered) = decode_video_sources(
                &mut cx.to_async(),
                |_, _| true,
                local,
                async |_| {
                    assert_ne!(source, "inline");
                    (source == "disk").then(|| ("disk".into(), valid.clone()))
                },
                async || {
                    assert_eq!(source, "persistent");
                    Some(valid.clone())
                },
                async |_, _| panic!("playable local copy"),
            )
            .await
            .unwrap();
            assert!(Arc::ptr_eq(&valid, &recovered));
        }
    }

    #[gpui::test]
    async fn a_damaged_daemon_copy_can_be_replaced_after_an_unsupported_disk_copy(
        cx: &mut gpui::TestAppContext,
    ) {
        let valid = Arc::new(crate::video::synthetic_video());
        let mut unsupported = valid.as_ref().clone();
        let at = unsupported
            .windows(4)
            .rposition(|bytes| bytes == b"avc1")
            .unwrap();
        unsupported[at..at + 4].copy_from_slice(b"zzzz");
        let (_, recovered) = decode_video_sources(
            &mut cx.to_async(),
            |_, _| true,
            None,
            async |_| Some(("broken".into(), Arc::new(valid[..20].to_vec()))),
            async || Some(Arc::new(unsupported)),
            async |_, rejected| {
                assert_eq!(rejected.as_deref(), Some("broken"));
                Ok(valid.clone())
            },
        )
        .await
        .unwrap();
        assert!(Arc::ptr_eq(&valid, &recovered));
    }

    #[gpui::test]
    async fn a_cache_miss_after_closing_cannot_start_a_download(cx: &mut gpui::TestAppContext) {
        for close_on_refill in [false, true] {
            let closed = std::cell::Cell::new(false);
            let result = decode_video_sources(
                &mut cx.to_async(),
                |_, _| !closed.get(),
                None,
                async |_| {
                    closed.set(close_on_refill);
                    None
                },
                async || {
                    assert!(!closed.replace(true));
                    None
                },
                async |_, _| panic!("downloaded after closing"),
            )
            .await;
            assert!(result.is_err());
        }
    }

    #[gpui::test]
    async fn a_broken_daemon_cache_hit_can_play_offline(cx: &mut gpui::TestAppContext) {
        let valid = Arc::new(crate::video::synthetic_video());
        let broken = Arc::new(valid[..20].to_vec());
        let (_, recovered) = decode_video_sources(
            &mut cx.to_async(),
            |_, _| true,
            [broken.clone()],
            async |_| Some(("disk".into(), broken)),
            async || Some(valid.clone()),
            async |_, _| panic!("downloaded despite a playable persistent copy"),
        )
        .await
        .unwrap();
        assert!(Arc::ptr_eq(&valid, &recovered));
    }

    #[gpui::test]
    fn selecting_another_chat_discards_the_previous_poster_batch(cx: &mut gpui::TestAppContext) {
        let bytes = Arc::new(crate::video::synthetic_video());
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            super::super::select_chat(Some("old".into()), cx);
        });
        cx.update(|cx| {
            for index in 0..15 {
                ensure_video_poster("old", index.to_string(), None, Some(bytes.clone()), cx);
            }
            super::super::select_chat(Some("new".into()), cx);
        });
        cx.update(|cx| {
            ensure_video_poster("new", "new".into(), None, Some(bytes.clone()), cx);
            let tl = stores::timeline(cx);
            assert!((0..15).all(|i| tl.read(cx).needs_video_poster(&i.to_string())));
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let tl = stores::timeline(cx);
            assert!(tl.read(cx).video_poster_for("new").is_some());
            assert_eq!(tl.read(cx).memory_stats().video_posters, 1);
        });
    }

    #[gpui::test]
    fn switching_cancels_a_busy_chat_worker_and_preserves_status(cx: &mut gpui::TestAppContext) {
        let bytes = Arc::new(crate::video::synthetic_video());
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            super::super::select_chat(Some("old".into()), cx);
        });
        cx.update(|cx| {
            ensure_video_poster("old", "busy".into(), None, Some(bytes.clone()), cx);
            ensure_video_poster(
                oxidezap_core::STATUS_BROADCAST_JID,
                "status".into(),
                None,
                Some(bytes.clone()),
                cx,
            );
            let paused = cx.spawn(async |_| std::future::pending().await);
            let queue = &mut cx.global_mut::<HooksRuntime>().posters;
            queue.worker = Some(paused);
            queue.active = queue.jobs.pop_front().map(Rc::new);
            super::super::select_chat(Some("new".into()), cx);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let tl = stores::timeline(cx);
            assert!(tl.read(cx).needs_video_poster("busy"));
            assert!(tl.read(cx).video_poster_for("status").is_some());
        });
    }

    #[gpui::test]
    fn thumbnail_batch_uses_one_background_decoder(cx: &mut gpui::TestAppContext) {
        PEAK.set(0);
        let bytes = Arc::new(crate::video::synthetic_video());
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            for i in 0..8 {
                ensure_video_poster("old", i.to_string(), None, Some(bytes.clone()), cx);
            }
        });
        cx.run_until_parked();
        assert_eq!(PEAK.get(), 1);
        cx.update(|cx| {
            assert_eq!(
                stores::timeline(cx).read(cx).memory_stats().video_posters,
                8
            )
        });
    }

    #[gpui::test]
    fn a_new_batch_replaces_waiting_jobs_without_pinning_video_bytes(
        cx: &mut gpui::TestAppContext,
    ) {
        let bytes = Arc::new(crate::video::synthetic_video());
        let count = stores::timeline::MAX_VIDEO_POSTERS;
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            for i in 0..count * 2 {
                ensure_video_poster("old", i.to_string(), None, Some(bytes.clone()), cx);
            }
            assert_eq!(Arc::strong_count(&bytes), 1);
            assert_eq!(cx.global::<HooksRuntime>().posters.jobs.len(), count);
            let timeline = stores::timeline(cx);
            assert!(timeline.read(cx).needs_video_poster("0"));
            assert!(!timeline.read(cx).needs_video_poster(&count.to_string()));
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let timeline = stores::timeline(cx);
            assert_eq!(timeline.read(cx).memory_stats().video_posters, count);
            assert!(
                timeline
                    .read(cx)
                    .video_poster_for(&count.to_string())
                    .is_some()
            );
            assert!(cx.global::<HooksRuntime>().posters.worker.is_none());
        });
    }

    #[gpui::test]
    fn failed_poster_can_retry_after_reconnect(cx: &mut gpui::TestAppContext) {
        let unreadable = Arc::new(vec![]);
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            ensure_video_poster("old", "clip".into(), None, Some(unreadable.clone()), cx);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let timeline = stores::timeline(cx);
            assert!(!timeline.read(cx).needs_video_poster("clip"));
            timeline.update(cx, |t, cx| t.retry_deferred_downloads(cx));
            assert!(timeline.read(cx).needs_video_poster("clip"));
        });
    }

    #[gpui::test]
    fn focus_return_during_a_timeout_allows_one_retry(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            stores::timeline(cx).update(cx, |tl, cx| {
                let pending = tl.mark_video_poster_requested("clip");
                tl.retry_video_posters(cx);
                assert!(tl.poster_is_current("clip", pending));
                tl.finish_video_poster("clip".into(), pending, None, cx);
                assert!(tl.needs_video_poster("clip"));
                let retry = tl.mark_video_poster_requested("clip");
                tl.finish_video_poster("clip".into(), retry, None, cx);
                assert!(!tl.needs_video_poster("clip"));
                tl.retry_video_posters(cx);
                assert!(tl.needs_video_poster("clip"));
            });
        });
    }

    #[gpui::test]
    fn an_old_account_cannot_finish_the_new_accounts_poster(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            stores::timeline(cx).update(cx, |tl, cx| {
                let old = tl.mark_video_poster_requested("clip");
                tl.clear(cx);
                let new = tl.mark_video_poster_requested("clip");
                tl.finish_video_poster(
                    "clip".into(),
                    old,
                    Some(gpui::ImageSource::from("old")),
                    cx,
                );
                assert!(tl.video_poster_for("clip").is_none());
                assert!(tl.poster_is_current("clip", new));
            });
        });
    }

    #[gpui::test]
    fn poster_without_a_source_can_be_requested_after_download(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            ensure_video_poster("old", "clip".into(), None, None, cx);
            assert!(stores::timeline(cx).read(cx).needs_video_poster("clip"));
        });
    }

    #[gpui::test]
    fn damaged_download_does_not_hide_a_playable_inline_video(cx: &mut gpui::TestAppContext) {
        use oxidezap_core::{MediaType, fixtures};
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            let mut msg = fixtures::message("clip", fixtures::PEER, "");
            let mut media = fixtures::media(MediaType::Video);
            media.adopt_full_bytes(Arc::new(crate::video::synthetic_video()));
            msg.media = Some(media);
            let bad = Arc::new(vec![0; 20]);
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.set_test_messages(fixtures::PEER, vec![msg], cx);
                tl.apply_media_downloaded("clip".into(), bad.clone(), cx);
            });
            ensure_video_poster(fixtures::PEER, "clip".into(), None, Some(bad), cx);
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
    fn fresh_download_can_replace_an_unreadable_cached_video(cx: &mut gpui::TestAppContext) {
        let unreadable = Arc::new(vec![]);
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            ensure_video_poster("old", "clip".into(), None, Some(unreadable.clone()), cx);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let bytes = Arc::new(crate::video::synthetic_video());
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.apply_video_downloaded("clip".into(), bytes.clone(), cx)
            });
            ensure_video_poster("old", "clip".into(), None, Some(bytes), cx);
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
        let bytes = Arc::new(crate::video::synthetic_video());
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            ensure_video_poster("old", "clip".into(), None, Some(bytes.clone()), cx);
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
