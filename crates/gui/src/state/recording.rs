//! Voice-message recording: capture, encode and send.

use std::rc::Rc;

use gpui::{Context, Task, WeakEntity};

use super::notices::Tone;
use super::*;

const RECORDING_TICK_MS: u64 = 100;

pub(super) enum Stopped {
    Nowhere,
    Refused(String),
    Captured {
        target: RecordingTarget,
        recording: oxidezap_audio::Recording,
        epoch: usize,
    },
}

/// The microphone, and what it is being held open for.
pub struct Recorder {
    device: AudioRecorder,
    state: RecordingState,
    target: Option<RecordingTarget>,
    epoch: usize,
    tick: Option<Task<()>>,
}

impl Recorder {
    pub fn new() -> Self {
        Self {
            device: AudioRecorder::new(),
            state: RecordingState::default(),
            target: None,
            epoch: 0,
            tick: None,
        }
    }

    pub fn state(&self) -> RecordingState {
        self.state
    }

    pub fn is_recording(&self) -> bool {
        self.state.is_recording()
    }

    pub fn epoch(&self) -> usize {
        self.epoch
    }

    pub(super) fn open(
        &mut self,
        target: RecordingTarget,
        composer: Option<Rc<dyn ComposerControl>>,
        app: WeakEntity<WhatsAppApp>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if !oxidezap_audio::can_record() {
            warn!("this build cannot record a voice note");
            return Err(crate::tr!(VoiceMessagesCannotBeRecordedInThisBrowserNotice).to_string());
        }
        if let Err(e) = self.device.init() {
            error!("Failed to initialize audio recorder: {}", e);
            return Err(crate::tr!(TheMicrophoneCouldNotBeOpened).to_string());
        }
        if let Err(e) = self.device.start() {
            error!("Failed to start recording: {}", e);
            return Err(crate::tr!(RecordingCouldNotBeStarted).to_string());
        }

        self.state = RecordingState::Recording;
        self.target = Some(target);
        self.show(&composer, cx);
        self.ensure_tick(app, cx);
        Ok(())
    }

    pub(super) fn stop(
        &mut self,
        composer: Option<Rc<dyn ComposerControl>>,
        cx: &mut Context<Self>,
    ) -> Stopped {
        let Some(target) = self.take_target() else {
            warn!("No recording chat, cancelling recording");
            self.cancel(composer, cx);
            return Stopped::Nowhere;
        };

        self.state = RecordingState::Processing;
        self.show(&composer, cx);

        match self.device.stop() {
            Ok(recording) => Stopped::Captured {
                target,
                recording,
                epoch: self.epoch,
            },
            Err(e) => {
                error!("Failed to stop recording: {}", e);
                self.cancel(composer, cx);
                Stopped::Refused(crate::tr!(TheRecordingCouldNotBeStopped).to_string())
            }
        }
    }

    pub(super) fn settle(
        &mut self,
        composer: Option<Rc<dyn ComposerControl>>,
        cx: &mut Context<Self>,
    ) {
        self.idle();
        self.show(&composer, cx);
    }

    pub(super) fn cancel(
        &mut self,
        composer: Option<Rc<dyn ComposerControl>>,
        cx: &mut Context<Self>,
    ) {
        self.disown();
        self.show(&composer, cx);
    }

    fn take_target(&mut self) -> Option<RecordingTarget> {
        self.target.take()
    }

    fn idle(&mut self) {
        self.state = RecordingState::Idle;
    }

    fn disown(&mut self) {
        self.device.cancel();
        self.idle();
        self.target = None;
        self.epoch = self.epoch.wrapping_add(1);
    }

    fn show(&self, composer: &Option<Rc<dyn ComposerControl>>, cx: &mut Context<Self>) {
        if let Some(composer) = composer {
            let is_recording = self.is_recording();
            composer.set_recording(is_recording, cx);
        }
    }

    fn ensure_tick(&mut self, app: WeakEntity<WhatsAppApp>, cx: &mut Context<Self>) {
        if self.tick.is_some() || !self.is_recording() {
            return;
        }
        self.tick = Some(cx.spawn(async move |me: WeakEntity<Self>, cx| {
            loop {
                crate::platform::sleep(std::time::Duration::from_millis(RECORDING_TICK_MS)).await;
                let level = me.update(cx, |recorder, _| {
                    recorder.is_recording().then(|| recorder.device.level())
                });
                let Ok(Some(level)) = level else {
                    break;
                };
                let Ok(composer) = app.update(cx, |app, _| app.input_area.clone()) else {
                    break;
                };
                if let Some(composer) = composer {
                    cx.update(|cx| composer.set_level(level, cx));
                }
            }
            let _ = me.update(cx, |recorder, _| recorder.tick = None);
        }));
    }
}

impl Default for Recorder {
    fn default() -> Self {
        Self::new()
    }
}

impl WhatsAppApp {
    /// Start audio recording for PTT.
    pub fn start_recording(&mut self, cx: &mut Context<Self>) {
        let Some(jid) = self.selected_chat.clone() else {
            warn!("Cannot record: no chat selected");
            return;
        };

        if self.recorder.read(cx).state() != RecordingState::Idle {
            warn!("Audio recording is already active");
            return;
        }

        let target = RecordingTarget {
            jid,
            reply: self.reply_to.clone(),
        };
        let composer = self.input_area.clone();
        let app = cx.entity().downgrade();
        match self
            .recorder
            .update(cx, |recorder, cx| recorder.open(target, composer, app, cx))
        {
            Ok(()) => info!("PTT recording started"),
            Err(reason) => self.notify_user(reason, Tone::Problem, cx),
        }
    }

    /// Stop recording and send the audio message.
    pub fn stop_recording_and_send(&mut self, cx: &mut Context<Self>) {
        if !self.is_connected() {
            warn!("Cannot send audio: not connected");
            self.notify_user(
                crate::tr!(ThatRecordingCouldNotBeSentNotConnected).to_string(),
                Tone::Problem,
                cx,
            );
            self.cancel_recording(cx);
            return;
        }

        if !self.recorder.read(cx).is_recording() {
            warn!("Not recording");
            return;
        }

        let composer = self.input_area.clone();
        let (RecordingTarget { jid, reply }, recording, epoch) = match self
            .recorder
            .update(cx, |recorder, cx| recorder.stop(composer, cx))
        {
            Stopped::Captured {
                target,
                recording,
                epoch,
            } => (target, recording, epoch),
            Stopped::Nowhere => return,
            Stopped::Refused(reason) => {
                self.notify_user(reason, Tone::Problem, cx);
                return;
            }
        };

        if self.client.is_none() {
            warn!("Cannot send audio: not connected to the daemon");
            self.notify_user(
                crate::tr!(ThatRecordingCouldNotBeSentNotConnected).to_string(),
                Tone::Problem,
                cx,
            );
            self.settle_recording(cx);
            return;
        }
        cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            let encoded = Self::finish(cx, recording).await;
            let _ = entity.update(cx, |app, cx| {
                if app.recorder.read(cx).epoch() != epoch {
                    info!("Discarding an encode from a recording that was cancelled");
                    return;
                }
                app.finish_recording_send(jid, reply, encoded, cx);
            });
        })
        .detach();
    }

    async fn finish(
        cx: &mut gpui::AsyncApp,
        recording: oxidezap_audio::Recording,
    ) -> Result<(Vec<u8>, Vec<u8>, u32), String> {
        use gpui::AppContext as _;

        let (bytes, waveform, duration_secs) = match recording {
            oxidezap_audio::Recording::Samples(captured) => {
                cx.background_spawn(async move {
                    let prepared = captured.prepare();
                    encode_to_opus_ogg(&prepared)
                        .map(|ogg| (ogg, prepared.waveform, prepared.duration_secs))
                        .map_err(|error| error.to_string())
                })
                .await?
            }
            oxidezap_audio::Recording::Pending {
                captured,
                prepared,
                note,
            } => {
                let ready = cx.background_spawn(async move { captured.prepare() }).await;
                if prepared.send(ready).is_err() {
                    return Err(crate::tr!(TheRecordingEndedBeforeItWasEncoded).to_string());
                }
                let note = note
                    .await
                    .map_err(|_| crate::tr!(TheRecordingEndedBeforeItWasEncoded).to_string())?
                    .map_err(|e| e.to_string())?;
                (note.bytes, note.waveform, note.duration_secs)
            }
        };

        if duration_secs < 1 {
            return Err(crate::tr!(ThatRecordingWasTooShortToSend).to_string());
        }
        Ok((bytes, waveform, duration_secs))
    }

    fn finish_recording_send(
        &mut self,
        jid: String,
        reply: Option<ReplyDraft>,
        encoded: Result<(Vec<u8>, Vec<u8>, u32), String>,
        cx: &mut Context<Self>,
    ) {
        let (ogg_data, waveform, duration_secs) = match encoded {
            Ok(encoded) => encoded,
            Err(error) => {
                error!("Failed to encode audio: {error}");
                self.notify_user(error, Tone::Problem, cx);
                self.settle_recording(cx);
                return;
            }
        };

        if self.client.is_none() {
            warn!("Cannot send audio: client is unavailable");
            self.notify_user(
                crate::tr!(ThatRecordingCouldNotBeSentNotConnected).to_string(),
                Tone::Problem,
                cx,
            );
            self.settle_recording(cx);
            return;
        }
        let quoted = reply.map(|draft| {
            if self
                .reply_to
                .as_ref()
                .is_some_and(|current| current.message_id == draft.message_id)
            {
                self.reply_to = None;
                if let Some(input) = &self.input_area {
                    input.set_reply(None, cx);
                }
            }
            QuotedMessage::from(draft)
        });
        self.send_voice_note(cx, &jid, ogg_data, waveform, duration_secs, quoted);
        self.settle_recording(cx);
        info!("PTT audio sent successfully");
        cx.notify();
    }

    pub(super) fn send_voice_note(
        &mut self,
        cx: &mut App,
        jid: &str,
        ogg_data: Vec<u8>,
        waveform: Vec<u8>,
        duration_secs: u32,
        quoted: Option<QuotedMessage>,
    ) {
        let Some(client) = &self.client else {
            warn!("Cannot send audio: client is unavailable");
            return;
        };
        let local_id = Self::next_local_id("local_audio");
        let envelope = Arc::new(waveform.clone());
        client.send_audio_message(
            jid,
            ogg_data.clone(),
            duration_secs,
            waveform,
            local_id.clone(),
            quoted.clone(),
        );

        let mut msg = ChatMessage::new_outgoing_with_media(
            local_id,
            String::new(),
            MediaContent::audio(
                Arc::new(ogg_data),
                "audio/ogg; codecs=opus".to_string(),
                Some(duration_secs),
                Some(envelope),
            ),
        );
        msg.quoted = quoted;

        if self.add_message_to_chat(jid, msg, cx) && self.visible_chat.as_deref() == Some(jid) {
            self.scroll_to_last_message();
        }
    }

    /// Cancel recording without sending.
    pub fn cancel_recording(&mut self, cx: &mut Context<Self>) {
        let composer = self.input_area.clone();
        self.recorder
            .update(cx, |recorder, cx| recorder.cancel(composer, cx));
        info!("PTT recording cancelled");
    }

    fn settle_recording(&mut self, cx: &mut Context<Self>) {
        let composer = self.input_area.clone();
        self.recorder
            .update(cx, |recorder, cx| recorder.settle(composer, cx));
    }
}
