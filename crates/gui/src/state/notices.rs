//! Saying that something small went wrong, without ending anything.
//!
//! A notice says one sentence, expires on its own, and changes nothing: no
//! screen leaves, no state advances, nothing is retried. The stack is a view
//! of its own, floating over whatever screen is up and rendered via
//! [`crate::ui::NoticeToast`].

use std::time::Duration;

use gpui::{
    App, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, Task, WeakEntity,
    Window, div,
};

use crate::session::Failure;
use crate::theme::ActiveProductTheme as _;
use crate::ui::{NoticeToast, NoticeTone};

/// How long a notice stays up.
const LIFETIME: Duration = Duration::from_secs(6);

/// How often the sweeper looks.
const SWEEP: Duration = Duration::from_secs(1);

/// How many are drawn at once.
const MAX_SHOWN: usize = 3;

/// What a notice is about, which is all that separates them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    /// Something the person asked for did not happen.
    Problem,
    /// Something happened that they did not ask about.
    Info,
}

/// One line, and when it stops being drawn.
pub struct Notice {
    /// Identifies it for dismissal. Never reused.
    pub id: u64,
    pub text: String,
    pub tone: Tone,
    /// Compared against the clock by the sweeper, so a notice raised while
    /// the tab was in the background does not outlive the others.
    pub expires_at: chrono::DateTime<chrono::Utc>,
}

/// The stack, and the one timer that expires it.
pub struct Notices {
    /// Newest last, which is the order they are drawn in.
    shown: Vec<Notice>,
    /// Never reused, so a dismissal cannot land on a later notice.
    next_id: u64,
    /// Expires them. Alive only while something is up.
    sweeper: Option<Task<()>>,
}

impl Notices {
    pub fn new() -> Self {
        Self {
            shown: Vec::new(),
            next_id: 0,
            sweeper: None,
        }
    }

    #[allow(dead_code)]
    pub fn shown(&self) -> &[Notice] {
        &self.shown
    }

    #[allow(dead_code)]
    pub fn has_problem(&self, text: &str) -> bool {
        self.shown
            .iter()
            .any(|notice| notice.tone == Tone::Problem && notice.text == text)
    }

    /// Put a notice on screen and arm the sweeper.
    pub fn raise(&mut self, text: impl Into<String>, tone: Tone, cx: &mut Context<Self>) {
        self.push(
            text.into(),
            tone,
            oxidezap_core::time::now_utc()
                + chrono::Duration::from_std(LIFETIME).unwrap_or(chrono::Duration::seconds(6)),
        );
        self.sweep(cx);
        cx.notify();
    }

    /// Put one on the stack, under the cap.
    fn push(&mut self, text: String, tone: Tone, expires_at: chrono::DateTime<chrono::Utc>) {
        self.next_id = self.next_id.wrapping_add(1);
        self.shown.push(Notice {
            id: self.next_id,
            text,
            tone,
            expires_at,
        });
        let overflow = self.shown.len().saturating_sub(MAX_SHOWN);
        self.shown.drain(..overflow);
    }

    /// Take one down because it was dismissed.
    pub fn dismiss(&mut self, id: u64, cx: &mut Context<Self>) {
        self.take(id);
        cx.notify();
    }

    /// Take one down, without saying so to anybody.
    fn take(&mut self, id: u64) {
        self.shown.retain(|notice| notice.id != id);
    }

    /// Everything on screen, gone, and the timer with it.
    pub fn forget(&mut self) {
        self.shown.clear();
        self.sweeper = None;
    }

    /// Keep one sweeper running for as long as anything is up.
    fn sweep(&mut self, cx: &mut Context<Self>) {
        if self.sweeper.is_some() {
            return;
        }
        self.sweeper = Some(cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            loop {
                crate::platform::sleep(SWEEP).await;
                let more = entity.update(cx, |notices, cx| {
                    if notices.expire(oxidezap_core::time::now_utc()) {
                        cx.notify();
                    }
                    !notices.shown.is_empty()
                });
                match more {
                    Ok(true) => continue,
                    Ok(false) | Err(_) => break,
                }
            }
            let _ = entity.update(cx, |notices, _| notices.sweeper = None);
        }));
    }

    /// Drop everything already due at `now`, saying whether anything went.
    fn expire(&mut self, now: chrono::DateTime<chrono::Utc>) -> bool {
        let before = self.shown.len();
        self.shown.retain(|notice| notice.expires_at > now);
        self.shown.len() != before
    }
}

impl Default for Notices {
    fn default() -> Self {
        Self::new()
    }
}

impl Render for Notices {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let me = cx.entity();
        let metrics = cx.product().metrics;

        div()
            .absolute()
            .bottom(metrics.space_lg())
            .right(metrics.space_lg())
            .flex()
            .flex_col()
            .gap(metrics.space_sm())
            .children(self.shown.iter().map(|notice| {
                let tone = match notice.tone {
                    Tone::Problem => NoticeTone::Problem,
                    Tone::Info => NoticeTone::Info,
                };
                let me = me.clone();
                NoticeToast::new(notice.id, notice.text.clone(), metrics)
                    .tone(tone)
                    .on_dismiss(move |id, cx| {
                        me.update(cx, |notices, cx| notices.dismiss(id, cx));
                    })
            }))
    }
}

impl super::WhatsAppApp {
    /// Say one sentence to whoever is looking. See [`Notices::raise`].
    pub fn notify_user(&mut self, text: impl Into<String>, tone: Tone, cx: &mut App) {
        self.notices
            .update(cx, |notices, cx| notices.raise(text, tone, cx));
    }

    /// The stack, for the root to hang over everything else it drew.
    pub fn notices(&self) -> &Entity<Notices> {
        &self.notices
    }
}

/// One sentence about a failure, ending in what to do about it.
pub fn what_went_wrong(what: &str, failure: &Failure) -> String {
    if failure.retryable {
        format!("{what}: {failure}. Try again.")
    } else {
        format!("{what}: {failure}. Trying again will not help.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_cap_at_max_shown_expire_and_dismiss_by_unique_id() {
        let now = oxidezap_core::time::now_utc();
        let future = now + chrono::Duration::seconds(10);
        let past = now - chrono::Duration::seconds(1);
        let mut notices = Notices::new();

        notices.push("first".into(), Tone::Info, past);
        notices.push("second".into(), Tone::Problem, future);
        notices.push("third".into(), Tone::Info, future);
        notices.push("fourth".into(), Tone::Problem, future);

        assert_eq!(notices.shown().len(), MAX_SHOWN);
        assert_eq!(notices.shown()[0].text, "second");
        assert!(notices.has_problem("second"));
        assert!(!notices.has_problem("third"));

        let second_id = notices.shown()[0].id;
        notices.take(second_id);
        assert_eq!(notices.shown().len(), 2);
        assert!(!notices.has_problem("second"));

        notices.push("expired".into(), Tone::Info, past);
        assert!(notices.expire(now));
        assert_eq!(notices.shown().len(), 2);
        assert!(!notices.expire(now));

        notices.forget();
        assert!(notices.shown().is_empty());
    }

    #[test]
    fn what_went_wrong_distinguishes_retryable_from_terminal_failures() {
        let retryable = Failure::worth_retrying("timed out");
        let permanent = Failure::permanent("invalid media");
        assert!(what_went_wrong("Upload", &retryable).contains("Try again."));
        assert!(what_went_wrong("Upload", &permanent).contains("Trying again will not help."));
    }
}
