//! Video module for video message playback
//!
//! This module provides:
//! - MP4 demuxing and H.264 decoding, by openh264 or by the browser
//! - Memory-efficient streaming decoder (on-demand frame decoding, ~16x less memory)
//! - Video player state management
//! - Audio extraction from video files (for video audio track playback)
//! - A live call's video, decoded per direction on threads of its own
//!
//! Everything platform-split here is split the one way: a module name, and a
//! `#[cfg_attr(path)]` pair naming the file each target reads it from. There
//! were three spellings of that once — a bare `#[cfg] mod`, a duplicate `mod`
//! item with a `#[path]` on the second, and a `mod`-plus-`use ... as` alias —
//! which is how the browser's decoder came to be called `unsupported`.

/// The audio track inside a video file, and the SPS below it: both are the
/// decoder's, so on the web — where there is none — they compile and nothing
/// reaches them.
#[cfg_attr(target_family = "wasm", allow(dead_code, reason = "no decoder here"))]
mod audio;
/// A live call's two directions: on the desktop, decoded on threads of their
/// own; on a page, by the browser, which is asynchronous already.
#[cfg_attr(target_family = "wasm", path = "call_web.rs")]
#[cfg_attr(not(target_family = "wasm"), path = "call_native.rs")]
mod call;
/// Getting H.264 out of an MP4, for whichever decoder reads it.
mod demux;
pub(crate) use demux::damaged_container;
/// What every decoded picture obeys, whichever decoder produced it.
mod geometry;
mod player;
mod recovery;
#[cfg_attr(target_family = "wasm", allow(dead_code, reason = "no decoder here"))]
mod sps;
mod texture;
/// The browser's own H.264 decoder, standing in for openh264.
#[cfg(target_family = "wasm")]
mod webcodecs;

/// A video attachment, decoded a frame at a time: `openh264` on the desktop,
/// the browser's `VideoDecoder` on a page. The container work above both of
/// them is [`demux`], so this is a decoder swap rather than a second reader.
#[cfg_attr(target_family = "wasm", path = "web.rs")]
#[cfg_attr(not(target_family = "wasm"), path = "native.rs")]
mod platform;

// Memory-efficient streaming decoder (on-demand decoding, ~3MB vs ~48MB)
pub use platform::StreamingVideoDecoder;
#[cfg(all(test, not(target_family = "wasm")))]
pub(crate) use platform::tests::synthetic_video;

// A live call's two directions, decoded off the IPC thread.
#[allow(unused_imports)]
pub use call::{CallFrame, CallVideo, FrameSink, LatestFrames};
pub use recovery::RecoverySink;

// Video player state machine
pub use player::{LoadStage, VideoPlayer, VideoPlayerState};
pub use texture::video_image;

/// Return a decoder with the opening picture ready for playback and poster caching.
///
/// The desktop's is plain Rust and belongs on the background executor:
/// parsing a container and walking its samples is real work and holds up a
/// frame if it runs on the UI thread. The browser's holds JS objects — a
/// `VideoDecoder` and the closures it calls back through — which exist on the
/// thread that made them, and gpui's background executor is a real worker
/// there. So the same call is off-thread on one and inline on the other, and
/// the caller does not carry a `cfg` for it.
#[cfg(not(target_family = "wasm"))]
pub async fn build_decoder(
    cx: &mut gpui::AsyncApp,
    data: std::sync::Arc<Vec<u8>>,
) -> anyhow::Result<StreamingVideoDecoder> {
    use gpui::AppContext as _;
    cx.background_spawn(async move {
        let mut decoder = StreamingVideoDecoder::new(&data)?;
        decoder.seek_to_frame(0);
        decoder.poll_frame(0).map_err(anyhow::Error::msg)?;
        Ok(decoder)
    })
    .await
}

/// The same, with only the half that has to be here left here.
///
/// The demux and the AAC decode are plain Rust over the whole file, twice,
/// and a long attachment opened on the window thread stops scrolling for as
/// long as they take. Only the `VideoDecoder` itself is bound to this thread,
/// so the expensive half goes to the background executor and comes back as a
/// [`demux::Track`] the decoder is built from here.
#[cfg(target_family = "wasm")]
pub async fn build_decoder(
    cx: &mut gpui::AsyncApp,
    data: std::sync::Arc<Vec<u8>>,
) -> anyhow::Result<StreamingVideoDecoder> {
    use gpui::AppContext as _;
    let track = cx
        .background_spawn(async move { demux::Track::read(&data) })
        .await?;
    let mut decoder = StreamingVideoDecoder::attach(track)?;
    decoder.prepare_opening().await?;
    Ok(decoder)
}
