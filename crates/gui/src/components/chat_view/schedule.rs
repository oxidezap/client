//! Scheduling a text message for later, and cancelling one still pending.
//!
//! WhatsApp's own entry points are the clock beside send and a long press
//! on send; both open this picker. There are no presets and no editing a
//! pending message afterwards — a date, a time, and a confirm, inside the
//! window WhatsApp accepts: ten minutes to fourteen days out. The draft
//! stays in the composer until the daemon accepts, because an accepted
//! schedule is a pending row, not a sent message, and a refusal must not
//! eat the text somebody typed.

use chrono::{Local, NaiveDate, NaiveTime, TimeZone as _};

use super::*;
use crate::hooks::daemon_sync::{
    SCHEDULE_MAX_AHEAD_SECS, SCHEDULE_MIN_AHEAD_SECS, schedulable_jid,
};
use crate::widgets::{Modal, TextInput};

/// The picker while it is open. The date and time inputs live on
/// [`ChatView`] beside the composer's, so their subscriptions are made
/// once; this is only what the open picker is about.
pub(super) struct Picker {
    jid: String,
    text: String,
    /// The in-flight request's identity, so its answer settles only
    /// this picker — never a newer one for the same chat and text.
    request: Option<u64>,
    pub(super) pending: bool,
    /// The last attempt's outcome is unknown — it may already be
    /// scheduled — so confirming again could post a second copy. The
    /// picker can still be dismissed; it just cannot resubmit.
    pub(super) uncertain: bool,
    pub(super) error: Option<String>,
}

/// An unresolved schedule outcome, kept outside the picker so dismissing
/// and reopening it cannot quietly re-arm the same submission. Scoped to
/// the account and draft it belongs to; cleared by a success for that
/// draft or by explicitly scheduling anyway.
pub(super) struct Uncertain {
    account: AccountId,
    jid: String,
    text: String,
}

impl Uncertain {
    fn matches(&self, account: AccountId, jid: &str, text: &str) -> bool {
        self.account == account && self.jid == jid && self.text == text
    }
}

/// Every unresolved draft is held, not just the latest: a second unknown
/// outcome must not quietly re-arm the first draft.
fn remember_uncertain(held: &mut Vec<Uncertain>, outcome: Uncertain) {
    if !held
        .iter()
        .any(|h| h.matches(outcome.account, &outcome.jid, &outcome.text))
    {
        held.push(outcome);
    }
}

fn is_uncertain(held: &[Uncertain], account: AccountId, jid: &str, text: &str) -> bool {
    held.iter().any(|h| h.matches(account, jid, text))
}

fn forget_uncertain(held: &mut Vec<Uncertain>, account: AccountId, jid: &str, text: &str) {
    held.retain(|h| !h.matches(account, jid, text));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowError {
    TooSoon,
    TooFar,
}

/// The instant a typed local date and time name, unix seconds. `None` for
/// anything that is not a real date and time here — including a wall time
/// a daylight-saving jump skipped or repeated, which names no one instant.
fn parse_local(date: &str, time: &str) -> Option<i64> {
    let date = NaiveDate::parse_from_str(date.trim(), "%Y-%m-%d").ok()?;
    let time = NaiveTime::parse_from_str(time.trim(), "%H:%M")
        .or_else(|_| NaiveTime::parse_from_str(time.trim(), "%H:%M:%S"))
        .ok()?;
    Local
        .from_local_datetime(&date.and_time(time))
        .single()
        .map(|at| at.timestamp())
}

/// Whether `send_at_secs` sits in the window WhatsApp accepts, counted
/// from `now_secs`. Both ends are inclusive: exactly ten minutes out and
/// exactly fourteen days out are schedules, not refusals.
fn validate_window(send_at_secs: i64, now_secs: i64) -> Result<(), WindowError> {
    if send_at_secs < now_secs + SCHEDULE_MIN_AHEAD_SECS as i64 {
        Err(WindowError::TooSoon)
    } else if send_at_secs > now_secs + SCHEDULE_MAX_AHEAD_SECS as i64 {
        Err(WindowError::TooFar)
    } else {
        Ok(())
    }
}

/// What the picker opens with: an hour from now, comfortably inside the
/// window, so confirming without typing is a valid schedule.
fn default_fields(now: chrono::DateTime<Local>) -> (String, String) {
    let at = now + chrono::Duration::hours(1);
    (
        at.format("%Y-%m-%d").to_string(),
        at.format("%H:%M").to_string(),
    )
}

impl ChatView {
    /// Whether the composer may offer scheduling for `jid` right now: a
    /// direct chat or a group this account can post in, with a draft that
    /// is not a reply — the schedule request carries no quote, so offering
    /// it over one would silently drop what the text answers.
    pub(super) fn can_schedule(&self, jid: &str, cx: &App) -> bool {
        schedulable_jid(jid)
            && stores::chats(cx).read(cx).can_post(jid)
            && stores::timeline(cx)
                .read(cx)
                .reply_target_for(jid)
                .is_none()
    }

    pub(super) fn open_schedule_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(jid) = stores::chats(cx).read(cx).selected_jid().map(str::to_owned) else {
            return;
        };
        let text = self.composer_input.read(cx).value().trim().to_string();
        if text.is_empty()
            || self.schedule.is_some()
            || !self.owns_composer(&jid, cx)
            || !self.can_schedule(&jid, cx)
        {
            return;
        }
        let (date, time) = default_fields(oxidezap_core::time::now_utc().with_timezone(&Local));
        self.schedule_date_input
            .update(cx, |i, cx| i.set_value(date, cx));
        self.schedule_time_input
            .update(cx, |i, cx| i.set_value(time, cx));
        let account = stores::session(cx).read(cx).active_account();
        let uncertain = is_uncertain(&self.schedule_uncertain, account, &jid, &text);
        self.schedule = Some(Picker {
            jid,
            text,
            request: None,
            pending: false,
            uncertain,
            error: uncertain.then(|| crate::tr!(ScheduleOutcomeUnknown).to_string()),
        });
        self.attach_menu_open = false;
        self.picker_open = false;
        let handle = gpui::Focusable::focus_handle(self.schedule_date_input.read(cx), cx);
        handle.focus(window, cx);
        cx.notify();
    }

    pub(super) fn close_schedule_picker(&mut self, cx: &mut Context<Self>) {
        if self.schedule.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn confirm_schedule(&mut self, cx: &mut Context<Self>) {
        let Some(picker) = self.schedule.as_mut() else {
            return;
        };
        if picker.pending {
            return;
        }
        if picker.uncertain {
            // Confirming an uncertain picker is the explicit
            // acknowledgement: schedule anyway, duplicate risk accepted.
            picker.uncertain = false;
            let account = stores::session(cx).read(cx).active_account();
            forget_uncertain(
                &mut self.schedule_uncertain,
                account,
                &picker.jid.clone(),
                &picker.text.clone(),
            );
        }
        let now_secs = oxidezap_core::time::now_utc().timestamp();
        let send_at = parse_local(
            self.schedule_date_input.read(cx).value(),
            self.schedule_time_input.read(cx).value(),
        );
        let send_at_secs = match send_at {
            None => {
                picker.error = Some(crate::tr!(ScheduleInvalidDateTime).to_string());
                cx.notify();
                return;
            }
            Some(at) => match validate_window(at, now_secs) {
                Ok(()) => at as u64,
                Err(WindowError::TooSoon) => {
                    picker.error = Some(crate::tr!(ScheduleTooSoon).to_string());
                    cx.notify();
                    return;
                }
                Err(WindowError::TooFar) => {
                    picker.error = Some(crate::tr!(ScheduleTooFar).to_string());
                    cx.notify();
                    return;
                }
            },
        };
        let jid = picker.jid.clone();
        let text = picker.text.clone();
        self.schedule_seq = self.schedule_seq.wrapping_add(1);
        let request = self.schedule_seq;
        picker.request = Some(request);
        picker.pending = true;
        picker.error = None;
        cx.notify();

        let account = stores::session(cx).read(cx).active_account();
        let Some(rx) = crate::hooks::schedule_text(jid.clone(), text.clone(), send_at_secs, cx)
        else {
            if let Some(picker) = self.schedule.as_mut() {
                picker.pending = false;
                picker.request = None;
                picker.error = Some(crate::tr!(ScheduleMessageFailed).to_string());
            }
            self.show_copied_toast(crate::tr!(ScheduleMessageFailed).to_string(), cx);
            cx.notify();
            return;
        };
        cx.spawn(async move |this, cx| {
            let result = rx.await;
            let _ = this.update(cx, |v, cx| {
                // The picker may have closed or moved to another chat
                // while the daemon answered; only the matching one is
                // this request's to settle.
                let matching = v
                    .schedule
                    .as_ref()
                    .is_some_and(|p| p.request == Some(request));
                match result {
                    Ok(Ok(())) => {
                        if matching {
                            v.schedule = None;
                        }
                        forget_uncertain(&mut v.schedule_uncertain, account, &jid, &text);
                        // The draft goes only now that WhatsApp holds the
                        // schedule, and only the draft that was scheduled:
                        // text typed since, in this chat or another, is
                        // not this request's to clear.
                        // Only the account that scheduled has its draft
                        // cleared: after a switch, an identical draft in
                        // the same chat belongs to the new account.
                        let same_account = stores::session(cx).read(cx).active_account() == account;
                        if same_account {
                            stores::timeline(cx).update(cx, |t, cx| {
                                if t.draft_for(&jid).trim() == text {
                                    t.set_draft(&jid, String::new(), cx);
                                }
                            });
                        }
                        if same_account
                            && v.owns_composer(&jid, cx)
                            && v.composer_input.read(cx).value().trim() == text
                        {
                            let input = v.composer_input.clone();
                            input.update(cx, |i, cx| i.clear(cx));
                        }
                        v.show_copied_toast(crate::tr!(MessageScheduled).to_string(), cx);
                    }
                    Ok(Err(failure)) => {
                        let label = crate::tr!(ScheduleMessageFailed);
                        let detail = failure.detail.trim();
                        let message = if detail.is_empty() {
                            label.to_string()
                        } else {
                            format!("{label}: {detail}")
                        };
                        if failure.outcome_unknown {
                            remember_uncertain(
                                &mut v.schedule_uncertain,
                                Uncertain {
                                    account,
                                    jid: jid.clone(),
                                    text: text.clone(),
                                },
                            );
                        }
                        if matching && let Some(picker) = v.schedule.as_mut() {
                            picker.pending = false;
                            picker.request = None;
                            picker.uncertain = failure.outcome_unknown;
                            picker.error = Some(message.clone());
                        }
                        v.show_copied_toast(message, cx);
                    }
                    Err(_) => {
                        // The answer channel itself is gone: whether the
                        // schedule was accepted is unknown.
                        remember_uncertain(
                            &mut v.schedule_uncertain,
                            Uncertain {
                                account,
                                jid: jid.clone(),
                                text: text.clone(),
                            },
                        );
                        if matching && let Some(picker) = v.schedule.as_mut() {
                            picker.pending = false;
                            picker.request = None;
                            picker.uncertain = true;
                            picker.error = Some(crate::tr!(ScheduleOutcomeUnknown).to_string());
                        }
                        v.show_copied_toast(crate::tr!(ScheduleMessageFailed).to_string(), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Cancel one of our pending scheduled messages from its context
    /// menu. The bubble stays until the daemon accepts and announces the
    /// row's retirement; a refusal is a toast, not a disappearance.
    pub(super) fn cancel_scheduled(
        &mut self,
        jid: String,
        message_id: String,
        reveal_key_id: String,
        cx: &mut Context<Self>,
    ) {
        let Some(rx) = crate::hooks::unschedule_message(jid, message_id, reveal_key_id, cx) else {
            self.show_copied_toast(crate::tr!(CancelScheduledMessageFailed).to_string(), cx);
            return;
        };
        cx.spawn(async move |this, cx| {
            let result = rx.await;
            let _ = this.update(cx, |v, cx| {
                match result {
                    Ok(Ok(())) => {
                        v.show_copied_toast(crate::tr!(ScheduledMessageCancelled).to_string(), cx)
                    }
                    Ok(Err(failure)) => {
                        let label = crate::tr!(CancelScheduledMessageFailed);
                        let detail = failure.detail.trim();
                        v.show_copied_toast(
                            if detail.is_empty() {
                                label.to_string()
                            } else {
                                format!("{label}: {detail}")
                            },
                            cx,
                        );
                    }
                    Err(_) => v.show_copied_toast(
                        crate::tr!(CancelScheduledMessageFailed).to_string(),
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_schedule_modal(&self, cx: &Context<Self>) -> Option<gpui::AnyElement> {
        let picker = self.schedule.as_ref()?;
        let metrics = cx.product().metrics;
        let theme = cx.theme();
        let this = cx.entity();
        let pending = picker.pending;
        let uncertain = picker.uncertain;

        let field = |label: &'static str, input: Entity<TextInputState>, id: &'static str| {
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .flex()
                .flex_col()
                .gap(metrics.space_xxs())
                .child(
                    Text::new(label)
                        .scale(TextScale::Meta)
                        .relevancy(Relevancy::Secondary),
                )
                .child(TextInput::new(id, input).disabled(pending))
        };

        let e_close = this.clone();
        let e_cancel = this.clone();
        let e_confirm = this.clone();
        let body = div()
            .flex()
            .flex_col()
            .gap(metrics.space_md())
            .child(
                div()
                    .px(metrics.space_md())
                    .py(metrics.space_sm())
                    .rounded(theme.radius_md)
                    .bg(theme.surface)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .text_size(metrics.text_secondary())
                    .text_color(theme.foreground)
                    .child(picker.text.clone()),
            )
            .child(
                Text::new(crate::tr!(ScheduleWindowHint))
                    .scale(TextScale::Meta)
                    .relevancy(Relevancy::Muted),
            )
            .child(
                div()
                    .flex()
                    .gap(metrics.space_md())
                    .child(field(
                        crate::tr!(ScheduleDate),
                        self.schedule_date_input.clone(),
                        "schedule-date-input",
                    ))
                    .child(field(
                        crate::tr!(ScheduleTime),
                        self.schedule_time_input.clone(),
                        "schedule-time-input",
                    )),
            )
            .when_some(picker.error.clone(), |el, error| {
                el.child(
                    div()
                        .text_size(metrics.text_small())
                        .text_color(theme.danger)
                        .child(error),
                )
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(metrics.space_sm())
                    .child(
                        Button::new("schedule-cancel", crate::tr!(Cancel))
                            .secondary()
                            .disabled(pending)
                            .on_click(move |_, cx| {
                                e_cancel.update(cx, |v, cx| v.close_schedule_picker(cx));
                            }),
                    )
                    .child(
                        Button::new(
                            "schedule-confirm",
                            if pending {
                                crate::tr!(Scheduling)
                            } else if uncertain {
                                crate::tr!(ScheduleAnyway)
                            } else {
                                crate::tr!(ScheduleMessage)
                            },
                        )
                        .primary()
                        .disabled(pending)
                        .on_click(move |_, cx| {
                            e_confirm.update(cx, |v, cx| v.confirm_schedule(cx));
                        }),
                    ),
            );

        Some(
            deferred(
                Modal::new("schedule-message", crate::tr!(ScheduleMessage))
                    .on_close(move |_, cx| {
                        e_close.update(cx, |v, cx| {
                            if !v.schedule.as_ref().is_some_and(|p| p.pending) {
                                v.close_schedule_picker(cx);
                            }
                        });
                    })
                    .body(body),
            )
            .with_priority(30)
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_is_ten_minutes_to_fourteen_days_inclusive() {
        let now = 1_700_000_000;
        assert_eq!(validate_window(now + 599, now), Err(WindowError::TooSoon));
        assert_eq!(validate_window(now + 600, now), Ok(()));
        assert_eq!(validate_window(now + 14 * 24 * 60 * 60, now), Ok(()));
        assert_eq!(
            validate_window(now + 14 * 24 * 60 * 60 + 1, now),
            Err(WindowError::TooFar)
        );
        assert_eq!(validate_window(now - 60, now), Err(WindowError::TooSoon));
    }

    #[test]
    fn a_typed_local_date_and_time_parse_and_garbage_does_not() {
        let at = parse_local("2030-01-02", "03:04").expect("a real date and time");
        let local = chrono::DateTime::from_timestamp(at, 0)
            .expect("representable")
            .with_timezone(&Local);
        assert_eq!(
            local.format("%Y-%m-%d %H:%M").to_string(),
            "2030-01-02 03:04"
        );
        assert_eq!(parse_local("2030-13-02", "03:04"), None);
        assert_eq!(parse_local("2030-01-02", "25:04"), None);
        assert_eq!(parse_local("", ""), None);
        assert_eq!(parse_local("tomorrow", "03:04"), None);
    }

    #[test]
    fn two_unresolved_drafts_are_both_held() {
        let account = AccountId::LEGACY;
        let mut held = Vec::new();
        for text in ["first", "second"] {
            remember_uncertain(
                &mut held,
                Uncertain {
                    account,
                    jid: "peer@s.whatsapp.net".into(),
                    text: text.into(),
                },
            );
        }
        assert!(is_uncertain(&held, account, "peer@s.whatsapp.net", "first"));
        assert!(is_uncertain(
            &held,
            account,
            "peer@s.whatsapp.net",
            "second"
        ));
        forget_uncertain(&mut held, account, "peer@s.whatsapp.net", "first");
        assert!(!is_uncertain(
            &held,
            account,
            "peer@s.whatsapp.net",
            "first"
        ));
        assert!(is_uncertain(
            &held,
            account,
            "peer@s.whatsapp.net",
            "second"
        ));
    }

    #[test]
    fn only_direct_chats_and_groups_are_schedulable() {
        assert!(schedulable_jid("559900000001@s.whatsapp.net"));
        assert!(schedulable_jid("111000011112222@lid"));
        assert!(schedulable_jid("120363000000000001@g.us"));
        assert!(!schedulable_jid("120363000000000001@newsletter"));
        assert!(!schedulable_jid("123456789@broadcast"));
        assert!(!schedulable_jid(oxidezap_core::STATUS_BROADCAST_JID));
    }
}
