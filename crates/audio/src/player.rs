//! Audio playback using cpal
//!
//! Plays Opus/OGG audio files for PTT voice message playback.

/// Playing a clip through a sound card, having decoded it here.
///
/// Both halves are unavailable to a page: cpal's WebAudio backend exists, but
/// libopus is C and there is no Opus decoder in this tree a browser can run —
/// which is moot, because a browser decodes Opus itself. The web backend in
/// `crate::web` is a real player rather than a stub; what it shares with this
/// one is [`PlayerError`], so the front end above them has one vocabulary.
#[cfg(not(target_family = "wasm"))]
mod cpal_output {
    use std::io::Cursor;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{FromSample, SampleFormat, SizedSample, Stream, StreamConfig};
    use log::{error, info, warn};
    use ogg::reading::PacketReader;
    use opus::{Channels, Decoder as OpusDecoder};
    use tokio::sync::oneshot;

    use super::PlayerError;
    use crate::playback_start::PlaybackStart;

    /// Samples ready for the output callback.
    ///
    /// The expensive work (Opus decode, output-rate conversion and WSOLA) is
    /// done before this reaches the UI thread. The stream itself still belongs
    /// to `AudioPlayer`, so pause/seek/stop remain cheap UI operations.
    pub struct PreparedAudio {
        samples: Vec<f32>,
        config: StreamConfig,
        sample_format: SampleFormat,
        time_scale: f32,
    }

    enum StreamCmd {
        Pause(std::sync::mpsc::SyncSender<Result<(), String>>),
        Resume(std::sync::mpsc::SyncSender<Result<(), String>>),
        Stop(std::sync::mpsc::SyncSender<()>),
    }

    /// One clip's playback state, owned by its stream's callback.
    ///
    /// A fresh one per track: the previous stream's callback may still
    /// run while it closes, and with shared flags it advanced the new
    /// track's position or marked it finished before it started. Here
    /// it can only ever write its own clip's state.
    struct TrackState {
        position: AtomicUsize,
        is_playing: AtomicBool,
        finished: AtomicBool,
        started: PlaybackStart,
        completion: Mutex<Option<oneshot::Sender<()>>>,
    }

    impl TrackState {
        fn new(completion: Option<oneshot::Sender<()>>) -> Arc<Self> {
            Arc::new(Self {
                position: AtomicUsize::new(0),
                is_playing: AtomicBool::new(false),
                finished: AtomicBool::new(false),
                started: PlaybackStart::default(),
                completion: Mutex::new(completion),
            })
        }

        fn finish(&self) {
            if self.is_playing.swap(false, Ordering::Relaxed) {
                self.finished.store(true, Ordering::Relaxed);
                if let Ok(mut guard) = self.completion.lock()
                    && let Some(tx) = guard.take()
                {
                    let _ = tx.send(());
                }
            }
        }
    }

    /// Owns a `cpal::Stream` on a dedicated OS thread so Windows WASAPI can
    /// initialize its COM apartment (`COINIT_MULTITHREADED`) without colliding
    /// with the GPUI main thread's STA apartment (`RPC_E_CHANGED_MODE`).
    struct StreamHandle {
        cmd_tx: std::sync::mpsc::Sender<StreamCmd>,
    }

    impl StreamHandle {
        fn pause(&self) -> Result<(), String> {
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            self.cmd_tx
                .send(StreamCmd::Pause(tx))
                .map_err(|_| "audio output thread exited".to_string())?;
            rx.recv()
                .map_err(|_| "audio output thread exited".to_string())?
        }

        fn play(&self) -> Result<(), String> {
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            self.cmd_tx
                .send(StreamCmd::Resume(tx))
                .map_err(|_| "audio output thread exited".to_string())?;
            rx.recv()
                .map_err(|_| "audio output thread exited".to_string())?
        }
    }

    impl Drop for StreamHandle {
        fn drop(&mut self) {
            // Wait for the stream to actually close: queueing Stop and
            // starting the next track over a still-open device is how
            // two clips overlapped.
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            if self.cmd_tx.send(StreamCmd::Stop(tx)).is_ok() {
                let _ = rx.recv();
            }
        }
    }

    /// Audio player for PTT voice messages.
    pub struct AudioPlayer {
        stream: Option<StreamHandle>,
        /// The current clip's state; replaced whole per track.
        track: Arc<TrackState>,
        total_samples: u64,
        sample_rate: u32,
        /// Interleaved channels in the output stream.
        ///
        /// `position` and `total_samples` count *samples*, and the resampler
        /// writes one per channel per frame, so a second of stereo audio is two
        /// `sample_rate`s worth of them. Without this the clock ran at double
        /// speed on any stereo device and passed the clip's stated length.
        channels: usize,
        /// How fast the next clip is played, pitch preserved.
        ///
        /// Applied when the samples are prepared rather than by reading the stream
        /// faster: doubling the read rate doubles every frequency with it, and a
        /// voice note at 2× is meant to be the same voice, sooner.
        speed: f32,
        /// Input length over output length, for the clip that is queued.
        ///
        /// The clocks read the *queued* samples, so they have to be scaled by what
        /// the re-timing actually achieved rather than by what was requested: a
        /// video's audio is never stretched, and a clip too short to stretch comes
        /// back unchanged whatever was asked.
        time_scale: f32,
        completion_tx: Option<oneshot::Sender<()>>,
    }

    /// A voice status can advance silently before the user enables sound.
    pub struct VoiceClip(Arc<[f32]>);
    pub struct VoiceDecoder;

    impl VoiceDecoder {
        pub fn prepare(bytes: Arc<Vec<u8>>) -> Result<VoiceClip, PlayerError> {
            let samples = decode_ogg(&bytes)?;
            if samples.is_empty() {
                return Err(PlayerError::EmptyAudio);
            }
            Ok(VoiceClip(samples.into()))
        }

        pub async fn finish(&self, clip: VoiceClip) -> Result<VoiceClip, PlayerError> {
            Ok(clip)
        }
    }

    impl VoiceClip {
        pub fn duration(&self) -> std::time::Duration {
            std::time::Duration::from_secs_f64(self.0.len() as f64 / 48000.0)
        }

        fn offset(&self, elapsed: std::time::Duration) -> usize {
            (elapsed.as_secs_f64() * 48000.0).round() as usize
        }

        pub fn play_from(
            &self,
            player: &mut AudioPlayer,
            elapsed: std::time::Duration,
        ) -> Result<(), PlayerError> {
            player.play_video_track(self.0.clone(), self.offset(elapsed), 48000, 1.0)
        }
    }

    impl AudioPlayer {
        pub fn voice_decoder(&mut self) -> Result<VoiceDecoder, PlayerError> {
            Ok(VoiceDecoder)
        }
    }

    #[test]
    fn muted_voice_offsets_follow_decoded_time() {
        let voice = VoiceClip(vec![0.0; 96000].into());
        assert_eq!(voice.duration().as_millis(), 2000);
        assert_eq!(voice.offset(std::time::Duration::from_millis(1500)), 72000);
    }

    impl Default for AudioPlayer {
        fn default() -> Self {
            Self::new()
        }
    }

    impl AudioPlayer {
        pub fn new() -> Self {
            Self {
                stream: None,
                track: TrackState::new(None),
                channels: 1,
                total_samples: 0,
                sample_rate: 48000,
                speed: 1.0,
                time_scale: 1.0,
                completion_tx: None,
            }
        }

        /// Choose the speed for the next clip.
        ///
        /// Takes effect at the next [`play`](Self::play): the samples are re-timed
        /// once, up front, so nothing on the audio thread has to know about it.
        pub fn set_speed(&mut self, speed: f32) {
            self.speed = if speed.is_finite() && speed > 0.0 {
                speed.clamp(0.25, 4.0)
            } else {
                1.0
            };
        }

        pub fn speed(&self) -> f32 {
            self.speed
        }

        /// Returns a receiver that fires when playback completes.
        pub fn on_complete(&mut self) -> oneshot::Receiver<()> {
            let (tx, rx) = oneshot::channel();
            self.completion_tx = Some(tx);
            rx
        }

        /// True once per loaded clip, after the output callback consumed samples.
        pub fn take_started(&mut self) -> bool {
            self.track.started.take(self.stream.is_some())
        }

        pub fn is_playing(&self) -> bool {
            self.track.is_playing.load(Ordering::Relaxed)
        }

        /// Never here: this decoder is synchronous, so `play` returns with the
        /// clip already loaded or not at all. The browser's is a promise, and
        /// the callers that follow playback need one question rather than a
        /// `cfg` — see the web player's own.
        pub fn is_loading(&self) -> bool {
            false
        }

        /// Nothing to take: a sound card needs no gesture to be allowed to
        /// make sound. The web player's own explains why the call exists.
        pub fn unlock(&mut self) {}

        /// The same question as [`is_playing`](Self::is_playing) here: there
        /// is no gap between accepting a clip and playing it. The web
        /// player's own explains why the two are asked separately.
        pub fn is_active(&self) -> bool {
            self.is_playing()
        }

        /// How far through the clip playback is, in `0.0..=1.0`.
        ///
        /// Zero when nothing is loaded, so a caller can render a progress bar
        /// without first asking whether there is audio.
        pub fn progress(&self) -> f32 {
            if self.total_samples == 0 {
                return 0.0;
            }
            (self.track.position.load(Ordering::Relaxed) as f32 / self.total_samples as f32)
                .clamp(0.0, 1.0)
        }

        /// Jump to `fraction` of the way through, in `0.0..=1.0`.
        ///
        /// Playback continues from there rather than restarting: the callback
        /// reads this counter every buffer, so moving it is the whole seek. The
        /// counter is in interleaved samples, so the target is rounded down to a
        /// frame boundary — landing mid-frame on a stereo stream swaps the
        /// channels for the rest of the clip.
        pub fn seek(&self, fraction: f32) -> bool {
            if self.total_samples == 0 || self.track.finished.load(Ordering::Relaxed) {
                return false;
            }
            let channels = self.channels.max(1);
            let target = (fraction.clamp(0.0, 1.0) * self.total_samples as f32) as usize;
            let aligned = target - (target % channels);
            // One frame short of the end: landing exactly on it would let the
            // callback fire completion for a seek the user meant as "replay the
            // last moment".
            let last = (self.total_samples as usize).saturating_sub(channels);
            self.track
                .position
                .store(aligned.min(last), Ordering::Relaxed);
            true
        }

        /// Whether the loaded clip played to its end.
        pub fn is_finished(&self) -> bool {
            self.track.finished.load(Ordering::Relaxed)
        }

        /// Interleaved samples in one second of output.
        fn samples_per_sec(&self) -> usize {
            self.sample_rate as usize * self.channels.max(1)
        }

        /// Seconds of audio played so far, on the *clip's* clock.
        ///
        /// Scaled by the speed, so a note played at 2× still counts up to the
        /// duration printed beside it rather than to half of it.
        pub fn elapsed_secs(&self) -> f32 {
            let per_sec = self.samples_per_sec();
            if per_sec == 0 {
                return 0.0;
            }
            self.track.position.load(Ordering::Relaxed) as f32 / per_sec as f32 * self.time_scale
        }

        /// Total length in seconds, or zero when nothing is loaded.
        pub fn total_secs(&self) -> f32 {
            let per_sec = self.samples_per_sec();
            if per_sec == 0 {
                return 0.0;
            }
            self.total_samples as f32 / per_sec as f32 * self.time_scale
        }

        /// Play a voice note, at whatever speed the listener chose.
        pub fn play(&mut self, ogg_data: Vec<u8>) -> Result<(), PlayerError> {
            let prepared = Self::prepare(ogg_data, self.speed)?;
            self.play_prepared(prepared)
        }

        /// Prepare an OGG voice note without touching player state.
        ///
        /// This function is deliberately pure with respect to `AudioPlayer`:
        /// callers can run it on GPUI's background executor and discard a
        /// result when a newer playback request supersedes it.
        pub fn prepare(ogg_data: Vec<u8>, speed: f32) -> Result<PreparedAudio, PlayerError> {
            if ogg_data.is_empty() {
                return Err(PlayerError::EmptyAudio);
            }
            let samples = decode_ogg(&ogg_data)?;
            if samples.is_empty() {
                return Err(PlayerError::EmptyAudio);
            }

            info!("Decoded {} samples for playback", samples.len());
            let (config, sample_format) = output_config()?;
            Ok(prepare_samples(
                &samples,
                48000,
                speed,
                config,
                sample_format,
            ))
        }

        /// Install samples prepared off the UI thread and start their stream.
        pub fn play_prepared(&mut self, prepared: PreparedAudio) -> Result<(), PlayerError> {
            let PreparedAudio {
                samples,
                config,
                sample_format,
                time_scale,
            } = prepared;

            self.replace_stream();
            self.start_output(Output::Prepared(samples), config, sample_format, time_scale)
        }

        /// Play PCM at its original rate, independent of the voice note speed.
        pub fn play_samples(
            &mut self,
            samples: &[f32],
            src_sample_rate: u32,
        ) -> Result<(), PlayerError> {
            self.play_video_samples(samples, src_sample_rate, 1.0)
        }

        pub fn play_video_samples(
            &mut self,
            samples: &[f32],
            src_sample_rate: u32,
            speed: f32,
        ) -> Result<(), PlayerError> {
            self.play_video_track(Arc::from(samples), 0, src_sample_rate, speed)
        }

        pub fn play_video_track(
            &mut self,
            samples: Arc<[f32]>,
            offset: usize,
            src_sample_rate: u32,
            speed: f32,
        ) -> Result<(), PlayerError> {
            self.replace_stream();
            if offset >= samples.len() || src_sample_rate == 0 {
                return Err(PlayerError::EmptyAudio);
            }
            let (config, sample_format) = output_config()?;
            let video = VideoPcm::new(samples, offset, src_sample_rate, speed, config)?;
            let scale = video.time_scale;
            self.start_output(Output::Video(video), config, sample_format, scale)
        }

        fn replace_stream(&mut self) {
            // Preserve completion sender through stop() since it may have been
            // set by on_complete().
            let saved_completion_tx = self.completion_tx.take();
            self.stop();
            self.completion_tx = saved_completion_tx;
        }

        fn start_output(
            &mut self,
            audio_data: Output,
            config: StreamConfig,
            sample_format: SampleFormat,
            time_scale: f32,
        ) -> Result<(), PlayerError> {
            self.sample_rate = config.sample_rate;
            let output_channels = config.channels as usize;
            self.channels = output_channels.max(1);
            self.time_scale = time_scale;
            self.total_samples = audio_data.len() as u64;

            info!(
                "Output config: {} Hz, {} channels, {:?}",
                config.sample_rate, output_channels, sample_format
            );

            // A fresh state for this clip; the previous stream's callback
            // keeps writing its own, never this one's.
            self.track = TrackState::new(self.completion_tx.take());
            let track = self.track.clone();
            let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<(), PlayerError>>(1);
            let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<StreamCmd>();

            // Build and start the stream on a fresh OS thread so Windows WASAPI
            // never hits `RPC_E_CHANGED_MODE` on the UI thread's STA apartment.
            let spawn_res = std::thread::Builder::new()
                .name("oxidezap-audio-out".to_string())
                .spawn(move || {
                    let Some(device) = pick_output_device() else {
                        let _ = ready_tx.send(Err(PlayerError::NoOutputDevice));
                        return;
                    };
                    let stream = match sample_format {
                        SampleFormat::F32 => {
                            build_stream::<f32>(&device, config, audio_data, track.clone())
                        }
                        SampleFormat::I16 => {
                            build_stream::<i16>(&device, config, audio_data, track.clone())
                        }
                        SampleFormat::U16 => {
                            build_stream::<u16>(&device, config, audio_data, track.clone())
                        }
                        other => Err(PlayerError::StreamError(format!(
                            "unsupported output sample format {other:?}"
                        ))),
                    };
                    let stream = match stream {
                        Ok(stream) => stream,
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            return;
                        }
                    };
                    track.is_playing.store(true, Ordering::Relaxed);
                    if let Err(e) = stream.play() {
                        track.is_playing.store(false, Ordering::Relaxed);
                        let _ = ready_tx.send(Err(PlayerError::StreamError(e.to_string())));
                        return;
                    }
                    let _ = ready_tx.send(Ok(()));
                    let mut stream = Some(stream);
                    while let Ok(cmd) = cmd_rx.recv() {
                        match cmd {
                            StreamCmd::Pause(reply) => {
                                let result = stream
                                    .as_ref()
                                    .map(|stream| stream.pause().map_err(|e| e.to_string()))
                                    .unwrap_or_else(|| Err("audio stream closed".to_string()));
                                let _ = reply.send(result);
                            }
                            StreamCmd::Resume(reply) => {
                                let result = stream
                                    .as_ref()
                                    .map(|stream| stream.play().map_err(|e| e.to_string()))
                                    .unwrap_or_else(|| Err("audio stream closed".to_string()));
                                let _ = reply.send(result);
                            }
                            StreamCmd::Stop(reply) => {
                                drop(stream.take());
                                let _ = reply.send(());
                                break;
                            }
                        }
                    }
                });

            let result = match spawn_res {
                Ok(_) => ready_rx.recv().unwrap_or_else(|_| {
                    Err(PlayerError::StreamError("audio thread failed".into()))
                }),
                Err(e) => Err(PlayerError::StreamError(e.to_string())),
            };

            if let Err(e) = result {
                self.track.is_playing.store(false, Ordering::Relaxed);
                // Hand the completion sender back instead of stranding
                // whoever is awaiting it.
                self.completion_tx = self.track.completion.lock().ok().and_then(|mut g| g.take());
                return Err(e);
            }

            self.stream = Some(StreamHandle { cmd_tx });
            info!("Audio playback started");

            Ok(())
        }

        pub fn stop(&mut self) {
            // Dropping the handle waits for the stream to close; the old
            // track's state is then discarded whole, so nothing it does
            // late can touch the next clip.
            self.stream.take();
            self.track = TrackState::new(None);
            self.total_samples = 0;
            self.channels = 1;
            self.completion_tx = None;
        }

        /// Pause the stream. The flag follows the device: reporting "paused" for a
        /// stream that refused to pause would leave the UI describing audio the
        /// user can still hear.
        pub fn pause(&mut self) {
            if let Some(ref stream) = self.stream {
                match stream.pause() {
                    Ok(()) => self.track.is_playing.store(false, Ordering::Relaxed),
                    Err(e) => error!("Audio pause failed: {e}"),
                }
            }
        }

        /// Resume the stream. See [`pause`](Self::pause) for why the flag only
        /// moves on success.
        pub fn resume(&mut self) {
            if let Some(ref stream) = self.stream {
                match stream.play() {
                    Ok(()) => self.track.is_playing.store(true, Ordering::Relaxed),
                    Err(e) => error!("Audio resume failed: {e}"),
                }
            }
        }
    }

    enum Output {
        Prepared(Vec<f32>),
        Video(VideoPcm),
    }

    impl Output {
        fn len(&self) -> usize {
            match self {
                Self::Prepared(samples) => samples.len(),
                Self::Video(video) => video.len,
            }
        }
    }

    /// The cursor is absolute so a seek and a callback boundary use the
    /// same filter neighbourhood as one pass over the entire PCM slice.
    struct VideoPcm {
        samples: Arc<[f32]>,
        offset: usize,
        step: f64,
        taps: Vec<f32>,
        channels: usize,
        len: usize,
        time_scale: f32,
    }

    impl VideoPcm {
        fn new(
            samples: Arc<[f32]>,
            offset: usize,
            src_rate: u32,
            speed: f32,
            config: StreamConfig,
        ) -> Result<Self, PlayerError> {
            let rate = (f64::from(src_rate) * f64::from(super::video_speed(speed))).round() as u32;
            let channels = usize::from(config.channels);
            if rate == 0 || config.sample_rate == 0 || channels == 0 {
                return Err(PlayerError::NoSupportedConfig);
            }
            let step = f64::from(rate) / f64::from(config.sample_rate);
            let frames = (samples.len().saturating_sub(offset) as f64 / step).floor() as usize;
            let len = frames
                .checked_mul(channels)
                .filter(|n| *n > 0)
                .ok_or(PlayerError::EmptyAudio)?;
            let taps = if rate > config.sample_rate {
                crate::resample::lowpass_taps(0.45 * config.sample_rate as f32 / rate as f32)
            } else {
                Vec::new()
            };
            Ok(Self {
                samples,
                offset,
                step,
                taps,
                channels,
                len,
                time_scale: rate as f32 / src_rate as f32,
            })
        }

        fn frame(&self, frame: usize) -> f32 {
            let samples = &self.samples[self.offset..];
            let at = frame as f64 * self.step;
            let i = at as usize;
            let frac = (at - i as f64) as f32;
            let sample = |index| {
                if self.taps.is_empty() {
                    samples[index]
                } else {
                    crate::resample::filtered_at(samples, &self.taps, index)
                }
            };
            let a = sample(i);
            if frac == 0.0 || i + 1 == samples.len() {
                a
            } else {
                a + (sample(i + 1) - a) * frac
            }
        }
    }

    fn fill_output<T: SizedSample + FromSample<f32>>(
        data: &mut [T],
        audio: &Output,
        track: &TrackState,
    ) {
        let pos = track.position.load(Ordering::Relaxed);
        let count = data.len().min(audio.len().saturating_sub(pos));
        let (out, silence) = data.split_at_mut(count);
        if count > 0 {
            track.started.samples(1);
            match audio {
                Output::Prepared(samples) => {
                    for (dst, &src) in out.iter_mut().zip(&samples[pos..]) {
                        *dst = T::from_sample(src);
                    }
                }
                Output::Video(video) => {
                    let mut cursor = pos;
                    let mut remaining = out;
                    while !remaining.is_empty() {
                        let n = remaining
                            .len()
                            .min(video.channels - cursor % video.channels);
                        let (frame, rest) = remaining.split_at_mut(n);
                        frame.fill(T::from_sample(video.frame(cursor / video.channels)));
                        cursor += n;
                        remaining = rest;
                    }
                }
            }
        }
        silence.fill(T::from_sample(0.0));
        // A seek made during this callback owns the next buffer.
        if track
            .position
            .compare_exchange(pos, pos + count, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
            && !silence.is_empty()
        {
            track.finish();
        }
    }

    fn pick_output_device() -> Option<cpal::Device> {
        let host = cpal::default_host();
        #[cfg(windows)]
        {
            // cpal 0.18.2's `DefaultOutput` path initializes STA before calling
            // `activate_audio_interface_sync` (which needs MTA), triggering
            // `RPC_E_CHANGED_MODE` even on a fresh thread. Picking the matching
            // enumerated device uses `IMMDevice::Activate`, which works in STA.
            if let Ok(mut devices) = host.output_devices()
                && let Some(first) = devices.next()
            {
                let wanted = host.default_output_device().and_then(|d| d.id().ok());
                if let Some(wanted) = wanted {
                    if first.id().ok().as_ref() == Some(&wanted) {
                        return Some(first);
                    }
                    for dev in devices {
                        if dev.id().ok().as_ref() == Some(&wanted) {
                            return Some(dev);
                        }
                    }
                }
                return Some(first);
            }
        }
        host.default_output_device()
    }

    /// Build the output stream for the device's sample format, converting our
    /// f32 samples in the callback (same dispatch as call_device's speaker path).
    fn build_stream<T: SizedSample + FromSample<f32>>(
        device: &cpal::Device,
        config: StreamConfig,
        audio: Output,
        track: Arc<TrackState>,
    ) -> Result<Stream, PlayerError> {
        let err_track = track.clone();
        device
            .build_output_stream(
                config,
                move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                    fill_output(data, &audio, &track);
                },
                move |err| {
                    error!("Audio output error: {}", err);
                    // A dead stream produces no further callbacks, so
                    // settling the completion here is the only thing that
                    // keeps a waiter from hanging on audio that stopped.
                    err_track.finish();
                },
                None,
            )
            .map_err(|e| PlayerError::StreamError(e.to_string()))
    }

    fn decode_ogg(ogg_data: &[u8]) -> Result<Vec<f32>, PlayerError> {
        let cursor = Cursor::new(ogg_data);
        let mut packet_reader = PacketReader::new(cursor);
        let mut all_samples: Vec<f32> = Vec::new();
        let mut packet_count = 0;
        let mut decoder: Option<OpusDecoder> = None;
        let mut channel_count = 1usize;
        let mut pre_skip = 0usize;

        while let Some(packet) = packet_reader
            .read_packet()
            .map_err(|e| PlayerError::DecodeError(format!("OGG read error: {}", e)))?
        {
            packet_count += 1;

            // Header packets are identified by signature, not by ordinal
            // position. Skipping packets 1 and 2 unconditionally would eat the
            // first two audio packets of a stream that omits OpusHead — exactly
            // the malformed-but-playable case the fallback below exists for.
            if packet.data.starts_with(b"OpusHead") {
                if packet.data.len() >= 12 {
                    let channels = packet.data[9];
                    // 48kHz priming samples the decoder must discard before real audio
                    pre_skip = u16::from_le_bytes([packet.data[10], packet.data[11]]) as usize;
                    channel_count = if channels > 1 { 2 } else { 1 };
                    let opus_channels = if channel_count == 2 {
                        Channels::Stereo
                    } else {
                        Channels::Mono
                    };
                    decoder = Some(OpusDecoder::new(48000, opus_channels).map_err(|e| {
                        PlayerError::DecodeError(format!("Opus decoder init: {}", e))
                    })?);
                }
                continue;
            }
            if packet.data.starts_with(b"OpusTags") {
                continue;
            }

            // Some malformed-but-playable streams omit OpusHead.
            if decoder.is_none() {
                decoder =
                    Some(OpusDecoder::new(48000, Channels::Mono).map_err(|e| {
                        PlayerError::DecodeError(format!("Opus decoder init: {e}"))
                    })?);
            }
            let Some(dec) = decoder.as_mut() else {
                return Err(PlayerError::DecodeError(
                    "Opus decoder was not initialized".to_string(),
                ));
            };

            let mut output = vec![0.0f32; 5760 * 2];
            match dec.decode_float(&packet.data, &mut output, false) {
                Ok(n) => {
                    // n is frames per channel; the buffer is interleaved
                    output.truncate(n * channel_count);
                    let mono = if channel_count == 2 {
                        output
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|pair| (pair[0] + pair[1]) / 2.0)
                            .collect()
                    } else {
                        output
                    };
                    let skip = pre_skip.min(mono.len());
                    pre_skip -= skip;
                    all_samples.extend_from_slice(&mono[skip..]);
                }
                Err(e) => warn!("Opus decode error (packet {}): {}", packet_count, e),
            }
        }

        info!(
            "Decoded {} packets, {} samples",
            packet_count,
            all_samples.len()
        );

        if all_samples.is_empty() {
            return Err(PlayerError::DecodeError("No samples decoded".to_string()));
        }

        Ok(all_samples)
    }

    fn resample_audio(samples: &[f32], src_rate: u32, dst_rate: u32, channels: usize) -> Vec<f32> {
        if src_rate == 0 || dst_rate == 0 {
            return samples.to_vec();
        }

        if src_rate == dst_rate && channels == 1 {
            return samples.to_vec();
        }

        // Through the crate's one resampler: band-limited when the rate is
        // coming down, read with a fractional cursor. Nearest-neighbour with
        // no filter is what made a 44.1kHz device's playback hiss, and an
        // `f32` cursor is what made a clip past six minutes drift.
        let resampled = crate::resample::resample(samples, src_rate, dst_rate);
        if channels == 1 {
            return resampled;
        }
        let mut output = Vec::with_capacity(resampled.len() * channels);
        for sample in resampled {
            output.extend(std::iter::repeat_n(sample, channels));
        }
        output
    }

    fn prepare_samples(
        samples: &[f32],
        src_sample_rate: u32,
        speed: f32,
        config: StreamConfig,
        sample_format: SampleFormat,
    ) -> PreparedAudio {
        let output_channels = config.channels as usize;
        let resampled = resample_audio(
            samples,
            src_sample_rate,
            config.sample_rate,
            output_channels,
        );
        let before = resampled.len();
        let resampled = crate::timescale::stretch(resampled, output_channels, speed);
        // The ratio achieved, not the one asked for. A short clip may not be
        // stretched at all, and both clocks describe what actually plays.
        let time_scale = if resampled.is_empty() {
            1.0
        } else {
            before as f32 / resampled.len() as f32
        };
        PreparedAudio {
            samples: resampled,
            config,
            sample_format,
            time_scale,
        }
    }

    /// Select the output format once, before the expensive preparation starts.
    ///
    /// The returned value is plain data and is safe to move through GPUI's
    /// background executor. The device is looked up again only when the
    /// prepared samples are installed, where CPAL needs its handle.
    fn output_config() -> Result<(StreamConfig, SampleFormat), PlayerError> {
        let device = pick_output_device().ok_or(PlayerError::NoOutputDevice)?;

        // Try the device's own default shared-mode output config first so WASAPI
        // (and other backends) never reject a synthesized rate/channel combination.
        if let Ok(default_cfg) = device.default_output_config() {
            let sample_format = default_cfg.sample_format();
            if matches!(
                sample_format,
                SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16
            ) {
                return Ok((default_cfg.into(), sample_format));
            }
        }

        // Fallback: prefer F32 (native to our samples), but i16/u16-only devices
        // still play: the callback converts per sample.
        // dispatch (i32/f64/...) are filtered out up front.
        let supported_configs: Vec<_> = device
            .supported_output_configs()
            .map_err(|e| PlayerError::DeviceError(e.to_string()))?
            .filter(|c| {
                matches!(
                    c.sample_format(),
                    SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16
                )
            })
            .collect();

        let supports_48k = |c: &cpal::SupportedStreamConfigRange| {
            c.min_sample_rate() <= 48000 && c.max_sample_rate() >= 48000
        };
        let is_f32 = |c: &cpal::SupportedStreamConfigRange| c.sample_format() == SampleFormat::F32;
        let chosen = supported_configs
            .iter()
            .find(|c| is_f32(c) && supports_48k(c))
            .or_else(|| supported_configs.iter().find(|c| is_f32(c)))
            .or_else(|| supported_configs.iter().find(|c| supports_48k(c)))
            .or_else(|| supported_configs.first())
            .ok_or(PlayerError::NoSupportedConfig)?;

        let sample_format = chosen.sample_format();
        let config: StreamConfig = if supports_48k(chosen) {
            chosen.with_sample_rate(48000)
        } else {
            chosen.with_sample_rate(chosen.min_sample_rate())
        }
        .into();
        Ok((config, sample_format))
    }

    #[cfg(test)]
    mod tests {

        #[test]
        fn video_rate_changes_playout_duration_but_preserves_clip_time() {
            let config = StreamConfig {
                channels: 1,
                sample_rate: 48000,
                buffer_size: cpal::BufferSize::Default,
            };
            for (speed, expected) in [(0.5, 9600), (1.0, 4800), (1.5, 3200), (2.0, 2400)] {
                let prepared =
                    VideoPcm::new(vec![0.0; 4800].into(), 0, 48000, speed, config).unwrap();
                assert_eq!(prepared.len, expected);
                assert_eq!(prepared.len as f32 * prepared.time_scale, 4800.0);
            }
        }

        #[test]
        fn video_callbacks_match_whole_track_resampling_across_seeks() {
            let samples: Arc<[f32]> = (0..4099).map(|i| (i % 97) as f32 / 97.0).collect();
            let offset = 19;
            for (rate, speed, channels) in [
                (48000, 1.0, 2),
                (48000, 2.0, 1),
                (44100, 1.5, 2),
                (44100, 0.5, 2),
                (48000, 1.5, 6),
            ] {
                let config = StreamConfig {
                    channels,
                    sample_rate: 48000,
                    buffer_size: cpal::BufferSize::Default,
                };
                let expected = resample_audio(
                    &samples[offset..],
                    (rate as f32 * speed) as u32,
                    config.sample_rate,
                    usize::from(channels),
                );
                let pcm = VideoPcm::new(samples.clone(), offset, rate, speed, config).unwrap();
                assert!(Arc::ptr_eq(&samples, &pcm.samples));
                let audio = Output::Video(pcm);
                assert_eq!(audio.len(), expected.len());
                let track = TrackState::new(None);
                for start in [0, expected.len() / 2, 7, expected.len() - 1] {
                    track.position.store(start, Ordering::Relaxed);
                    track.is_playing.store(true, Ordering::Relaxed);
                    track.finished.store(false, Ordering::Relaxed);
                    let mut result = vec![f32::NAN; expected.len() - start + 9];
                    for block in result.chunks_mut(127) {
                        fill_output(block, &audio, &track);
                    }
                    let (played, padding) = result.split_at(expected.len() - start);
                    assert_eq!(played, &expected[start..]);
                    assert_eq!(padding, &[0.0; 9]);
                    assert!(track.finished.load(Ordering::Relaxed));
                }
            }
        }

        #[test]
        fn empty_or_invalid_video_tracks_do_not_reach_the_callback() {
            let config = StreamConfig {
                channels: 2,
                sample_rate: 48000,
                buffer_size: cpal::BufferSize::Default,
            };
            for (offset, rate) in [(9, 48000), (usize::MAX, 48000), (0, 0)] {
                assert!(VideoPcm::new(Arc::from([0.0; 9]), offset, rate, 1.5, config).is_err());
            }
        }

        #[test]
        fn the_clock_follows_the_samples_that_were_queued() {
            let mut player = AudioPlayer::default();
            player.set_speed(2.0);
            assert_eq!(player.speed(), 2.0);

            // Nothing has been prepared, so nothing has been re-timed.
            assert_eq!(player.total_secs(), 0.0);
            assert_eq!(player.elapsed_secs(), 0.0);
        }

        /// The old track's callback running late writes only its own
        /// state: the new track neither advances nor finishes.
        #[test]
        fn a_late_callback_from_the_old_track_cannot_touch_the_new_one() {
            let mut player = AudioPlayer::new();
            let old = player.track.clone();
            old.is_playing.store(true, Ordering::Relaxed);
            // Switching tracks installs a fresh state.
            player.track = TrackState::new(None);
            player.track.is_playing.store(true, Ordering::Relaxed);

            let mut buffer = [0.0f32; 8];
            fill_output(&mut buffer, &Output::Prepared(vec![1.0, 2.0]), &old);
            assert!(old.finished.load(Ordering::Relaxed));
            assert_eq!(player.track.position.load(Ordering::Relaxed), 0);
            assert!(player.is_playing());
            assert!(!player.is_finished());
        }

        #[test]
        fn preparing_empty_audio_fails_before_touching_the_output_device() {
            assert!(matches!(
                AudioPlayer::prepare(Vec::new(), 1.0),
                Err(PlayerError::EmptyAudio)
            ));
        }

        use super::*;

        /// A player with nothing loaded is the state every caller sees first, and
        /// the one where a naive `position / total` divides by zero.
        #[test]
        fn an_idle_player_reports_zero_rather_than_dividing_by_zero() {
            let player = AudioPlayer::new();
            assert_eq!(player.progress(), 0.0);
            assert_eq!(player.elapsed_secs(), 0.0);
            assert_eq!(player.total_secs(), 0.0);
        }

        #[test]
        fn seeking_with_nothing_loaded_does_nothing() {
            let player = AudioPlayer::new();
            player.seek(0.5);
            assert_eq!(player.progress(), 0.0);
        }

        #[test]
        fn seek_maps_a_fraction_onto_the_clip() {
            let mut player = AudioPlayer::new();
            player.total_samples = 1000;
            player.sample_rate = 100;

            player.seek(0.25);
            assert_eq!(player.track.position.load(Ordering::Relaxed), 250);
            assert!((player.progress() - 0.25).abs() < f32::EPSILON);
            assert!((player.elapsed_secs() - 2.5).abs() < f32::EPSILON);
            assert!((player.total_secs() - 10.0).abs() < f32::EPSILON);
        }

        #[test]
        fn seeking_to_the_very_end_stays_inside_the_clip() {
            // Landing exactly on the end would let the callback fire completion
            // for a scrub the user meant as "replay the last moment".
            let mut player = AudioPlayer::new();
            player.total_samples = 1000;

            player.seek(1.0);
            assert_eq!(player.track.position.load(Ordering::Relaxed), 999);
        }

        #[test]
        fn out_of_range_fractions_are_clamped() {
            let mut player = AudioPlayer::new();
            player.total_samples = 1000;

            player.seek(-3.0);
            assert_eq!(player.track.position.load(Ordering::Relaxed), 0);

            player.seek(7.5);
            assert_eq!(player.track.position.load(Ordering::Relaxed), 999);
        }

        /// The resampler writes one sample per channel per frame, so a stereo
        /// clip holds twice the samples of the same clip in mono. Dividing by the
        /// sample rate alone ran the clock at double speed and took the elapsed
        /// count past the duration the message advertised.
        #[test]
        fn a_stereo_clip_lasts_as_long_as_the_same_clip_in_mono() {
            let mut mono = AudioPlayer::new();
            mono.total_samples = 1000;
            mono.sample_rate = 100;
            mono.channels = 1;

            let mut stereo = AudioPlayer::new();
            stereo.total_samples = 2000;
            stereo.sample_rate = 100;
            stereo.channels = 2;

            assert!((mono.total_secs() - 10.0).abs() < f32::EPSILON);
            assert!(
                (stereo.total_secs() - 10.0).abs() < f32::EPSILON,
                "ten seconds of audio is ten seconds however many channels carry it"
            );

            stereo.seek(0.25);
            assert!((stereo.elapsed_secs() - 2.5).abs() < f32::EPSILON);
        }

        /// A seek that lands between the left and right sample of one frame
        /// swaps the channels for the rest of the clip.
        #[test]
        fn a_seek_lands_on_a_frame_boundary() {
            let mut player = AudioPlayer::new();
            player.total_samples = 1000;
            player.sample_rate = 100;
            player.channels = 2;

            // 0.3335 * 1000 = 333 samples, which is mid-frame.
            player.seek(0.3335);
            let position = player.track.position.load(Ordering::Relaxed);
            assert_eq!(position % 2, 0, "a stereo position is a whole frame");
            assert_eq!(position, 332);

            player.seek(1.0);
            let end = player.track.position.load(Ordering::Relaxed);
            assert_eq!(end % 2, 0);
            assert_eq!(end, 998, "one whole frame short of the end");
        }
    }
}

#[cfg(not(target_family = "wasm"))]
pub use cpal_output::{AudioPlayer, PreparedAudio, VoiceClip, VoiceDecoder};

pub(crate) fn video_speed(speed: f32) -> f32 {
    if speed.is_finite() {
        speed.clamp(0.25, 4.0)
    } else {
        1.0
    }
}

#[derive(Debug)]
pub enum PlayerError {
    NoOutputDevice,
    NoSupportedConfig,
    EmptyAudio,
    DeviceError(String),
    StreamError(String),
    DecodeError(String),
}

impl std::fmt::Display for PlayerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoOutputDevice => write!(f, "No audio output device found"),
            Self::NoSupportedConfig => write!(f, "No supported audio configuration"),
            Self::EmptyAudio => write!(f, "No audio data to play"),
            Self::DeviceError(e) => write!(f, "Audio device error: {}", e),
            Self::StreamError(e) => write!(f, "Audio stream error: {}", e),
            Self::DecodeError(e) => write!(f, "Audio decode error: {}", e),
        }
    }
}

impl std::error::Error for PlayerError {}
