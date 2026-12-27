//! In-conversation search bar SubChild.

use gpui::{
    App, Entity, Focusable as _, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    RenderOnce, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{Input, InputState};
use gpui_component::{Icon, IconName};

use crate::state::{ConversationSearch, WhatsAppApp};
use crate::theme::{ActiveProductTheme as _, Metrics};
use crate::ui::{ActionButton, ResponsiveLayout, ScrollPane, SpacingScale, SurfaceRole, parts};
use gpui::prelude::FluentBuilder as _;
use oxidezap_core::Chat;

#[derive(IntoElement)]
struct ConversationSearchField {
    input: Entity<InputState>,
    metrics: Metrics,
}

impl RenderOnce for ConversationSearchField {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let is_focused = self.input.read(cx).focus_handle(cx).is_focused(window);
        let theme = cx.theme();
        let metrics = self.metrics;

        div()
            .h(metrics.search_field_height())
            .w_full()
            .px(metrics.space_md())
            .rounded_full()
            .bg(cx.product().input())
            .border_1()
            .border_color(if is_focused {
                theme.ring
            } else {
                parts::border_subtle(cx)
            })
            .flex()
            .items_center()
            .gap(metrics.space_sm())
            .child(
                Icon::new(IconName::Search)
                    .size(metrics.icon_small())
                    .flex_shrink_0()
                    .text_color(if is_focused {
                        theme.primary
                    } else {
                        parts::subtle(cx)
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .child(Input::new(&self.input).appearance(false).cleanable(true)),
            )
    }
}

#[allow(dead_code)]
pub fn render_conversation_search(
    search: &ConversationSearch,
    input: Option<&Entity<InputState>>,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let prev_entity = entity.clone();
    let next_entity = entity.clone();
    let close_entity = entity;
    let status: Option<SharedString> = search.status().map(Into::into);
    let can_step = search.has_matches();
    let subtle = parts::subtle(cx);

    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(metrics.space_md())
        .px(metrics.space_xl())
        .py(metrics.space_sm())
        .bg(cx.theme().sidebar)
        .border_b_1()
        .border_color(parts::border_subtle(cx))
        .children(input.map(|input| {
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .child(ConversationSearchField {
                    input: input.clone(),
                    metrics,
                })
        }))
        .children(status.map(|status| {
            div()
                .flex_shrink_0()
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(metrics.text_meta())
                .line_height(metrics.line_height_meta())
                .text_color(subtle)
                .child(status)
        }))
        .child(
            ActionButton::new("search-prev")
                .ghost()
                .small(true)
                .icon(IconName::ChevronUp)
                .tooltip(crate::tr!(PreviousMatch))
                .disabled(!can_step)
                .on_click(move |_, _window, cx| {
                    prev_entity.update(cx, |app, cx| app.step_conversation_search(false, cx));
                }),
        )
        .child(
            ActionButton::new("search-next")
                .ghost()
                .small(true)
                .icon(IconName::ChevronDown)
                .tooltip(crate::tr!(NextMatch))
                .disabled(!can_step)
                .on_click(move |_, _window, cx| {
                    next_entity.update(cx, |app, cx| app.step_conversation_search(true, cx));
                }),
        )
        .child(
            ActionButton::new("search-close")
                .ghost()
                .small(true)
                .icon(IconName::Close)
                .tooltip(crate::tr!(CloseSearch))
                .on_click(move |_, _window, cx| {
                    close_entity.update(cx, |app, cx| {
                        app.close_conversation_search(cx);
                    });
                }),
        )
}

/// Universal Search Messages page (Page 3 for channels, DMs, and groups) with
/// an inline month calendar inside the page so it never clips outside the pane.
pub fn render_search_messages_page(
    chat: &Chat,
    search: &ConversationSearch,
    input: Option<&Entity<InputState>>,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = *layout.metrics();
    let theme = cx.theme();
    let back_entity = entity.clone();
    let cal_toggle_entity = entity.clone();
    let prev_month_entity = entity.clone();
    let next_month_entity = entity.clone();
    let clear_date_entity = entity.clone();
    let chat_name: SharedString = chat.name.clone().into();
    let subtle = parts::subtle(cx);
    let border = parts::border_subtle(cx);
    let calendar_open = search.calendar_open;
    let selected_date = search.selected_date;
    let is_active = search.is_active();
    let results = search.results.clone();
    let year = search.calendar_year;
    let month = search.calendar_month;

    let header = div()
        .flex_shrink_0()
        .w_full()
        .h(layout.header_height())
        .px(metrics.space_lg())
        .bg(SurfaceRole::Sidebar.bg(cx))
        .border_b_1()
        .border_color(border)
        .flex()
        .items_center()
        .gap(metrics.space_md())
        .child(
            parts::icon_button(
                "search-page-back",
                Icon::new(IconName::ArrowLeft),
                crate::tr!(CloseSearch),
                layout.icon_button_size(),
            )
            .rounded_full()
            .cursor_pointer()
            .on_click(move |_, _window, cx| {
                back_entity.update(cx, |app, cx| {
                    app.close_conversation_search(cx);
                });
            }),
        )
        .child(
            div()
                .text_size(metrics.text_title())
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child("Search messages"),
        );

    let search_row = div()
        .flex_shrink_0()
        .w_full()
        .px(metrics.space_xl())
        .py(metrics.space_md())
        .flex()
        .items_center()
        .gap(metrics.space_md())
        .child(
            parts::icon_button(
                "search-calendar-toggle",
                Icon::new(IconName::Calendar),
                "Filter by date",
                layout.icon_button_size(),
            )
            .rounded_full()
            .cursor_pointer()
            .when(calendar_open || selected_date.is_some(), |el| {
                el.bg(theme.primary.opacity(0.14)).text_color(theme.primary)
            })
            .on_click(move |_, _window, cx| {
                cal_toggle_entity.update(cx, |app, cx| app.toggle_search_calendar(cx));
            }),
        )
        .children(input.map(|input| {
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .child(ConversationSearchField {
                    input: input.clone(),
                    metrics,
                })
        }))
        .when_some(selected_date, |el, (y, m, d)| {
            el.child(
                div()
                    .id("search-date-chip")
                    .flex_shrink_0()
                    .px(metrics.space_sm())
                    .py(metrics.space_xxs())
                    .rounded_full()
                    .bg(theme.primary.opacity(0.14))
                    .text_color(theme.primary)
                    .text_size(metrics.text_meta())
                    .flex()
                    .items_center()
                    .gap(metrics.space_xxs())
                    .cursor_pointer()
                    .on_click(move |_, _window, cx| {
                        clear_date_entity.update(cx, |app, cx| app.clear_search_date(cx));
                    })
                    .child(format!("{d:02}/{m:02}/{y}  ×")),
            )
        });

    let inline_calendar = calendar_open.then(|| {
        render_inline_calendar(
            year,
            month,
            selected_date,
            prev_month_entity,
            next_month_entity,
            entity.clone(),
            metrics,
            cx,
        )
    });

    let body = div()
        .id("search-messages-results")
        .w_full()
        .min_h_full()
        .px(metrics.space_xl())
        .py(metrics.space_md())
        .flex()
        .flex_col()
        .gap(metrics.space_xs())
        .when(!is_active, |el| {
            el.items_center().justify_center().child(
                div()
                    .text_size(metrics.text_body())
                    .text_color(subtle)
                    .child(format!("Search for messages with {chat_name}.")),
            )
        })
        .when(is_active && results.is_empty(), |el| {
            el.items_center().justify_center().child(
                div()
                    .text_size(metrics.text_body())
                    .text_color(subtle)
                    .child(crate::tr!(NoMatchesInTheLoadedMessages)),
            )
        })
        .when(is_active && !results.is_empty(), |el| {
            el.children(results.into_iter().enumerate().map(|(ix, item)| {
                let row_entity = entity.clone();
                let msg_id = item.id.clone();
                div()
                    .id(SharedString::from(format!("search-res-{ix}")))
                    .w_full()
                    .px(metrics.space_md())
                    .py(metrics.space_sm())
                    .rounded(metrics.radius_lg())
                    .border_b_1()
                    .border_color(border)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.muted.opacity(0.45)))
                    .flex()
                    .flex_col()
                    .gap(metrics.space_xxs())
                    .on_click(move |_, _window, cx| {
                        row_entity.update(cx, |app, cx| {
                            app.select_search_result(msg_id.clone(), cx);
                        });
                    })
                    .child(
                        div()
                            .text_size(metrics.text_meta())
                            .text_color(subtle)
                            .child(item.time_label),
                    )
                    .child(
                        div()
                            .text_size(metrics.text_body())
                            .text_color(theme.foreground)
                            .child(item.preview),
                    )
            }))
        });

    div()
        .size_full()
        .bg(SurfaceRole::Background.bg(cx))
        .flex()
        .flex_col()
        .child(header)
        .child(search_row)
        .children(inline_calendar)
        .child(
            ScrollPane::new("search-messages-results-scroll", metrics)
                .surface(SurfaceRole::Background)
                .padding(SpacingScale::Zero)
                .gap(SpacingScale::Zero)
                .child(body),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_inline_calendar(
    year: i32,
    month: u32,
    selected_date: Option<(i32, u32, u32)>,
    prev_entity: Entity<WhatsAppApp>,
    next_entity: Entity<WhatsAppApp>,
    select_entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    use chrono::Datelike as _;
    let theme = cx.theme();
    let border = parts::border_subtle(cx);
    let subtle = parts::subtle(cx);
    let today = oxidezap_core::time::now_utc();
    let today_tuple = (today.year(), today.month(), today.day());

    let month_name = match month {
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
        _ => "December",
    };

    let first = chrono::NaiveDate::from_ymd_opt(year, month, 1).expect("valid first of month");
    let first_wd = first.weekday().num_days_from_sunday() as i64;
    let start_date = first - chrono::Duration::days(first_wd);

    let weekdays = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let mut weeks = Vec::with_capacity(6);
    for w in 0..6 {
        let mut days = Vec::with_capacity(7);
        for d in 0..7 {
            let date = start_date + chrono::Duration::days(w * 7 + d);
            let tuple = (date.year(), date.month(), date.day());
            let in_month = date.month() == month;
            let is_selected = selected_date == Some(tuple);
            let is_today = today_tuple == tuple;
            let day_entity = select_entity.clone();
            days.push(
                div()
                    .id(SharedString::from(format!(
                        "cal-{}-{}-{}",
                        tuple.0, tuple.1, tuple.2
                    )))
                    .flex_1()
                    .h(metrics.space_xxl())
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_click(move |_, _window, cx| {
                        day_entity.update(cx, |app, cx| {
                            app.select_search_date(tuple.0, tuple.1, tuple.2, cx);
                        });
                    })
                    .child(
                        div()
                            .size(metrics.space_xxl())
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(metrics.text_small())
                            .when(is_selected || (selected_date.is_none() && is_today), |el| {
                                el.bg(theme.primary)
                                    .text_color(theme.primary_foreground)
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                            })
                            .when(
                                !is_selected && !(selected_date.is_none() && is_today),
                                |el| {
                                    el.text_color(if in_month { theme.foreground } else { subtle })
                                        .hover(|s| s.bg(theme.muted.opacity(0.5)))
                                },
                            )
                            .child(format!("{}", tuple.2)),
                    ),
            );
        }
        weeks.push(div().w_full().flex().items_center().children(days));
    }

    div()
        .flex_shrink_0()
        .mx(metrics.space_xl())
        .mb(metrics.space_md())
        .p(metrics.space_md())
        .rounded(metrics.radius_lg())
        .bg(SurfaceRole::Sidebar.bg(cx))
        .border_1()
        .border_color(border)
        .flex()
        .flex_col()
        .gap(metrics.space_xs())
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .mb(metrics.space_xs())
                .child(
                    div()
                        .text_size(metrics.text_strong())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(format!("{month_name} {year}")),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(metrics.space_xs())
                        .child(
                            ActionButton::new("cal-prev-month")
                                .ghost()
                                .small(true)
                                .icon(IconName::ChevronLeft)
                                .on_click(move |_, _window, cx| {
                                    prev_entity.update(cx, |app, cx| {
                                        app.step_search_calendar_month(-1, cx);
                                    });
                                }),
                        )
                        .child(
                            ActionButton::new("cal-next-month")
                                .ghost()
                                .small(true)
                                .icon(IconName::ChevronRight)
                                .on_click(move |_, _window, cx| {
                                    next_entity.update(cx, |app, cx| {
                                        app.step_search_calendar_month(1, cx);
                                    });
                                }),
                        ),
                ),
        )
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .children(weekdays.into_iter().map(|wd| {
                    div()
                        .flex_1()
                        .text_center()
                        .text_size(metrics.text_meta())
                        .text_color(subtle)
                        .child(wd)
                })),
        )
        .children(weeks)
}
