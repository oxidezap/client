//! Inline Intro Card flow store (`Prefs` <-> `Auth`, `Qr` <-> `PairCode`).

use gpui::Context;
use oxidezap_core::AppState;
use wacore::time::Instant;

use crate::widgets::{SMOOTH_MS, SlideDirection, motion::is_active};

/// Active sub-element shown inside the right "Link your device" card.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CardMode {
    /// Appearance/language quick preferences + "Get Started" CTA.
    #[default]
    Prefs,
    /// Inline authentication switcher (`QR Code` | `Pair Code`).
    Auth,
}

/// Active linking method inside [`CardMode::Auth`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AuthMethod {
    #[default]
    Qr,
    PairCode,
}

/// Headless store driving the inline card transitions and auth method switcher.
#[derive(Debug, Default)]
pub struct IntroStore {
    card_mode: CardMode,
    card_seq: u64,
    card_slide: SlideDirection,
    card_changed_at: Option<Instant>,
    auth_method: AuthMethod,
    prev_auth_index: Option<usize>,
    auth_seq: u64,
    auth_slide: SlideDirection,
    auth_changed_at: Option<Instant>,
    returned_manually: bool,
    error_detail_open: bool,
}

impl IntroStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn card_mode(&self) -> CardMode {
        self.card_mode
    }

    pub fn card_seq(&self) -> u64 {
        self.card_seq
    }

    pub fn card_slide(&self) -> SlideDirection {
        self.card_slide
    }

    pub fn card_slide_active(&self) -> bool {
        is_active(self.card_changed_at, SMOOTH_MS)
    }

    pub fn auth_method(&self) -> AuthMethod {
        self.auth_method
    }

    pub fn prev_auth_index(&self) -> Option<usize> {
        self.prev_auth_index
    }

    pub fn auth_seq(&self) -> u64 {
        self.auth_seq
    }

    pub fn auth_slide(&self) -> SlideDirection {
        self.auth_slide
    }

    pub fn auth_slide_active(&self) -> bool {
        is_active(self.auth_changed_at, SMOOTH_MS)
    }

    pub fn error_detail_open(&self) -> bool {
        self.error_detail_open
    }

    pub fn proceed_to_auth(&mut self, cx: &mut Context<Self>) {
        self.returned_manually = false;
        if self.card_mode != CardMode::Auth {
            self.card_mode = CardMode::Auth;
            self.card_slide = SlideDirection::Left;
            self.card_seq = self.card_seq.saturating_add(1);
            self.card_changed_at = Some(Instant::now());
            cx.notify();
        }
    }

    pub fn return_to_prefs(&mut self, cx: &mut Context<Self>) {
        self.returned_manually = true;
        if self.card_mode != CardMode::Prefs {
            self.card_mode = CardMode::Prefs;
            self.card_slide = SlideDirection::Right;
            self.card_seq = self.card_seq.saturating_add(1);
            self.card_changed_at = Some(Instant::now());
            cx.notify();
        }
    }

    pub fn set_auth_method(&mut self, method: AuthMethod, cx: &mut Context<Self>) {
        if self.auth_method != method {
            self.prev_auth_index = Some(match self.auth_method {
                AuthMethod::Qr => 0,
                AuthMethod::PairCode => 1,
            });
            self.auth_slide = match (self.auth_method, method) {
                (AuthMethod::Qr, AuthMethod::PairCode) => SlideDirection::Left,
                _ => SlideDirection::Right,
            };
            self.auth_method = method;
            self.auth_seq = self.auth_seq.saturating_add(1);
            self.auth_changed_at = Some(Instant::now());
            cx.notify();
        }
    }

    pub fn toggle_error_detail(&mut self, cx: &mut Context<Self>) {
        self.error_detail_open = !self.error_detail_open;
        cx.notify();
    }

    /// Synchronize flow state with live daemon [`AppState`].
    pub fn sync_with_app_state(&mut self, state: &AppState, cx: &mut Context<Self>) {
        let mut changed = false;

        let is_linked_progress = matches!(
            state,
            AppState::Syncing
                | AppState::Connected
                | AppState::Offline
                | AppState::OfflineLoggedOut { .. }
        );
        if is_linked_progress && !self.returned_manually && self.card_mode == CardMode::Prefs {
            self.card_mode = CardMode::Auth;
            self.card_slide = SlideDirection::Left;
            self.card_seq = self.card_seq.saturating_add(1);
            self.card_changed_at = Some(Instant::now());
            changed = true;
        }

        if !matches!(state, AppState::Error(_) | AppState::Refused { .. }) && self.error_detail_open
        {
            self.error_detail_open = false;
            changed = true;
        }

        if changed {
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AppContext as _;
    use oxidezap_core::Fault;

    #[gpui::test]
    fn card_mode_and_auth_method_slide_directions_and_auto_skip(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| IntroStore::new());
        store.read_with(cx, |s, _| {
            assert_eq!(s.card_mode(), CardMode::Prefs);
            assert_eq!(s.auth_method(), AuthMethod::Qr);
            assert!(!s.card_slide_active());
            assert!(!s.auth_slide_active());
        });

        store.update(cx, |s, cx| s.proceed_to_auth(cx));
        store.read_with(cx, |s, _| {
            assert_eq!(s.card_mode(), CardMode::Auth);
            assert_eq!(s.card_slide(), SlideDirection::Left);
            assert_eq!(s.card_seq(), 1);
            assert!(s.card_slide_active());
        });

        store.update(cx, |s, cx| s.set_auth_method(AuthMethod::PairCode, cx));
        store.read_with(cx, |s, _| {
            assert_eq!(s.auth_method(), AuthMethod::PairCode);
            assert_eq!(s.auth_slide(), SlideDirection::Left);
            assert_eq!(s.auth_seq(), 1);
            assert!(s.auth_slide_active());
        });

        store.update(cx, |s, cx| s.set_auth_method(AuthMethod::Qr, cx));
        store.read_with(cx, |s, _| {
            assert_eq!(s.auth_method(), AuthMethod::Qr);
            assert_eq!(s.auth_slide(), SlideDirection::Right);
            assert_eq!(s.auth_seq(), 2);
        });

        store.update(cx, |s, cx| s.return_to_prefs(cx));
        store.read_with(cx, |s, _| {
            assert_eq!(s.card_mode(), CardMode::Prefs);
            assert_eq!(s.card_slide(), SlideDirection::Right);
        });

        // Returning manually keeps user on Prefs even if Syncing arrives.
        store.update(cx, |s, cx| s.sync_with_app_state(&AppState::Syncing, cx));
        store.read_with(cx, |s, _| assert_eq!(s.card_mode(), CardMode::Prefs));

        // Fresh store auto-skips Prefs when already linked.
        let fresh = cx.new(|_| IntroStore::new());
        fresh.update(cx, |s, cx| s.sync_with_app_state(&AppState::Syncing, cx));
        fresh.read_with(cx, |s, _| assert_eq!(s.card_mode(), CardMode::Auth));
    }

    #[gpui::test]
    fn error_detail_toggles_and_resets_outside_error_state(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| IntroStore::new());
        store.update(cx, |s, cx| {
            s.sync_with_app_state(&AppState::Error(Fault::unreachable("down")), cx);
            s.toggle_error_detail(cx);
        });
        store.read_with(cx, |s, _| assert!(s.error_detail_open()));

        store.update(cx, |s, cx| {
            s.sync_with_app_state(&AppState::Connecting, cx);
        });
        store.read_with(cx, |s, _| assert!(!s.error_detail_open()));
    }
}
