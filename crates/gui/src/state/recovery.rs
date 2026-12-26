//! Getting out of a failed connection.

use gpui::{App, Context, Task, WeakEntity};
use oxidezap_core::{Fault, Recovery};

use super::notices::Tone;
use super::*;

const RETRY_AFTER_SECS: u64 = 15;
const COUNTDOWN_TICK: std::time::Duration = std::time::Duration::from_secs(1);

pub(super) use crate::platform::account::AccountSelection;

/// What the error screen is waiting on, and what it is showing.
pub struct Recovering {
    retry_at: Option<chrono::DateTime<chrono::Utc>>,
    countdown: Option<Task<()>>,
    detail_open: bool,
}

impl Recovering {
    pub fn new() -> Self {
        Self {
            retry_at: None,
            countdown: None,
            detail_open: false,
        }
    }

    pub fn countdown_secs(&self) -> Option<u64> {
        self.retry_at.map(|at| {
            let now = oxidezap_core::time::now_utc();
            (at - now).num_seconds().max(0) as u64
        })
    }

    pub fn detail_open(&self) -> bool {
        self.detail_open
    }

    pub fn toggle_detail(&mut self) {
        self.detail_open = !self.detail_open;
    }

    pub fn close_detail(&mut self) {
        self.detail_open = false;
    }

    pub fn stop(&mut self) {
        self.retry_at = None;
        self.countdown = None;
    }

    pub fn arm(&mut self, app: WeakEntity<WhatsAppApp>, cx: &mut Context<Self>) {
        if self.retry_at.is_some() {
            return;
        }
        self.retry_at = Some(
            oxidezap_core::time::now_utc() + chrono::Duration::seconds(RETRY_AFTER_SECS as i64),
        );

        self.countdown = Some(cx.spawn(async move |me: WeakEntity<Self>, cx| {
            loop {
                crate::platform::sleep(COUNTDOWN_TICK).await;
                let Ok(still_failed) =
                    app.update(cx, |app, _| matches!(app.app_state, AppState::Error(_)))
                else {
                    break;
                };
                if !still_failed {
                    let _ = me.update(cx, |recovering, _| recovering.retry_at = None);
                    break;
                }
                let Ok(due) = me.update(cx, |recovering, _| {
                    matches!(recovering.countdown_secs(), Some(0) | None)
                }) else {
                    break;
                };
                if due {
                    let _ = me.update(cx, |recovering, _| recovering.retry_at = None);
                    let _ = app.update(cx, |app, cx| app.retry_connection(cx));
                    break;
                }
                if app.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
            let _ = me.update(cx, |recovering, _| recovering.countdown = None);
        }));
    }
}

impl Default for Recovering {
    fn default() -> Self {
        Self::new()
    }
}

impl WhatsAppApp {
    fn save_account_selection(&mut self, cx: &mut Context<Self>) {
        if let Err(error) = self.account_selection.save() {
            self.notify_user(
                crate::tr!(could_not_remember_account, error),
                Tone::Problem,
                cx,
            );
        }
    }

    pub fn offline_recovery(&self) -> Option<OfflineRecovery> {
        match self.app_state {
            AppState::Offline => Some(OfflineRecovery::Reconnect),
            AppState::OfflineLoggedOut { .. } => Some(OfflineRecovery::PairAgain),
            _ => None,
        }
    }

    pub fn has_retained_history(&self) -> bool {
        self.account_selection.retained.is_some()
    }

    pub(super) fn account_retired(
        &mut self,
        account: oxidezap_core::AccountId,
        successor: oxidezap_core::AccountId,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = self.account_selection.retire(account, successor) else {
            return;
        };
        self.save_account_selection(cx);
        if active {
            self.switch_to_selected_account(cx);
        }
        cx.notify();
    }

    pub(super) fn account_unavailable(
        &mut self,
        account: oxidezap_core::AccountId,
        available: &[oxidezap_core::AccountId],
        cx: &mut Context<Self>,
    ) {
        if self.account_selection.active != account
            && self.account_selection.retained != Some(account)
        {
            return;
        }
        let before = self.account_selection.clone();
        let switched = self.account_selection.reconcile(available);
        if self.account_selection == before {
            return;
        }
        self.save_account_selection(cx);
        if switched.is_some() {
            self.switch_to_selected_account(cx);
        }
        cx.notify();
    }

    fn switch_to_selected_account(&mut self, cx: &mut Context<Self>) {
        self.event_task.take();
        self.client.take();
        self.app_state = AppState::Loading;
        if let Some(window) = self.account_window {
            let successor = self.account_selection.active;
            cx.spawn(async move |app: WeakEntity<Self>, cx| {
                let _ = window.update(cx, |_, window, cx| {
                    let _ = app.update(cx, |app, cx| {
                        if app.account_selection.active != successor {
                            return;
                        }
                        app.clear_account_view(window, cx);
                        app.retry_connection(cx);
                    });
                });
            })
            .detach();
        }
    }

    pub fn open_retained_history(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let Some(account) = self.account_selection.retained.take() else {
            return;
        };
        self.event_task.take();
        self.client.take();
        self.clear_account_view(window, cx);
        self.account_selection.active = account;
        self.save_account_selection(cx);
        self.retry_connection(cx);
    }

    pub fn pair_again_retaining_history(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let AppState::LoggedOut { message } = &self.app_state else {
            return;
        };
        let message = message.clone();
        let Some(control) = &self.control else {
            self.notify_user(
                crate::tr!(TheDaemonSControlConnectionIsUnavailableReopenTheAppToPairAgain),
                Tone::Problem,
                cx,
            );
            return;
        };
        let old = self.account_selection.active;
        let answer = control.relink_account(old);
        let window = window.window_handle();
        self.app_state = AppState::Loading;
        cx.notify();
        cx.spawn(async move |app: WeakEntity<Self>, cx| {
            let result = answer.await;
            let _ = window.update(cx, |_, window, cx| {
                let _ = app.update(cx, |app, cx| {
                    if app.account_selection.active != old {
                        return;
                    }
                    match result {
                        Ok(Ok(account)) => {
                            app.event_task.take();
                            app.client.take();
                            app.clear_account_view(window, cx);
                            app.account_selection = AccountSelection {
                                active: account,
                                retained: Some(old),
                            };
                            app.save_account_selection(cx);
                            app.retry_connection(cx);
                        }
                        _ => {
                            app.app_state = AppState::LoggedOut { message };
                            app.notify_user(
                                crate::tr!(PairingCouldNotStartLocalHistoryHasBeenKeptTryAgain),
                                Tone::Problem,
                                cx,
                            );
                        }
                    }
                });
            });
        })
        .detach();
    }

    pub fn retry_whatsapp_connection(&mut self, cx: &mut Context<Self>) {
        if let AppState::OfflineLoggedOut { message } = &self.app_state {
            self.app_state = AppState::LoggedOut {
                message: message.clone(),
            };
            cx.notify();
            return;
        }
        let Some(client) = self.client.as_ref() else {
            self.retry_connection(cx);
            return;
        };
        let answer = client.reconnect_whatsapp();
        cx.spawn(async move |app: WeakEntity<Self>, cx| {
            let result = answer.await;
            let _ = app.update(cx, |app, cx| app.finish_whatsapp_retry(result, cx));
        })
        .detach();
    }

    fn finish_whatsapp_retry(
        &mut self,
        result: Result<Result<(), Failure>, tokio::sync::oneshot::error::RecvError>,
        cx: &mut Context<Self>,
    ) {
        if !self.is_offline() {
            return;
        }
        match result {
            Ok(Ok(())) => {}
            Ok(Err(failure)) => self.notify_user(failure.detail, Tone::Problem, cx),
            Err(_) => self.retry_connection(cx),
        }
    }

    pub fn retry_countdown(&self, cx: &App) -> Option<u64> {
        self.recovery.read(cx).countdown_secs()
    }

    pub fn error_detail_open(&self, cx: &App) -> bool {
        self.recovery.read(cx).detail_open()
    }

    pub(super) fn connection_ended(&mut self, fault: Fault, cx: &mut Context<Self>) {
        self.leave_connected_view(None, cx);
        let recovery = fault.recovery;
        self.recovery
            .update(cx, |recovering, _| recovering.close_detail());
        self.app_state = AppState::Error(fault);
        match recovery {
            Recovery::Now => self.retry_connection(cx),
            Recovery::AfterAWait => self.schedule_retry(cx),
            Recovery::Nothing => {}
        }
        cx.notify();
    }

    pub fn toggle_error_detail(&mut self, cx: &mut Context<Self>) {
        self.recovery
            .update(cx, |recovering, _| recovering.toggle_detail());
        cx.notify();
    }

    pub fn work_offline(&mut self, cx: &mut Context<Self>) {
        info!("Working offline; local history stays readable");
        self.recovery.update(cx, |recovering, _| recovering.stop());
        self.app_state = match &self.app_state {
            AppState::LoggedOut { message } | AppState::OfflineLoggedOut { message } => {
                AppState::OfflineLoggedOut {
                    message: message.clone(),
                }
            }
            _ => AppState::Offline,
        };
        cx.notify();
    }

    pub(super) fn schedule_retry(&mut self, cx: &mut Context<Self>) {
        let app = cx.entity().downgrade();
        self.recovery
            .update(cx, |recovering, cx| recovering.arm(app, cx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[test]
    fn recovering_detail_toggle_and_stop_behave_deterministically() {
        let mut r = Recovering::new();
        assert!(!r.detail_open());
        assert_eq!(r.countdown_secs(), None);

        r.toggle_detail();
        assert!(r.detail_open());
        r.close_detail();
        assert!(!r.detail_open());
        r.stop();
        assert_eq!(r.countdown_secs(), None);
    }

    #[gpui::test]
    fn app_connection_ended_and_offline_recovery_transitions(cx: &mut TestAppContext) {
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(WhatsAppApp::new)
        });

        app.update(cx, |app, cx| {
            assert!(app.offline_recovery().is_none());

            let fault = Fault::unreachable("socket closed");
            app.connection_ended(fault, cx);
            assert!(matches!(app.app_state(), AppState::Error(_)));
            assert!(app.retry_countdown(cx).is_some());

            app.toggle_error_detail(cx);
            assert!(app.error_detail_open(cx));

            app.work_offline(cx);
            assert!(matches!(app.app_state(), AppState::Offline));
            assert!(matches!(
                app.offline_recovery(),
                Some(OfflineRecovery::Reconnect)
            ));
            assert_eq!(app.retry_countdown(cx), None);

            app.app_state = AppState::LoggedOut {
                message: "unlinked".into(),
            };
            app.work_offline(cx);
            assert!(matches!(app.app_state(), AppState::OfflineLoggedOut { .. }));
            assert!(matches!(
                app.offline_recovery(),
                Some(OfflineRecovery::PairAgain)
            ));
        });
    }
}
