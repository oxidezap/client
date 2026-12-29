//! Reusable `Search messages` drawer with interactive calendar date picker
//! and highlighted query snippet results (used by Chats, Groups, and Channels).

use std::rc::Rc;

use chrono::{Datelike as _, NaiveDate, Weekday};
use gpui::{
    App, Entity, FontWeight, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    Pixels, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, svg,
};
use oxidezap_core::MessageStatus;

use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::{CustomScrollbar, IconButton, IconName, TextInput, TextInputState};

#[derive(Debug, Clone)]
pub struct SearchMessageResult {
    pub message_id: String,
    pub sender_prefix: Option<String>,
    pub is_from_me: bool,
    pub status: MessageStatus,
    pub date_label: String,
    pub text: String,
}

pub struct SearchMessagesProps {
    pub chat_name: String,
    pub query: String,
    pub search_input: Entity<TextInputState>,
    pub filter_date: Option<NaiveDate>,
    pub calendar_open: bool,
    pub calendar_year: i32,
    pub calendar_month: u32,
    pub results: Vec<SearchMessageResult>,
    pub scroll: ScrollHandle,
}

pub struct SearchMessagesCallbacks {
    pub on_close: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_clear_query: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_toggle_calendar: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_close_calendar: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_prev_month: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_next_month: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_select_date: Rc<dyn Fn(NaiveDate, &mut Window, &mut App)>,
    pub on_clear_date: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_select_message: Rc<dyn Fn(String, &mut Window, &mut App)>,
}

fn month_name(month: u32) -> &'static str {
    match month {
        1 => "January",
        2 => "February",
        3 => "March",
        4 => "April",
        5 => "May",
        6 => "June",
        7 => "July",
        8 => "August",
        9 => "September",
        10 => "October",
        11 => "November",
        12 => "December",
        _ => "",
    }
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let (ny, nm) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    NaiveDate::from_ymd_opt(ny, nm, 1)
        .and_then(|d| d.pred_opt())
        .map(|d| d.day())
        .unwrap_or(30)
}

fn render_highlighted_snippet(
    text: &str,
    query: &str,
    base_color: gpui::Hsla,
    match_color: gpui::Hsla,
) -> gpui::AnyElement {
    let single_line: String = text.replace(['\n', '\r'], " ");
    let q_trim = query.trim();
    if q_trim.is_empty() {
        return div()
            .flex_1()
            .min_w(Pixels::ZERO)
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap()
            .text_color(base_color)
            .child(single_line)
            .into_any_element();
    }

    let lower_text = single_line.to_lowercase();
    let lower_q = q_trim.to_lowercase();
    if let Some(byte_pos) = lower_text.find(&lower_q) {
        let start_char = lower_text[..byte_pos].chars().count();
        let match_chars = lower_q.chars().count();
        let chars: Vec<char> = single_line.chars().collect();
        let window_start = start_char.saturating_sub(24);
        let window_end = (start_char + match_chars + 48).min(chars.len());
        let prefix: String = chars[window_start..start_char].iter().collect();
        let hit: String = chars[start_char..(start_char + match_chars).min(chars.len())]
            .iter()
            .collect();
        let suffix: String = chars[(start_char + match_chars).min(chars.len())..window_end]
            .iter()
            .collect();
        let lead = if window_start > 0 { "…" } else { "" };

        div()
            .flex_1()
            .min_w(Pixels::ZERO)
            .overflow_hidden()
            .whitespace_nowrap()
            .flex()
            .items_center()
            .child(
                div()
                    .text_color(base_color)
                    .child(format!("{lead}{prefix}")),
            )
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .text_color(match_color)
                    .child(hit),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_color(base_color)
                    .child(suffix),
            )
            .into_any_element()
    } else {
        div()
            .flex_1()
            .min_w(Pixels::ZERO)
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap()
            .text_color(base_color)
            .child(single_line)
            .into_any_element()
    }
}

fn render_calendar_card(
    year: i32,
    month: u32,
    selected: Option<NaiveDate>,
    on_prev: Rc<dyn Fn(&mut Window, &mut App)>,
    on_next: Rc<dyn Fn(&mut Window, &mut App)>,
    on_select: Rc<dyn Fn(NaiveDate, &mut Window, &mut App)>,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());
    let today = oxidezap_core::time::now_utc().date_naive();

    let first = NaiveDate::from_ymd_opt(year, month, 1).unwrap_or(today);
    let leading = match first.weekday() {
        Weekday::Sun => 0u32,
        Weekday::Mon => 1,
        Weekday::Tue => 2,
        Weekday::Wed => 3,
        Weekday::Thu => 4,
        Weekday::Fri => 5,
        Weekday::Sat => 6,
    };
    let cur_days = days_in_month(year, month);
    let (prev_y, prev_m) = if month == 1 {
        (year - 1, 12)
    } else {
        (year, month - 1)
    };
    let (next_y, next_m) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let prev_days = days_in_month(prev_y, prev_m);

    let mut cells: Vec<(NaiveDate, bool)> = Vec::with_capacity(42);
    for i in 0..leading {
        let day = prev_days.saturating_sub(leading - 1 - i);
        if let Some(d) = NaiveDate::from_ymd_opt(prev_y, prev_m, day) {
            cells.push((d, false));
        }
    }
    for day in 1..=cur_days {
        if let Some(d) = NaiveDate::from_ymd_opt(year, month, day) {
            cells.push((d, true));
        }
    }
    let mut next_day = 1u32;
    while cells.len() < 42 {
        if let Some(d) = NaiveDate::from_ymd_opt(next_y, next_m, next_day) {
            cells.push((d, false));
        }
        next_day += 1;
    }

    let weekdays = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let hover_bg = theme.list_hover;

    div()
        .id("search-calendar-card")
        .mx(metrics.space_md())
        .mb(metrics.space_sm())
        .p(metrics.space_md())
        .rounded(theme.radius_lg)
        .bg(theme.elevated)
        .border_1()
        .border_color(theme.border)
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .flex()
        .flex_col()
        .gap(metrics.space_xs())
        .child(
            div()
                .w_full()
                .pb(metrics.space_xs())
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(metrics.text_body())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(format!("{} {year}", month_name(month))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(metrics.space_xxs())
                        .child(
                            div()
                                .id("cal-prev-month")
                                .size(metrics.avatar_inline())
                                .rounded_full()
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(move |_, w, cx| on_prev(w, cx))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    svg()
                                        .path(IconName::ChevronLeft.path())
                                        .size(icon_sm)
                                        .text_color(theme.foreground),
                                ),
                        )
                        .child(
                            div()
                                .id("cal-next-month")
                                .size(metrics.avatar_inline())
                                .rounded_full()
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(move |_, w, cx| on_next(w, cx))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    svg()
                                        .path(IconName::ChevronRight.path())
                                        .size(icon_sm)
                                        .text_color(theme.foreground),
                                ),
                        ),
                ),
        )
        .child(
            div()
                .w_full()
                .pb(metrics.space_xxs())
                .border_b_1()
                .border_color(theme.border_subtle)
                .flex()
                .items_center()
                .children(weekdays.into_iter().map(|wd| {
                    div()
                        .flex_1()
                        .text_center()
                        .text_size(metrics.text_micro())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted_foreground)
                        .child(wd)
                })),
        )
        .children(cells.chunks(7).map(|week| {
            let on_sel = on_select.clone();
            div()
                .w_full()
                .flex()
                .items_center()
                .children(week.iter().copied().map(move |(date, in_month)| {
                    let is_today = date == today;
                    let is_selected = selected == Some(date);
                    let on_d = on_sel.clone();
                    let bg = if is_selected || is_today {
                        theme.primary
                    } else {
                        theme.elevated.opacity(0.0)
                    };
                    let fg = if is_selected || is_today {
                        theme.primary_foreground
                    } else if in_month {
                        theme.foreground
                    } else {
                        theme.muted_foreground.opacity(0.45)
                    };

                    div()
                        .id(SharedString::from(format!("cal-day-{date}")))
                        .flex_1()
                        .h(metrics.avatar_inline())
                        .cursor_pointer()
                        .on_click(move |_, w, cx| on_d(date, w, cx))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .size(metrics.avatar_inline())
                                .rounded_full()
                                .bg(bg)
                                .when(!is_selected && !is_today, |el| {
                                    el.hover(move |s| s.bg(hover_bg))
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(metrics.text_small())
                                .font_weight(if is_today || is_selected {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(fg)
                                .child(date.day().to_string()),
                        )
                }))
        }))
        .into_any_element()
}

pub fn render_search_messages_panel(
    props: SearchMessagesProps,
    cb: SearchMessagesCallbacks,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());
    let micro_sz = Pixels::from(f32::from(metrics.icon_micro()).round());
    let hover_bg = theme.list_hover;

    let on_close = cb.on_close.clone();
    let on_clear_q = cb.on_clear_query.clone();
    let on_toggle_cal = cb.on_toggle_calendar.clone();
    let on_clear_date = cb.on_clear_date.clone();
    let has_filter = !props.query.trim().is_empty() || props.filter_date.is_some();

    let header = div()
        .w_full()
        .h(metrics.header_height())
        .flex_shrink_0()
        .px(metrics.space_md())
        .bg(theme.surface)
        .border_b_1()
        .border_color(theme.border_subtle)
        .flex()
        .items_center()
        .gap(metrics.space_sm())
        .child(
            IconButton::new("search-msgs-back", IconName::ArrowLeft)
                .circular()
                .on_click(move |w, cx| on_close(w, cx)),
        )
        .child(
            div()
                .text_size(metrics.text_strong())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(crate::tr!(SearchMessages)),
        );

    let search_bar = div()
        .w_full()
        .flex_shrink_0()
        .px(metrics.space_md())
        .py(metrics.space_md())
        .flex()
        .items_center()
        .gap(metrics.space_sm())
        .child(
            IconButton::new("search-msgs-cal-btn", IconName::Calendar)
                .circular()
                .active(props.calendar_open || props.filter_date.is_some())
                .on_click(move |w, cx| on_toggle_cal(w, cx)),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_w(Pixels::ZERO)
                .child(
                    TextInput::new("search-msgs-input", props.search_input)
                        .pill()
                        .leading_icon(IconName::Search),
                )
                .when(!props.query.is_empty(), |el| {
                    el.child(
                        div()
                            .id("search-msgs-clear-q")
                            .absolute()
                            .right(metrics.space_sm())
                            .top(metrics.space_xs())
                            .size(metrics.avatar_inline())
                            .rounded_full()
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(move |_, w, cx| on_clear_q(w, cx))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                svg()
                                    .path(IconName::X.path())
                                    .size(icon_sm)
                                    .text_color(theme.muted_foreground),
                            ),
                    )
                }),
        );

    let date_chip = props.filter_date.map(|d| {
        div()
            .px(metrics.space_lg())
            .pb(metrics.space_sm())
            .flex()
            .items_center()
            .child(
                div()
                    .id("search-date-chip")
                    .px(metrics.space_md())
                    .py(metrics.space_xxs())
                    .rounded_full()
                    .bg(theme.primary_soft)
                    .cursor_pointer()
                    .on_click(move |_, w, cx| on_clear_date(w, cx))
                    .flex()
                    .items_center()
                    .gap(metrics.space_xs())
                    .text_size(metrics.text_micro())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.primary)
                    .child(d.format("%d/%m/%Y").to_string())
                    .child(
                        svg()
                            .path(IconName::X.path())
                            .size(micro_sz)
                            .text_color(theme.primary),
                    ),
            )
    });

    let calendar_el = props.calendar_open.then(|| {
        render_calendar_card(
            props.calendar_year,
            props.calendar_month,
            props.filter_date,
            cb.on_prev_month,
            cb.on_next_month,
            cb.on_select_date,
            cx,
        )
    });

    let query_for_rows = props.query.clone();
    let on_sel_msg = cb.on_select_message;

    let body = div()
        .relative()
        .flex_1()
        .min_h(Pixels::ZERO)
        .w_full()
        .child(
            div()
                .id("search-msgs-results-scroll")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&props.scroll)
                .flex()
                .flex_col()
                .when(!has_filter, |el| {
                    el.child(
                        div()
                            .w_full()
                            .py(metrics.space_xxxl())
                            .px(metrics.space_xl())
                            .text_center()
                            .text_size(metrics.text_small())
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "{} {}.",
                                crate::tr!(SearchForMessagesWithin),
                                props.chat_name
                            )),
                    )
                })
                .when(has_filter && props.results.is_empty(), |el| {
                    el.child(
                        div()
                            .w_full()
                            .py(metrics.space_xxxl())
                            .px(metrics.space_xl())
                            .text_center()
                            .text_size(metrics.text_small())
                            .text_color(theme.muted_foreground)
                            .child(crate::tr!(NoMessagesFound)),
                    )
                })
                .when(has_filter && !props.results.is_empty(), |el| {
                    el.children(props.results.into_iter().map(|res| {
                        let mid = res.message_id.clone();
                        let on_click = on_sel_msg.clone();
                        let tick_el = res.is_from_me.then(|| {
                            let (icon, color) = match res.status {
                                MessageStatus::Read | MessageStatus::Played => {
                                    (IconName::CheckCheck, theme.primary)
                                }
                                MessageStatus::Delivered => {
                                    (IconName::CheckCheck, theme.muted_foreground)
                                }
                                MessageStatus::Sent => (IconName::Check, theme.muted_foreground),
                                MessageStatus::Pending => (IconName::Clock, theme.muted_foreground),
                                MessageStatus::Failed => (IconName::MinusCircle, theme.danger),
                            };
                            svg()
                                .path(icon.path())
                                .size(micro_sz)
                                .flex_shrink_0()
                                .text_color(color)
                        });
                        div()
                            .id(SharedString::from(format!("search-res-{mid}")))
                            .w_full()
                            .flex_shrink_0()
                            .px(metrics.space_lg())
                            .py(metrics.space_md())
                            .border_b_1()
                            .border_color(theme.border_subtle.opacity(0.6))
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(move |_, w, cx| on_click(mid.clone(), w, cx))
                            .flex()
                            .flex_col()
                            .gap(metrics.space_xxs())
                            .child(
                                div()
                                    .text_size(metrics.text_micro())
                                    .text_color(theme.muted_foreground)
                                    .child(res.date_label),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w(Pixels::ZERO)
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_xs())
                                    .text_size(metrics.text_secondary())
                                    .when_some(tick_el, |row, t| row.child(t))
                                    .when_some(res.sender_prefix, |row, sender| {
                                        row.child(
                                            div()
                                                .flex_shrink_0()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.muted_foreground)
                                                .child(format!("{sender}:")),
                                        )
                                    })
                                    .child(render_highlighted_snippet(
                                        &res.text,
                                        &query_for_rows,
                                        theme.foreground,
                                        theme.primary,
                                    )),
                            )
                    }))
                }),
        )
        .child(CustomScrollbar::vertical(
            "search-msgs-scrollbar",
            props.scroll,
        ));

    div()
        .id("search-messages-panel")
        .size_full()
        .bg(theme.surface)
        .border_l_1()
        .border_color(theme.border_subtle)
        .flex()
        .flex_col()
        .child(header)
        .child(search_bar)
        .when_some(date_chip, |el, c| el.child(c))
        .when_some(calendar_el, |el, cal| el.child(cal))
        .child(body)
}
