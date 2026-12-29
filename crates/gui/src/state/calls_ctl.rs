//! Call controls, one level above `client.voip()`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{Pixels, Point, RenderImage};
use oxidezap_core::{IncomingCall, VideoStream};

use super::call_card::CallCard;
use super::*;
use crate::platform::notifications::call_alert::IncomingCallAlert;
use crate::video::CallFrame;

mod alerts;
use alerts::{AlertKey, CallAlerts};

struct AlertWork {
    key: AlertKey,
    cancelled: Arc<AtomicBool>,
    ringtone_cancelled: Arc<AtomicBool>,
    retired: Arc<AtomicBool>,
    _task: Task<()>,
    owner: Option<IncomingCallAlert>,
    displayed: bool,
}

impl Drop for AlertWork {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        self.ringtone_cancelled.store(true, Ordering::Release);
    }
}

/// The newest picture of each direction of the call on screen.
#[derive(Default)]
pub struct CallPictures {
    call_id: Option<String>,
    local: Option<Arc<RenderImage>>,
    remote: Option<Arc<RenderImage>>,
}

impl CallPictures {
    fn accept(&mut self, frame: CallFrame) {
        if self.call_id.as_deref() != Some(frame.call_id.as_str()) {
            *self = Self {
                call_id: Some(frame.call_id),
                ..Self::default()
            };
        }
        match frame.stream {
            VideoStream::Local => self.local = Some(frame.image),
            VideoStream::Remote => self.remote = Some(frame.image),
        }
    }

    fn follow(&mut self, calls: &CallState) {
        let Some(call) = calls.active() else {
            *self = Self::default();
            return;
        };
        if self.call_id.as_deref() != Some(call.call_id.as_str()) {
            *self = Self::default();
            return;
        }
        if !call.video.local {
            self.local = None;
        }
        if !call.video.remote {
            self.remote = None;
        }
    }

    pub fn of(&self, stream: VideoStream) -> Option<&Arc<RenderImage>> {
        match stream {
            VideoStream::Local => self.local.as_ref(),
            VideoStream::Remote => self.remote.as_ref(),
        }
    }
}

pub(super) struct Ended {
    stage: Stage,
    outcome: Option<CallOutcome>,
}

/// What call is happening, where this window draws it, and what it has asked
/// for that has not come back yet.
pub struct Calls {
    state: CallState,
    card: CallCard,
    pictures: CallPictures,
    video_asked: Option<(String, bool)>,
    muted_asked: Option<(String, bool)>,
    tick: Option<Task<()>>,
    alerts: CallAlerts,
    alert_work: Option<AlertWork>,
}

impl Calls {
    pub fn new() -> Self {
        Self {
            state: CallState::new(),
            card: CallCard::default(),
            pictures: CallPictures::default(),
            video_asked: None,
            muted_asked: None,
            tick: None,
            alerts: CallAlerts::default(),
            alert_work: None,
        }
    }

    pub fn state(&self) -> &CallState {
        &self.state
    }

    pub fn card(&self) -> &CallCard {
        &self.card
    }

    pub fn picture(&self, stream: VideoStream) -> Option<&Arc<RenderImage>> {
        self.pictures.of(stream)
    }

    pub fn video_showing(&self) -> bool {
        match &self.video_asked {
            Some((call_id, wanted)) if self.state.holds(call_id) => *wanted,
            _ => self.state.video().local,
        }
    }

    pub(super) fn take_incoming(&mut self) -> Option<IncomingCall> {
        self.state.take_incoming()
    }

    pub(super) fn accepted(
        &mut self,
        call: &IncomingCall,
        app: WeakEntity<WhatsAppApp>,
        cx: &mut Context<Self>,
    ) {
        self.state.connect_accepted(call);
        self.ensure_tick(app, cx);
        cx.notify();
    }

    pub(super) fn place_outgoing(&mut self, call: OutgoingCall, cx: &mut Context<Self>) {
        self.state.set_outgoing(call);
        cx.notify();
    }

    pub(super) fn ask_video(&mut self, cx: &mut Context<Self>) -> Option<(String, bool)> {
        let call = self.state.active()?;
        let call_id = call.call_id.clone();
        let showing = match &self.video_asked {
            Some((asked_for, wanted)) if *asked_for == call_id => *wanted,
            _ => call.video.local,
        };
        let wanted = !showing;
        self.video_asked = Some((call_id.clone(), wanted));
        cx.notify();
        Some((call_id, wanted))
    }

    pub(super) fn ask_muted(&mut self, cx: &mut Context<Self>) -> Option<(String, bool)> {
        let call_id = self.state.active().map(|c| c.call_id.clone())?;
        let muted = self.state.toggle_muted()?;
        self.muted_asked = Some((call_id.clone(), muted));
        cx.notify();
        Some((call_id, muted))
    }

    pub(super) fn settle_muted(&mut self, call_id: &str, muted: bool, cx: &mut Context<Self>) {
        if !self.state.holds(call_id) {
            return;
        }
        self.state.set_muted(&call_id.to_string(), muted);
        if self
            .muted_asked
            .as_ref()
            .is_some_and(|(asked_for, _)| asked_for == call_id)
        {
            self.muted_asked = None;
        }
        cx.notify();
    }

    pub(super) fn settle_video(
        &mut self,
        call_id: &String,
        stream: VideoStream,
        on: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.state.holds(call_id) {
            return;
        }
        self.state.set_video(call_id, stream, on);
        self.pictures.follow(&self.state);
        if stream == VideoStream::Local
            && self
                .video_asked
                .as_ref()
                .is_some_and(|(asked_for, _)| asked_for == call_id)
        {
            self.video_asked = None;
        }
        cx.notify();
    }

    pub(super) fn draw_frame(&mut self, frame: CallFrame, cx: &mut Context<Self>) {
        if self
            .state
            .active()
            .is_none_or(|call| call.call_id != frame.call_id)
            || !self.state.video().is_on(frame.stream)
        {
            return;
        }
        self.pictures.accept(frame);
        cx.notify();
    }

    pub(super) fn refuse_waiting(&mut self, cx: &mut Context<Self>) -> Option<(String, Ended)> {
        let waiting = self.state.take_waiting()?;
        let call_id = waiting.call_id().to_string();
        cx.notify();
        Some((
            call_id,
            Ended {
                stage: Stage::Incoming(waiting.into_call()),
                outcome: Some(CallOutcome::Declined),
            },
        ))
    }

    pub(super) fn refuse_incoming(&mut self, cx: &mut Context<Self>) -> Option<IncomingCall> {
        let call = self.state.decline_incoming()?;
        cx.notify();
        Some(call)
    }

    pub(super) fn end(&mut self, cx: &mut Context<Self>) -> Option<(Stage, Ended)> {
        let stage = self.state.take()?;
        self.card.call_ended();
        self.pictures = CallPictures::default();
        self.video_asked = None;
        let outcome = matches!(stage, Stage::Incoming(_)).then_some(CallOutcome::Declined);
        cx.notify();
        Some((stage.clone(), Ended { stage, outcome }))
    }

    pub fn is_busy(&self) -> bool {
        self.state.is_busy()
    }

    pub fn set_minimized(&mut self, minimized: bool, cx: &mut Context<Self>) {
        self.card.set_minimized(minimized);
        cx.notify();
    }

    pub fn toggle_maximized(&mut self, cx: &mut Context<Self>) {
        if self.state.active().is_some() {
            self.card.toggle_maximized();
            cx.notify();
        }
    }

    pub fn unminimize(&mut self, cx: &mut Context<Self>) {
        if self.state.is_busy() {
            self.card.set_minimized(false);
            cx.notify();
        }
    }

    pub fn begin_drag(&mut self, at: Point<Pixels>) {
        self.card.begin_drag(at);
    }

    pub fn drag_to(
        &mut self,
        at: Point<Pixels>,
        viewport: gpui::Size<Pixels>,
        inset: Pixels,
        cx: &mut Context<Self>,
    ) {
        if self.card.drag_to(at) {
            self.card.clamp_to(viewport, inset);
            cx.notify();
        }
    }

    pub fn end_drag(&mut self) {
        self.card.end_drag();
    }

    pub(super) fn adopt(
        &mut self,
        calls: CallState,
        app: WeakEntity<WhatsAppApp>,
        cx: &mut Context<Self>,
    ) -> Vec<Ended> {
        let mut ended = Vec::new();
        let abandoned = self
            .state
            .waiting()
            .filter(|waiting| !calls.holds(waiting.call_id()))
            .cloned();
        if let Some(waiting) = abandoned
            && let Some(outcome) = Self::ending(&calls, waiting.call_id())
        {
            ended.push(Ended {
                stage: Stage::Incoming(waiting.into_call()),
                outcome,
            });
        }
        let gone = self
            .state
            .stage()
            .filter(|stage| !calls.still_holds(stage))
            .cloned();
        if let Some(stage) = gone {
            if let Some(outcome) = Self::ending(&calls, stage.call_id()) {
                ended.push(Ended { stage, outcome });
            }
            self.card.call_ended();
        }
        let live = calls.active().is_some();
        let pending_mute = self
            .muted_asked
            .take()
            .filter(|(call_id, _)| calls.holds(call_id));
        self.state = calls;
        if let Some((call_id, wanted)) = &pending_mute {
            self.state.set_muted(call_id, *wanted);
        }
        self.muted_asked = pending_mute;
        self.pictures.follow(&self.state);
        if self.video_asked.as_ref().is_none_or(|(call_id, wanted)| {
            !self.state.holds(call_id) || self.state.video().local == *wanted
        }) {
            self.video_asked = None;
        }
        if live {
            self.ensure_tick(app, cx);
        }
        cx.notify();
        ended
    }

    fn ending(calls: &CallState, call_id: &str) -> Option<Option<CallOutcome>> {
        match calls.ending_for(call_id) {
            Some(Ending::Nothing) => None,
            Some(Ending::As(outcome)) => Some(Some(outcome)),
            None => Some(None),
        }
    }

    pub(super) fn forget(&mut self, cx: &mut Context<Self>) {
        self.stop_alert(false, cx);
        self.alerts = CallAlerts::default();
        self.state = CallState::new();
        self.card.call_ended();
        self.pictures = CallPictures::default();
        self.video_asked = None;
        self.muted_asked = None;
        cx.notify();
    }

    fn stop_alert(&mut self, retire: bool, cx: &App) {
        if let Some(work) = self.alert_work.take() {
            work.retired.store(retire, Ordering::Release);
            if work.displayed {
                cx.dismiss_system_notification(&work.key.tag());
            }
            drop(work);
        }
    }

    pub(super) fn silence_alerts(&mut self, cx: &App) {
        self.alerts.target = None;
        self.stop_alert(false, cx);
    }

    fn post_alert_notification(&mut self, key: &AlertKey, call: &IncomingCall, cx: &App) -> bool {
        let Some(work) = self
            .alert_work
            .as_mut()
            .filter(|work| work.key == *key && !work.cancelled.load(Ordering::Acquire))
        else {
            return false;
        };
        cx.show_system_notification(SystemNotification {
            tag: key.tag().into(),
            title: crate::utils::capped_name(&call.caller_name).into(),
            body: if call.is_video {
                crate::tr!(IncomingVideoCallNotice)
            } else {
                crate::tr!(IncomingVoiceCallNotice)
            }
            .into(),
            actions: Vec::new(),
        });
        work.displayed = true;
        true
    }

    fn dismiss_alert(&mut self, account: oxidezap_core::AccountId, call_id: &str) {
        self.alerts.dismiss(account, call_id);
    }

    fn sync_alert(
        &mut self,
        account: Option<oxidezap_core::AccountId>,
        app: WeakEntity<WhatsAppApp>,
        cx: &mut Context<Self>,
    ) {
        if !self.alerts.follow(account, &self.state) {
            return;
        }
        let retire = self
            .alert_work
            .as_ref()
            .is_some_and(|work| Some(work.key.account) == account);
        self.stop_alert(retire, cx);
        if !crate::platform::notifications::call_alert::supported() {
            return;
        }
        let Some((key, call)) = self.alerts.target.clone() else {
            return;
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let ringtone_cancelled = Arc::new(AtomicBool::new(false));
        let retired = Arc::new(AtomicBool::new(false));
        let retire_task = retired.clone();
        let cancel_task = cancelled.clone();
        let ringtone_task = ringtone_cancelled.clone();
        let task_key = key.clone();
        let task = cx.spawn(async move |me: WeakEntity<Self>, cx| {
            loop {
                let cancel = cancel_task.clone();
                let ringtone_cancel = ringtone_task.clone();
                let account = task_key.account;
                let tag = task_key.tag();
                let retire = retire_task.clone();
                let claimed = cx
                    .background_spawn(async move {
                        IncomingCallAlert::claim(account, tag, cancel, ringtone_cancel, retire)
                    })
                    .await;
                let mut owner = match claimed {
                    Ok(Some(owner)) => owner,
                    Ok(None) if !cancel_task.load(Ordering::Acquire) => {
                        crate::platform::sleep(std::time::Duration::from_secs(1)).await;
                        continue;
                    }
                    Ok(None) => break,
                    Err(error) => {
                        log::warn!("cannot own the incoming call alert: {error}");
                        break;
                    }
                };
                let current = me
                    .update(cx, |calls, cx| {
                        !cancel_task.load(Ordering::Acquire)
                            && calls.post_alert_notification(&task_key, &call, cx)
                    })
                    .unwrap_or(false);
                if !current {
                    break;
                }
                let window = app.update(cx, |app, _| app.account_window).ok().flatten();
                if let Some(window) = window {
                    let _ = window.update(cx, |_, window, _| window.request_attention());
                }
                let client = app
                    .update(cx, |app, _| {
                        app.client
                            .as_ref()
                            .filter(|client| client.account() == task_key.account)
                            .map(|client| client.handle())
                    })
                    .ok()
                    .flatten();
                let preferences = match client {
                    Some(client) => {
                        alerts::current_ringtone_preferences(|| {
                            client.call_devices(oxidezap_ipc::CallDeviceAction::Preferences)
                        })
                        .await
                    }
                    None => Err("the call's account connection is no longer available".into()),
                };
                let ready = cx
                    .background_spawn(async move {
                        match preferences {
                            Ok(preferences) => {
                                if let Err(error) = owner.play(preferences) {
                                    log::warn!("incoming call ringtone failed: {error:#}");
                                }
                            }
                            Err(reason) => {
                                log::warn!("incoming call ringtone settings unavailable: {reason}")
                            }
                        }
                        owner
                    })
                    .await;
                let _ = me.update(cx, |calls, _| {
                    if !cancel_task.load(Ordering::Acquire)
                        && let Some(work) = calls
                            .alert_work
                            .as_mut()
                            .filter(|work| work.key == task_key)
                    {
                        work.owner = Some(ready);
                    }
                });
                break;
            }
        });
        self.alert_work = Some(AlertWork {
            key,
            cancelled,
            ringtone_cancelled,
            retired,
            _task: task,
            owner: None,
            displayed: false,
        });
    }

    pub(super) fn ensure_tick(&mut self, app: WeakEntity<WhatsAppApp>, cx: &mut Context<Self>) {
        if self.tick.is_some() {
            return;
        }
        self.tick = Some(cx.spawn(async move |me: WeakEntity<Self>, cx| {
            loop {
                crate::platform::sleep(std::time::Duration::from_secs(1)).await;
                let Ok(live) = me.update(cx, |calls, _| calls.state.active().is_some()) else {
                    break;
                };
                let keep_going = app.update(cx, |app, cx| {
                    let presence_changed = app.presence.prune();
                    if presence_changed {
                        app.invalidate_chat_cache();
                    }
                    if live || presence_changed {
                        cx.notify();
                    }
                    live || app.presence.has_typing()
                });
                match keep_going {
                    Ok(true) => continue,
                    Ok(false) | Err(_) => break,
                }
            }
            let _ = me.update(cx, |calls, _| calls.tick = None);
        }));
    }
}

impl Default for Calls {
    fn default() -> Self {
        Self::new()
    }
}

impl WhatsAppApp {
    pub fn call_state<'a>(&self, cx: &'a App) -> &'a CallState {
        self.calls.read(cx).state()
    }

    pub fn call_card<'a>(&self, cx: &'a App) -> &'a CallCard {
        self.calls.read(cx).card()
    }

    pub fn call_picture<'a>(
        &self,
        stream: VideoStream,
        cx: &'a App,
    ) -> Option<&'a Arc<RenderImage>> {
        self.calls.read(cx).picture(stream)
    }

    pub fn call_video_showing(&self, cx: &App) -> bool {
        self.calls.read(cx).video_showing()
    }

    pub fn call_video_requested(&self, cx: &App) -> bool {
        self.calls.read(cx).state().video().requested
    }

    /// Accept the incoming call.
    pub fn accept_call(&mut self, cx: &mut Context<Self>) {
        if self.client.is_none() {
            warn!("Cannot accept call: client is unavailable");
            return;
        }
        if let Some(reason) = crate::platform::calls_belong_to_another_tab() {
            warn!("Not accepting here: {reason}");
            self.notify_user(reason, notices::Tone::Problem, cx);
            return;
        }
        if let Some(reason) = crate::platform::calls_unavailable() {
            warn!("Cannot accept call: {reason}");
            self.notify_user(reason, notices::Tone::Problem, cx);
            self.decline_call(cx);
            return;
        }

        if self
            .calls
            .read(cx)
            .state()
            .incoming()
            .is_some_and(|call| call.is_video)
            && self.camera_preview_active(cx)
        {
            self.cancel_camera_preview(cx);
            self.notify_user(
                crate::tr!(CameraPreviewIsStillStoppingAnswerAgainWhenItCloses),
                notices::Tone::Problem,
                cx,
            );
            return;
        }

        let Some(call) = self.calls.update(cx, |calls, _| calls.take_incoming()) else {
            return;
        };
        if call.is_video
            && let Some(reason) = crate::platform::video_decode_unavailable()
        {
            warn!("Accepting a video call this window cannot draw: {reason}");
            self.notify_user(
                crate::tr!(ThisBrowserCannotShowVideoSoYouWillHearThisCallButNotSeeIt),
                notices::Tone::Problem,
                cx,
            );
        }
        info!(
            "Accepting call {} from {}",
            call.call_id,
            observe_str(&call.caller_jid)
        );
        let Some(client) = &self.client else {
            warn!("Cannot accept call: client is unavailable");
            return;
        };
        client.accept_call(call.call_id.as_str());
        let account = client.account();
        let app = cx.entity().downgrade();
        self.calls.update(cx, |calls, cx| {
            calls.dismiss_alert(account, &call.call_id);
            calls.accepted(&call, app, cx);
        });
        self.sync_call_alerts(cx);
    }

    pub fn toggle_call_video(&mut self, cx: &mut Context<Self>) {
        let Some((call_id, wanted)) = self.calls.update(cx, |calls, cx| calls.ask_video(cx)) else {
            return;
        };
        if let Some(client) = &self.client {
            client.set_call_video(&call_id, wanted);
        }
    }

    pub fn toggle_call_muted(&mut self, cx: &mut Context<Self>) {
        let Some((call_id, muted)) = self.calls.update(cx, |calls, cx| calls.ask_muted(cx)) else {
            return;
        };
        if let Some(client) = &self.client {
            client.set_call_muted(&call_id, muted);
        }
    }

    pub(super) fn settle_call_muted(&mut self, call_id: &str, muted: bool, cx: &mut Context<Self>) {
        self.calls
            .update(cx, |calls, cx| calls.settle_muted(call_id, muted, cx));
    }

    pub(super) fn settle_call_video(
        &mut self,
        call_id: &String,
        stream: VideoStream,
        on: bool,
        cx: &mut Context<Self>,
    ) {
        self.calls
            .update(cx, |calls, cx| calls.settle_video(call_id, stream, on, cx));
    }

    pub(super) fn draw_waiting_call_frames(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.as_ref() else {
            return;
        };
        let waiting = client.call_frames().take_for(self.calls.read(cx).state());
        self.calls.update(cx, |calls, cx| {
            for frame in waiting {
                calls.draw_frame(frame, cx);
            }
        });
    }

    pub fn decline_waiting_call(&mut self, cx: &mut Context<Self>) {
        if self.client.is_none() {
            warn!("Cannot decline the waiting call: client is unavailable");
            return;
        }
        let Some((call_id, ended)) = self.calls.update(cx, |calls, cx| calls.refuse_waiting(cx))
        else {
            return;
        };
        info!("Declining waiting call {call_id}");
        if let Some(client) = &self.client {
            client.decline_call(call_id.as_str());
            let account = client.account();
            self.calls
                .update(cx, |calls, _| calls.dismiss_alert(account, &call_id));
        }
        self.sync_call_alerts(cx);
        self.record_call(ended, cx);
    }

    pub fn decline_call(&mut self, cx: &mut Context<Self>) {
        if self.client.is_none() {
            warn!("Cannot decline call: client is unavailable");
            return;
        }
        let Some(call) = self.calls.update(cx, |calls, cx| calls.refuse_incoming(cx)) else {
            return;
        };
        info!(
            "Declining call {} from {}",
            call.call_id,
            observe_str(&call.caller_jid)
        );
        if let Some(client) = &self.client {
            client.decline_call(call.call_id.as_str());
            let account = client.account();
            self.calls
                .update(cx, |calls, _| calls.dismiss_alert(account, &call.call_id));
        }
        self.sync_call_alerts(cx);
        self.record_call(
            Ended {
                stage: Stage::Incoming(call),
                outcome: Some(CallOutcome::Declined),
            },
            cx,
        );
    }

    pub fn hang_up(&mut self, cx: &mut Context<Self>) {
        if self.calls.read(cx).state().incoming().is_some() {
            self.decline_call(cx);
            return;
        }
        let Some((stage, ended)) = self.calls.update(cx, |calls, cx| calls.end(cx)) else {
            return;
        };
        let call_id = stage.call_id().to_string();
        info!("Ending call {call_id}");
        self.record_call(ended, cx);
        if let Some(client) = &self.client {
            match &stage {
                Stage::Incoming(_) => client.decline_call(&call_id),
                Stage::Outgoing(_) | Stage::Active(_) => client.cancel_call(&call_id),
            }
        }
        self.sync_call_alerts(cx);
    }

    pub fn set_call_minimized(&mut self, minimized: bool, cx: &mut Context<Self>) {
        self.calls
            .update(cx, |calls, cx| calls.set_minimized(minimized, cx));
    }

    pub fn call_maximized(&self, cx: &App) -> bool {
        self.calls.read(cx).card().is_maximized()
    }

    pub fn toggle_call_maximized(&mut self, cx: &mut Context<Self>) {
        self.calls
            .update(cx, |calls, cx| calls.toggle_maximized(cx));
    }

    pub fn begin_call_drag(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.calls.update(cx, |calls, _| calls.begin_drag(at));
    }

    pub fn drag_call_card(
        &mut self,
        at: Point<Pixels>,
        viewport: gpui::Size<Pixels>,
        inset: Pixels,
        cx: &mut Context<Self>,
    ) {
        self.calls
            .update(cx, |calls, cx| calls.drag_to(at, viewport, inset, cx));
    }

    pub fn end_call_drag(&mut self, cx: &mut Context<Self>) {
        self.calls.update(cx, |calls, _| calls.end_drag());
    }

    pub fn start_call(&mut self, recipient_jid: String, is_video: bool, cx: &mut Context<Self>) {
        let prepared_video =
            is_video && self.take_call_setup_approval(&recipient_jid, is_video, cx);
        if !self.can_send() {
            warn!("Cannot start call: this window is offline");
            return;
        }
        if self.client.is_none() {
            warn!("Cannot start call: client is unavailable");
            return;
        }
        if self.calls.read(cx).is_busy() {
            warn!("A call is already in progress");
            return;
        }
        if let Some(reason) = crate::platform::calls_belong_to_another_tab() {
            warn!("Cannot start call here: {reason}");
            self.notify_user(reason, notices::Tone::Problem, cx);
            return;
        }
        if let Some(reason) = crate::platform::calls_unavailable() {
            warn!("Cannot start call: {reason}");
            self.notify_user(reason, notices::Tone::Problem, cx);
            return;
        }

        let is_video = if is_video {
            match crate::platform::video_decode_unavailable() {
                Some(reason) => {
                    warn!("Placing this call as voice: {reason}");
                    self.notify_user(
                        crate::tr!(ThisBrowserCannotShowVideoSoThisIsAVoiceCall),
                        notices::Tone::Problem,
                        cx,
                    );
                    false
                }
                None => true,
            }
        } else {
            false
        };

        if is_video && !prepared_video {
            self.prepare_call(recipient_jid, is_video, cx);
            return;
        }

        let recipient_name = self
            .find_chat(&recipient_jid)
            .map(|chat| chat.name.clone())
            .unwrap_or_else(|| crate::tr!(UnknownContact).to_string());

        info!(
            "Starting {} call to {}",
            if is_video { "video" } else { "audio" },
            observe_str(&recipient_jid)
        );

        let placeholder_call_id = Self::next_local_id("ui-call");
        let call = OutgoingCall::new(
            placeholder_call_id.clone(),
            recipient_jid.clone(),
            recipient_name,
            is_video,
        );
        self.calls
            .update(cx, |calls, cx| calls.place_outgoing(call, cx));

        let Some(client) = &self.client else {
            warn!("Cannot start call: client is unavailable");
            return;
        };
        client.start_call(&recipient_jid, is_video, placeholder_call_id);
    }

    pub(super) fn ensure_tick(&mut self, cx: &mut Context<Self>) {
        let app = cx.entity().downgrade();
        self.calls
            .update(cx, |calls, cx| calls.ensure_tick(app, cx));
    }

    pub fn return_to_call(&mut self, cx: &mut Context<Self>) {
        self.calls.update(cx, |calls, cx| calls.unminimize(cx));
    }

    pub(super) fn adopt_calls(&mut self, mut calls: CallState, cx: &mut Context<Self>) {
        if self.is_offline() {
            calls.end_all();
        }
        if calls.is_busy() && self.camera_preview_active(cx) {
            self.cancel_camera_preview(cx);
        }
        self.name_callers(&mut calls);
        let app = cx.entity().downgrade();
        let ended = self
            .calls
            .update(cx, |state, cx| state.adopt(calls, app, cx));
        for call in ended {
            self.record_call(call, cx);
        }
        self.sync_call_alerts(cx);
        self.draw_waiting_call_frames(cx);
    }

    fn sync_call_alerts(&mut self, cx: &mut Context<Self>) {
        let account = self.client.as_ref().map(Session::account);
        let app = cx.entity().downgrade();
        self.calls
            .update(cx, |calls, cx| calls.sync_alert(account, app, cx));
    }

    pub(super) fn open_call_notification(&mut self, tag: &str, cx: &mut Context<Self>) -> bool {
        if !tag.starts_with("oxidezap-call-") {
            return false;
        }
        let current = self
            .calls
            .read(cx)
            .alerts
            .target
            .as_ref()
            .is_some_and(|(key, _)| key.tag() == tag);
        if current {
            self.return_to_call(cx);
        }
        true
    }

    /// Hand the keyboard to whichever overlay should have it, and hand it
    /// back when none should.
    pub fn sync_overlay_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ringing = self
            .calls
            .read(cx)
            .state()
            .stage()
            .filter(|stage| !matches!(stage, Stage::Active(_)))
            .map(|stage| stage.call_id().to_string());
        let wanted = keyboard_owner_for(
            ringing,
            self.keyboard_surfaces,
            self.keyboard_intent,
            self.showing_settings(cx),
        );
        if self.keyboard_owner.as_ref() == Some(&wanted) {
            return;
        }
        log::debug!("keyboard: {:?} -> {wanted:?}", self.keyboard_owner);
        match &wanted {
            KeyboardOwner::RingingCall(_) => window.focus(&self.call_focus, cx),
            KeyboardOwner::MessageDelete => window.focus(&self.message_delete_focus, cx),
            KeyboardOwner::MessageEdit => {
                if let Some(input) = self.input_area.as_ref() {
                    window.focus(&input.focus_handle(cx), cx);
                }
            }
            KeyboardOwner::PastePreview => {
                if let Some(caption) = self
                    .paste_preview
                    .as_ref()
                    .and_then(|preview| preview.caption.as_ref())
                {
                    window.focus(&caption.read(cx).focus_handle(cx), cx);
                } else {
                    window.focus(&self.paste_preview_focus, cx);
                }
            }
            KeyboardOwner::ForwardPicker => {
                if let Some(search) = self.forward_pick.as_ref().map(|pick| pick.search.clone()) {
                    window.focus(&search.read(cx).focus_handle(cx), cx);
                }
            }
            KeyboardOwner::ForwardSelection => {
                window.focus(&self.forward_selection_focus, cx);
            }
            KeyboardOwner::Viewer => {
                let handle = self.viewer.read(cx).focus().clone();
                window.focus(&handle, cx);
            }
            KeyboardOwner::ChatList => window.focus(&self.chat_list_focus, cx),
            KeyboardOwner::Screen | KeyboardOwner::Root => window.focus(&self.root_focus, cx),
            KeyboardOwner::Composer => self.focus_composer(window, cx),
        }
        self.keyboard_owner = Some(wanted);
    }

    fn name_callers(&self, calls: &mut CallState) {
        let named = |jid: &str| self.find_chat(jid).map(|chat| chat.name.clone());
        if let Some(call) = calls.incoming_mut()
            && let Some(name) = named(&call.caller_jid)
        {
            call.caller_name = name;
        }
        if let Some(call) = calls.waiting_mut()
            && let Some(name) = named(&call.caller_jid)
        {
            call.caller_name = name;
        }
    }

    fn record_call(&mut self, ended: Ended, cx: &mut Context<Self>) {
        let Ended { stage, outcome } = ended;
        let (peer_jid, is_video, derived, is_outgoing) = match &stage {
            Stage::Active(call) => (
                call.peer_jid.clone(),
                call.is_video,
                CallOutcome::Completed(call.elapsed().num_seconds().max(0) as u32),
                call.is_outgoing,
            ),
            Stage::Incoming(call) => (
                call.caller_jid.clone(),
                call.is_video,
                CallOutcome::Missed,
                false,
            ),
            Stage::Outgoing(call) => (
                call.recipient_jid.clone(),
                call.is_video,
                CallOutcome::Missed,
                true,
            ),
        };

        let record = CallRecord {
            is_video,
            is_outgoing,
            outcome: outcome.unwrap_or(derived),
        };
        let mut message = ChatMessage::new_incoming(
            format!("call-{}", stage.call_id()),
            peer_jid.clone(),
            String::new(),
        );
        message.is_read = !record.is_missed_inbound();
        message.system = Some(SystemNotice::Call(record));

        self.ensure_chat(&peer_jid);
        if self.add_message_to_chat(&peer_jid, message, cx) {
            self.invalidate_message_cache(&peer_jid, cx);
            self.invalidate_chat_cache();
            cx.notify();
        }
    }
}

fn keyboard_owner_for(
    ringing_call: Option<String>,
    surfaces: KeyboardSurfaces,
    intent: ChatOpen,
    showing_settings: bool,
) -> KeyboardOwner {
    let composing = intent == ChatOpen::ToCompose;
    match ringing_call.filter(|_| surfaces.call_card) {
        Some(call_id) => KeyboardOwner::RingingCall(call_id),
        None if surfaces.message_delete => KeyboardOwner::MessageDelete,
        None if surfaces.message_edit => KeyboardOwner::MessageEdit,
        None if surfaces.paste_preview => KeyboardOwner::PastePreview,
        None if surfaces.forward_picker => KeyboardOwner::ForwardPicker,
        None if surfaces.forward_selection => KeyboardOwner::ForwardSelection,
        None if surfaces.viewer => KeyboardOwner::Viewer,
        None if showing_settings => KeyboardOwner::Screen,
        None if surfaces.composer && composing => KeyboardOwner::Composer,
        None if surfaces.chat_list => KeyboardOwner::ChatList,
        None => KeyboardOwner::Root,
    }
}

#[cfg(all(test, unix))]
pub(crate) fn exercise_call_frame_adoption(
    client: Session,
    events: &mut crate::session::Events,
    initial: CallState,
    after_readiness: impl FnOnce() -> bool,
) -> Option<Arc<RenderImage>> {
    let mut cx = gpui::HeadlessAppContext::with_asset_source(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(crate::assets::Assets),
    );
    let app = cx.update(|cx| {
        gpui_component::init(cx);
        crate::theme::init(cx);
        cx.new(|cx| {
            let mut app = WhatsAppApp::new(cx);
            app.client = Some(client);
            app.adopt_calls(initial, cx);
            app
        })
    });
    let mut after_readiness = Some(after_readiness);
    let mut retired = false;
    while let Ok(event) = events.try_recv() {
        match event {
            FromDaemon::ShowWindow => {}
            FromDaemon::CallFrames => {
                app.update(&mut cx, |app, cx| {
                    app.draw_waiting_call_frames(cx);
                    assert!(app.calls.read(cx).picture(VideoStream::Remote).is_none());
                });
                retired = after_readiness.take().expect("only one readiness wake")();
            }
            FromDaemon::Calls(calls) => {
                app.update(&mut cx, |app, cx| {
                    app.adopt_calls(*calls, cx);
                    if retired {
                        assert!(app.calls.read(cx).picture(VideoStream::Remote).is_none());
                    }
                });
            }
            _ => panic!("unexpected event"),
        }
    }
    assert!(after_readiness.is_none());
    cx.update(|cx| {
        app.read(cx)
            .calls
            .read(cx)
            .picture(VideoStream::Remote)
            .cloned()
    })
}
