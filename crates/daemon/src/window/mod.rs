//! Making sure there is a window, from the side that does not own one — and
//! asking for it to go away again.
//!
//! The tray's Open and a client's `ShowWindow` both mean the same thing: the
//! user wants the interface up. Whoever already has a window raises it, and
//! that half is the same everywhere — it is a message on the signal channel,
//! and every attached front end reads it.
//!
//! What differs is what happens when *nobody* answers. A daemon beside a
//! desktop can start one, which is the mirror of the front end starting a
//! daemon it could not find. A page cannot: there is no second process to
//! launch, and the tab that would raise itself is the only window there is.
//! So the browser half stops after the message, which is not a stub — it is
//! the whole of what "make sure there is a window" can mean there.
//!
//! Hiding has no such half. It is only ever a message, because a window that
//! is not there needs nothing done to it — so [`hide`] and the [`Toggle`]
//! the tray icon is clicked through are written once, here, and only
//! [`show`] is split.

#[cfg_attr(target_family = "wasm", path = "web.rs")]
#[cfg_attr(not(target_family = "wasm"), path = "native.rs")]
mod platform;

use std::time::Duration;

use oxidezap_ipc::DaemonMessage;
use wacore::time::Instant;

use crate::state::StateHub;

pub(crate) use platform::keeps_daemon_running;
pub use platform::show;

/// Ask every account's front ends to raise a window, launching one if none of
/// them has one attached.
///
/// The control plane reaches the daemon rather than one account, and a window
/// is global even though the hub that counts ownership is per account. This
/// signals all of them — every attached front end reads the signal channel —
/// and only launches when *no* account has a window, which is the same
/// decision [`platform::show`] makes for one hub without starting a second
/// window beside an existing one.
pub fn show_every(hubs: impl IntoIterator<Item = std::sync::Arc<StateHub>>) {
    let hubs: Vec<_> = hubs.into_iter().collect();
    for hub in &hubs {
        hub.signal(&DaemonMessage::ShowWindow);
    }
    if hubs.iter().any(|hub| hub.windows_attached()) {
        return;
    }
    // Nobody owns a window: the same launch path the tray's Open and a single
    // account's `ShowWindow` use, through whichever hub is first. Starting one
    // front end is global work, so `show` is asked for exactly one hub.
    if let Some(hub) = hubs.first() {
        show(hub);
    }
}

/// Ask whoever owns a window to put it away.
///
/// A request and nothing more: the daemon has no window to close, and what
/// "away" means is the front end's — on a desktop the window is the process,
/// so this ends the same way closing it does, with the daemon holding the
/// account. Published to nobody it is harmless, which is the difference
/// between this and [`show`]: there is no second half to reach for.
pub fn hide(hub: &StateHub) {
    hub.signal(&DaemonMessage::HideWindow);
}

/// Ask every attached front end to open one conversation, and say whether any
/// of them owns a window.
///
/// The `whatsapp://send` link's path: a process handed the link has no window
/// of its own, so it sends the intent here and the daemon relays it on the
/// signal channel — the path [`show`] takes — for the window that already
/// exists. Signalled regardless of the answer, like [`hide`]: publishing to
/// nobody is harmless, and the caller needs the truth about attached windows
/// rather than a promise that somebody heard. `false` is that truth, and the
/// caller acts on it by opening its own window and the chat with it, so the
/// launch half [`show`] has is deliberately not this one's: the process
/// holding the link is already a front end that can open one.
pub fn open_chat(hub: &StateHub, phone: &str, text: Option<&str>) -> bool {
    let attached = hub.windows_attached();
    hub.signal(&DaemonMessage::OpenChat {
        phone: phone.to_owned(),
        text: text.map(str::to_owned),
    });
    attached
}

/// [`open_chat`] across every account, for a control-plane request whose
/// sender named no account. Every attached front end is asked, and only an
/// attached window anywhere makes the relay a delivery rather than a signal
/// published to nobody — the same decision [`show_every`] makes for a plain
/// raise.
pub fn open_chat_every(
    hubs: impl IntoIterator<Item = std::sync::Arc<StateHub>>,
    phone: &str,
    text: Option<&str>,
) -> bool {
    let hubs: Vec<_> = hubs.into_iter().collect();
    let attached = hubs.iter().any(|hub| hub.windows_attached());
    for hub in &hubs {
        hub.signal(&DaemonMessage::OpenChat {
            phone: phone.to_owned(),
            text: text.map(str::to_owned),
        });
    }
    attached
}

/// How long after one click the next is still the same gesture.
///
/// A double click reaches the tray as two activations — the protocol has no
/// other word for it — and the first one's hide can land in full before the
/// second arrives: the front end quits, its socket closes, the daemon reaps
/// the window guard, and the second click finds nothing attached and starts
/// a fresh window over the one that was just put away. Half a second is over
/// the double-click interval every desktop ships with, and under any second
/// click a person means as one.
pub const SAME_GESTURE: Duration = Duration::from_millis(500);

/// What a click on the tray icon means: put the window away if there is
/// one, bring one up if there is not.
///
/// A value rather than a function because a click has to remember the one
/// before it — see [`SAME_GESTURE`]. One per icon: the tray holds it, and
/// nothing else is clicked.
#[derive(Debug, Default)]
pub struct Toggle {
    last: Option<Instant>,
}

impl Toggle {
    /// The icon was clicked.
    ///
    /// Decided by who said they own a window (see
    /// [`StateHub::windows_attached`]), not by whether a signal would reach
    /// anyone — every client reads the signal channel, and a notifier
    /// watching summaries must not turn the click into a hide that nothing
    /// acts on.
    pub fn click(&mut self, hub: &StateHub) {
        self.click_at(hub, Instant::now());
    }

    /// Toggle all current account windows as one daemon-wide gesture.
    pub fn click_every(&mut self, hubs: Vec<std::sync::Arc<StateHub>>) {
        let now = Instant::now();
        if self
            .last
            .is_some_and(|last| now.saturating_duration_since(last) < SAME_GESTURE)
        {
            return;
        }
        self.last = Some(now);
        if hubs.iter().any(|hub| hub.windows_attached()) {
            for hub in hubs {
                hide(&hub);
            }
        } else {
            show_every(hubs);
        }
    }

    /// [`Self::click`], at a moment the caller names. Split so a test can
    /// place two clicks a known distance apart without sleeping between
    /// them.
    fn click_at(&mut self, hub: &StateHub, now: Instant) {
        if let Some(last) = self.last
            && now.saturating_duration_since(last) < SAME_GESTURE
        {
            log::debug!("the tray was clicked again within {SAME_GESTURE:?}; one gesture");
            return;
        }
        self.last = Some(now);
        if hub.windows_attached() {
            hide(hub);
        } else {
            show(hub);
        }
    }
}

// Native only: the web daemon's tests run in a browser, and these need
// `tokio::test`. Nothing here is platform-specific, so nothing is lost.
#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;

    fn next_signal(
        signals: &mut tokio::sync::broadcast::Receiver<std::sync::Arc<str>>,
    ) -> DaemonMessage {
        serde_json::from_str(&signals.try_recv().expect("a signal was published")).unwrap()
    }

    /// Hiding is a message, however many windows there are. There is no
    /// launch on the way back, so publishing it to nobody is fine.
    #[tokio::test]
    async fn hiding_asks_rather_than_acts() {
        let hub = StateHub::new();
        let mut signals = hub.subscribe_signals();

        hide(&hub);

        assert_eq!(next_signal(&mut signals), DaemonMessage::HideWindow);
    }

    /// The bug this exists for: the icon had an Open and nothing that
    /// undid it. Clicked over a live window, it asks that window to go.
    #[tokio::test]
    async fn a_click_over_a_window_hides_it() {
        let hub = StateHub::new();
        let mut signals = hub.subscribe_signals();
        let _window = hub.attach_window();

        Toggle::default().click(&hub);

        assert_eq!(next_signal(&mut signals), DaemonMessage::HideWindow);
    }

    /// A link relayed to an attached window reaches it as a signal, and the
    /// answer says a window was there to receive it — the pair of facts the
    /// sending process exits on.
    #[tokio::test]
    async fn an_open_chat_reaches_the_attached_window() {
        let hub = StateHub::new();
        let mut signals = hub.subscribe_signals();
        let _window = hub.attach_window();

        assert!(open_chat(&hub, "12025550123", Some("hi")));

        assert_eq!(
            next_signal(&mut signals),
            DaemonMessage::OpenChat {
                phone: "12025550123".into(),
                text: Some("hi".into()),
            }
        );
    }

    /// With nobody attached the signal is still published — harmless, like a
    /// hide — but the answer is the other one, so the process holding the
    /// link knows to become the window rather than exit having told nobody.
    #[tokio::test]
    async fn an_open_chat_without_a_window_says_so() {
        let hub = StateHub::new();
        let mut signals = hub.subscribe_signals();
        let _watcher = hub.subscribe_signals();

        assert!(!open_chat(&hub, "12025550123", None));
        assert_eq!(
            next_signal(&mut signals),
            DaemonMessage::OpenChat {
                phone: "12025550123".into(),
                text: None,
            }
        );
        assert!(
            !open_chat_every([hub.clone()], "12025550123", None),
            "no hub grew a window by being signalled"
        );
    }

    /// And clicked with nothing up, it is Open — the same request the menu
    /// item makes, so a front end that owns no window is asked for one.
    #[tokio::test]
    async fn a_click_with_no_window_opens_one() {
        let hub = StateHub::new();
        let mut signals = hub.subscribe_signals();

        Toggle::default().click(&hub);

        assert_eq!(next_signal(&mut signals), DaemonMessage::ShowWindow);
    }

    /// A subscriber that owns no window does not turn the click into a hide:
    /// a notifier reading summaries is exactly the client that would
    /// otherwise make the icon do nothing.
    #[tokio::test]
    async fn a_subscriber_without_a_window_does_not_flip_the_click() {
        let hub = StateHub::new();
        let mut signals = hub.subscribe_signals();
        let _watcher = hub.subscribe_signals();

        Toggle::default().click(&hub);

        assert_eq!(next_signal(&mut signals), DaemonMessage::ShowWindow);
    }

    /// A double click is two activations, and the window the first one hid
    /// can be gone before the second lands. That second click must not
    /// become an Open — the gesture was one, and it meant hide.
    #[tokio::test]
    async fn a_double_click_over_a_window_hides_it_once() {
        let hub = StateHub::new();
        let mut signals = hub.subscribe_signals();
        let window = hub.attach_window();
        let mut toggle = Toggle::default();
        let first = Instant::now();

        toggle.click_at(&hub, first);
        assert_eq!(next_signal(&mut signals), DaemonMessage::HideWindow);

        // The front end did as asked and left before the second click.
        drop(window);
        toggle.click_at(&hub, first + Duration::from_millis(150));

        assert!(
            signals.try_recv().is_err(),
            "the second click of one gesture asks for nothing"
        );
    }

    /// A click after the gesture is over is a new one, and with the window
    /// gone it means Open — which is the person clicking to bring it back.
    #[tokio::test]
    async fn a_later_click_is_a_new_gesture() {
        let hub = StateHub::new();
        let mut signals = hub.subscribe_signals();
        let window = hub.attach_window();
        let mut toggle = Toggle::default();
        let first = Instant::now();

        toggle.click_at(&hub, first);
        assert_eq!(next_signal(&mut signals), DaemonMessage::HideWindow);

        drop(window);
        toggle.click_at(&hub, first + SAME_GESTURE * 2);

        assert_eq!(next_signal(&mut signals), DaemonMessage::ShowWindow);
    }
}
