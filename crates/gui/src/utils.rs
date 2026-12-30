//! Shared utility functions for the WhatsApp UI

use chrono::{DateTime, Datelike as _, Local, Utc};
use gpui::ImageFormat;

/// How GPUI should decode these bytes, when they are a still picture at all.
///
/// `None` is the answer for everything that is not one, and it is a real
/// answer rather than a failure: a row's `data` is whatever can be *shown*
/// for it, and for a video that is a poster thumbnail right up until the file
/// itself is fetched — after which [`MediaContent::adopt_full_bytes`] puts
/// the MP4 in `data` and `video/mp4` beside it. Every surface that draws a
/// still asks here first, so the one that has a frame to draw instead falls
/// through to it.
///
/// [`MediaContent::adopt_full_bytes`]: oxidezap_core::MediaContent::adopt_full_bytes
pub fn mime_to_image_format(mime: &str) -> Option<ImageFormat> {
    // The type, without its parameters and without regard to case: both are
    // the sender's to choose (RFC 2045 §5.1), and `Image/JPEG` or
    // `image/jpeg; charset=binary` are the same photo as `image/jpeg`.
    // Compared rather than lowercased into a `String`, because this is asked
    // per row per frame.
    let essence = mime.split(';').next().unwrap_or(mime).trim();
    for (name, format) in [
        ("image/jpeg", ImageFormat::Jpeg),
        // image/jpg is non-standard but some senders emit it
        ("image/jpg", ImageFormat::Jpeg),
        ("image/png", ImageFormat::Png),
        ("image/gif", ImageFormat::Gif),
        ("image/webp", ImageFormat::Webp),
        ("image/bmp", ImageFormat::Bmp),
    ] {
        if essence.eq_ignore_ascii_case(name) {
            return Some(format);
        }
    }

    // A picture in a subtype we do not name. PNG is a guess, and one worth
    // making: the bytes claim to be an image, and GPUI sniffing them itself
    // is a better outcome than a row that draws nothing.
    if essence
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("image/"))
    {
        log::warn!("unrecognized image MIME type {mime}, falling back to PNG");
        return Some(ImageFormat::Png);
    }

    None
}

/// Whether a mute is still in force. The store keeps an expired
/// timestamp until something rewrites it, so presence alone is not
/// muted: every surface that offers mute/unmute or draws the badge
/// asks here, or the badge and the menu disagree once it lapses.
pub fn mute_active(muted_until: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    muted_until.is_some_and(|until| until > now)
}

fn weekday(day: chrono::Weekday, short: bool) -> &'static str {
    use crate::i18n::{Language, TextKey};
    let names = if short {
        [
            TextKey::Mon,
            TextKey::Tue,
            TextKey::Wed,
            TextKey::Thu,
            TextKey::Fri,
            TextKey::Sat,
            TextKey::Sun,
        ]
    } else {
        [
            TextKey::Monday,
            TextKey::Tuesday,
            TextKey::Wednesday,
            TextKey::Thursday,
            TextKey::Friday,
            TextKey::Saturday,
            TextKey::Sunday,
        ]
    };
    Language::current().text(names[day.num_days_from_monday() as usize])
}

/// Scale media dimensions to fit within `max_size` without upscaling, with a
/// ~50px floor on the short side. Both fit and floor are single uniform
/// factors so aspect ratio is always preserved; the floor yields to the
/// `max_size` cap, so a pathological ratio (e.g. 200x20) keeps its shape and
/// accepts a sub-50px short side instead of stretching or overflowing.
#[cfg_attr(not(test), allow(dead_code))]
pub fn scale_media_dimensions(width: u32, height: u32, max_size: f32) -> (f32, f32) {
    let w = width.max(1) as f32;
    let h = height.max(1) as f32;
    let fit = (max_size / w).min(max_size / h).min(1.0);
    let floor = 50.0 / (w.min(h) * fit);
    let cap = (max_size / (w.max(h) * fit)).max(1.0);
    let scale = fit * floor.clamp(1.0, cap);
    (w * scale, h * scale)
}

/// Scale media dimensions to follow natural size while staying strictly inside
/// `(max_width, max_height)`. Preserves aspect ratio and applies a ~64px short-
/// side floor that yields whenever a bound would be exceeded.
pub fn scale_media_dimensions_in_bounds(
    width: u32,
    height: u32,
    max_width: f32,
    max_height: f32,
) -> (f32, f32) {
    let w = width.max(1) as f32;
    let h = height.max(1) as f32;
    let max_w = max_width.max(64.0);
    let max_h = max_height.max(64.0);
    let fit = (max_w / w).min(max_h / h).min(1.0);
    let floor = 64.0 / (w.min(h) * fit);
    let cap = (max_w / (w * fit)).min(max_h / (h * fit)).max(1.0);
    let scale = fit * floor.clamp(1.0, cap);
    ((w * scale).min(max_w), (h * scale).min(max_h))
}

/// How a timestamp reads in a conversation list.
///
/// The list answers "when", not "exactly when": today only needs a clock,
/// this week only needs a weekday, and anything older needs a date. Spelling
/// out a full date on every row would make the column unscannable.
pub fn format_list_time(timestamp: &DateTime<Utc>) -> String {
    let local: DateTime<Local> = timestamp.with_timezone(&Local);
    let today = oxidezap_core::time::now_utc()
        .with_timezone(&Local)
        .date_naive();
    let date = local.date_naive();

    match (today - date).num_days() {
        0 => local.format("%H:%M").to_string(),
        1 => crate::tr!(Yesterday).to_string(),
        // Inside the last week a weekday is both shorter and easier to place
        // than a date.
        2..=6 => weekday(local.weekday(), true).to_owned(),
        _ => local.format("%d/%m/%Y").to_string(),
    }
}

/// When a status update was posted.
///
/// Always with a clock time, unlike a chat row: a status lives 24 hours, so
/// every one of them is either today or yesterday and "Yesterday" on its own
/// narrows it to nothing. The one that matters is how long is left, and that
/// is what the hour tells you.
pub fn format_status_time(timestamp: &DateTime<Utc>) -> String {
    let local: DateTime<Local> = timestamp.with_timezone(&Local);
    let today = oxidezap_core::time::now_utc()
        .with_timezone(&Local)
        .date_naive();

    match (today - local.date_naive()).num_days() {
        0 => local.format(crate::tr!(TodayAtHM)).to_string(),
        1 => local.format(crate::tr!(YesterdayAtHM)).to_string(),
        _ => local.format(crate::tr!(DMYAtHM)).to_string(),
    }
}

/// The heading over a group of messages sent on the same day.
pub fn format_date_divider(timestamp: &DateTime<Utc>) -> String {
    let local: DateTime<Local> = timestamp.with_timezone(&Local);
    let today = oxidezap_core::time::now_utc()
        .with_timezone(&Local)
        .date_naive();

    match (today - local.date_naive()).num_days() {
        0 => crate::tr!(Today).to_string(),
        1 => crate::tr!(YesterdayText).to_string(),
        2..=6 => weekday(local.weekday(), false).to_uppercase(),
        _ => local
            .format(match crate::i18n::Language::current() {
                crate::i18n::Language::English => "%d %b %Y",
                crate::i18n::Language::Portuguese | crate::i18n::Language::Spanish => "%d/%m/%Y",
            })
            .to_string()
            .to_uppercase(),
    }
}

/// Whether two messages fall on different local days, and so need a divider
/// between them.
pub fn crosses_day(previous: &DateTime<Utc>, current: &DateTime<Utc>) -> bool {
    previous.with_timezone(&Local).date_naive() != current.with_timezone(&Local).date_naive()
}

/// Format a UTC timestamp as local time (HH:MM format).
///
/// Converts from UTC to the system's local timezone before formatting.
/// This ensures timestamps are displayed correctly regardless of where
/// the user is located.
pub fn format_time_local(timestamp: &DateTime<Utc>) -> String {
    let local: DateTime<Local> = timestamp.with_timezone(&Local);
    local.format("%H:%M").to_string()
}

/// Longest a person's name may be where one is drawn.
///
/// A push name is whatever the peer typed and the wire carries it whole. It
/// reaches the sidebar's preview line and the call card's pill, and both are
/// laid out around it: a three-hundred-character name turns the sidebar row
/// into nothing but the name, with the preview squeezed to zero, and pushes
/// the call card off the left edge of the window with its drag handle. Sixty
/// four is far past any name anybody chooses and short enough that the
/// layout still owns the row.
const MAX_NAME_CHARS: usize = 64;

/// A name at a length a layout can hold.
///
/// Counted in `chars`, never in bytes: a name is somebody's, most of the
/// world's are not ASCII, and cutting a UTF-8 sequence in half panics.
/// Truncated here rather than only in the component, because the string is
/// also measured, compared and put in tooltips.
#[must_use]
pub fn capped_name(name: &str) -> String {
    let mut chars = name.chars();
    let head: String = chars.by_ref().take(MAX_NAME_CHARS).collect();
    if chars.next().is_none() {
        head
    } else {
        format!("{head}\u{2026}")
    }
}

/// A byte count as a person reads one.
///
/// MiB rather than MB, because every ceiling this is used on is a power of
/// two and the two units are not the same: 64 MiB printed as "64.0 MB"
/// understates itself by three megabytes, which matters exactly when somebody
/// is reading the number to decide whether a file will fit.
///
/// Here rather than beside either caller, because both the sentence at the
/// file chooser and the one on a refused send are read by the same person and
/// must not disagree about what the limit is.
pub fn format_size(bytes: u64) -> String {
    #[expect(
        clippy::cast_precision_loss,
        reason = "a figure printed to one decimal place; the exact byte count is not the point"
    )]
    let mib = bytes as f64 / (1024.0 * 1024.0);
    format!("{mib:.1} MiB")
}

/// Human-friendly file size label (`B`, `KB`, `MB`, `GB`) so small documents
/// never display as `0.0 MiB`.
pub fn format_file_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    const GB: u64 = 1024 * MB;
    if bytes < KB {
        format!("{bytes} B")
    } else if bytes < MB {
        let kb = bytes.saturating_add(KB / 2) / KB;
        format!("{} KB", kb.max(1))
    } else if bytes < GB {
        #[expect(
            clippy::cast_precision_loss,
            reason = "a figure printed to one decimal place; the exact byte count is not the point"
        )]
        let mb = bytes as f64 / MB as f64;
        if mb >= 10.0 {
            format!("{mb:.0} MB")
        } else {
            format!("{mb:.1} MB")
        }
    } else {
        #[expect(
            clippy::cast_precision_loss,
            reason = "a figure printed to two decimal places; the exact byte count is not the point"
        )]
        let gb = bytes as f64 / GB as f64;
        format!("{gb:.2} GB")
    }
}

/// Whether `haystack` contains `needle`, ignoring case, without allocating.
///
/// `needle` must already be lowercase — the search box lowercases what was
/// typed once, when it is typed. The haystack is what cannot be prepared:
/// it is a chat's name and JID, and the sidebar asks this of every chat it
/// holds on every frame. `to_lowercase()` there is two `String`s per chat per
/// frame for a question whose answer is almost always "no" by the second
/// character.
///
/// Case folding is per character, which is what `char::to_lowercase` does and
/// is very slightly less than `str::to_lowercase` promises: Greek final sigma
/// is decided by its position in the word, and this cannot see the word. A
/// search box is the right place to spend that.
pub fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.char_indices().any(|(at, _)| {
        let mut want = needle.chars();
        let mut have = haystack[at..].chars().flat_map(char::to_lowercase);
        loop {
            match (want.next(), have.next()) {
                // Every character of the needle matched.
                (None, _) => return true,
                // The haystack ran out first.
                (Some(_), None) => return false,
                (Some(w), Some(h)) if w != h => return false,
                _ => {}
            }
        }
    })
}

#[cfg(test)]
mod tests {
    /// A push name is whatever the peer typed and the wire carries it whole:
    /// three hundred characters turned the sidebar row into nothing but the
    /// name, with the preview squeezed to zero and the message gone from the
    /// list, and pushed the call card's pill off the left of the window.
    #[test]
    fn a_name_from_the_peer_cannot_be_any_length() {
        let flood = "a".repeat(300);
        let capped = super::capped_name(&flood);
        assert_eq!(capped.chars().count(), super::MAX_NAME_CHARS + 1);
        assert!(capped.ends_with('\u{2026}'));

        // An ordinary name is handed back exactly as it was.
        assert_eq!(super::capped_name("Ana Souza"), "Ana Souza");
    }

    /// Counted in characters, never in bytes: most of the world's names are
    /// not ASCII, and cutting a UTF-8 sequence in half panics.
    #[test]
    fn a_name_is_cut_between_characters() {
        let accented = "á".repeat(super::MAX_NAME_CHARS + 10);
        let capped = super::capped_name(&accented);
        assert_eq!(capped.chars().count(), super::MAX_NAME_CHARS + 1);
        // Emoji are several bytes and one character each.
        let emoji = "🇧🇷".repeat(super::MAX_NAME_CHARS);
        assert!(super::capped_name(&emoji).chars().count() <= super::MAX_NAME_CHARS + 1);
    }

    use super::{mime_to_image_format, mute_active, scale_media_dimensions};

    #[test]
    fn an_expired_mute_is_not_a_mute() {
        let now = chrono::DateTime::from_timestamp_millis(1_000).unwrap();
        let at = |ms| chrono::DateTime::from_timestamp_millis(ms);
        assert!(!mute_active(None, now));
        assert!(!mute_active(at(999), now));
        assert!(!mute_active(at(1_000), now));
        assert!(mute_active(at(1_001), now));
        assert!(mute_active(
            Some(chrono::DateTime::<chrono::Utc>::MAX_UTC),
            now
        ));
    }
    use gpui::ImageFormat;

    #[test]
    fn names_the_formats_senders_actually_use() {
        assert_eq!(mime_to_image_format("image/jpeg"), Some(ImageFormat::Jpeg));
        // Non-standard, and emitted anyway.
        assert_eq!(mime_to_image_format("image/jpg"), Some(ImageFormat::Jpeg));
        assert_eq!(mime_to_image_format("image/webp"), Some(ImageFormat::Webp));
    }

    #[test]
    fn guesses_only_within_images() {
        assert_eq!(mime_to_image_format("image/avif"), Some(ImageFormat::Png));
    }

    /// Case and parameters are the sender's to choose, and neither changes
    /// what the bytes are.
    #[test]
    fn the_type_is_read_as_the_sender_may_spell_it() {
        assert_eq!(mime_to_image_format("Image/JPEG"), Some(ImageFormat::Jpeg));
        assert_eq!(
            mime_to_image_format("image/webp; charset=binary"),
            Some(ImageFormat::Webp)
        );
        assert_eq!(mime_to_image_format("IMAGE/AVIF"), Some(ImageFormat::Png));
        assert_eq!(mime_to_image_format("Video/MP4"), None);
    }

    #[test]
    fn a_video_is_not_a_still() {
        // What a status posted as a photo with music arrives as: an MP4 with
        // two keyframes. Decoding it as a picture is a guess that can only
        // draw nothing, and the surfaces that ask have a frame to draw.
        assert_eq!(mime_to_image_format("video/mp4"), None);
        assert_eq!(mime_to_image_format("audio/ogg; codecs=opus"), None);
        assert_eq!(mime_to_image_format("application/pdf"), None);
    }

    fn assert_close(actual: (f32, f32), expected: (f32, f32)) {
        assert!(
            (actual.0 - expected.0).abs() < 0.01 && (actual.1 - expected.1).abs() < 0.01,
            "{actual:?} != {expected:?}"
        );
    }

    #[test]
    fn shrinks_large_media_uniformly() {
        assert_close(scale_media_dimensions(4000, 3000, 300.0), (300.0, 225.0));
    }

    #[test]
    fn floors_tiny_media_uniformly() {
        assert_close(scale_media_dimensions(10, 10, 300.0), (50.0, 50.0));
    }

    #[test]
    fn extreme_ratio_keeps_shape_and_respects_cap() {
        // 10:1 stays 10:1; the floor grow stops at max_size instead of
        // stretching only the short side (the old per-axis behavior).
        assert_close(scale_media_dimensions(200, 20, 300.0), (300.0, 30.0));
    }
}

/// Cap animated WebP decoding so stickers stay compact in memory & GPU atlas.
const MAX_ANIMATED_WEBP_FRAMES: usize = 48;
const MAX_ANIMATED_WEBP_EDGE: u32 = 192;
const MAX_ANIMATED_WEBP_SCAN_FRAMES: usize = 240;
const MAX_ANIMATED_WEBP_CANVAS: u32 = 1024;

/// Cap static photos decoded into `RenderImage` so inline photos stay ≤ 1.0 MiB,
/// sidebar previews stay ≤ 16 KiB, and full-screen viewers stay sharp at 896px.
const MAX_STATIC_PHOTO_EDGE: u32 = 512;
const MAX_PREVIEW_PHOTO_EDGE: u32 = 64;
const MAX_HD_PHOTO_EDGE: u32 = 896;
const MAX_MODAL_THUMB_EDGE: u32 = 512;
const MAX_ORIGINAL_PHOTO_EDGE: u32 = 2048;

/// Hard budget for the global decoded photo/sticker LRU cache.
const MAX_DECODED_CACHE_BYTES: u64 = oxidezap_core::DECODED_IMAGE_BUDGET_BYTES;
const MAX_DECODED_CACHE_ENTRIES: usize = 32;

const PREVIEW_MODE_SALT: u64 = 0x5052_4556_0000_0001;
const HD_MODE_SALT: u64 = 0x4844_0000_0000_0002;

static PHOTO_CACHE_EPOCH: portable_atomic::AtomicU64 = portable_atomic::AtomicU64::new(0);

#[cfg(not(target_family = "wasm"))]
static PENDING_PHOTO_DECODES: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashSet<u64>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

#[cfg(not(target_family = "wasm"))]
static FAILED_PHOTO_DECODES: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<u64>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

/// Monotonic counter bumped whenever the background photo decoder inserts a new entry.
pub fn photo_cache_epoch() -> u64 {
    PHOTO_CACHE_EPOCH.load(portable_atomic::Ordering::Relaxed)
}

/// Queue counts `(pending, failed)` for the background photo decoder.
pub fn photo_decode_queue_stats() -> (usize, usize) {
    #[cfg(not(target_family = "wasm"))]
    {
        let pending = PENDING_PHOTO_DECODES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len();
        let failed = FAILED_PHOTO_DECODES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len();
        (pending, failed)
    }
    #[cfg(target_family = "wasm")]
    {
        (0, 0)
    }
}

/// Queue of evicted `RenderImage`s waiting to be dropped from the GPU atlas on the UI thread.
static PENDING_GPU_DROPS: std::sync::LazyLock<
    std::sync::Mutex<Vec<std::sync::Arc<gpui::RenderImage>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(Vec::new()));

/// Enqueue a `RenderImage` for deferred `cx.drop_image(...)` on the UI thread.
pub fn queue_gpu_drop(image: std::sync::Arc<gpui::RenderImage>) {
    PENDING_GPU_DROPS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(image);
}

/// Drain all queued `RenderImage`s so the UI thread can drop them from the GPU atlas.
pub fn drain_pending_gpu_drops() -> Vec<std::sync::Arc<gpui::RenderImage>> {
    let mut queue = PENDING_GPU_DROPS.lock().unwrap_or_else(|e| e.into_inner());
    std::mem::take(&mut *queue)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DecodedCacheStats {
    pub entries: usize,
    pub bytes: u64,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
}

#[derive(Clone)]
enum CachedImageSource {
    Image(std::sync::Arc<gpui::Image>),
    Render(std::sync::Arc<gpui::RenderImage>),
}

impl CachedImageSource {
    fn to_gpui(&self) -> gpui::ImageSource {
        match self {
            Self::Image(img) => gpui::ImageSource::Image(img.clone()),
            Self::Render(img) => gpui::ImageSource::Render(img.clone()),
        }
    }
}

struct CachedImageEntry {
    source: CachedImageSource,
    bytes: u64,
}

#[derive(Default)]
struct DecodedImageCache {
    entries: indexmap::IndexMap<u64, CachedImageEntry>,
    total_bytes: u64,
    hits: u64,
    misses: u64,
    evictions: u64,
}

static DECODED_IMAGE_CACHE: std::sync::LazyLock<std::sync::Mutex<DecodedImageCache>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(DecodedImageCache::default()));

/// Fast deterministic content key combining byte length + FNV-1a sampling.
fn hash_image_bytes(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |h: &mut u64, slice: &[u8]| {
        for &b in slice {
            *h ^= u64::from(b);
            *h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    mix(&mut h, &(bytes.len() as u64).to_le_bytes());
    if bytes.len() <= 24 * 1024 {
        mix(&mut h, bytes);
    } else {
        let mid = bytes.len() / 2;
        mix(&mut h, &bytes[..8 * 1024]);
        mix(&mut h, &bytes[mid - 4 * 1024..mid + 4 * 1024]);
        mix(&mut h, &bytes[bytes.len() - 8 * 1024..]);
    }
    h
}

/// Snapshot current global decoded image cache usage & hit/miss counters.
pub fn decoded_image_cache_stats() -> DecodedCacheStats {
    let cache = DECODED_IMAGE_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    DecodedCacheStats {
        entries: cache.entries.len(),
        bytes: cache.total_bytes,
        hits: cache.hits,
        misses: cache.misses,
        evictions: cache.evictions,
    }
}

/// Inspect an existing thumbnail without scheduling a decode or changing LRU order.
pub(crate) fn cached_photo_buffer(bytes: &[u8]) -> Option<gpui::ImageSource> {
    let key = hash_image_bytes(bytes);
    DECODED_IMAGE_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entries
        .get(&key)
        .map(|entry| entry.source.to_gpui())
}

#[cfg(all(test, not(target_family = "wasm")))]
pub(crate) fn photo_decode_started(bytes: &[u8]) -> bool {
    PENDING_PHOTO_DECODES
        .lock()
        .unwrap()
        .contains(&hash_image_bytes(bytes))
        || cached_photo_buffer(bytes).is_some()
}

/// Evict oldest LRU entries until the decoded image cache is at or below `target_bytes`.
pub fn trim_decoded_image_cache(target_bytes: u64) -> usize {
    let mut cache = DECODED_IMAGE_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut removed = 0usize;
    while cache.total_bytes > target_bytes || (target_bytes == 0 && !cache.entries.is_empty()) {
        let Some((_, entry)) = cache.entries.shift_remove_index(0) else {
            break;
        };
        cache.total_bytes = cache.total_bytes.saturating_sub(entry.bytes);
        cache.evictions = cache.evictions.saturating_add(1);
        if let CachedImageSource::Render(img) = entry.source {
            queue_gpu_drop(img);
        }
        removed += 1;
    }
    removed
}

// image::AnimationDecoder exposes a streaming iterator without a frame count.
// Walk only the outer RIFF chunks so the first frame already has the right cadence.
fn webp_frame_count(bytes: &[u8]) -> Option<usize> {
    let size = u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?) as usize;
    let mut chunks = bytes.get(12..8usize.checked_add(size)?)?;
    let mut count = 0;
    while !chunks.is_empty() && count < MAX_ANIMATED_WEBP_SCAN_FRAMES {
        let (header, rest) = chunks.split_at_checked(8)?;
        let len = u32::from_le_bytes(header[4..].try_into().ok()?) as usize;
        chunks = rest.get(len.checked_add(len % 2)?..)?;
        count += usize::from(&header[..4] == b"ANMF");
    }
    Some(count)
}

fn sticker_dimensions(w: u32, h: u32, edge: u32, frames: usize) -> (u32, u32) {
    // Two square 48-frame stickers at 192px would evict each other on every paint.
    let pixels = MAX_DECODED_CACHE_BYTES / 4 / 4 / frames.max(1) as u64;
    let scale = (edge as f64 / f64::from(w.max(h)))
        .min(1.0)
        .min((pixels as f64 / f64::from(w * h)).sqrt());
    (
        ((f64::from(w) * scale) as u32).max(1),
        ((f64::from(h) * scale) as u32).max(1),
    )
}

/// Composite every frame, keeping at most 48 evenly spaced samples. Delays
/// of discarded frames belong to the preceding retained frame.
pub fn decode_animated_webp(bytes: &[u8]) -> Option<std::sync::Arc<gpui::RenderImage>> {
    animated_webp(bytes, MAX_ANIMATED_WEBP_EDGE, MAX_ANIMATED_WEBP_FRAMES)
}

pub(crate) fn animated_webp(
    bytes: &[u8],
    edge: u32,
    frames: usize,
) -> Option<std::sync::Arc<gpui::RenderImage>> {
    use image::{AnimationDecoder as _, ImageDecoder as _};

    if bytes.get(8..12)? != b"WEBP" {
        return None;
    }
    let mut decoder = image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(bytes)).ok()?;
    let (w, h) = decoder.dimensions();
    if !decoder.has_animation() || w.max(h) > MAX_ANIMATED_WEBP_CANVAS {
        return None;
    }
    decoder.set_background_color(image::Rgba([0; 4])).ok()?;
    let count = webp_frame_count(bytes)?;
    let kept = count.min(MAX_ANIMATED_WEBP_FRAMES).min(frames);
    let edge = edge.min(MAX_ANIMATED_WEBP_EDGE);
    let mut frames = smallvec::SmallVec::<[image::Frame; 1]>::new();
    let (nw, nh) = sticker_dimensions(w, h, edge, kept);
    let mut source = decoder.into_frames();
    for i in 0..kept {
        let frame = source.next()?.ok()?;
        let mut delay = frame.delay().numer_denom_ms().0.max(1);
        let buf = frame.into_buffer();
        let mut out = if (nw, nh) != (w, h) {
            image::imageops::resize(&buf, nw, nh, image::imageops::FilterType::Triangle)
        } else {
            buf
        };
        for pixel in out.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        for _ in i * count / kept + 1..(i + 1) * count / kept {
            let next = source.next()?.ok()?;
            delay = delay.saturating_add(next.delay().numer_denom_ms().0.max(1));
        }
        frames.push(image::Frame::from_parts(
            out,
            0,
            0,
            image::Delay::from_numer_denom_ms(delay, 1),
        ));
    }
    (!frames.is_empty()).then(|| std::sync::Arc::new(gpui::RenderImage::new(frames)))
}

/// Decode only the first frame of an animated WebP for static previews/avatars.
pub(crate) fn decode_first_webp_frame(
    bytes: &[u8],
    max_edge: u32,
) -> Option<(std::sync::Arc<gpui::RenderImage>, u64)> {
    use image::codecs::webp::WebPDecoder;
    use image::{AnimationDecoder as _, ImageDecoder as _};

    if bytes.len() < 12 || !bytes.starts_with(b"RIFF") || &bytes[8..12] != b"WEBP" {
        return None;
    }
    let decoder = WebPDecoder::new(std::io::Cursor::new(bytes)).ok()?;
    if !decoder.has_animation()
        || decoder.dimensions().0.max(decoder.dimensions().1) > MAX_ANIMATED_WEBP_CANVAS
    {
        return None;
    }
    let frame = decoder.into_frames().next()?.ok()?;
    let buf = frame.into_buffer();
    let (w, h) = buf.dimensions();
    let mut out = if w > max_edge || h > max_edge {
        let scale = (max_edge as f32 / w.max(h) as f32).min(1.0);
        let nw = ((w as f32 * scale).round() as u32).max(1);
        let nh = ((h as f32 * scale).round() as u32).max(1);
        image::imageops::resize(&buf, nw, nh, image::imageops::FilterType::Triangle)
    } else {
        buf
    };
    let (nw, nh) = out.dimensions();
    let cost_bytes = u64::from(nw).checked_mul(u64::from(nh))?.checked_mul(4)?;
    for pixel in out.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some((
        std::sync::Arc::new(gpui::RenderImage::new(smallvec::smallvec![
            image::Frame::new(out)
        ])),
        cost_bytes,
    ))
}

/// Decode a static image (`PNG`, `JPEG`, `WebP`, `GIF`) into a bounded BGRA
/// [`gpui::RenderImage`] so evicted photos can be retired from the GPU atlas.
fn decode_static_photo(
    bytes: &[u8],
    max_edge: u32,
) -> Option<(std::sync::Arc<gpui::RenderImage>, u64)> {
    if let Some(first) = decode_first_webp_frame(bytes, max_edge) {
        return Some(first);
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let (w, h) = (image.width(), image.height());
    let mut out = if w > max_edge || h > max_edge {
        let scale = (max_edge as f32 / w.max(h) as f32).min(1.0);
        let nw = ((w as f32 * scale).round() as u32).max(1);
        let nh = ((h as f32 * scale).round() as u32).max(1);
        image::imageops::resize(
            &image.to_rgba8(),
            nw,
            nh,
            image::imageops::FilterType::Triangle,
        )
    } else {
        image.to_rgba8()
    };
    let (nw, nh) = out.dimensions();
    let cost_bytes = u64::from(nw).checked_mul(u64::from(nh))?.checked_mul(4)?;
    // GPUI's RenderImage expects BGRA pixels.
    for pixel in out.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some((
        std::sync::Arc::new(gpui::RenderImage::new(smallvec::smallvec![
            image::Frame::new(out)
        ])),
        cost_bytes,
    ))
}

fn decode_photo_sync(
    bytes: &[u8],
    max_edge: u32,
    allow_animation: bool,
) -> Option<(CachedImageSource, u64)> {
    match image::guess_format(bytes).ok()? {
        image::ImageFormat::WebP => {
            if allow_animation
                && let Some(animated) = animated_webp(bytes, max_edge, MAX_ANIMATED_WEBP_FRAMES)
            {
                let sz = animated.size(0);
                let approx = (animated.frame_count().max(1) as u64)
                    .saturating_mul(u64::from(sz.width.0.max(1) as u32))
                    .saturating_mul(u64::from(sz.height.0.max(1) as u32))
                    .saturating_mul(4);
                Some((CachedImageSource::Render(animated), approx))
            } else {
                let (render_img, cost) = decode_static_photo(bytes, max_edge)?;
                Some((CachedImageSource::Render(render_img), cost))
            }
        }
        image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::Gif => {
            let (render_img, cost) = decode_static_photo(bytes, max_edge)?;
            Some((CachedImageSource::Render(render_img), cost))
        }
        _ => None,
    }
}

/// The picker shows a still. Full animations belong to the conversation.
pub(crate) fn sticker_preview(bytes: &[u8]) -> Option<std::sync::Arc<gpui::RenderImage>> {
    decode_static_photo(bytes, 112).map(|(image, _)| image)
}

/// Static thumbnail (max 512px) for Media Modal grid tiles, decoded off-thread
/// without evicting the 32-entry chat bubble photo cache.
pub(crate) fn media_modal_thumb(bytes: &[u8]) -> Option<std::sync::Arc<gpui::RenderImage>> {
    decode_static_photo(bytes, MAX_MODAL_THUMB_EDGE).map(|(image, _)| image)
}

/// High/original-quality photo decode (up to 2048px) for the Media Viewer lightbox.
pub(crate) fn original_photo(bytes: &[u8]) -> Option<std::sync::Arc<gpui::RenderImage>> {
    decode_static_photo(bytes, MAX_ORIGINAL_PHOTO_EDGE).map(|(image, _)| image)
}

pub(crate) fn status_photo(bytes: &[u8]) -> Option<std::sync::Arc<gpui::RenderImage>> {
    decode_static_photo(bytes, MAX_HD_PHOTO_EDGE).map(|(image, _)| image)
}

pub(crate) fn decodable_preview(bytes: &[u8]) -> bool {
    decode_static_photo(bytes, MAX_STATIC_PHOTO_EDGE).is_some()
}

fn insert_decoded_photo(key: u64, source: CachedImageSource, cost_bytes: u64) -> gpui::ImageSource {
    let out = source.to_gpui();
    let mut cache = DECODED_IMAGE_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    cache.misses = cache.misses.saturating_add(1);
    if let Some(old) = cache.entries.shift_remove(&key) {
        cache.total_bytes = cache.total_bytes.saturating_sub(old.bytes);
        if let CachedImageSource::Render(img) = old.source {
            queue_gpu_drop(img);
        }
    }
    cache.total_bytes = cache.total_bytes.saturating_add(cost_bytes);
    cache.entries.insert(
        key,
        CachedImageEntry {
            source,
            bytes: cost_bytes,
        },
    );
    while cache.total_bytes > MAX_DECODED_CACHE_BYTES
        || cache.entries.len() > MAX_DECODED_CACHE_ENTRIES
    {
        let Some((_, entry)) = cache.entries.shift_remove_index(0) else {
            break;
        };
        cache.total_bytes = cache.total_bytes.saturating_sub(entry.bytes);
        cache.evictions = cache.evictions.saturating_add(1);
        if let CachedImageSource::Render(img) = entry.source {
            queue_gpu_drop(img);
        }
    }
    PHOTO_CACHE_EPOCH.fetch_add(1, portable_atomic::Ordering::Relaxed);
    out
}

#[cfg(not(target_family = "wasm"))]
fn enqueue_photo_decode(
    key: u64,
    max_edge: u32,
    allow_animation: bool,
    bytes: std::borrow::Cow<'_, [u8]>,
) {
    if FAILED_PHOTO_DECODES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&key)
    {
        return;
    }
    let inserted = PENDING_PHOTO_DECODES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key);
    if !inserted {
        return;
    }
    type Job = (u64, u32, bool, Vec<u8>);
    static TX: std::sync::OnceLock<std::sync::mpsc::Sender<Job>> = std::sync::OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<Job>();
        let _ = std::thread::Builder::new()
            .name("oxidezap-photo-decode".to_string())
            .spawn(move || {
                while let Ok((k, edge, anim, raw)) = rx.recv() {
                    if let Some((source, cost_bytes)) = decode_photo_sync(&raw, edge, anim) {
                        let _ = insert_decoded_photo(k, source, cost_bytes);
                    } else {
                        let mut failed = FAILED_PHOTO_DECODES
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        if failed.len() > 256 {
                            failed.clear();
                        }
                        failed.insert(k);
                    }
                    PENDING_PHOTO_DECODES
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&k);
                }
            });
        tx
    });
    if tx
        .send((key, max_edge, allow_animation, bytes.into_owned()))
        .is_err()
    {
        PENDING_PHOTO_DECODES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
    }
}

fn decode_photo_buffer_with_mode(
    bytes: &[u8],
    max_edge: u32,
    allow_animation: bool,
    mode_salt: u64,
) -> Option<gpui::ImageSource> {
    if bytes.is_empty() {
        return None;
    }
    let key = hash_image_bytes(bytes) ^ mode_salt;
    decode_cached(key, max_edge, allow_animation, || {
        Some(std::borrow::Cow::Borrowed(bytes))
    })
}

fn decode_cached<'a>(
    key: u64,
    max_edge: u32,
    allow_animation: bool,
    load: impl FnOnce() -> Option<std::borrow::Cow<'a, [u8]>>,
) -> Option<gpui::ImageSource> {
    {
        let mut cache = DECODED_IMAGE_CACHE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = cache.entries.shift_remove(&key) {
            let source = entry.source.to_gpui();
            cache.entries.insert(key, entry);
            cache.hits = cache.hits.saturating_add(1);
            return Some(source);
        }
    }

    let bytes = load()?;
    #[cfg(not(target_family = "wasm"))]
    {
        // Never block the UI thread: enqueue decode and let the epoch watcher repaint.
        enqueue_photo_decode(key, max_edge, allow_animation, bytes);
        None
    }

    #[cfg(target_family = "wasm")]
    {
        let (source, cost_bytes) = decode_photo_sync(&bytes, max_edge, allow_animation)?;
        Some(insert_decoded_photo(key, source, cost_bytes))
    }
}

/// Synchronously decode and cache `bytes` into `DECODED_IMAGE_CACHE` so the UI
/// thread hits the warm cache immediately when the download completes.
/// Call only from a background thread (`cx.background_spawn`).
pub fn predecode_photo_buffer_sync(bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    let key = hash_image_bytes(bytes);
    let already = DECODED_IMAGE_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entries
        .contains_key(&key);
    if already {
        return;
    }
    if let Some((source, cost_bytes)) = decode_photo_sync(bytes, MAX_STATIC_PHOTO_EDGE, true) {
        let _ = insert_decoded_photo(key, source, cost_bytes);
    }
}

/// Convert raw encoded image bytes (`PNG`, `JPEG`, `WebP`, `GIF`) into a cached
/// GPUI [`gpui::ImageSource`] (max 512px) decoded off-thread on native targets.
pub fn decode_photo_buffer(bytes: &[u8]) -> Option<gpui::ImageSource> {
    decode_photo_buffer_with_mode(bytes, MAX_STATIC_PHOTO_EDGE, true, 0)
}

pub(crate) fn reaction_image(encoded: &str) -> Option<(u64, gpui::ImageSource)> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    encoded.hash(&mut hash);
    let key = hash.finish();
    let image = decode_cached(key, MAX_PREVIEW_PHOTO_EDGE, true, || {
        oxidezap_core::base64::decode(encoded).map(std::borrow::Cow::Owned)
    })?;
    Some((key, image))
}

/// Static 64px preview variant for sidebar rows (never animates).
pub fn decode_photo_buffer_preview(bytes: &[u8]) -> Option<gpui::ImageSource> {
    decode_photo_buffer_with_mode(bytes, MAX_PREVIEW_PHOTO_EDGE, false, PREVIEW_MODE_SALT)
}

/// Higher-resolution variant (max 896px) for full-screen media & status viewers.
pub fn decode_photo_buffer_hd(bytes: &[u8]) -> Option<gpui::ImageSource> {
    decode_photo_buffer_with_mode(bytes, MAX_HD_PHOTO_EDGE, true, HD_MODE_SALT)
}

#[cfg(test)]
pub(crate) mod animated_webp_tests {
    use super::{decode_animated_webp, decode_photo_buffer};

    pub(crate) fn animation(frame_count: usize) -> Vec<u8> {
        fn chunk(target: &mut Vec<u8>, name: &[u8; 4], payload: &[u8]) {
            target.extend(name);
            target.extend((payload.len() as u32).to_le_bytes());
            target.extend(payload);
            if !payload.len().is_multiple_of(2) {
                target.push(0);
            }
        }
        let img = image::RgbaImage::from_pixel(240, 4, image::Rgba([255, 0, 0, 255]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut bytes, image::ImageFormat::WebP)
            .unwrap();
        let mut body = b"WEBP".to_vec();
        chunk(&mut body, b"VP8X", &[18, 0, 0, 0, 239, 0, 0, 3, 0, 0]);
        chunk(&mut body, b"ANIM", &[0; 6]);
        for i in 0..frame_count {
            let mut frame = vec![0; 6];
            frame.extend([239, 0, 0, 3, 0, 0, 25 + (i % 2) as u8, 0, 0, 0]);
            frame.extend(&bytes.get_ref()[12..]);
            chunk(&mut body, b"ANMF", &frame);
        }
        let mut raw = Vec::new();
        chunk(&mut raw, b"RIFF", &body);
        raw
    }

    #[test]
    fn sticker_dimensions_bound_each_animation_without_skipping_frames() {
        assert_eq!(super::sticker_dimensions(512, 512, 192, 20), (192, 192));
        assert_eq!(super::sticker_dimensions(512, 512, 192, 48), (128, 128));
        assert_eq!(super::sticker_dimensions(512, 512, 64, 48), (64, 64));
    }

    #[test]
    fn sticker_frame_count_bounds_riff_lengths_and_skips_padded_chunks() {
        let mut bytes = animation(3);
        let riff_len = bytes.len() - 8 + 10;
        bytes[4..8].copy_from_slice(&(riff_len as u32).to_le_bytes());
        bytes.splice(12..12, *b"JUNK\x01\0\0\0x\0");
        assert_eq!(super::webp_frame_count(&bytes), Some(3));
        bytes[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(super::webp_frame_count(&bytes), None);
        assert_eq!(super::webp_frame_count(&animation(241)), Some(240));
    }

    #[test]
    fn sticker_animation_preserves_short_cadence_and_long_duration() {
        for n in [2, 47, 48, 49, 96] {
            let image = decode_animated_webp(&animation(n)).unwrap();
            assert_eq!(image.frame_count(), n.min(48));
            assert_eq!(image.size(0).width.0, 192);
            assert_eq!(&image.as_bytes(0).unwrap()[..4], &[0, 0, 255, 255]);
            let delay = |i| image.delay(i).numer_denom_ms().0;
            if n <= 48 {
                assert_eq!((delay(0), delay(1)), (25, 26));
            }
            assert_eq!(
                (0..image.frame_count()).map(delay).sum::<u32>(),
                (25 * n + n / 2) as u32
            );
        }
    }

    fn wait_for_photo(bytes: &[u8]) -> Option<gpui::ImageSource> {
        for _ in 0..100 {
            if let Some(src) = decode_photo_buffer(bytes) {
                return Some(src);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        decode_photo_buffer(bytes)
    }

    #[test]
    fn static_webp_uses_static_image_source() {
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 0, 0, 255]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut bytes, image::ImageFormat::WebP)
            .expect("encode static webp");
        let raw = bytes.into_inner();
        assert!(decode_animated_webp(&raw).is_none());
        assert!(matches!(
            wait_for_photo(&raw),
            Some(gpui::ImageSource::Render(_))
        ));
    }

    #[test]
    fn invalid_and_png_bytes_return_none_for_animated_webp() {
        assert!(decode_animated_webp(b"").is_none());
        assert!(decode_animated_webp(b"not a webp file at all").is_none());
        let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 255, 0, 255]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .expect("encode png");
        assert!(decode_animated_webp(&bytes.into_inner()).is_none());
    }

    #[test]
    fn decoded_image_cache_hits_and_trims() {
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([10, 20, 30, 255]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .expect("encode png");
        let raw = bytes.into_inner();
        let before = super::decoded_image_cache_stats();
        let first = wait_for_photo(&raw);
        let second = decode_photo_buffer(&raw);
        assert!(first.is_some() && second.is_some());
        let after = super::decoded_image_cache_stats();
        assert!(after.hits > before.hits);
        let _ = super::drain_pending_gpu_drops();
        let removed = super::trim_decoded_image_cache(0);
        assert!(removed >= 1);
        assert_eq!(super::decoded_image_cache_stats().entries, 0);
        let dropped = super::drain_pending_gpu_drops();
        assert!(dropped.len() >= removed);
    }
}

#[cfg(test)]
mod case_insensitive_search {
    use super::contains_ignore_case;

    #[test]
    fn it_agrees_with_the_allocating_form() {
        for (haystack, needle) in [
            ("Ana Paula", "ana"),
            ("Ana Paula", "PAULA"),
            ("Ana Paula", "paulo"),
            ("ÅNGSTRÖM", "ngström"),
            ("grupo do prédio", "prédio"),
            ("", "a"),
            ("a", ""),
            ("5511999999999@s.whatsapp.net", "9999"),
        ] {
            let lowered = needle.to_lowercase();
            assert_eq!(
                contains_ignore_case(haystack, &lowered),
                haystack.to_lowercase().contains(&lowered),
                "{haystack:?} contains {needle:?}"
            );
        }
    }
}
