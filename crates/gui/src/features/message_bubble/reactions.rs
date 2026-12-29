//! Reactions, quick-react picker, and hover actions on a bubble.

use std::cell::RefCell;
use std::collections::HashMap;

use gpui::{
    AnyElement, App, AppContext as _, Entity, Focusable as _, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, RenderOnce, SharedString, StatefulInteractiveElement as _,
    Styled as _, StyledImage as _, Window, div, img, prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::scroll::Scrollbar;
use gpui_component::{Icon, IconName, Sizable as _};

use crate::retained_image::RetainedImage;
use crate::state::{BubbleIds, WhatsAppApp, is_sticker_reaction, sticker_reaction_payload};
use crate::theme::Metrics;
use crate::ui::{ActionButton, ProductIcon, parts, sticker};

/// Cache decoded WebP / image sticker reactions so reaction chips stay zero-alloc on redraw.
fn webp_reaction_image(payload: &str) -> Option<RetainedImage> {
    thread_local! {
        static CACHE: RefCell<indexmap::IndexMap<String, RetainedImage>> =
            RefCell::new(indexmap::IndexMap::new());
    }
    CACHE.with(|cell| {
        if let Some(hit) = cell.borrow().get(payload).cloned() {
            return Some(hit);
        }
        let b64 = payload
            .strip_prefix("webp:")
            .or_else(|| payload.strip_prefix("data:image/webp;base64,"))?;
        let bytes = oxidezap_core::base64::decode(b64)?;
        if bytes.is_empty() {
            return None;
        }
        let format = if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            gpui::ImageFormat::Webp
        } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            gpui::ImageFormat::Png
        } else {
            gpui::ImageFormat::Jpeg
        };
        let retained = RetainedImage::new(gpui::Image::from_bytes(format, bytes));
        let mut map = cell.borrow_mut();
        if map.len() >= 64 {
            map.shift_remove_index(0);
        }
        map.insert(payload.to_owned(), retained.clone());
        Some(retained)
    })
}

fn render_reaction_glyph(
    emoji: &str,
    id: SharedString,
    size: Pixels,
    metrics: Metrics,
    cx: &App,
) -> AnyElement {
    if let Some(retained) = webp_reaction_image(emoji) {
        let is_webp = retained.bytes.len() >= 12
            && &retained.bytes[0..4] == b"RIFF"
            && &retained.bytes[8..12] == b"WEBP";
        let box_size = size * 1.4;
        return div()
            .size(box_size)
            .flex_shrink_0()
            .overflow_hidden()
            .rounded(metrics.radius_sm())
            .flex()
            .items_center()
            .justify_center()
            .child(if is_webp {
                sticker(id, retained).into_any_element()
            } else {
                img(retained.source(false))
                    .size_full()
                    .object_fit(gpui::ObjectFit::Contain)
                    .into_any_element()
            })
            .into_any_element();
    }
    if emoji == "[sticker]" {
        Icon::new(ProductIcon::Sticker)
            .size(metrics.text_body())
            .text_color(cx.theme().foreground)
            .into_any_element()
    } else {
        crate::emoji::Artwork::new(SharedString::from(emoji.to_owned()), size).into_any_element()
    }
}

fn reaction_entry_count(senders: &[String]) -> u64 {
    senders
        .iter()
        .map(|s| {
            if let Some(rest) = s.strip_prefix("count:") {
                let digits = rest.split(':').next().unwrap_or(rest);
                digits.parse::<u64>().unwrap_or(1)
            } else {
                1
            }
        })
        .sum()
}

fn format_compact_count(n: u64) -> String {
    if n >= 1_000_000 {
        let v = n as f64 / 1_000_000.0;
        if v >= 10.0 {
            format!("{v:.0}m")
        } else {
            format!("{v:.1}m")
        }
    } else if n >= 1_000 {
        let v = n as f64 / 1_000.0;
        if v >= 10.0 {
            format!("{v:.0}k")
        } else {
            format!("{v:.1}k")
        }
    } else {
        n.to_string()
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render_reactions(
    reactions: HashMap<String, Vec<String>>,
    is_from_me: bool,
    is_channel: bool,
    message_id: String,
    can_forward: bool,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let mut sorted: Vec<(String, u64)> = reactions
        .into_iter()
        .map(|(emoji, senders)| {
            let count = reaction_entry_count(&senders);
            (emoji, count)
        })
        .filter(|(_, c)| *c > 0)
        .collect();
    sorted.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let total_count: u64 = sorted.iter().map(|(_, c)| *c).sum();
    let has_reactions = !sorted.is_empty();

    div()
        .flex()
        .items_center()
        .gap(metrics.space_xs())
        .mt(-metrics.reaction_overlap() * 1.45)
        .px(metrics.space_md())
        .map(|el| {
            if is_channel {
                el.justify_start()
            } else if is_from_me {
                el.justify_end()
            } else {
                el.justify_start()
            }
        })
        .when(has_reactions, |el| {
            let pill_id = message_id.clone();
            let pill_entity = entity.clone();
            el.child(
                div()
                    .id(SharedString::from(format!("rxn-pill-{pill_id}")))
                    .flex()
                    .items_center()
                    .gap(metrics.space_xs())
                    .px(metrics.space_sm())
                    .py(metrics.space_xxs())
                    .rounded_full()
                    .bg(cx.theme().popover)
                    .border_1()
                    .border_color(parts::border_subtle(cx))
                    .shadow_sm()
                    .cursor_pointer()
                    .hover(|s| s.bg(cx.theme().list_hover))
                    .on_click(move |_, _window, cx| {
                        pill_entity.update(cx, |app, cx| {
                            app.toggle_reaction_details(&pill_id, cx);
                        });
                    })
                    .children(
                        sorted
                            .into_iter()
                            .take(4)
                            .enumerate()
                            .map(|(ix, (emoji, _))| {
                                render_reaction_glyph(
                                    &emoji,
                                    SharedString::from(format!("rxn-webp-{message_id}-{ix}")),
                                    metrics.icon() * 1.1,
                                    metrics,
                                    cx,
                                )
                            }),
                    )
                    .when(is_channel || total_count > 1, |el| {
                        el.child(
                            div()
                                .text_size(metrics.text_micro())
                                .text_color(cx.theme().muted_foreground)
                                .child(format_compact_count(total_count)),
                        )
                    }),
            )
        })
        .when(is_channel && can_forward, |el| {
            let fwd_id = message_id;
            let fwd_entity = entity;
            el.child(
                div()
                    .id(SharedString::from(format!("ch-fwd-pill-{fwd_id}")))
                    .flex()
                    .items_center()
                    .gap(metrics.space_xs())
                    .px(metrics.space_sm())
                    .py(metrics.space_xxs())
                    .rounded_full()
                    .bg(cx.theme().popover)
                    .border_1()
                    .border_color(parts::border_subtle(cx))
                    .shadow_sm()
                    .cursor_pointer()
                    .hover(|s| s.bg(cx.theme().list_hover))
                    .on_click(move |_, window, cx| {
                        fwd_entity.update(cx, |app, cx| {
                            app.begin_forward(
                                std::collections::BTreeSet::from([fwd_id.clone()]),
                                window,
                                cx,
                            );
                        });
                    })
                    .child(
                        Icon::new(ProductIcon::Forward)
                            .size(metrics.icon_small())
                            .text_color(cx.theme().muted_foreground),
                    ),
            )
        })
}

/// Breakdown popover showing `"{total} reactions"`, a `+` emoji picker button,
/// and clickable wrapped emoji-count pills matching WhatsApp Desktop.
pub fn render_reaction_details_popover(
    reactions: HashMap<String, Vec<String>>,
    own_id: Option<&str>,
    message_id: &str,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let mut sorted: Vec<(String, u64, bool)> = reactions
        .into_iter()
        .map(|(emoji, senders)| {
            let count = reaction_entry_count(&senders);
            let is_ours = own_id.is_some_and(|me| senders.iter().any(|s| s == me));
            (emoji, count, is_ours)
        })
        .filter(|(_, c, _)| *c > 0)
        .collect();
    sorted.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let total: u64 = sorted.iter().map(|(_, c, _)| *c).sum();
    let heading = if total == 1 {
        "1 reaction".to_string()
    } else {
        format!("{} reactions", format_compact_count(total))
    };

    let theme = cx.theme();
    let add_entity = entity.clone();
    let add_id = message_id.to_string();

    div()
        .id(SharedString::from(format!("rxn-details-{message_id}")))
        .mt(metrics.space_xs())
        .p(metrics.space_md())
        .max_w(metrics.icon_button() * 11.0)
        .rounded(metrics.radius_lg())
        .bg(theme.popover)
        .border_1()
        .border_color(parts::border_subtle(cx))
        .shadow_md()
        .flex()
        .flex_col()
        .gap(metrics.space_sm())
        .child(
            div()
                .text_size(metrics.text_small())
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(parts::subtle(cx))
                .child(heading),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(metrics.space_xs())
                .child(
                    div()
                        .id(SharedString::from(format!("rxn-add-more-{message_id}")))
                        .size(metrics.icon_button() * 0.92)
                        .rounded_full()
                        .border_1()
                        .border_color(parts::border_subtle(cx))
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.list_hover))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_click(move |_, _window, cx| {
                            add_entity.update(cx, |app, cx| {
                                app.toggle_reaction_picker(&add_id, cx);
                            });
                        })
                        .child(
                            Icon::new(ProductIcon::Smile)
                                .size(metrics.icon_small())
                                .text_color(parts::subtle(cx)),
                        ),
                )
                .children(
                    sorted
                        .into_iter()
                        .enumerate()
                        .map(|(ix, (emoji, count, is_ours))| {
                            let react_entity = entity.clone();
                            let react_id = message_id.to_string();
                            let react_emoji = emoji.clone();
                            let bg = if is_ours {
                                parts::primary_soft(cx)
                            } else {
                                theme.popover
                            };
                            let border = if is_ours {
                                theme.primary.opacity(0.45)
                            } else {
                                parts::border_subtle(cx)
                            };
                            // A sticker reaction joins through its own
                            // WebP payload; only the bare placeholder,
                            // which carries no bytes, stays unclickable
                            // for someone else's chip.
                            let clickable = is_ours
                                || !is_sticker_reaction(&emoji)
                                || sticker_reaction_payload(&emoji).is_some();
                            div()
                                .id(SharedString::from(format!(
                                    "rxn-detail-chip-{message_id}-{ix}"
                                )))
                                .px(metrics.space_sm())
                                .py(metrics.space_xxs())
                                .rounded_full()
                                .bg(bg)
                                .border_1()
                                .border_color(border)
                                .when(clickable, |el| {
                                    el.cursor_pointer()
                                        .hover(|s| s.bg(theme.list_hover))
                                        .on_click(move |_, window, cx| {
                                            react_entity.update(cx, |app, cx| {
                                                app.toggle_reaction(
                                                    &react_id,
                                                    &react_emoji,
                                                    window,
                                                    cx,
                                                );
                                            });
                                        })
                                })
                                .flex()
                                .items_center()
                                .gap(metrics.space_xs())
                                .child(render_reaction_glyph(
                                    &emoji,
                                    SharedString::from(format!(
                                        "rxn-detail-webp-{message_id}-{ix}"
                                    )),
                                    metrics.icon() * 1.1,
                                    metrics,
                                    cx,
                                ))
                                .child(
                                    div()
                                        .text_size(metrics.text_micro())
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(theme.foreground)
                                        .child(format_compact_count(count)),
                                )
                        }),
                ),
        )
}

#[derive(IntoElement)]
struct ReactionPicker {
    message_id: String,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
}

impl RenderOnce for ReactionPicker {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let metrics = self.metrics;
        let message_id = self.message_id;
        let entity = self.entity;
        let search_key = SharedString::from(format!("rxn-picker-search-{message_id}"));
        let scroll_key = SharedString::from(format!("rxn-picker-scroll-{message_id}"));

        let search_state = window.use_keyed_state(search_key, cx, |window, cx| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search reaction"));
            cx.subscribe(&input, |_, _, _: &InputEvent, cx| cx.notify())
                .detach();
            input
        });
        let search_input = search_state.read(cx).clone();
        let query = search_input.read(cx).value().trim().to_lowercase();
        let is_focused = search_input.read(cx).focus_handle(cx).is_focused(window);
        let scroll = window
            .use_keyed_state(scroll_key, cx, |_, _| gpui::ScrollHandle::new())
            .read(cx)
            .clone();

        let matches: Vec<&'static str> = emojis::iter()
            .filter(|emoji| emoji.emoji_version() <= crate::emoji::VERSION)
            .filter(|emoji| {
                query.is_empty()
                    || emoji.as_str() == query
                    || query.split_whitespace().all(|word| {
                        emoji.name().to_lowercase().contains(word)
                            || emoji.shortcodes().any(|code| code.contains(word))
                    })
            })
            .take(64)
            .map(|e| e.as_str())
            .collect();

        let theme = cx.theme();
        let close_entity = entity.clone();
        let close_id = message_id.clone();

        div()
            .id(SharedString::from(format!("rxn-picker-{message_id}")))
            .w(metrics.icon_button() * 11.2)
            .mt(metrics.space_xs())
            .rounded(metrics.radius_lg())
            .bg(theme.popover)
            .border_1()
            .border_color(parts::border_subtle(cx))
            .shadow_md()
            .overflow_hidden()
            .flex()
            .flex_col()
            // Category strip header
            .child(
                div()
                    .w_full()
                    .px(metrics.space_md())
                    .pt(metrics.space_sm())
                    .pb(metrics.space_xs())
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(metrics.space_md())
                            .child(
                                div()
                                    .pb(metrics.space_xxs())
                                    .border_b_2()
                                    .border_color(theme.primary)
                                    .child(
                                        Icon::new(ProductIcon::Clock)
                                            .size(metrics.icon_small())
                                            .text_color(theme.foreground),
                                    ),
                            )
                            .child(
                                Icon::new(ProductIcon::Smile)
                                    .size(metrics.icon_small())
                                    .text_color(parts::subtle(cx)),
                            )
                            .child(
                                Icon::new(IconName::Star)
                                    .size(metrics.icon_small())
                                    .text_color(parts::subtle(cx)),
                            )
                            .child(
                                Icon::new(IconName::Globe)
                                    .size(metrics.icon_small())
                                    .text_color(parts::subtle(cx)),
                            ),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("rxn-picker-close-{message_id}")))
                            .p(metrics.space_xxs())
                            .rounded_full()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.list_hover))
                            .on_click(move |_, _window, cx| {
                                close_entity.update(cx, |app, cx| {
                                    app.toggle_reaction_picker(&close_id, cx);
                                });
                            })
                            .child(
                                Icon::new(IconName::Close)
                                    .size(metrics.icon_small())
                                    .text_color(parts::subtle(cx)),
                            ),
                    ),
            )
            // Green-bordered pill search bar
            .child(
                div().px(metrics.space_md()).pb(metrics.space_sm()).child(
                    div()
                        .w_full()
                        .h(metrics.search_field_height() * 0.9)
                        .px(metrics.space_md())
                        .rounded_full()
                        .bg(theme.background)
                        .border_1()
                        .border_color(if is_focused {
                            theme.primary
                        } else {
                            theme.primary.opacity(0.65)
                        })
                        .flex()
                        .items_center()
                        .gap(metrics.space_xs())
                        .child(
                            Icon::new(IconName::Search)
                                .size(metrics.icon_small())
                                .text_color(parts::subtle(cx)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(Pixels::ZERO)
                                .child(Input::new(&search_input).appearance(false)),
                        ),
                ),
            )
            // Scrollable Recent + Smileys & People grid
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(metrics.icon_button() * 6.2)
                    .child(
                        div()
                            .id(SharedString::from(format!("rxn-grid-scroll-{message_id}")))
                            .track_scroll(&scroll)
                            .size_full()
                            .overflow_y_scroll()
                            .on_scroll(|_, _, cx| cx.stop_propagation())
                            .px(metrics.space_md())
                            .pb(metrics.space_md())
                            .flex()
                            .flex_col()
                            .gap(metrics.space_sm())
                            .when(query.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(metrics.text_micro())
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(parts::subtle(cx))
                                        .child("Recent reactions"),
                                )
                                .child(
                                    div().flex().flex_wrap().gap(metrics.space_xxs()).children(
                                        WhatsAppApp::QUICK_REACTIONS.into_iter().map(|emoji| {
                                            let pick_entity = entity.clone();
                                            let pick_id = message_id.clone();
                                            let pick_emoji = emoji.to_string();
                                            gpui_component::button::Button::new(SharedString::from(
                                                format!("quick-react-{message_id}-{emoji}"),
                                            ))
                                            .ghost()
                                            .xsmall()
                                            .child(crate::emoji::Artwork::new(
                                                emoji,
                                                metrics.text_heading() * 0.95,
                                            ))
                                            .tooltip(crate::tr!(react_emoji, emoji))
                                            .on_click(
                                                move |_, window, cx| {
                                                    pick_entity.update(cx, |app, cx| {
                                                        app.toggle_reaction(
                                                            &pick_id,
                                                            &pick_emoji,
                                                            window,
                                                            cx,
                                                        )
                                                    });
                                                },
                                            )
                                        }),
                                    ),
                                )
                            })
                            .child(
                                div()
                                    .text_size(metrics.text_micro())
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(parts::subtle(cx))
                                    .child(if query.is_empty() {
                                        "Smileys & People"
                                    } else {
                                        "Search results"
                                    }),
                            )
                            .child(div().flex().flex_wrap().gap(metrics.space_xxs()).children(
                                matches.into_iter().enumerate().map(|(ix, emoji)| {
                                    let pick_entity = entity.clone();
                                    let pick_id = message_id.clone();
                                    let pick_emoji = emoji.to_string();
                                    gpui_component::button::Button::new(SharedString::from(
                                        format!("rxn-emoji-{message_id}-{ix}"),
                                    ))
                                    .ghost()
                                    .xsmall()
                                    .child(crate::emoji::Artwork::new(
                                        emoji,
                                        metrics.text_heading() * 0.95,
                                    ))
                                    .on_click(
                                        move |_, window, cx| {
                                            pick_entity.update(cx, |app, cx| {
                                                app.toggle_reaction(
                                                    &pick_id,
                                                    &pick_emoji,
                                                    window,
                                                    cx,
                                                )
                                            });
                                        },
                                    )
                                }),
                            )),
                    )
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .child(Scrollbar::vertical(&scroll)),
                    ),
            )
    }
}

pub fn render_reaction_picker(
    message_id: &str,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    _cx: &App,
) -> impl IntoElement + use<> {
    ReactionPicker {
        message_id: message_id.to_string(),
        entity,
        metrics,
    }
}

#[allow(dead_code)]
pub fn render_hover_actions(
    ids: &BubbleIds,
    message_id: String,
    content: String,
    forwardable: bool,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let forward_id = message_id.clone();
    let forward_entity = entity.clone();
    let reply_id = message_id.clone();
    let reply_entity = entity.clone();
    let picker_id = message_id;
    let picker_entity = entity;
    let has_text = !content.is_empty();

    let action = |id: SharedString, icon: Icon, tip: &'static str| {
        let button = parts::icon_button(id.clone(), icon, tip, metrics.icon_button()).xsmall();
        #[cfg(test)]
        let button = button.debug_selector(move || id.to_string());
        button
    };

    div()
        .flex()
        .gap(metrics.space_xxs())
        .items_center()
        .px(metrics.space_xxs())
        .py(metrics.space_xxs())
        .rounded_full()
        .bg(cx.theme().popover)
        .border_1()
        .border_color(parts::border_subtle(cx))
        .child(
            action(
                ids.react.clone(),
                ProductIcon::Smile.into(),
                crate::tr!(React),
            )
            .on_click(move |_, _window, cx| {
                picker_entity.update(cx, |app, cx| app.toggle_reaction_picker(&picker_id, cx));
            }),
        )
        .child(
            ActionButton::new(ids.reply.clone())
                .ghost()
                .small(true)
                .icon(ProductIcon::Reply)
                .tooltip(crate::tr!(Reply))
                .on_click(move |_, window, cx| {
                    reply_entity.update(cx, |app, cx| app.begin_reply(&reply_id, window, cx));
                }),
        )
        .when(forwardable, |el| {
            el.child(
                ActionButton::new(ids.forward.clone())
                    .ghost()
                    .small(true)
                    .icon(ProductIcon::Forward)
                    .tooltip(crate::tr!(Forward))
                    .on_click(move |_, window, cx| {
                        forward_entity.update(cx, |app, cx| {
                            app.begin_forward(
                                std::collections::BTreeSet::from([forward_id.to_string()]),
                                window,
                                cx,
                            )
                        });
                    }),
            )
        })
        .when(has_text, |el| {
            el.child(gpui_component::clipboard::Clipboard::new(ids.copy.clone()).value(content))
        })
}
