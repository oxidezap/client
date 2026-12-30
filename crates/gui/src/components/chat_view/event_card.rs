use super::*;
use crate::widgets::Modal;
use oxidezap_core::{EventContent, EventRsvpStatus as Answer};

pub(super) type EventAction = Rc<dyn Fn(String, Option<Answer>, &mut App)>;

fn label(status: Answer) -> &'static str {
    match status {
        Answer::Going => crate::tr!(EventGoing),
        Answer::NotGoing => crate::tr!(EventDecline),
        Answer::Maybe => crate::tr!(EventMaybe),
        Answer::Unknown => crate::tr!(Unavailable),
    }
}

fn time(seconds: i64) -> Option<String> {
    Some(
        chrono::DateTime::from_timestamp(seconds, 0)?
            .with_timezone(&Local)
            .format("%x %H:%M")
            .to_string(),
    )
}

fn join_link(link: &str) -> bool {
    link.strip_prefix("https://call.whatsapp.com/")
        .is_some_and(|token| {
            !token.is_empty()
                && token.len() <= 512
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_/?=&".contains(&b))
        })
}

pub(super) fn card(
    id: &str,
    event: &EventContent,
    width: Pixels,
    fg: gpui::Hsla,
    action: EventAction,
    cx: &App,
) -> impl IntoElement + use<> {
    let m = cx.product().metrics;
    let title = div()
        .flex()
        .items_center()
        .gap(m.space_sm())
        .child(
            svg()
                .path(IconName::Calendar.path())
                .size(m.icon_small())
                .flex_shrink_0()
                .text_color(fg),
        )
        .child(
            div()
                .min_w(Pixels::ZERO)
                .font_weight(FontWeight::SEMIBOLD)
                .child(event.name.clone()),
        );
    let dates = [event.start_time, event.end_time]
        .into_iter()
        .flatten()
        .filter_map(time)
        .collect::<Vec<_>>()
        .join(" – ");
    let mut body = div()
        .w(width.min(m.sticker_pack_card_width()))
        .flex()
        .flex_col()
        .gap(m.space_sm())
        .text_color(fg)
        .child(title)
        .when(!dates.is_empty(), |d| d.child(dates))
        .when_some(event.location_name.clone(), |d, v| d.child(v))
        .when_some(event.description.clone(), |d, v| d.child(v));
    if event.is_canceled {
        body = body.child(
            div()
                .text_color(cx.theme().danger)
                .child(crate::tr!(EventCanceled)),
        );
    } else {
        if let Some(url) = event.join_link.as_ref().filter(|s| join_link(s)).cloned() {
            body = body.child(
                Button::new(
                    SharedString::from(format!("join-event-{id}")),
                    crate::tr!(EventJoin),
                )
                .secondary()
                .on_click(move |_, cx| cx.open_url(&url)),
            );
        }
        let pills = [Answer::Going, Answer::Maybe, Answer::NotGoing]
            .into_iter()
            .map(|answer| {
                let count = event.rsvps.iter().filter(|e| e.status == answer).count();
                let selected = event.my_rsvp == Some(answer);
                let send = action.clone();
                let mid = id.to_owned();
                div()
                    .id(SharedString::from(format!("rsvp-{id}-{answer:?}")))
                    .rounded_full()
                    .px(m.space_sm())
                    .py(m.space_xs())
                    .bg(fg.opacity(if selected { 0.23 } else { 0.08 }))
                    .cursor_pointer()
                    .text_size(m.text_secondary())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        send(mid.clone(), Some(answer), cx);
                    })
                    .child(format!(
                        "{}{} · {count}",
                        if selected { "✓ " } else { "" },
                        label(answer)
                    ))
            });
        body = body.child(div().flex().flex_wrap().gap(m.space_xs()).children(pills));
    }
    let mid = id.to_owned();
    body.child(
        Button::new(
            SharedString::from(format!("attendees-{id}")),
            crate::tr!(EventResponses),
        )
        .secondary()
        .on_click(move |_, cx| action(mid.clone(), None, cx)),
    )
}

pub(super) fn attendees(
    event: &EventContent,
    view: Entity<ChatView>,
    pn: Option<&str>,
    lid: Option<&str>,
    cx: &App,
) -> impl IntoElement + use<> {
    let m = cx.product().metrics;
    let chats = stores::chats(cx);
    let chats = chats.read(cx);
    let rows = event.rsvps.iter().map(|e| {
        let jid = &e.responder_jid;
        let (name, _) = chats.sender_display_name(jid, None, false, pn, lid);
        let photo =
            crate::hooks::resolve_avatar_image(chats.avatar_key_for_sender(jid).as_deref(), cx);
        let extra = if e.extra_guests > 0 {
            format!(" +{}", e.extra_guests)
        } else {
            String::new()
        };
        div()
            .flex()
            .items_center()
            .gap(m.space_sm())
            .py(m.space_sm())
            .child(Avatar::from_name(&name).small().photo(photo))
            .child(div().flex_1().truncate().child(name))
            .child(format!("{}{extra}", label(e.status)))
    });
    Modal::new("event-responses", event.name.clone())
        .on_close(move |_, cx| {
            view.update(cx, |v, cx| {
                v.event_responses_id = None;
                cx.notify();
            })
        })
        .body(
            div()
                .id("event-attendees")
                .overflow_y_scroll()
                .max_h(m.touch_target() * 7.)
                .when(event.rsvps.is_empty(), |d| {
                    d.child(crate::tr!(EventNoResponses))
                })
                .children(rows),
        )
}

impl ChatView {
    pub(super) fn send_rsvp(
        &mut self,
        chat: String,
        mid: String,
        answer: Answer,
        cx: &mut Context<Self>,
    ) {
        let session = stores::session(cx);
        let account = session.read(cx).active_account();
        let Some(client) = session.read(cx).client_arc() else {
            self.show_copied_toast(crate::tr!(EventResponseFailed).into(), cx);
            return;
        };
        let rx = client.respond_event(chat.clone(), mid, answer);
        cx.spawn(async move |view, cx| {
            if !matches!(rx.await, Ok(Ok(()))) {
                let _ = view.update(cx, |v, cx| {
                    if session.read(cx).active_account() == account
                        && stores::chats(cx).read(cx).selected_jid() == Some(chat.as_str())
                    {
                        v.show_copied_toast(crate::tr!(EventResponseFailed).into(), cx);
                    }
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn event_links_only_open_whatsapp_call_destinations() {
        assert!(join_link("https://call.whatsapp.com/video/abc1"));
        for bad in [
            "javascript:alert(1)",
            "https://call.whatsapp.com.example.invalid/a",
            "https://call.whatsapp.com/",
            "https://call.whatsapp.com/\n",
        ] {
            assert!(!join_link(bad));
        }
    }
}
