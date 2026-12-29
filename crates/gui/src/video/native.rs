//! A video attachment, decoded a frame at a time.
//!
//! Pulled by index rather than pushed: the timeline asks for the frame it is
//! about to draw, so what is held is the *compressed* samples plus one
//! decoded picture, and an unplayed video in a scrolled-past bubble costs
//! what its file costs. A whole decode up front is the same video as tens of
//! megabytes of YUV, per attachment, in a window that has no idea which of
//! them anybody will watch.
//!
//! The container above it is [`super::demux`], which is the same reader the
//! browser's decoder uses: only the decode differs, so only the decode is
//! here.
//!
//! Decode is openh264 and the YUV→RGBA conversion is `YUVSource::write_rgba8`
//! (SIMD where available), which is the pipeline Zed's livekit_client uses on
//! Linux and for the same reason: upstream GPUI has no YUV surface there, so
//! the macOS `CVPixelBuffer` route has no counterpart and the convert happens
//! on the CPU.
//!
//! Nothing here writes an INFO line. Opening an attachment parses a container
//! and reads a parameter set, and every one of those numbers is derived from
//! a file somebody sent: worth having when a video will not play, and not
//! worth a dozen lines in the journal every time one is opened.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use openh264::OpenH264API;
use openh264::decoder::{DecodedYUV, Decoder, DecoderConfig, Flush};
use openh264::formats::YUVSource;
use smallvec::SmallVec;

use super::audio::VideoAudio;
use super::demux::{StreamingFrame, Track, nal_types};
use super::geometry::{
    MAX_VIDEO_PIXELS, Rotation, declares_more_than, declares_unreadably, frame_byte_len,
    write_bgra_rotated,
};

/// An openh264 decoder that flushes only when asked to.
///
/// The crate's default flushes after every sample that yields no picture. On
/// a stream with B-frames — what a phone records — that pulls pictures out of
/// openh264's reorder queue early, the queue runs out of pictures a few
/// frames into every group of pictures (`dsOutOfMemory`, 0x4000), and the
/// rest of the group is refused until the next keyframe: a phone's video
/// played at about one frame in six. Flushing belongs at the end of the
/// stream, which is [`StreamingVideoDecoder::drain`].
fn new_decoder() -> Result<Decoder, openh264::Error> {
    Decoder::with_api_config(
        OpenH264API::from_source(),
        DecoderConfig::new().flush_after_decode(Flush::NoFlush),
    )
}

/// Convert a decoded picture into the image the window draws, turned the way
/// the track says.
///
/// `rgba_buffer` is scratch kept across frames and resized when a frame's own
/// geometry says to; see [`frame_byte_len`].
fn to_image(
    yuv: &DecodedYUV<'_>,
    rotation: Rotation,
    rgba_buffer: &mut Vec<u8>,
    frame_size: &mut (usize, usize),
) -> Option<Arc<RenderImage>> {
    let (frame_width, frame_height) = yuv.dimensions();
    let Some(byte_len) = frame_byte_len(frame_width, frame_height) else {
        log::warn!("refusing a {frame_width}x{frame_height} video frame");
        return None;
    };
    if *frame_size != (frame_width, frame_height) {
        *rgba_buffer = vec![0u8; byte_len];
        *frame_size = (frame_width, frame_height);
    }

    // openh264 writes RGBA directly (SIMD path `write_rgba8_f32x8` when the
    // host supports it, scalar fallback otherwise).
    yuv.write_rgba8(rgba_buffer);

    // `RenderImage` reads the buffer as BGRA, and the frame still has to be
    // turned the way the track says.
    let mut owned = vec![0u8; byte_len];
    write_bgra_rotated(rgba_buffer, frame_width, frame_height, rotation, &mut owned);
    let (display_width, display_height) = if rotation.transposes() {
        (frame_height, frame_width)
    } else {
        (frame_width, frame_height)
    };
    let Some(image) = RgbaImage::from_raw(display_width as u32, display_height as u32, owned)
    else {
        log::warn!("RgbaImage::from_raw failed (size mismatch)");
        return None;
    };
    Some(Arc::new(RenderImage::new(SmallVec::from_elem(
        Frame::new(image),
        1,
    ))))
}

/// Streaming video decoder that decodes frames on-demand.
pub struct StreamingVideoDecoder {
    /// The container's video track: its samples, its parameter sets and its
    /// timing, read by the demux both targets share.
    track: Track,
    /// Current decoder state
    decoder: Decoder,
    /// Index of last decoded frame (-1 if none)
    last_decoded_index: i32,
    /// The presentation rank of the next picture the decoder hands out.
    next_output_rank: usize,
    /// Currently decoded frame (only 1 in memory)
    current_frame: Option<StreamingFrame>,
    /// Reusable RGBA scratch the decoder writes into, kept across frames: the
    /// buffer handed to `RenderImage` is a second one, because the channel
    /// swap and the rotation both read the source while writing elsewhere.
    ///
    /// Resized when a frame's own geometry says to; see [`frame_byte_len`].
    rgba_buffer: Vec<u8>,
    /// What the last frame was, so an unchanged one reuses the buffer.
    frame_size: (usize, usize),
}

impl StreamingVideoDecoder {
    /// Create a new streaming video decoder from MP4 data
    pub fn new(mp4_data: &[u8]) -> Result<Self> {
        // The declared frame is bounded before the container is walked; see
        // [`Track::read`].
        let track = Track::read(mp4_data)?;

        // Calculate memory savings
        let compressed_size: usize = track.samples.iter().map(|s| s.data.len()).sum();
        let pixels = track.width as usize * track.height as usize;
        let yuv_frame_size = (pixels * 3) / 2; // YUV420 = 1.5 bytes/pixel
        let bgra_frame_size = pixels * 4;
        log::debug!(
            "StreamingVideoDecoder: H.264={} KB, YUV frame={} KB (vs {} KB BGRA, {:.0}% savings)",
            compressed_size / 1024,
            yuv_frame_size / 1024,
            bgra_frame_size / 1024,
            (1.0 - yuv_frame_size as f64 / bgra_frame_size as f64) * 100.0
        );

        // The container's declaration was bounded above; this is the number
        // the decoder would actually allocate from, read before it is handed
        // one.
        if let Some((coded_width, coded_height)) =
            declares_more_than(&track.sps_pps, MAX_VIDEO_PIXELS)
        {
            return Err(anyhow!(
                "Coded video dimensions out of range: {}x{}",
                coded_width,
                coded_height
            ));
        }
        if declares_unreadably(&track.sps_pps) {
            return Err(anyhow!("Coded video dimensions could not be read"));
        }

        // Create decoder
        let decoder = new_decoder().context("Failed to create H.264 decoder")?;

        Ok(Self {
            track,
            decoder,
            last_decoded_index: -1,
            next_output_rank: 0,
            current_frame: None,
            // Sized by the first frame that arrives, from its own geometry.
            rgba_buffer: Vec::new(),
            frame_size: (0, 0),
        })
    }

    /// Get total number of frames
    pub fn frame_count(&self) -> usize {
        self.track.frame_count()
    }

    /// Get video duration
    pub fn duration(&self) -> Duration {
        self.track.duration
    }

    /// Seek to a specific time and decode that frame
    pub fn seek(&mut self, time: Duration) -> usize {
        let rank = self.track.index_at(time);
        self.seek_to_frame(rank);
        rank
    }

    /// Decode until the picture at `target_rank` comes out, and keep it.
    ///
    /// `target_rank` is a position in presentation order — what the player
    /// and the scrubber count in — while samples go in in decode order. On a
    /// stream with B-frames openh264 holds pictures back and hands them out in
    /// presentation order, so the walk counts what has come out
    /// (`next_output_rank`) rather than inferring it from what went in.
    pub fn seek_to_frame(&mut self, target_rank: usize) {
        if target_rank >= self.track.samples.len() {
            return;
        }

        // If we're already at this frame, no need to decode
        if let Some(ref frame) = self.current_frame
            && frame.index == target_rank
        {
            return;
        }

        // Behind what has already come out: the decoder's state is no use,
        // so it is rebuilt — from the keyframe the target is coded against
        // rather than from the start of the file. Dragging into the middle of
        // three minutes at thirty frames a second re-decoded about 2700
        // frames, on the thread that draws the window.
        if target_rank < self.next_output_rank {
            self.reset_decoder();
            let keyframe = self.track.keyframe_for(target_rank);
            self.last_decoded_index = keyframe as i32 - 1;
            self.next_output_rank = self.track.rank_of(keyframe);
        }

        let mut index = (self.last_decoded_index + 1) as usize;
        while self.next_output_rank <= target_rank && index < self.track.samples.len() {
            self.decode_frame(index, Some(target_rank));
            index += 1;
        }

        // The last pictures are still held for reordering once every sample
        // is in; only a flush hands them out.
        if self.next_output_rank <= target_rank {
            self.drain(target_rank);
        }
    }

    /// Flush the pictures the decoder is still holding, keeping the one at or
    /// past `target_rank`. Only at the end of the stream: see [`new_decoder`].
    fn drain(&mut self, target_rank: usize) {
        let Ok(pictures) = self.decoder.flush_remaining() else {
            return;
        };
        for yuv in pictures {
            let rank = self.next_output_rank;
            self.next_output_rank += 1;
            if rank >= target_rank
                && let Some(image) = to_image(
                    &yuv,
                    self.track.rotation,
                    &mut self.rgba_buffer,
                    &mut self.frame_size,
                )
            {
                self.current_frame = Some(StreamingFrame {
                    image,
                    timestamp: self.track.timestamp_of(rank),
                    index: rank,
                });
                return;
            }
        }
    }

    /// Reset decoder state (needed when seeking backward)
    fn reset_decoder(&mut self) {
        // Create new decoder instance
        if let Ok(new_decoder) = new_decoder() {
            self.decoder = new_decoder;
            self.last_decoded_index = -1;
            self.next_output_rank = 0;

            // Feed SPS/PPS to initialize
            if !self.track.sps_pps.is_empty() {
                let _ = self.decoder.decode(&self.track.sps_pps);
            }
        }
    }

    /// Decode the sample at `index`, which is a decode index.
    ///
    /// `keep` is the presentation rank to publish the picture under when this
    /// is the sample the seek was after, and `None` for the ones decoded only
    /// to reach it. A rank rather than a flag because the picture is labelled
    /// with where it is *shown*, and that is not where it was decoded.
    fn decode_frame(&mut self, index: usize, keep: Option<usize>) {
        let Some(sample) = self.track.samples.get(index) else {
            return;
        };

        let is_keyframe = sample.is_keyframe;
        let sample_size = sample.data.len();

        // Log first frame decode attempt
        if index == 0 {
            log::debug!(
                "Decoding first frame: keyframe={}, size={} bytes, kept as={:?}",
                is_keyframe,
                sample_size,
                keep
            );
        }

        // A sample may declare a picture of its own, and it is read before
        // the decoder allocates from it. Not a gap to recover from: every
        // unit after this one references a picture that was never decoded,
        // so the stream stays refused until one that fits declares itself.
        if let Some((coded_width, coded_height)) =
            declares_more_than(&sample.data, MAX_VIDEO_PIXELS)
        {
            log::warn!("refusing a {coded_width}x{coded_height} video stream");
            self.last_decoded_index = index as i32;
            return;
        }
        if declares_unreadably(&sample.data) {
            log::warn!("refusing a video stream whose parameter set cannot be read");
            self.last_decoded_index = index as i32;
            return;
        }

        // For keyframes, feed SPS/PPS first
        if is_keyframe && !self.track.sps_pps.is_empty() {
            log::debug!("Feeding SPS/PPS before keyframe {}", index);
            let _ = self.decoder.decode(&self.track.sps_pps);
        }

        // Decode the sample
        match self.decoder.decode(&self.track.samples[index].data) {
            Ok(Some(yuv)) => {
                self.last_decoded_index = index as i32;

                if index == 0 {
                    let (y_stride, u_stride, v_stride) = yuv.strides();
                    log::trace!(
                        "First frame decoded: strides=({}, {}, {}), plane sizes=({}, {}, {})",
                        y_stride,
                        u_stride,
                        v_stride,
                        yuv.y().len(),
                        yuv.u().len(),
                        yuv.v().len()
                    );
                }

                // Pictures come out in presentation order, a sample or two
                // behind the one fed in when the stream reorders, so this one
                // is the next rank out rather than the sample's own. Kept at
                // or past the target: a picture the decoder dropped must not
                // leave the walk with nothing to show.
                let rank = self.next_output_rank;
                self.next_output_rank += 1;
                if keep.is_some_and(|target| rank >= target)
                    && let Some(image) = to_image(
                        &yuv,
                        self.track.rotation,
                        &mut self.rgba_buffer,
                        &mut self.frame_size,
                    )
                {
                    self.current_frame = Some(StreamingFrame {
                        image,
                        timestamp: self.track.timestamp_of(rank),
                        index: rank,
                    });
                }
            }
            Ok(None) => {
                // Decoder needs more data (buffering)
                self.last_decoded_index = index as i32;
                if index == 0 {
                    log::warn!(
                        "First frame returned None (decoder buffering) - may need more data"
                    );
                }
            }
            Err(e) => {
                // Get NAL types for debugging
                let nal_types = nal_types(&self.track.samples[index].data);
                let error_str = format!("{}", e);

                // Parse native error code and provide human-readable explanation
                let error_explanation = if error_str.contains("Native:") {
                    // Extract native code from error string like "Native:16"
                    let native_code = error_str
                        .split("Native:")
                        .nth(1)
                        .and_then(|s| s.split('.').next())
                        .and_then(|s| s.trim().parse::<i32>().ok())
                        .unwrap_or(-1);

                    match native_code {
                        1 => "dsFramePending - decoder needs more data, not enough NAL units",
                        2 => "dsRefLost - reference frame lost, may need to seek to keyframe",
                        3 => "dsBitstreamError - corrupted bitstream or invalid NAL",
                        4 => "dsDepLayerLost - dependency layer lost",
                        5 => "dsNoParamSets - missing SPS/PPS parameter sets",
                        6 => "dsDataErrorConcealed - error concealed, frame may be corrupted",
                        16 => {
                            "dsInvalidArgument - invalid data passed to decoder (possibly wrong NAL format or corrupted frame)"
                        }
                        32 => "dsInitialOptExpected - initialization option expected",
                        64 => "dsOutOfMemory - decoder ran out of memory",
                        _ => "unknown error code",
                    }
                } else {
                    "see error details above"
                };

                log::warn!(
                    "Failed to decode frame {} (keyframe={}, size={} bytes, NAL types={:?}): {} - {}",
                    index,
                    is_keyframe,
                    sample_size,
                    nal_types,
                    e,
                    error_explanation
                );

                // If this is after many consecutive failures, it might indicate a codec issue
                if index > 0 && index.is_multiple_of(100) {
                    log::warn!(
                        "Multiple decode failures - video may use unsupported H.264 features (B-frames, high profile, etc.)"
                    );
                }

                self.last_decoded_index = index as i32;
            }
        }
    }

    /// Why the decoder stopped, if it has.
    ///
    /// Never: this decoder reports a refused sample where it happens and
    /// carries no failure past it. The browser's is asynchronous and does,
    /// so the player asks both and only one ever answers.
    pub fn failure(&self) -> Option<String> {
        None
    }

    pub fn poll_frame(&mut self, rank: usize) -> Result<(), String> {
        // The native decoder drains synchronously in seek_to_frame.
        self.current_frame
            .as_ref()
            .filter(|frame| frame.index == rank)
            .map(|_| ())
            .ok_or_else(|| "no decodable video frame".into())
    }

    /// Get current decoded frame
    pub fn current_frame(&self) -> Option<&StreamingFrame> {
        self.current_frame.as_ref()
    }

    /// Drop conversion scratch while cached, retaining the codec reference
    /// chain and poster so replay does not have to decode the first frame again.
    pub fn release(&mut self) {
        self.rgba_buffer = Vec::new();
        self.frame_size = (0, 0);
    }

    /// Reset to first frame
    pub fn reset(&mut self) {
        self.reset_decoder();
        self.current_frame = None;
        self.seek_to_frame(0);
    }

    /// Take the audio data (consumes it from the decoder)
    pub fn take_audio(&mut self) -> Option<VideoAudio> {
        self.track.audio.take()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::geometry::Rotation;
    use super::*;

    /// Synthetic encoded samples, with no user media or external tools.
    pub(crate) fn synthetic_video() -> Vec<u8> {
        use mp4::{AvcConfig, Bytes, MediaConfig, Mp4Config, Mp4Sample, Mp4Writer, TrackConfig};
        use openh264::encoder::Encoder;
        use openh264::formats::{RgbSliceU8, YUVBuffer};
        use std::io::Cursor;
        let mut encoder = Encoder::with_api_config(
            openh264::OpenH264API::from_source(),
            openh264::encoder::EncoderConfig::new()
                .intra_frame_period(openh264::encoder::IntraFramePeriod::from_num_frames(4)),
        )
        .unwrap();
        let pixels = vec![80; 128 * 96 * 3];
        let mut samples = Vec::new();
        let mut sps = Vec::new();
        let mut pps = Vec::new();
        for _ in 0..8 {
            let encoded = encoder
                .encode(&YUVBuffer::from_rgb8_source(RgbSliceU8::new(
                    &pixels,
                    (128, 96),
                )))
                .unwrap()
                .to_vec();
            let mut sample = Vec::new();
            let mut sync = false;
            for nal in openh264::nal_units(&encoded) {
                let nal = if nal.starts_with(&[0, 0, 0, 1]) {
                    &nal[4..]
                } else {
                    &nal[3..]
                };
                match nal[0] & 31 {
                    7 => sps = nal.to_vec(),
                    8 => pps = nal.to_vec(),
                    _ => {
                        sync |= nal[0] & 31 == 5;
                        sample.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                        sample.extend_from_slice(nal);
                    }
                }
            }
            samples.push((sample, sync));
        }
        let mut writer = Mp4Writer::write_start(
            Cursor::new(Vec::new()),
            &Mp4Config {
                major_brand: (*b"isom").into(),
                minor_version: 512,
                compatible_brands: vec![(*b"isom").into()],
                timescale: 1000,
            },
        )
        .unwrap();
        writer
            .add_track(&TrackConfig::from(MediaConfig::AvcConfig(AvcConfig {
                width: 128,
                height: 96,
                seq_param_set: sps,
                pic_param_set: pps,
            })))
            .unwrap();
        for (index, (bytes, sync)) in samples.into_iter().enumerate() {
            writer
                .write_sample(
                    1,
                    &Mp4Sample {
                        start_time: index as u64 * 40,
                        duration: 40,
                        rendering_offset: 0,
                        is_sync: sync,
                        bytes: Bytes::from(bytes),
                    },
                )
                .unwrap();
        }
        writer.write_end().unwrap();
        writer.into_writer().into_inner()
    }

    #[test]
    fn release_drops_scratch_without_redecoding_cached_frames() {
        let data = synthetic_video();
        let mut decoder = StreamingVideoDecoder::new(&data).unwrap();
        let mut reference = StreamingVideoDecoder::new(&data).unwrap();
        for _ in 0..20 {
            for rank in [0, 3, 7, 2] {
                decoder.release();
                decoder.seek_to_frame(rank);
                reference.seek_to_frame(rank);
                let frame = decoder.current_frame().expect("decoded picture");
                let expected = reference.current_frame().unwrap();
                assert_eq!(frame.index, expected.index);
                assert_eq!(frame.timestamp, expected.timestamp);
                assert_eq!(frame.image.as_bytes(0), expected.image.as_bytes(0));
            }
            assert!(decoder.rgba_buffer.capacity() >= 128 * 96 * 4);
            let samples = decoder.track.samples.as_ptr();
            decoder.release();
            decoder.release();
            let frame = decoder.current_frame().unwrap();
            let image = frame.image.clone();
            let index = frame.index;
            let cursor = decoder.last_decoded_index;
            decoder.seek_to_frame(index);
            assert_eq!(decoder.last_decoded_index, cursor);
            assert!(Arc::ptr_eq(&image, &decoder.current_frame().unwrap().image));
            assert_eq!(decoder.rgba_buffer.capacity(), 0);
            assert_eq!(decoder.track.samples.as_ptr(), samples);
        }
    }

    #[test]
    #[ignore = "synthetic profiling, set OXIDE_VIDEO_PROFILE_MP4"]
    fn profile_idle_video_resources() {
        let data = std::fs::read(std::env::var("OXIDE_VIDEO_PROFILE_MP4").unwrap()).unwrap();
        let rss = || {
            std::fs::read_to_string("/proc/self/status")
                .unwrap()
                .lines()
                .find(|line| line.starts_with("VmRSS:"))
                .unwrap()
                .to_owned()
        };
        let cpu = || {
            let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
            let fields: Vec<_> = stat
                .rsplit_once(')')
                .unwrap()
                .1
                .split_whitespace()
                .collect();
            fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap()
        };
        let legacy = std::env::var_os("OXIDE_VIDEO_PROFILE_LEGACY").is_some();
        let mut decoders = Vec::new();
        for _ in 0..10 {
            let mut decoder = StreamingVideoDecoder::new(&data).unwrap();
            decoder.seek(decoder.duration() / 2);
            assert!(decoder.current_frame().is_some());
            decoders.push(decoder);
        }
        let scratch: usize = decoders.iter().map(|d| d.rgba_buffer.capacity()).sum();
        let frames: usize = decoders
            .iter()
            .map(|d| d.current_frame().unwrap().image.as_bytes(0).unwrap().len())
            .sum();
        let compressed: usize = decoders
            .iter()
            .flat_map(|d| &d.track.samples)
            .map(|s| s.data.capacity())
            .sum();
        println!(
            "loaded codec_count=10 scratch={scratch} decoded_frames={frames} compressed={compressed} {}",
            rss()
        );
        let start_cpu = cpu();
        let start = wacore::time::Instant::now();
        for decoder in &mut decoders {
            decoder.reset();
            if !legacy {
                decoder.release();
            }
        }
        println!(
            "legacy={legacy} close_wall={:?} close_cpu_ticks={} {}",
            start.elapsed(),
            cpu() - start_cpu,
            rss()
        );
        if !legacy {
            assert!(
                decoders
                    .iter()
                    .all(|d| d.rgba_buffer.capacity() == 0 && d.current_frame.is_some())
            );
        }
        let start_cpu = cpu();
        let start = wacore::time::Instant::now();
        for decoder in &mut decoders {
            decoder.seek(Duration::ZERO);
            assert!(decoder.current_frame().is_some());
        }
        println!(
            "reopen_10_wall={:?} reopen_cpu_ticks={} {}",
            start.elapsed(),
            cpu() - start_cpu,
            rss()
        );
    }

    /// The crash a `.mp4` used to cause, and the sizing that stops it.
    ///
    /// `avc1` declares a size and the picture is coded against another; a
    /// remux or a crop is enough. openh264 asserts that the RGBA target
    /// matches what it decoded, so a buffer taken from the declaration ends
    /// the process rather than the playback.
    ///
    /// Encoded and decoded for real, because a hand-built picture would only
    /// prove that this test agrees with itself.
    #[test]
    fn a_frame_larger_than_the_container_declared_does_not_panic() {
        use openh264::encoder::{Encoder, EncoderConfig};
        use openh264::formats::{RgbSliceU8, YUVBuffer};

        let (coded_width, coded_height) = (128usize, 96usize);
        let mut encoder =
            Encoder::with_api_config(openh264::OpenH264API::from_source(), EncoderConfig::new())
                .expect("encoder");
        let pixels = vec![0u8; coded_width * coded_height * 3];
        let unit = encoder
            .encode(&YUVBuffer::from_rgb8_source(RgbSliceU8::new(
                &pixels,
                (coded_width, coded_height),
            )))
            .expect("encode")
            .to_vec();

        let mut decoder = Decoder::new().expect("decoder");
        let yuv = decoder
            .decode(&unit)
            .expect("decode")
            .expect("a keyframe decodes to a picture");
        let (width, height) = yuv.dimensions();

        // What the container claimed, which is not what came out.
        let declared = (64usize, 48usize);
        assert_ne!(declared, (width, height));
        assert_ne!(
            frame_byte_len(declared.0, declared.1),
            frame_byte_len(width, height),
            "the two sizes have to disagree for this to be testing anything"
        );

        // The call that used to end the window, against the buffer this
        // pipeline now hands it.
        let byte_len = frame_byte_len(width, height).expect("within budget");
        let mut rgba = vec![0u8; byte_len];
        yuv.write_rgba8(&mut rgba);

        let mut turned = vec![0u8; byte_len];
        write_bgra_rotated(&rgba, width, height, Rotation::None, &mut turned);
        assert!(
            RgbaImage::from_raw(width as u32, height as u32, turned).is_some(),
            "the image is drawn at the size it decoded at"
        );
    }

    /// A budget read off the container is one a sample walks past: an `avc1`
    /// entry can declare a thumbnail and the picture in front of it declare
    /// 16K, and openh264 allocates from whichever set it saw last.
    ///
    /// Encoded rather than hand-built, for the reason above.
    #[test]
    fn a_sample_declaring_its_own_picture_is_bounded_before_the_decoder_sees_it() {
        use openh264::encoder::{Encoder, EncoderConfig};
        use openh264::formats::{RgbSliceU8, YUVBuffer};

        let (width, height) = (128usize, 96usize);
        let mut encoder =
            Encoder::with_api_config(openh264::OpenH264API::from_source(), EncoderConfig::new())
                .expect("encoder");
        let pixels = vec![0u8; width * height * 3];
        let unit = encoder
            .encode(&YUVBuffer::from_rgb8_source(RgbSliceU8::new(
                &pixels,
                (width, height),
            )))
            .expect("encode")
            .to_vec();

        assert_eq!(
            declares_more_than(&unit, MAX_VIDEO_PIXELS),
            None,
            "an ordinary picture is decoded"
        );
        assert_eq!(
            declares_more_than(&unit, 64 * 48),
            Some((width as u32, height as u32)),
            "one past the budget is refused by what it declares, not by what it decoded to"
        );
        // A unit that declares nothing is decoded against the set before it.
        assert_eq!(declares_more_than(b"nothing here", MAX_VIDEO_PIXELS), None);
        assert!(!declares_unreadably(b"nothing here"));
    }

    /// The way past the budget is a parameter set shaped so the parser gives
    /// up: it declares geometry, so it is not the "decoded against the set
    /// before it" case, and nothing here can check what the decoder is about
    /// to allocate from it.
    #[test]
    fn a_parameter_set_that_cannot_be_read_is_refused() {
        let truncated = [0, 0, 0, 1, 0x67, 0x42];
        assert!(declares_unreadably(&truncated));
        assert_eq!(
            declares_more_than(&truncated, MAX_VIDEO_PIXELS),
            None,
            "and it is not a size, which is why it needs its own answer"
        );
    }
}
