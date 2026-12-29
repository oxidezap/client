//! Per-element render profiler, memory breakdown logger, and automatic
//! `< 70 MB` cache-pressure trimmer.

use portable_atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gpui::App;

use super::HooksRuntime;
use crate::stores;

const REPORT_INTERVAL: Duration = Duration::from_secs(5);
const SLOW_RENDER_WARN_MS: f64 = 12.0;
const IDLE_RENDER_WARN_COUNT: u64 = 60;
const GROWTH_WARN_BYTES: u64 = 8 * 1024 * 1024;
const RSS_GROWTH_TRIM_DELTA_BYTES: u64 = 30 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
#[repr(usize)]
pub enum ElementKind {
    WorkspaceScreen = 0,
    ChatListColumn = 1,
    ChatView = 2,
    ChannelsPage = 3,
    CommunitiesPage = 4,
    ArchivedPage = 5,
    CallsPage = 6,
    StatusPage = 7,
    StatusOverlay = 8,
    MediaModal = 9,
}

impl ElementKind {
    pub const COUNT: usize = 10;

    pub const ALL: [Self; Self::COUNT] = [
        Self::WorkspaceScreen,
        Self::ChatListColumn,
        Self::ChatView,
        Self::ChannelsPage,
        Self::CommunitiesPage,
        Self::ArchivedPage,
        Self::CallsPage,
        Self::StatusPage,
        Self::StatusOverlay,
        Self::MediaModal,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::WorkspaceScreen => "WorkspaceScreen",
            Self::ChatListColumn => "ChatListColumn",
            Self::ChatView => "ChatView",
            Self::ChannelsPage => "ChannelsPage",
            Self::CommunitiesPage => "CommunitiesPage",
            Self::ArchivedPage => "ArchivedPage",
            Self::CallsPage => "CallsPage",
            Self::StatusPage => "StatusPage",
            Self::StatusOverlay => "StatusOverlay",
            Self::MediaModal => "MediaModal",
        }
    }
}

static RENDER_COUNTS: [AtomicU64; ElementKind::COUNT] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];

static RENDER_MAX_US: [AtomicU64; ElementKind::COUNT] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];

static RENDER_TOTAL_US: [AtomicU64; ElementKind::COUNT] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];

static GPU_DROPS_INTERVAL: AtomicU64 = AtomicU64::new(0);
static GPU_DROPS_TOTAL: AtomicU64 = AtomicU64::new(0);

fn flush_gpu_drops(cx: &mut App) -> usize {
    let pending = crate::utils::drain_pending_gpu_drops();
    let count = pending.len();
    if count > 0 {
        for img in pending {
            cx.drop_image(img, None);
        }
        GPU_DROPS_INTERVAL.fetch_add(count as u64, Ordering::Relaxed);
        GPU_DROPS_TOTAL.fetch_add(count as u64, Ordering::Relaxed);
    }
    count
}

fn format_delta_mb(current: u64, baseline: Option<u64>) -> String {
    let Some(base) = baseline else {
        return String::new();
    };
    let delta_mb = (current as f64 - base as f64) / (1024.0 * 1024.0);
    format!("({delta_mb:+.1}MB)")
}

/// Drop guard placed at the top of an element's `render()` method.
pub struct ElementRenderGuard {
    kind: ElementKind,
    started: wacore::time::Instant,
}

impl ElementRenderGuard {
    #[inline]
    pub fn begin(kind: ElementKind) -> Self {
        Self {
            kind,
            started: wacore::time::Instant::now(),
        }
    }
}

impl Drop for ElementRenderGuard {
    fn drop(&mut self) {
        let elapsed_us = self.started.elapsed().as_micros().min(u64::MAX as u128) as u64;
        let idx = self.kind as usize;
        RENDER_COUNTS[idx].fetch_add(1, Ordering::Relaxed);
        RENDER_MAX_US[idx].fetch_max(elapsed_us, Ordering::Relaxed);
        RENDER_TOTAL_US[idx].fetch_add(elapsed_us, Ordering::Relaxed);
        let elapsed_ms = elapsed_us as f64 / 1000.0;
        if elapsed_ms > SLOW_RENDER_WARN_MS {
            log::warn!(
                "[perf:slow] element={} ms={elapsed_ms:.1}",
                self.kind.name()
            );
        }
    }
}

/// Start the 5-second memory & element-render telemetry hook, auto-trimmer,
/// and coalesced 80ms avatar/media decode epoch watcher.
pub fn start(cx: &mut App) {
    if cx.global::<HooksRuntime>().avatar_epoch_task.is_none() {
        let mut last_avatar_epoch = crate::session::avatar_cache_epoch();
        let mut last_photo_epoch = crate::utils::photo_cache_epoch();
        let epoch_task = cx.spawn(async move |cx| {
            loop {
                crate::platform::sleep(Duration::from_millis(150)).await;
                let cur_av = crate::session::avatar_cache_epoch();
                let cur_ph = crate::utils::photo_cache_epoch();
                cx.update(|cx| {
                    flush_gpu_drops(cx);
                    if cur_av != last_avatar_epoch || cur_ph != last_photo_epoch {
                        if cur_av != last_avatar_epoch {
                            last_avatar_epoch = cur_av;
                            stores::chats(cx).update(cx, |_, cx| cx.notify());
                        }
                        if cur_ph != last_photo_epoch {
                            last_photo_epoch = cur_ph;
                            stores::timeline(cx).update(cx, |_, cx| cx.notify());
                            if stores::status(cx).read(cx).viewer().is_some() {
                                stores::status(cx).update(cx, |_, cx| cx.notify());
                            }
                        }
                    }
                });
            }
        });
        cx.global_mut::<HooksRuntime>().avatar_epoch_task = Some(epoch_task);
    }

    if cx.global::<HooksRuntime>().perf_monitor_task.is_some() {
        return;
    }

    let task = cx.spawn(async move |cx| {
        let mut tick_count: u64 = 0;
        let mut baseline_rss_bytes: Option<u64> = None;
        let mut baseline_priv_bytes: Option<u64> = None;
        let mut prev_priv_bytes: Option<u64> = None;
        loop {
            crate::platform::sleep(REPORT_INTERVAL).await;
            tick_count = tick_count.saturating_add(1);
            cx.update(|cx| {
                flush_gpu_drops(cx);
                let proc_mem = crate::platform::memory::current_process_memory();
                let img_stats = crate::utils::decoded_image_cache_stats();
                let (ph_pending, ph_failed) = crate::utils::photo_decode_queue_stats();
                let (av_count, av_bytes) = crate::session::avatar_cache_stats();
                let (av_pending, av_failed) = crate::session::avatar_decode_queue_stats();
                let chats_stats = stores::chats(cx).read(cx).memory_stats();
                let tl_stats = stores::timeline(cx).read(cx).memory_stats();

                let mut render_summary = String::new();
                for kind in ElementKind::ALL {
                    let idx = kind as usize;
                    let count = RENDER_COUNTS[idx].swap(0, Ordering::Relaxed);
                    let max_us = RENDER_MAX_US[idx].swap(0, Ordering::Relaxed);
                    let total_us = RENDER_TOTAL_US[idx].swap(0, Ordering::Relaxed);
                    if count > 0 {
                        if !render_summary.is_empty() {
                            render_summary.push(' ');
                        }
                        let max_ms = max_us as f64 / 1000.0;
                        let avg_ms = (total_us as f64 / count as f64) / 1000.0;
                        render_summary.push_str(&format!(
                            "{}={count}({max_ms:.1}/{avg_ms:.1}ms)",
                            kind.name()
                        ));
                        if count > IDLE_RENDER_WARN_COUNT {
                            log::warn!(
                                "[perf:spin] element={} renders_5s={} max_ms={:.1}",
                                kind.name(),
                                count,
                                max_ms
                            );
                        }
                    }
                }
                if render_summary.is_empty() {
                    render_summary.push_str("idle");
                }

                let gpu_drops_interval = GPU_DROPS_INTERVAL.swap(0, Ordering::Relaxed);
                let gpu_drops_total = GPU_DROPS_TOTAL.load(Ordering::Relaxed);

                let (rss_bytes, priv_bytes) = match proc_mem {
                    Some(m) => (m.working_set_bytes, m.private_bytes),
                    None => (0, 0),
                };
                if tick_count == 2 && proc_mem.is_some() {
                    baseline_rss_bytes = Some(rss_bytes);
                    baseline_priv_bytes = Some(priv_bytes);
                }

                let rss_mb = rss_bytes as f64 / (1024.0 * 1024.0);
                let priv_mb = priv_bytes as f64 / (1024.0 * 1024.0);
                let rss_delta = format_delta_mb(rss_bytes, baseline_rss_bytes);
                let priv_delta = format_delta_mb(priv_bytes, baseline_priv_bytes);

                if let Some(prev) = prev_priv_bytes
                    && priv_bytes > prev.saturating_add(GROWTH_WARN_BYTES)
                {
                    let delta = (priv_bytes - prev) as f64 / (1024.0 * 1024.0);
                    log::warn!(
                        "[perf:growth] priv_delta=+{delta:.1}MB (priv={priv_mb:.1}MB rss={rss_mb:.1}MB) renders=[{render_summary}]"
                    );
                }
                if proc_mem.is_some() {
                    prev_priv_bytes = Some(priv_bytes);
                }

                log::info!(
                    "[perf] rss={rss_mb:.1}MB{rss_delta} priv={priv_mb:.1}MB{priv_delta} gpu_drops={gpu_drops_interval}/{gpu_drops_total} img_cache={}({:.2}MB h={} m={} e={} pq={ph_pending}/{ph_failed}) avatars={}({:.2}MB q={av_pending}/{av_failed}) chats={}/r={}/sm={}/i={} tl=chats:{}/msgs:{}/media:{}({:.2}MB)/vid:{}({:.2}MB)/aud:{}({:.2}MB)/posters:{} renders=[{render_summary}]",
                    img_stats.entries,
                    img_stats.bytes as f64 / (1024.0 * 1024.0),
                    img_stats.hits,
                    img_stats.misses,
                    img_stats.evictions,
                    av_count,
                    av_bytes as f64 / (1024.0 * 1024.0),
                    chats_stats.chats,
                    chats_stats.rosters,
                    chats_stats.shared_media_items,
                    chats_stats.chat_info,
                    tl_stats.chats,
                    tl_stats.messages,
                    tl_stats.dl_media_count,
                    tl_stats.dl_media_bytes as f64 / (1024.0 * 1024.0),
                    tl_stats.dl_video_count,
                    tl_stats.dl_video_bytes as f64 / (1024.0 * 1024.0),
                    tl_stats.dl_audio_count,
                    tl_stats.dl_audio_bytes as f64 / (1024.0 * 1024.0),
                    tl_stats.video_posters,
                );

                let cache_over_budget = img_stats.bytes > 10 * 1024 * 1024
                    || av_bytes > 3 * 1024 * 1024
                    || tl_stats.dl_media_bytes > 5 * 1024 * 1024
                    || tl_stats.chats > 10;
                let rss_growth_trim = baseline_rss_bytes
                    .is_some_and(|base| rss_bytes > base.saturating_add(RSS_GROWTH_TRIM_DELTA_BYTES))
                    && (img_stats.bytes > 6 * 1024 * 1024
                        || av_bytes > 2 * 1024 * 1024
                        || tl_stats.dl_media_bytes > 2 * 1024 * 1024
                        || tl_stats.dl_video_bytes > 0);

                if cache_over_budget || rss_growth_trim {
                    let img_ev = crate::utils::trim_decoded_image_cache(6 * 1024 * 1024);
                    let av_ev = crate::session::trim_avatar_cache(2 * 1024 * 1024, 128);
                    let tl_ev =
                        stores::timeline(cx).update(cx, |tl, cx| tl.trim_for_memory_pressure(cx));
                    let dropped = flush_gpu_drops(cx);
                    if img_ev > 0 || av_ev > 0 || tl_ev || dropped > 0 {
                        let reason = if cache_over_budget {
                            "cache_budget"
                        } else {
                            "rss_growth"
                        };
                        log::warn!(
                            "[perf:mem] reason={reason} rss={rss_mb:.1}MB{rss_delta} trimmed img_cache={img_ev} avatars={av_ev} tl_changed={tl_ev} gpu_dropped={dropped}"
                        );
                    }
                }
            });
        }
    });

    cx.global_mut::<HooksRuntime>().perf_monitor_task = Some(task);
}
