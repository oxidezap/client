//! Step 2: Live Startup progress, QR / Pair Code linking, and Recovery screen.

use gpui::{Context, IntoElement, Render, Window};
use oxidezap_core::AppState;

use crate::components::{
    PairingCard, RecoveryCard, RecoveryKind, StartupProgressCard, StartupStep,
};
use crate::stores;
use crate::widgets::Stage;

/// Stateful Onboarding screen observing `SessionStore`, `IntroStore`, and `UiStore`.
pub struct OnboardingScreen;

impl OnboardingScreen {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = stores::session(cx);
        let intro = stores::intro(cx);
        let ui = stores::ui(cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        cx.observe(&intro, |_, _, cx| cx.notify()).detach();
        cx.observe(&ui, |_, _, cx| cx.notify()).detach();
        Self
    }
}

impl Render for OnboardingScreen {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session_entity = stores::session(cx);
        let intro_entity = stores::intro(cx);
        let (state, retry_in, has_retained) = {
            let s = session_entity.read(cx);
            (
                s.app_state().clone(),
                s.retry_in(),
                s.has_retained_history(),
            )
        };
        let detail_open = intro_entity.read(cx).error_detail_open();

        let stage = Stage::centered("onboarding-screen");

        match state {
            AppState::Loading => stage.child(StartupProgressCard::new(StartupStep::Loading)),
            AppState::Connecting => stage.child(StartupProgressCard::new(StartupStep::Connecting)),
            AppState::Syncing => stage.child(StartupProgressCard::new(StartupStep::Syncing)),
            AppState::WaitingForPairing { qr_code, pair_code } => {
                let back_intro = intro_entity.clone();
                let retained_session = session_entity.clone();
                stage.child(
                    PairingCard::new(qr_code, pair_code, has_retained)
                        .on_back(move |_, cx| {
                            back_intro.update(cx, |s, cx| s.return_to_prefs(cx));
                        })
                        .on_retained(move |_, cx| {
                            retained_session.update(cx, |s, cx| s.open_retained_history(cx));
                        }),
                )
            }
            AppState::Error(fault) => {
                let offline_s = session_entity.clone();
                let toggle_i = intro_entity.clone();
                stage.child(
                    RecoveryCard::from_kind(RecoveryKind::Error {
                        fault: &fault,
                        retry_in,
                    })
                    .on_primary(move |_, cx| {
                        crate::hooks::retry_connection(cx);
                    })
                    .on_offline(move |_, cx| {
                        offline_s.update(cx, |s, cx| s.work_offline(cx));
                    })
                    .detail(detail_open, move |_, cx| {
                        toggle_i.update(cx, |s, cx| s.toggle_error_detail(cx));
                    }),
                )
            }
            AppState::Refused { reason } => {
                let offline_s = session_entity.clone();
                let toggle_i = intro_entity.clone();
                stage.child(
                    RecoveryCard::from_kind(RecoveryKind::Refused { reason: &reason })
                        .on_primary(move |_, cx| {
                            crate::hooks::retry_connection(cx);
                        })
                        .on_offline(move |_, cx| {
                            offline_s.update(cx, |s, cx| s.work_offline(cx));
                        })
                        .detail(detail_open, move |_, cx| {
                            toggle_i.update(cx, |s, cx| s.toggle_error_detail(cx));
                        }),
                )
            }
            AppState::LoggedOut { message } => {
                let offline_s = session_entity.clone();
                stage.child(
                    RecoveryCard::from_kind(RecoveryKind::LoggedOut { message: &message })
                        .on_primary(move |_, cx| {
                            crate::hooks::pair_again(cx);
                        })
                        .on_offline(move |_, cx| {
                            offline_s.update(cx, |s, cx| s.work_offline(cx));
                        }),
                )
            }
            AppState::Connected | AppState::Offline | AppState::OfflineLoggedOut { .. } => {
                stage.child(StartupProgressCard::new(StartupStep::Syncing))
            }
        }
    }
}
