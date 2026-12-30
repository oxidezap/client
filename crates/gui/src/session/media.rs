//! The media sideband, from the front end's side.
//!
//! A photo is megabytes and the protocol is newline-delimited JSON, so media
//! never travels as a frame: the daemon writes the bytes somewhere and names
//! the key, and the front end reads them back. *Where* is the only part that
//! differs between a front end that shares a filesystem with the daemon and
//! one that shares nothing with it at all.
//!
//! So this is one trait with two implementations, and everything above it —
//! `fill`, the download answer, a staged recording — is written once. The
//! native one is the media cache directory; the web one is what the bridge
//! served over HTTP, already fetched (see [`super::web`]), because a frame is
//! applied synchronously and a fetch is not.

use std::sync::Arc;

use gpui::{ImageSource, RenderImage};

/// What to do once a payload is staged, or once staging has failed.
///
/// Boxed because it is handed across a trait whose implementations finish at
/// different times, and `Send` because the native cache is written from
/// whichever thread made the request.
pub type StageThen = Box<dyn FnOnce(Result<(), String>) + Send + 'static>;

/// Where a front end finds the bytes a frame only named.
///
/// `Send + Sync` because the native reader thread holds one while the UI
/// thread holds another; the web implementation is only ever touched from the
/// one thread a page has, and satisfies the bound because what it holds is an
/// ordinary map rather than anything from JS.
pub trait MediaCache: Send + Sync {
    /// The bytes under this key, or why they are not available.
    ///
    /// Never blocking: a frame is applied without awaiting anything, so an
    /// implementation whose bytes arrive over the network has to have them
    /// before the frame reaches it.
    /// Shared, not copied. One frame can name the same payload on many
    /// messages — media is content-addressed, so a photo forwarded into a
    /// hundred chats is one payload — and every reader here puts what it gets
    /// straight into an `Arc`. Handing back a `Vec` meant a hundred rows
    /// allocated a hundred copies of it, so a 10 MiB photo could cost a
    /// gigabyte against a budget that had counted it once.
    fn read(&self, key: &str) -> Result<Arc<Vec<u8>>, String>;

    /// Native message payloads can be read later, when a view owns them,
    /// so frames naming them stay unfilled until then. Remote caches
    /// fill at frame time, because their bytes were fetched for that
    /// frame and the map holding them is cleared with it.
    fn defers_message_media(&self) -> bool {
        false
    }

    /// Read a payload by key after its frame, within a byte ceiling:
    /// the refill behind releasing resident bytes. Every cache can
    /// answer — a directory by reading, a page by fetching the key
    /// again — but only the directory can answer synchronously, so
    /// the answer arrives on a channel the implementation spawns
    /// whatever it needs onto. Without this, a web gallery's pages
    /// held their media forever: releasing it was irreversible, so
    /// nothing ever released it.
    ///
    /// Called on the UI thread, always: the page implementation
    /// spawns onto the browser event loop and fetches through
    /// `window`, neither of which a background worker has, so
    /// asking from one never answers. Implementations that need
    /// a thread spawn their own inside the call.
    fn read_deferred(
        &self,
        _key: &str,
        _most: usize,
    ) -> tokio::sync::oneshot::Receiver<Result<Arc<Vec<u8>>, String>> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = tx.send(Err("this cache does not support deferred reads".into()));
        rx
    }

    #[allow(dead_code)]
    fn image_source(&self, key: &str) -> Option<ImageSource> {
        cached_image_source(key, true, || self.read(key))
    }

    #[allow(dead_code)]
    fn static_image_source(&self, key: &str) -> Option<ImageSource> {
        cached_image_source(&format!("static:{key}"), false, || self.read(key))
    }

    fn clear_cached(&self) {}

    /// The bytes answering a request somebody is waiting on.
    ///
    /// Separate from [`read`](Self::read) because it also *releases the
    /// claim*: a requested download is held against the cache's own sweep
    /// until it has been handed over, and this is the handing over. What it
    /// does not do is destroy it. Two messages carrying the same content are
    /// one payload under one content-addressed key, so a delivery that
    /// removed it would answer the first request and tell the second that
    /// bytes WhatsApp had already delivered were missing — and a save that
    /// failed on the browser's expired activation would re-download instead
    /// of finding what it just fetched.
    ///
    /// So what is left behind is an ordinary cache entry: reclaimable by the
    /// budget like any other, and there for the retry that is about to want
    /// it.
    ///
    /// Defaults to [`read`](Self::read), which is right wherever there is no
    /// claim to release — a directory the daemon also owns, or a per-frame
    /// map that is cleared wholesale.
    fn read_once(&self, key: &str) -> Result<Arc<Vec<u8>>, String> {
        self.read(key)
    }

    /// Put bytes where the daemon will look for them.
    ///
    /// The one direction that goes the other way: a voice note is recorded by
    /// the front end and sent by the daemon, so the payload is staged under a
    /// key the request then names.
    ///
    /// # Errors
    ///
    /// Nowhere to write, or the write failed.
    fn stage(&self, key: &str, bytes: &[u8]) -> Result<(), String>;

    /// Stage, and only then run `then`.
    ///
    /// Staging is a local write where the daemon shares a filesystem and a
    /// round trip where it does not, and the request naming the key may not go
    /// out before the bytes have landed — the daemon reads the payload when it
    /// handles the request, so a frame that overtakes its own upload names a
    /// file that is not there yet.
    ///
    /// So the continuation belongs to the implementation rather than to the
    /// caller: the caller's frame is sent from the staging's own completion,
    /// wherever and whenever that happens. The default runs `then` before
    /// returning, which is right for an implementation that has nowhere else
    /// to do the work — every one in this tree has somewhere, and each says
    /// where.
    fn stage_then(&self, key: &str, bytes: Vec<u8>, then: StageThen) {
        then(self.stage(key, &bytes));
    }

    /// Drop a staged payload whose request is never going to run.
    ///
    /// Best effort and silent: the daemon may have taken it already.
    fn discard(&self, key: &str);
}

impl super::Session {
    /// The native directory outlives the IPC connection. A retained-history
    /// view can still hydrate its account-qualified keys after that link ends.
    #[allow(dead_code)]
    pub(crate) fn retained_media_cache() -> Option<Arc<dyn MediaCache>> {
        imp::retained_cache()
    }
}

#[cfg(not(target_family = "wasm"))]
mod imp {
    use super::{Arc, Directory, MediaCache};
    use std::sync::OnceLock;

    #[allow(dead_code)]
    pub(super) fn retained_cache() -> Option<Arc<dyn MediaCache>> {
        static CACHE: OnceLock<Arc<dyn MediaCache>> = OnceLock::new();
        Some(Arc::clone(CACHE.get_or_init(|| Arc::new(Directory))))
    }
}

#[cfg(target_family = "wasm")]
mod imp {
    use super::{Arc, MediaCache};

    #[allow(dead_code)]
    pub(super) fn retained_cache() -> Option<Arc<dyn MediaCache>> {
        None
    }
}

fn cached_image_source(
    key: &str,
    allow_animation: bool,
    read: impl FnOnce() -> Result<Arc<Vec<u8>>, String>,
) -> Option<ImageSource> {
    if let Some(source) = get_avatar_image(key) {
        return Some(source);
    }
    let bytes = read().ok()?;
    let (image, decoded_size) = decode_source(&bytes, allow_animation)?;
    put_avatar_image(key.to_string(), image.clone(), decoded_size);
    Some(ImageSource::from(image))
}

fn decode_source(bytes: &[u8], allow_animation: bool) -> Option<(Arc<RenderImage>, u64)> {
    if allow_animation && let Some(image) = crate::utils::decode_animated_webp(bytes) {
        let size = image.size(0);
        let cost = (image.frame_count() as u64) * size.width.0 as u64 * size.height.0 as u64 * 4;
        return Some((image, cost));
    }
    decode_avatar(bytes)
}

pub(crate) fn decode_avatar(bytes: &[u8]) -> Option<(Arc<RenderImage>, u64)> {
    if let Some(first) = crate::utils::decode_first_webp_frame(bytes, AVATAR_PREVIEW_EDGE) {
        return Some(first);
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(oxidezap_core::MAX_AVATAR_DIMENSION);
    limits.max_image_height = Some(oxidezap_core::MAX_AVATAR_DIMENSION);
    limits.max_alloc = Some(oxidezap_core::MAX_AVATAR_PIXELS * 4);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let (width, height) = (image.width(), image.height());
    let pixels = u64::from(width).checked_mul(u64::from(height))?;
    if pixels > oxidezap_core::MAX_AVATAR_PIXELS {
        return None;
    }
    // Keeping full-size decoded pictures here makes recovery evict the next
    // demanded avatar and repeat forever on an unchanged viewport.
    let image = if width > AVATAR_PREVIEW_EDGE || height > AVATAR_PREVIEW_EDGE {
        image.thumbnail(AVATAR_PREVIEW_EDGE, AVATAR_PREVIEW_EDGE)
    } else {
        image
    };
    let decoded_size = u64::from(image.width())
        .checked_mul(u64::from(image.height()))?
        .checked_mul(4)?;
    // The `image` crate decodes to RGBA; GPUI's `RenderImage` is BGRA, and its
    // own decoder swaps the same two bytes. Skipping this renders every photo
    // with red and blue exchanged.
    let mut image = image.to_rgba8();
    for pixel in image.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some((
        Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
            image
        ),])),
        decoded_size,
    ))
}

pub(crate) fn has_avatar_image(key: &str) -> bool {
    AVATAR_IMAGES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(key)
}

pub(crate) fn get_avatar_image(key: &str) -> Option<ImageSource> {
    AVATAR_IMAGES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)
}

pub(crate) fn put_avatar_image(key: String, image: Arc<RenderImage>, decoded_size: u64) {
    let _evicted =
        AVATAR_IMAGES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .put(key, image, decoded_size);
    AVATAR_CACHE_EPOCH.fetch_add(1, portable_atomic::Ordering::Relaxed);
}

pub(crate) fn avatar_cache_epoch() -> u64 {
    AVATAR_CACHE_EPOCH.load(portable_atomic::Ordering::Relaxed)
}

pub(crate) fn clear_image_sources() {
    AVATAR_IMAGES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    #[cfg(not(target_family = "wasm"))]
    {
        FAILED_DISK_DECODES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
    AVATAR_CACHE_EPOCH.fetch_add(1, portable_atomic::Ordering::Relaxed);
}

#[allow(dead_code)]
pub(crate) fn avatar_cache_stats() -> (usize, u64) {
    let cache = AVATAR_IMAGES.lock().unwrap_or_else(|e| e.into_inner());
    (cache.entries.len(), cache.bytes)
}

#[allow(dead_code)]
pub(crate) fn avatar_decode_queue_stats() -> (usize, usize) {
    #[cfg(not(target_family = "wasm"))]
    {
        let pending = PENDING_DISK_DECODES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len();
        let failed = FAILED_DISK_DECODES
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

#[allow(dead_code)]
pub(crate) fn trim_avatar_cache(max_bytes: u64, max_entries: usize) -> usize {
    let mut cache = AVATAR_IMAGES.lock().unwrap_or_else(|e| e.into_inner());
    let mut removed = 0usize;
    while cache.bytes > max_bytes || cache.entries.len() > max_entries {
        let Some(key) = cache
            .entries
            .iter()
            .min_by_key(|(_, entry)| entry.touched)
            .map(|(key, _)| key.clone())
        else {
            break;
        };
        if let Some(entry) = cache.entries.remove(&key) {
            cache.bytes = cache.bytes.saturating_sub(entry.bytes);
            crate::utils::queue_gpu_drop(entry.image);
            removed += 1;
        }
    }
    removed
}

/// The media cache as a process that shares the daemon's filesystem sees it:
/// a directory both of them can open.
#[cfg(not(target_family = "wasm"))]
pub struct Directory;

static AVATAR_IMAGES: std::sync::LazyLock<std::sync::Mutex<SourceCache>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(SourceCache::default()));
static AVATAR_CACHE_EPOCH: portable_atomic::AtomicU64 = portable_atomic::AtomicU64::new(0);

#[derive(Default)]
struct SourceCache {
    entries: std::collections::HashMap<String, SourceEntry>,
    clock: u64,
    bytes: u64,
}

const MAX_SOURCE_ENTRIES: usize = 128;
const AVATAR_PREVIEW_EDGE: u32 = 64;

struct SourceEntry {
    image: Arc<RenderImage>,
    bytes: u64,
    touched: u64,
}

impl SourceCache {
    // A background scan must leave the eviction order set by the viewport intact.
    fn contains(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    fn get(&mut self, key: &str) -> Option<ImageSource> {
        self.clock = self.clock.wrapping_add(1);
        self.entries.get_mut(key).map(|entry| {
            entry.touched = self.clock;
            ImageSource::from(entry.image.clone())
        })
    }

    fn put(&mut self, key: String, image: Arc<RenderImage>, bytes: u64) -> bool {
        let mut evicted = false;
        if let Some(entry) = self.entries.remove(&key) {
            self.bytes = self.bytes.saturating_sub(entry.bytes);
            crate::utils::queue_gpu_drop(entry.image);
        }
        self.clock = self.clock.wrapping_add(1);
        self.bytes = self.bytes.saturating_add(bytes);
        self.entries.insert(
            key,
            SourceEntry {
                image,
                bytes,
                touched: self.clock,
            },
        );
        while self.bytes > oxidezap_core::DECODED_IMAGE_BUDGET_BYTES
            || self.entries.len() > MAX_SOURCE_ENTRIES
        {
            let Some(key) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.touched)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            if let Some(entry) = self.entries.remove(&key) {
                self.bytes = self.bytes.saturating_sub(entry.bytes);
                crate::utils::queue_gpu_drop(entry.image);
                evicted = true;
            }
        }
        evicted
    }

    fn clear(&mut self) {
        for (_, entry) in self.entries.drain() {
            crate::utils::queue_gpu_drop(entry.image);
        }
        self.bytes = 0;
    }
}

#[cfg(not(target_family = "wasm"))]
static PENDING_DISK_DECODES: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashSet<String>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

#[cfg(not(target_family = "wasm"))]
static FAILED_DISK_DECODES: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashSet<String>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

#[cfg(not(target_family = "wasm"))]
fn enqueue_disk_decode(key: String, allow_animation: bool) {
    let cache_key = if allow_animation {
        key.clone()
    } else {
        format!("static:{key}")
    };
    if FAILED_DISK_DECODES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&cache_key)
    {
        return;
    }
    let inserted = PENDING_DISK_DECODES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(cache_key.clone());
    if !inserted {
        return;
    }
    type DiskJob = (String, String, bool);
    static TX: std::sync::OnceLock<std::sync::mpsc::Sender<DiskJob>> = std::sync::OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<DiskJob>();
        let _ = std::thread::Builder::new()
            .name("oxidezap-img-decode".to_string())
            .spawn(move || {
                while let Ok((k, ck, anim)) = rx.recv() {
                    let decoded = oxidezap_ipc::media_path(&k)
                        .and_then(|path| std::fs::read(path).ok())
                        .and_then(|bytes| decode_source(&bytes, anim));
                    if let Some((image, decoded_size)) = decoded {
                        put_avatar_image(ck.clone(), image, decoded_size);
                    } else {
                        let mut failed = FAILED_DISK_DECODES
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        if failed.len() > 256 {
                            failed.clear();
                        }
                        failed.insert(ck.clone());
                    }
                    PENDING_DISK_DECODES
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&ck);
                }
            });
        tx
    });
    if tx.send((key, cache_key.clone(), allow_animation)).is_err() {
        PENDING_DISK_DECODES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&cache_key);
    }
}

#[cfg(not(target_family = "wasm"))]
impl MediaCache for Directory {
    fn defers_message_media(&self) -> bool {
        true
    }

    fn read_deferred(
        &self,
        key: &str,
        most: usize,
    ) -> tokio::sync::oneshot::Receiver<Result<Arc<Vec<u8>>, String>> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let key = key.to_string();
        // Off the caller's thread: the caller is the UI, and a
        // payload can be tens of megabytes of disk.
        std::thread::spawn(move || {
            let answer = oxidezap_ipc::media_path(&key)
                .ok_or_else(|| format!("the daemon named an unusable cache key: {key}"))
                .and_then(|path| read_bounded(&path, most).map(Arc::new));
            let _ = tx.send(answer);
        });
        rx
    }

    fn read(&self, key: &str) -> Result<Arc<Vec<u8>>, String> {
        oxidezap_ipc::media_path(key)
            .ok_or_else(|| format!("the daemon named an unusable cache key: {key}"))
            .and_then(|path| std::fs::read(path).map_err(|e| e.to_string()))
            .map(Arc::new)
    }

    fn image_source(&self, key: &str) -> Option<ImageSource> {
        if let Some(source) = get_avatar_image(key) {
            return Some(source);
        }
        // Never block the UI thread with synchronous disk I/O or image decoding:
        // schedule off-thread decoding and let the coalesced epoch watcher repaint.
        enqueue_disk_decode(key.to_string(), true);
        None
    }

    fn static_image_source(&self, key: &str) -> Option<ImageSource> {
        let cache_key = format!("static:{key}");
        if let Some(source) = get_avatar_image(&cache_key) {
            return Some(source);
        }
        enqueue_disk_decode(key.to_string(), false);
        None
    }

    fn clear_cached(&self) {
        clear_image_sources();
    }

    fn stage(&self, key: &str, bytes: &[u8]) -> Result<(), String> {
        let path = oxidezap_ipc::media_path(key)
            .ok_or_else(|| "no media cache to stage the recording".to_string())?;
        if let Some(dir) = path.parent() {
            make_private(dir).map_err(|e| e.to_string())?;
        }
        write_new(&path, bytes).map_err(|e| e.to_string())
    }

    /// The write, off whichever thread asked for it.
    ///
    /// The default runs [`stage`](Self::stage) inline, and the thread that
    /// asks for one here is the window's own: a send is started from the frame
    /// the person pressed. A staged payload is up to
    /// [`oxidezap_ipc::MAX_STAGED_BYTES`], so that default is sixty four
    /// megabytes of `write` — plus a `create_dir_all` and whatever the disk is
    /// doing — inside a frame, and the window draws nothing at all while it
    /// runs. A page never had this problem: staging there is a `fetch` that
    /// could not be awaited inline anyway, which is why only this half needed
    /// saying.
    ///
    /// Not through `oxidezap_platform::spawn`, which is where the tree's rule
    /// points and is the wrong tool exactly here: its desktop half is
    /// `tokio::spawn`, and the window deliberately owns no Tokio runtime to
    /// spawn onto — see the note beside `smol` in this crate's manifest. What
    /// this needs is not a task but somewhere blocking is allowed, which on a
    /// page is nowhere and on a desktop is a thread.
    ///
    /// One thread rather than one per send, and rather than a pool, so that
    /// what one thread asks for happens in the order it asked: a
    /// [`discard`](Self::discard) posted after a stage lands after it, and two
    /// attachments are written one after the other rather than both at once
    /// through one disk. What that does
    /// *not* settle is two threads racing over one key — the reader thread
    /// discards an abandoned send while the window thread stages it — which is
    /// the race the web half keeps a map of in-flight uploads for and this
    /// half has never had an answer to. It is no worse than it was: those two
    /// calls raced on the same key before this, on their own threads.
    ///
    /// If there is nowhere to hand the work, the write happens here: a stalled
    /// frame is what this cost before, and it is better than a send that never
    /// goes out.
    ///
    /// The cost of the hand-off is the window closing on a queued write: the
    /// worker is not drained at shutdown, so a send begun in the last moments
    /// of a session can end with nothing staged and no frame delivered, where
    /// the inline write had finished before the call returned. It is a
    /// message the daemon never hears about rather than a broken one, and the
    /// alternative was every attachment stalling the frame it was sent from.
    fn stage_then(&self, key: &str, bytes: Vec<u8>, then: StageThen) {
        let key = key.to_string();
        writes::off_thread(Box::new(move || then(Directory.stage(&key, &bytes))));
    }

    /// Ordered behind whatever is already queued, and off the caller's thread
    /// for the reason [`stage_then`](Self::stage_then) gives — the removal is
    /// smaller than the write, but it is the same disk and the same frame.
    fn discard(&self, key: &str) {
        let key = key.to_string();
        writes::off_thread(Box::new(move || {
            if let Some(path) = oxidezap_ipc::media_path(&key) {
                let _ = std::fs::remove_file(path);
            }
        }));
    }
}

/// Check before allocating and cap the read as well: a file can grow after
/// metadata was read. A fixed-size buffer prevents `read_to_end` from growing
/// its allocation beyond the admitted payload size.
#[cfg(not(target_family = "wasm"))]
fn read_bounded(path: &std::path::Path, most: usize) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let size = usize::try_from(file.metadata().map_err(|e| e.to_string())?.len())
        .ok()
        .filter(|size| *size <= most)
        .ok_or_else(|| "cached payload exceeds the materialization limit".to_string())?;
    let mut bytes = vec![0; size];
    file.read_exact(&mut bytes).map_err(|e| e.to_string())?;
    let mut extra = [0];
    if file.read(&mut extra).map_err(|e| e.to_string())? != 0 {
        return Err("cached payload changed during materialization".into());
    }
    Ok(bytes)
}

/// Somewhere blocking is allowed, for the one process that has one.
///
/// A single worker rather than a pool, because what it is for is ordering as
/// much as it is for latency: the media cache is a directory, two of these
/// naming the same key are a write and a delete, and the daemon reads whatever
/// is there when it handles the frame.
#[cfg(not(target_family = "wasm"))]
mod writes {
    use std::sync::OnceLock;
    use std::sync::mpsc::{Sender, channel};

    /// One filesystem errand, made somewhere it may take its time.
    type Errand = Box<dyn FnOnce() + Send + 'static>;

    /// The worker's queue, or `None` where the thread could not be started.
    ///
    /// Started on the first errand rather than with the process: a front end
    /// that never attaches anything never starts it, and every one of these
    /// arrives on the thread that owns the window.
    static WORKER: OnceLock<Option<Sender<Errand>>> = OnceLock::new();

    /// Hand the errand over, or run it here if there is nobody to hand it to.
    ///
    /// Unbounded, and bounded in practice by what a person can ask for: one
    /// errand per attachment, per voice note and per abandoned send. A bounded
    /// queue would put the wait back on the thread this exists to keep free.
    pub(super) fn off_thread(errand: Errand) {
        let Some(worker) = WORKER.get_or_init(start) else {
            errand();
            return;
        };
        if let Err(unsent) = worker.send(errand) {
            // The worker is gone — it only ends when this sender does, so this
            // is a panic in an errand. Whatever this one is, it still has to
            // happen: the continuation of a staged send is what releases that
            // send's place in the outbox.
            log::error!("the media cache's worker is gone; writing on the caller's thread");
            (unsent.0)();
        }
    }

    fn start() -> Option<Sender<Errand>> {
        let (tx, rx) = channel::<Errand>();
        std::thread::Builder::new()
            .name("oxidezap-media".to_string())
            .spawn(move || {
                for errand in rx {
                    errand();
                }
            })
            .map_err(|e| log::error!("no thread to write the media cache on: {e}"))
            .ok()?;
        Some(tx)
    }
}

/// Make the cache directory, private from the moment it exists.
///
/// `create_dir_all` makes it at the umask's mode, and under a shared-group
/// umask that is a directory another local account can write — where no name
/// is a secret: a staged key is `u-` plus a local id built from this process's
/// id, the millisecond and a counter, and the daemon's own keys are derived
/// from content the account has already published. The daemon writes
/// attachments into the same directory and serves them back as this account's
/// media, so which of the two processes happened to create it must not decide
/// whether it is private.
///
/// What this deliberately does *not* do is repair a directory that is already
/// there. Deciding an existing one is ours — owner, mode, and then sweeping
/// what somebody else left inside — is `oxidezap-daemon`'s `private_dir`, and
/// the front end cannot call it: `gui` never depends on the daemon on a
/// platform where there is a daemon process to depend on, which is the rule
/// its manifest states. It is also the daemon's answer to give: the daemon
/// prepares this directory at startup, before a front end has anything to
/// stage, so the only case left here is the one where nothing has made it
/// yet, and this makes that one `0700` instead of the umask's.
#[cfg(not(target_family = "wasm"))]
fn make_private(dir: &std::path::Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;

        // The mode applies to what this creates and to nothing that is
        // already there, which is the half above that belongs to the daemon.
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        // Nothing to set: the directory is under the profile's own ACL. See
        // docs/roadmap.md.
        std::fs::create_dir_all(dir)
    }
}

/// Write `bytes` to a name nothing is already using, refusing what is there.
///
/// `std::fs::write` opens whatever the path resolves to and truncates it, and
/// a staged key is nothing like a secret — `u-` plus a local id made of this
/// process's id, the millisecond and a counter. Through a symlink planted
/// under one, that is this front end filling somebody else's file as the user
/// whose session it is. The daemon's own writers take the same care from
/// their side of the filesystem the two share; `media::native::write_new` is
/// where the argument for it was made.
///
/// The honest way to meet the name is a leftover from an earlier run whose
/// send never happened, so the entry — the link, never its target — is
/// unlinked once and the create tried again.
#[cfg(not(target_family = "wasm"))]
fn write_new(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;

    let create = || {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
    };
    let mut file = match create() {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            std::fs::remove_file(path)?;
            create()?
        }
        other => other?,
    };
    file.write_all(bytes)
}

/// What a page has already fetched, held until the frame that names it has
/// been applied.
///
/// Filled by the reader before it hands a frame on, and emptied by the same
/// pass: nothing here outlives the frame it was fetched for, because the
/// decoded image cache above is what actually remembers media.
///
/// Both page transports need exactly this map and fill it exactly this way —
/// the errand differs (an HTTP request to the bridge, a message to the tab
/// holding the account) and what it lands in does not. What they do *not*
/// share is staging, which is why there are still two caches around this one
/// map rather than one cache: over HTTP a `DELETE` can overtake its own
/// `PUT`, and on a channel that preserves its own order it cannot.
#[cfg(target_family = "wasm")]
#[derive(Default)]
pub struct Held {
    bytes: std::sync::Mutex<std::collections::HashMap<String, Arc<Vec<u8>>>>,
    avatars: std::sync::Mutex<AvatarCache>,
}

#[cfg(target_family = "wasm")]
impl Held {
    /// Hold bytes for the frame about to be applied.
    pub fn put(&self, key: String, bytes: Vec<u8>) {
        self.bytes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, Arc::new(bytes));
    }

    #[allow(dead_code)]
    pub fn put_avatar(&self, key: String, bytes: Vec<u8>) {
        self.avatars
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .put(key, bytes);
    }

    /// Forget whatever the last frame did not use.
    pub fn clear(&self) {
        self.bytes.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    pub fn clear_avatars(&self) {
        self.avatars
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// Forget one key, whether or not the frame is done with it.
    pub fn forget(&self, key: &str) {
        self.bytes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(key);
    }

    /// Read without consuming.
    ///
    /// One frame can name the same key on more than one message — media is
    /// content-addressed, so a photo forwarded twice is one payload — and
    /// taking it would leave every message after the first drawing a download
    /// offer for bytes that are already here. [`clear`](Self::clear) is what
    /// bounds the map, once per frame.
    pub fn read(&self, key: &str) -> Result<Arc<Vec<u8>>, String> {
        self.bytes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .map(Arc::clone)
            .or_else(|| {
                self.avatars
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(key)
            })
            .ok_or_else(|| format!("media {key} was not fetched with its frame"))
    }

    /// Moved out, not copied.
    ///
    /// This map is the page's only copy, and a document can be hundreds of
    /// megabytes: cloning it would hold two in a linear memory that has a
    /// ceiling, for as long as it takes the next frame to clear the map.
    /// Nothing else is going to ask for this key — a download answers one
    /// request — so there is nothing to leave behind.
    pub fn read_once(&self, key: &str) -> Result<Arc<Vec<u8>>, String> {
        self.bytes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(key)
            .ok_or_else(|| format!("media {key} was not fetched with its frame"))
    }
}

#[cfg(target_family = "wasm")]
#[derive(Default)]
struct AvatarCache {
    entries: std::collections::HashMap<String, AvatarEntry>,
    clock: u64,
    bytes: u64,
}

#[cfg(target_family = "wasm")]
struct AvatarEntry {
    bytes: Arc<Vec<u8>>,
    touched: u64,
}

#[cfg(target_family = "wasm")]
impl AvatarCache {
    #[allow(dead_code)]
    fn put(&mut self, key: String, bytes: Vec<u8>) {
        let bytes = Arc::new(bytes);
        if let Some(entry) = self.entries.remove(&key) {
            self.bytes = self.bytes.saturating_sub(entry.bytes.len() as u64);
        }
        self.clock = self.clock.wrapping_add(1);
        self.bytes = self.bytes.saturating_add(bytes.len() as u64);
        self.entries.insert(
            key,
            AvatarEntry {
                bytes,
                touched: self.clock,
            },
        );
        self.evict();
    }

    fn get(&mut self, key: &str) -> Option<Arc<Vec<u8>>> {
        let clock = self.clock.wrapping_add(1);
        self.clock = clock;
        self.entries.get_mut(key).map(|entry| {
            entry.touched = clock;
            Arc::clone(&entry.bytes)
        })
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }

    #[allow(dead_code)]
    fn evict(&mut self) {
        while self.bytes > oxidezap_core::WEB_MEDIA_BUDGET_BYTES as u64 {
            let Some(key) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.touched)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            if let Some(entry) = self.entries.remove(&key) {
                self.bytes = self.bytes.saturating_sub(entry.bytes.len() as u64);
            }
        }
    }
}

/// What the bridge has already served, and the uploads going the other way.
#[cfg(target_family = "wasm")]
#[derive(Default)]
pub struct Fetched {
    /// The frame's own media, fetched over HTTP before it is applied.
    pub held: Held,
    /// Keys whose upload is in flight, and whether the send was abandoned
    /// while it was.
    ///
    /// A `DELETE` issued while the `PUT` is still going is a race the daemon
    /// cannot settle: the two are separate requests and the write can land
    /// after the removal, leaving the payload staged with nothing that will
    /// ever read it. So a discard during an upload is *recorded* rather than
    /// sent, and the upload's own completion is what removes it, one place
    /// deciding, after the write it is undoing.
    ///
    /// Shared rather than borrowed: the completion that reads it runs in a
    /// spawned task, which cannot borrow this cache.
    uploading: Arc<std::sync::Mutex<std::collections::HashMap<String, bool>>>,
}

#[cfg(target_family = "wasm")]
impl MediaCache for Fetched {
    fn read(&self, key: &str) -> Result<Arc<Vec<u8>>, String> {
        self.held.read(key)
    }

    /// The frame's map is long cleared, so a refill fetches the
    /// key from the bridge again, under the same ceiling a
    /// frame's media is rationed by.
    fn read_deferred(
        &self,
        key: &str,
        most: usize,
    ) -> tokio::sync::oneshot::Receiver<Result<Arc<Vec<u8>>, String>> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let key = key.to_string();
        wasm_bindgen_futures::spawn_local(async move {
            let answer = oxidezap_ipc::web::fetch_media_within(
                &oxidezap_ipc::web::media_base_url(),
                &key,
                15_000,
                most as u64,
            )
            .await
            .map(Arc::new);
            let _ = tx.send(answer);
        });
        rx
    }

    fn read_once(&self, key: &str) -> Result<Arc<Vec<u8>>, String> {
        self.held.read_once(key)
    }

    fn clear_cached(&self) {
        self.held.clear_avatars();
        clear_image_sources();
    }

    /// Refused, because staging from a page is not synchronous.
    ///
    /// The bytes go to the daemon over HTTP, which cannot be awaited from
    /// here. [`stage_then`](MediaCache::stage_then) is the one that works, and
    /// this stays as the loud failure for anything that has not been moved
    /// onto it — silently going out naming a payload that is not there is the
    /// outcome worth refusing.
    fn stage(&self, _key: &str, _bytes: &[u8]) -> Result<(), String> {
        Err("a page stages over HTTP, which cannot be awaited here".to_string())
    }

    /// Upload, then continue.
    ///
    /// The page's own copy is dropped when this finishes either way: on
    /// success the daemon holds it, and on failure the send is not going to
    /// run. A tab's memory has a ceiling and a voice note is the one payload
    /// this side allocates whole.
    fn stage_then(&self, key: &str, bytes: Vec<u8>, then: StageThen) {
        let key = key.to_string();
        let base = oxidezap_ipc::web::media_base_url();
        self.uploading
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), false);
        let uploading = Arc::clone(&self.uploading);
        wasm_bindgen_futures::spawn_local(async move {
            let staged = oxidezap_ipc::web::upload_media(&base, &key, &bytes).await;
            let abandoned = uploading
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key)
                .unwrap_or(false);
            if abandoned {
                // Answered before the cleanup, not after it. `then` is what
                // releases this send's place in the outbox, and the discard
                // below carries a deadline: a daemon that stops answering the
                // `DELETE` would otherwise hold every frame queued behind an
                // abandoned voice note for the whole of it. Nothing in the
                // cleanup changes the answer.
                then(Err("that send was abandoned".to_string()));
                // The payload is really there now, so this is the removal the
                // discard could not safely make at the time.
                if staged.is_ok() {
                    wasm_bindgen_futures::spawn_local(async move {
                        oxidezap_ipc::web::discard_media(&base, &key).await;
                    });
                }
                return;
            }
            then(staged);
        });
    }

    /// Both copies: the page's, and the daemon's if one was staged.
    ///
    /// A staged payload is the one thing this side writes to the *other* end,
    /// so forgetting it locally is only half the job — the daemon spares
    /// staged uploads from its cache sweep, so a send abandoned after the
    /// upload landed would leave that file until the account is wiped.
    fn discard(&self, key: &str) {
        self.held.forget(key);
        if !oxidezap_ipc::is_staged_key(key) {
            return;
        }
        {
            // Still on its way: marked instead of removed, because a `DELETE`
            // that overtakes its own `PUT` leaves the payload staged for ever.
            let mut uploading = self.uploading.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(abandoned) = uploading.get_mut(key) {
                *abandoned = true;
                return;
            }
        }
        let key = key.to_string();
        let base = oxidezap_ipc::web::media_base_url();
        wasm_bindgen_futures::spawn_local(async move {
            oxidezap_ipc::web::discard_media(&base, &key).await;
        });
    }
}

/// Two separate claims about staging: that the write does not happen on the
/// thread drawing the window, and that it does not go through whatever is at
/// the name. The second is unix-only — what it asserts is a mode, and Windows
/// has none; docs/roadmap.md carries that half.
#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    /// A staged payload is up to `MAX_STAGED_BYTES` and the thread that asks
    /// for one is the thread drawing the window, so the write must not happen
    /// under it — a frame that stalls for sixty four megabytes of `write` is a
    /// window that draws nothing for as long as the disk takes.
    ///
    /// Asserted on *where* the continuation runs rather than on how long
    /// anything took: the claim is that a frame is not the place for this, not
    /// that a write is fast, and a timing assertion would be a different and
    /// much worse test of it.
    ///
    /// The key is deliberately one `media_path` refuses, so this touches no
    /// media directory belonging to whoever is running the suite. The answer
    /// travels the same way whichever it is.
    #[test]
    fn a_staged_payload_is_written_off_the_calling_thread() {
        let (tx, rx) = channel();
        let here = std::thread::current().id();
        Directory.stage_then(
            "not a usable key/",
            vec![1, 2, 3],
            Box::new(move |staged| {
                let _ = tx.send((std::thread::current().id(), staged));
            }),
        );
        let (there, staged) = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the continuation of a staged send has to run");
        assert_ne!(
            here, there,
            "the payload was written on the thread that asked for it"
        );
        // And the continuation still carries the answer, which is what the
        // send's place in the outbox is released on.
        assert!(
            staged.is_err(),
            "a key the cache refuses cannot be staged: {staged:?}"
        );
    }

    #[cfg(unix)]
    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "oxidezap-gui-stage-{}-{:?}-{name}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[cfg(unix)]
    #[test]
    fn a_recovered_download_replaces_the_broken_persistent_copy() {
        let dir = scratch("repair");
        let path = dir.join("content.bin");
        persistent_imp::replace(&path, b"truncated");
        persistent_imp::replace(&path, b"complete video");
        assert_eq!(std::fs::read(&path).unwrap(), b"complete video");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The front end can be the one that creates the cache — it stages a
    /// recording before the account has ever cached a download — and
    /// `create_dir_all` made it at the umask's mode. Nothing on this side
    /// ever tightened it afterwards.
    #[cfg(unix)]
    #[test]
    fn a_cache_this_front_end_creates_is_ours_alone() {
        let dir = scratch("create").join("media");
        make_private(&dir).expect("the cache is created");

        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700,
            "the cache was left reachable by other accounts on this machine"
        );
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn deferred_file_reads_enforce_the_byte_limit_and_preserve_exact_bytes() {
        let path = std::env::temp_dir().join(format!(
            "oxidezap-bounded-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::write(&path, [1, 2, 3, 4]).unwrap();
        assert!(read_bounded(&path, 3).is_err());
        assert_eq!(read_bounded(&path, 4).unwrap(), [1, 2, 3, 4]);
        assert_eq!(read_bounded(&path, 100).unwrap(), [1, 2, 3, 4]);
        std::fs::write(&path, []).unwrap();
        assert!(read_bounded(&path, 0).unwrap().is_empty());
        std::fs::remove_file(&path).unwrap();
        assert!(read_bounded(&path, 4).is_err());
        assert!(
            Directory
                .read_deferred("not/a/key", 4)
                .blocking_recv()
                .unwrap()
                .is_err()
        );
    }

    #[test]
    fn sticker_sources_charge_each_frame_and_keep_sidebar_previews_still() {
        let raw = crate::utils::animated_webp_tests::animation(3);
        let (animated, bytes) = decode_source(&raw, true).unwrap();
        assert_eq!(animated.frame_count(), 3);
        assert_eq!(bytes, animated.as_bytes(0).unwrap().len() as u64 * 3);
        let (still, bytes) = decode_source(&raw, false).unwrap();
        assert_eq!(still.frame_count(), 1);
        assert_eq!(bytes, still.as_bytes(0).unwrap().len() as u64);
    }

    #[test]
    fn image_sources_follow_the_media_budget() {
        let mut cache = SourceCache::default();
        let dummy = || -> Arc<RenderImage> {
            Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
                image::RgbaImage::new(1, 1)
            ),]))
        };

        cache.put(
            "old".to_string(),
            dummy(),
            oxidezap_core::DECODED_IMAGE_BUDGET_BYTES,
        );
        cache.put("new".to_string(), dummy(), 1);

        assert!(cache.get("old").is_none());
        assert!(cache.get("new").is_some());
    }

    #[test]
    fn image_sources_have_an_entry_ceiling_when_their_cost_is_unknown() {
        let mut cache = SourceCache::default();
        let dummy = || -> Arc<RenderImage> {
            Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
                image::RgbaImage::new(1, 1)
            ),]))
        };
        for index in 0..=MAX_SOURCE_ENTRIES {
            cache.put(index.to_string(), dummy(), 0);
        }

        assert_eq!(cache.entries.len(), MAX_SOURCE_ENTRIES);
        assert!(cache.get("0").is_none());
        assert!(cache.get(&MAX_SOURCE_ENTRIES.to_string()).is_some());
    }

    #[test]
    fn scanning_for_missing_avatars_does_not_evict_the_visible_photo() {
        let mut cache = SourceCache::default();
        let image = Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
            image::RgbaImage::new(1, 1)
        )]));
        for index in 0..MAX_SOURCE_ENTRIES {
            cache.put(index.to_string(), image.clone(), 4);
        }
        assert!(cache.get("0").is_some());
        for index in 0..MAX_SOURCE_ENTRIES {
            assert!(cache.contains(&index.to_string()));
        }
        cache.put("next".into(), image, 4);
        assert!(cache.contains("0"));
        assert!(!cache.contains("1"));
    }

    #[test]
    fn avatar_previews_preserve_aspect_ratio_and_fit_the_cache_slots() {
        for (height, expected_cost) in [(512, 64 * 32 * 4), (1024, 64 * 64 * 4)] {
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgba8(1024, height)
                .write_to(&mut bytes, image::ImageFormat::Png)
                .unwrap();
            let (image, decoded_size) = decode_avatar(bytes.get_ref()).unwrap();
            assert_eq!(decoded_size, expected_cost);
            assert_eq!(image.as_bytes(0).unwrap().len() as u64, decoded_size);
            assert!(
                decoded_size * MAX_SOURCE_ENTRIES as u64
                    <= oxidezap_core::DECODED_IMAGE_BUDGET_BYTES
            );
        }
    }

    #[test]
    fn avatar_decoder_rejects_excessive_pixel_count() {
        let image = image::DynamicImage::new_rgb8(2048, 2048);
        let mut bytes = Vec::new();
        image
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();

        assert!(decode_avatar(&bytes).is_none());
    }

    /// GPUI renders `RenderImage` as BGRA, so RGBA handed straight to it drew
    /// every photo with red and blue exchanged while vectors stayed correct.
    /// Asymmetric channels on purpose: a grey pixel has R == B and passes both
    /// ways, which is exactly how this shipped unnoticed.
    #[test]
    fn an_avatar_reaches_gpui_in_bgra_not_rgba() {
        let rgba = image::Rgba([255, 20, 40, 255]);
        let mut decoded = image::RgbaImage::from_pixel(1, 1, rgba);
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(std::mem::take(&mut decoded))
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();

        let (image, _) = decode_avatar(&bytes).expect("a 1x1 avatar decodes");
        let pixels = image.as_bytes(0).expect("the one frame");

        assert_eq!(
            pixels,
            [40, 20, 255, 255],
            "red and blue were not swapped, so the renderer reads them backwards"
        );
        assert_eq!(pixels[3], 255, "alpha must survive the swap");
    }

    /// And the payload does not go through whatever is at the name. A staged
    /// key is `u-` plus a local id — a process id, a millisecond and a
    /// counter, none of them secret — so a link planted under one made this
    /// write truncate and fill somebody else's file.
    #[cfg(unix)]
    #[test]
    fn staging_does_not_follow_a_planted_link() {
        let dir = scratch("link");
        std::fs::create_dir_all(&dir).unwrap();
        let victim = dir.join("victim");
        std::fs::write(&victim, b"somebody else's file").unwrap();
        let staged = dir.join("u-audio_4242_1764000000000_0");
        std::os::unix::fs::symlink(&victim, &staged).unwrap();

        write_new(&staged, b"a voice note").expect("a leftover name is not a failure");

        assert_eq!(
            std::fs::read(&victim).unwrap(),
            b"somebody else's file",
            "the recording was written through the link"
        );
        assert_eq!(std::fs::read(&staged).unwrap(), b"a voice note");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Persistent content-addressed disk cache for downloaded chat media so images,
/// stickers, videos, and voice notes are never re-downloaded across chats or restarts.
pub(crate) fn read_persistent_media_async(
    content_hash: Vec<u8>,
) -> tokio::sync::oneshot::Receiver<Option<Vec<u8>>> {
    persistent_imp::read_async(content_hash)
}

pub(crate) fn write_persistent_media_async(content_hash: Vec<u8>, bytes: Arc<Vec<u8>>) {
    persistent_imp::write_async(content_hash, bytes);
}

#[cfg(not(target_family = "wasm"))]
mod persistent_imp {
    const MAX_PERSISTENT_BYTES: usize = 64 * 1024 * 1024;

    fn cache_path(hash: &[u8]) -> Option<std::path::PathBuf> {
        if hash.is_empty() {
            return None;
        }
        let base = oxidezap_ipc::media_path("probe")?;
        let dir = base.parent()?.join("gui-dl");
        let mut name = String::with_capacity(hash.len() * 2 + 4);
        for b in hash {
            use std::fmt::Write as _;
            let _ = write!(name, "{b:02x}");
        }
        name.push_str(".bin");
        Some(dir.join(name))
    }

    pub(super) fn read_async(hash: Vec<u8>) -> tokio::sync::oneshot::Receiver<Option<Vec<u8>>> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let result = cache_path(&hash).and_then(|path| {
                let meta = std::fs::metadata(&path).ok()?;
                if meta.len() == 0 || meta.len() as usize > MAX_PERSISTENT_BYTES {
                    return None;
                }
                std::fs::read(&path).ok()
            });
            let _ = tx.send(result);
        });
        rx
    }

    pub(super) fn write_async(hash: Vec<u8>, bytes: std::sync::Arc<Vec<u8>>) {
        if hash.is_empty() || bytes.is_empty() || bytes.len() > MAX_PERSISTENT_BYTES {
            return;
        }
        std::thread::spawn(move || {
            let Some(path) = cache_path(&hash) else {
                return;
            };
            replace(&path, &bytes);
        });
    }

    pub(super) fn replace(path: &std::path::Path, bytes: &[u8]) {
        let Some(dir) = path.parent() else { return };
        if super::make_private(dir).is_err() {
            return;
        }
        static NEXT_WRITE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let id = NEXT_WRITE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = path.with_extension(format!("{}.{}.tmp", std::process::id(), id));
        if super::write_new(&tmp, bytes)
            .and_then(|()| std::fs::rename(&tmp, path))
            .is_err()
        {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

#[cfg(target_family = "wasm")]
mod persistent_imp {
    pub(super) fn read_async(_hash: Vec<u8>) -> tokio::sync::oneshot::Receiver<Option<Vec<u8>>> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = tx.send(None);
        rx
    }

    pub(super) fn write_async(_hash: Vec<u8>, _bytes: std::sync::Arc<Vec<u8>>) {}
}
