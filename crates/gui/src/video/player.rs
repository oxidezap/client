//! Video player state management

use std::sync::Arc;
use std::time::Duration;

use gpui::RenderImage;
use tokio::sync::oneshot;
use wacore::time::Instant;

use super::audio::VideoAudio;
use super::demux::StreamingFrame;
use super::platform::StreamingVideoDecoder;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadStage {
    Fetching,
    Decoding,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoPlayerState {
    Idle,
    Downloading,
    Decoding,
    Playing,
    Paused,
    Error,
}

impl VideoPlayerState {
    pub fn is_playing(self) -> bool {
        self == Self::Playing
    }

    pub fn is_paused(self) -> bool {
        self == Self::Paused
    }

    pub fn is_loading(self) -> bool {
        matches!(self, Self::Downloading | Self::Decoding)
    }

    pub fn is_error(self) -> bool {
        self == Self::Error
    }
}

/// Video player using StreamingVideoDecoder for memory-efficient on-demand frame decoding.
pub struct VideoPlayer {
    state: VideoPlayerState,
    decoder: Option<StreamingVideoDecoder>,
    playback_start: Option<Instant>,
    playback_origin: Duration,
    paused_at: Option<Duration>,
    paused_seek: Option<(usize, Instant)>,
    speed: f32,
    error: Option<String>,
    current_frame: Option<StreamingFrame>,
    completed: bool,
    audio: Option<Arc<VideoAudio>>,
    completion_tx: Option<oneshot::Sender<()>>,
    preparation: Arc<()>,
}

// A seek before the start of the loaded PCM slice needs a fresh buffer.
fn seek_in_loaded_audio(loaded: f32, remaining: f32) -> Option<f32> {
    (loaded >= remaining && loaded > 0.0).then_some(1.0 - remaining / loaded)
}

impl Default for VideoPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl VideoPlayer {
    pub fn new() -> Self {
        Self {
            state: VideoPlayerState::Idle,
            decoder: None,
            playback_start: None,
            playback_origin: Duration::ZERO,
            paused_at: None,
            paused_seek: None,
            speed: 1.0,
            error: None,
            current_frame: None,
            completed: false,
            audio: None,
            completion_tx: None,
            preparation: Arc::new(()),
        }
    }

    /// Subscribe to playback completion (only one subscriber supported at a time).
    pub fn on_complete(&mut self) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        self.completion_tx = Some(tx);
        rx
    }

    pub fn state(&self) -> VideoPlayerState {
        self.state
    }

    pub fn set_downloading(&mut self) -> Arc<()> {
        self.preparation = Arc::new(());
        self.state = VideoPlayerState::Downloading;
        self.error = None;
        Arc::clone(&self.preparation)
    }

    pub fn owns_preparation(&self, preparation: &Arc<()>) -> bool {
        Arc::ptr_eq(&self.preparation, preparation)
    }

    pub fn set_load_stage(&mut self, stage: LoadStage) {
        self.state = match stage {
            LoadStage::Fetching => VideoPlayerState::Downloading,
            LoadStage::Decoding => VideoPlayerState::Decoding,
        };
    }

    pub fn load(&mut self, mut decoder: StreamingVideoDecoder) {
        log::info!(
            "VideoPlayer::load - frames: {}, duration: {:?}",
            decoder.frame_count(),
            decoder.duration()
        );
        decoder.seek_to_frame(0);
        self.decoder = Some(decoder);
        self.state = VideoPlayerState::Paused;
        self.paused_at = Some(Duration::ZERO);
        let frame_updated = self.update_current_frame();
        log::info!(
            "VideoPlayer::load - frame_updated: {}, current_frame.is_some: {}",
            frame_updated,
            self.current_frame.is_some()
        );
    }

    pub fn set_error(&mut self, error: String) {
        self.pause();
        self.paused_seek = None;
        self.state = VideoPlayerState::Error;
        self.error = Some(error);
    }

    pub fn play(&mut self) {
        if self.decoder.is_none() || self.state.is_error() {
            return;
        }

        self.completed = false;
        self.playback_origin = self.paused_at.unwrap_or(Duration::ZERO);
        self.playback_start = Some(Instant::now());
        self.paused_at = None;
        self.paused_seek = None;
        self.state = VideoPlayerState::Playing;
    }

    pub fn set_audio(&mut self, audio: VideoAudio) {
        self.audio = Some(Arc::new(audio));
    }

    fn remaining_audio(&self) -> Option<(&VideoAudio, usize)> {
        let audio = self.audio.as_ref()?;
        // The mono track and the picture can have different durations.
        let offset = (self.current_time().as_secs_f64() * f64::from(audio.sample_rate)) as usize;
        (offset < audio.samples.len() && audio.sample_rate > 0).then_some((audio, offset))
    }

    pub fn start_audio(&self, output: &mut oxidezap_audio::AudioPlayer) {
        if let Some((audio, offset)) = self.remaining_audio() {
            let remaining = (audio.samples.len() - offset) as f32 / audio.sample_rate as f32;
            if output.is_active()
                && let Some(fraction) = seek_in_loaded_audio(output.total_secs(), remaining)
                && output.seek(fraction)
            {
                return;
            }
            let _ = output.play_video_track(
                Arc::clone(&audio.samples),
                offset,
                audio.sample_rate,
                self.speed,
            );
        } else if output.is_active() {
            output.stop();
        }
    }

    pub fn pause(&mut self) {
        if self.state == VideoPlayerState::Playing {
            let now = self.current_time();
            self.paused_at = Some(now);
            self.playback_origin = now;
            self.playback_start = None;
            self.state = VideoPlayerState::Paused;
        }
    }

    pub fn stop(&mut self) {
        self.paused_seek = None;
        self.completed = false;
        self.playback_start = None;
        self.playback_origin = Duration::ZERO;
        self.paused_at = Some(Duration::ZERO);
        self.state = VideoPlayerState::Paused;
        if let Some(decoder) = &mut self.decoder {
            decoder.reset();
        }
        self.update_current_frame();
        self.completion_tx = None;
    }

    pub fn unload(&mut self) {
        if self.state != VideoPlayerState::Idle {
            *self = Self {
                speed: self.speed,
                ..Self::new()
            };
        }
    }

    /// Stop a hidden viewer and release temporary decode resources.
    /// Invalidate work from this opening, even if the same message reopens.
    pub fn stop_hidden(&mut self) {
        self.preparation = Arc::new(());
        if self.decoder.is_some() {
            self.stop();
            self.release_decoder();
        } else {
            self.state = VideoPlayerState::Idle;
            self.completion_tx = None;
        }
    }

    /// Give up the codec session while this player is not the one playing.
    ///
    /// Separate from `stop`, which is where a poster frame is asked for and
    /// so is exactly where the decoder is still needed. This is for a player
    /// the cache is keeping around: what cost a download stays, and the
    /// session a browser allows only a few of goes back.
    pub fn release_decoder(&mut self) {
        if let Some(decoder) = &mut self.decoder {
            decoder.release();
        }
    }

    pub fn current_time(&self) -> Duration {
        self.playback_start
            .map(|start| self.playback_origin + start.elapsed().mul_f32(self.speed))
            .or(self.paused_at)
            .unwrap_or(Duration::ZERO)
    }

    pub fn speed(&self) -> f32 {
        self.speed
    }

    pub fn set_speed(&mut self, speed: f32) {
        let clamped = speed.clamp(0.25, 4.0);
        if self.state == VideoPlayerState::Playing {
            self.playback_origin = self.current_time();
            self.playback_start = Some(Instant::now());
        }
        self.speed = clamped;
    }

    pub fn duration(&self) -> Duration {
        self.decoder
            .as_ref()
            .map(|d| d.duration())
            .unwrap_or(Duration::ZERO)
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn seek_fraction(&mut self, fraction: f32) -> Duration {
        let clamped = fraction.clamp(0.0, 1.0);
        let target = self
            .decoder
            .as_ref()
            .map(|d| d.duration().mul_f32(clamped))
            .unwrap_or(Duration::ZERO);
        self.completed = false;
        if let Some(decoder) = &mut self.decoder {
            let recovering = self.state.is_error();
            if recovering {
                // A WebCodecs error can close the session permanently.
                decoder.release();
            }
            let rank = decoder.seek(target);
            if recovering && decoder.failure().is_none() {
                self.error = None;
                self.state = VideoPlayerState::Paused;
            }
            self.paused_seek = (self.state.is_paused()
                && decoder
                    .current_frame()
                    .is_none_or(|frame| frame.index != rank))
            .then(|| (rank, Instant::now()));
        }
        self.playback_origin = target;
        if self.state == VideoPlayerState::Playing {
            self.playback_start = Some(Instant::now());
            self.paused_at = None;
        } else {
            self.paused_at = Some(target);
        }
        self.update_current_frame();
        target
    }

    pub fn is_completed(&self) -> bool {
        self.completed
    }

    #[cfg(all(test, not(target_family = "wasm")))]
    pub(crate) fn withhold_first_frame(&mut self) {
        self.stop();
        self.current_frame = None;
    }

    pub fn needs_frame(&self) -> bool {
        self.paused_seek.is_some() || !self.has_frame()
    }

    pub fn has_frame(&self) -> bool {
        self.current_frame.is_some()
    }

    pub fn progress(&self) -> f32 {
        if self.completed {
            return 1.0;
        }
        let Some(decoder) = &self.decoder else {
            return 0.0;
        };
        let duration = decoder.duration().as_secs_f32();
        if duration == 0.0 {
            return 0.0;
        }
        (self.current_time().as_secs_f32() / duration).clamp(0.0, 1.0)
    }

    /// Update the current frame based on playback time. Returns true if frame changed.
    pub fn update(&mut self) -> bool {
        let Some(decoder) = &self.decoder else {
            return false;
        };
        if self.state.is_error() {
            return false;
        }
        if self.state != VideoPlayerState::Playing {
            // Keep the old image visible until the paused seek lands.
            if self.needs_frame()
                && let Some(decoder) = self.decoder.as_mut()
            {
                let rank = self.paused_seek.map_or(0, |(rank, _)| rank);
                if let Err(error) = decoder.poll_frame(rank) {
                    self.set_error(error);
                    return false;
                }
            }
            return self.update_current_frame();
        }

        let current_time = self.current_time();

        if current_time >= decoder.duration() {
            // stop() clears completion_tx, so take it first or the notification is lost
            let completion_tx = self.completion_tx.take();
            self.stop();
            self.completed = true;
            if let Some(tx) = completion_tx {
                let _ = tx.send(());
            }
            return true;
        }

        if let Some(decoder) = &mut self.decoder {
            decoder.seek(current_time);
        }
        self.update_current_frame()
    }

    fn update_current_frame(&mut self) -> bool {
        // Asked every poll, because on a push decoder the failure arrives
        // long after the call that caused it: a chunk refused, the error
        // callback firing, a copy that would not complete. Without this the
        // player stays in `Playing` with no picture and nothing to say, which
        // is the one outcome worse than an error.
        if let Some(reason) = self.decoder.as_ref().and_then(|d| d.failure()) {
            self.set_error(reason);
            return false;
        }
        let frame = self.decoder.as_ref().and_then(|d| d.current_frame());
        if let Some((rank, started)) = self.paused_seek {
            if frame.is_none_or(|frame| frame.index != rank) {
                if started.elapsed() >= Duration::from_secs(10) {
                    self.set_error(crate::tr!(VideoSeekTimedOut).into());
                }
                return false;
            }
            self.paused_seek = None;
        }
        let Some(frame) = frame else {
            return false;
        };

        if self.current_frame.as_ref().is_some_and(|current| {
            current.index == frame.index && Arc::ptr_eq(&current.image, &frame.image)
        }) {
            return false;
        }
        log::debug!(
            "VideoPlayer: frame {} at {} ms",
            frame.index,
            frame.timestamp.as_millis()
        );
        self.current_frame = Some(frame.clone());
        true
    }

    pub fn current_frame(&self) -> Option<Arc<RenderImage>> {
        self.current_frame
            .as_ref()
            .map(|frame| Arc::clone(&frame.image))
    }

    pub fn poster(&self) -> Option<gpui::ImageSource> {
        self.current_frame.as_ref()?.poster()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn only_the_opening_rank_can_be_a_poster_even_with_equal_timestamps() {
        let mut player = VideoPlayer::new();
        let data = super::super::platform::tests::synthetic_video();
        player.load(StreamingVideoDecoder::new(&data).unwrap());
        assert!(player.poster().is_some());
        player.current_frame.as_mut().unwrap().index = 1;
        assert!(player.poster().is_none());
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn resume_uses_elapsed_time_even_when_the_audio_ends_first() {
        let mut player = VideoPlayer::new();
        let data = super::super::platform::tests::synthetic_video();
        player.load(StreamingVideoDecoder::new(&data).unwrap());
        let sample_rate = 1000;
        let len = player.duration().as_millis() as usize * 3 / 4;
        player.set_audio(VideoAudio {
            samples: (0..len).map(|n| n as f32).collect(),
            sample_rate,
        });
        let elapsed = player.seek_fraction(0.5);
        let (audio, offset) = player.remaining_audio().unwrap();
        assert_eq!(audio.sample_rate, sample_rate);
        assert_eq!(audio.samples[offset], elapsed.as_millis() as f32);
        player.seek_fraction(0.75);
        assert!(player.remaining_audio().is_none());
        player.seek_fraction(0.95);
        assert!(player.remaining_audio().is_none());
    }

    #[test]
    fn seeking_reuses_only_the_loaded_part_of_a_track() {
        // An eight-second track resumed at second two has six seconds loaded.
        assert_eq!(seek_in_loaded_audio(6.0, 3.0), Some(0.5));
        assert_eq!(seek_in_loaded_audio(6.0, 6.0), Some(0.0));
        assert_eq!(seek_in_loaded_audio(6.0, 7.0), None);
        assert_eq!(seek_in_loaded_audio(0.0, 1.0), None);
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn paused_seek_keeps_polling_while_the_old_picture_is_visible() {
        let data = super::super::platform::tests::synthetic_video();
        let mut player = VideoPlayer::new();
        player.load(StreamingVideoDecoder::new(&data).unwrap());
        let first = player.current_frame().unwrap();
        player.paused_seek = Some((3, Instant::now()));
        assert!(player.needs_frame());
        player.decoder.as_mut().unwrap().seek_to_frame(2);
        assert!(!player.update_current_frame());
        assert!(Arc::ptr_eq(&first, &player.current_frame().unwrap()));
        player.decoder.as_mut().unwrap().seek_to_frame(3);
        assert!(player.update());
        assert!(player.state().is_paused());
        assert!(!player.needs_frame());
        assert!(!Arc::ptr_eq(&first, &player.current_frame().unwrap()));
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn successful_backward_seek_clears_the_decoder_error() {
        let mut player = VideoPlayer::new();
        player.set_error("no download".into());
        player.seek_fraction(0.0);
        assert!(player.state().is_error());
        let data = super::super::platform::tests::synthetic_video();
        player.load(StreamingVideoDecoder::new(&data).unwrap());
        player.seek_fraction(0.75);
        player.set_error("decode failed".into());
        player.play();
        assert!(player.state().is_error());
        let target = player.seek_fraction(0.25);
        assert!(player.state().is_paused());
        assert_eq!(player.error(), None);
        assert_eq!(player.current_time(), target);
        player.play();
        assert!(player.state().is_playing());
    }

    #[test]
    fn hidden_preparation_cannot_replace_a_reopened_player() {
        let mut player = VideoPlayer::new();
        let old = player.set_downloading();
        player.set_load_stage(LoadStage::Decoding);
        player.stop_hidden();
        assert_eq!(player.state(), VideoPlayerState::Idle);
        assert!(!player.owns_preparation(&old));
        let reopened = player.set_downloading();
        assert!(player.owns_preparation(&reopened));
        assert!(!player.owns_preparation(&old));
        let mut replacement = VideoPlayer::new();
        replacement.set_downloading();
        assert!(!replacement.owns_preparation(&reopened));
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn hidden_player_keeps_poster_and_replays_with_shared_audio() {
        let data = super::super::platform::tests::synthetic_video();
        let decoder = StreamingVideoDecoder::new(&data).unwrap();
        let mut player = VideoPlayer::new();
        player.load(decoder);
        let samples: Arc<[f32]> = vec![0.25; 48000].into();
        player.set_audio(VideoAudio {
            samples: samples.clone(),
            sample_rate: 48000,
        });
        let shared_frame = player.current_frame().unwrap();
        let frame = Arc::downgrade(&shared_frame);
        let completion = player.on_complete();
        player.play();
        player.stop_hidden();
        assert!(
            frame.upgrade().is_some(),
            "another visible owner keeps its frame"
        );
        drop(shared_frame);
        assert!(player.current_frame().is_some());
        assert!(completion.blocking_recv().is_err());
        assert!(player.current_frame().is_some());
        assert_eq!(player.current_time(), Duration::ZERO);
        assert!(Arc::ptr_eq(
            &player.audio.as_ref().unwrap().samples,
            &samples
        ));
        player.play();
        assert!(player.state().is_playing());
        player.update();
        assert!(player.current_frame().is_some());
    }
}
