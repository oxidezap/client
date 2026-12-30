//! Full-window Text Status Composer, Photo & Video Status Composer,
//! and owner/admin-gated `Post to channel` selector modal.

use std::sync::Arc;

use gpui::{
    Context, FontWeight, InteractiveElement as _, IntoElement, MouseButton, ObjectFit,
    ParentElement as _, Pixels, SharedString, StatefulInteractiveElement as _, Styled as _,
    StyledImage as _, Window, anchored, deferred, div, img, point, prelude::FluentBuilder as _,
    svg,
};
use oxidezap_core::{Chat, OutgoingMedia};

use super::overlay::StatusOverlay;
use crate::stores::status::PostTarget;
use crate::stores::{self, StatusComposerState, StatusMediaFilter, StatusMediaTool};
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::{Heading, IconButton, IconName, Relevancy, Text, TextInput, TextScale};

fn current_target(account: oxidezap_core::AccountId, target: &PostTarget, cx: &gpui::App) -> bool {
    if stores::session(cx).read(cx).active_account() != account {
        return false;
    }
    let status = stores::status(cx);
    let Some(composer) = status.read(cx).composer() else {
        return false;
    };
    let (for_channel, selected) = match composer {
        StatusComposerState::Media {
            for_channel,
            selected_channel_jid,
            ..
        }
        | StatusComposerState::Text {
            for_channel,
            selected_channel_jid,
            ..
        } => (*for_channel, selected_channel_jid.as_deref()),
    };
    if !for_channel && !status.read(cx).can_publish_personal() {
        return false;
    }
    let channels = stores::chats(cx).read(cx).owned_or_admin_channels();
    PostTarget::resolve(for_channel, selected, &channels).as_ref() == Some(target)
}

const COMPOSER_EMOJIS: [&str; 12] = [
    "😊", "🔥", "🎉", "❤️", "😂", "🙌", "✨", "🚀", "😎", "🥳", "💯", "🙏",
];

/// Render the active full-window Status Composer overlay (Text or Media).
pub(super) fn render_status_composer(
    page: &StatusOverlay,
    composer: &StatusComposerState,
    admin_channels: &[Arc<Chat>],
    window: &Window,
    cx: &mut Context<StatusOverlay>,
) -> gpui::AnyElement {
    match composer {
        StatusComposerState::Text {
            for_channel,
            selected_channel_jid,
            bg_index,
            font_index,
            channel_picker_open,
            emoji_open,
        } => render_text_composer(
            page,
            *for_channel,
            selected_channel_jid.as_deref(),
            *bg_index,
            *font_index,
            *channel_picker_open,
            *emoji_open,
            admin_channels,
            window,
            cx,
        ),
        StatusComposerState::Media {
            for_channel,
            selected_channel_jid,
            items,
            active_index,
            active_tool,
            hd_warning,
            channel_picker_open,
            emoji_open,
        } => render_media_composer(
            page,
            *for_channel,
            selected_channel_jid.as_deref(),
            items,
            *active_index,
            *active_tool,
            hd_warning.as_deref(),
            *channel_picker_open,
            *emoji_open,
            admin_channels,
            window,
            cx,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_text_composer(
    page: &StatusOverlay,
    for_channel: bool,
    selected_channel_jid: Option<&str>,
    bg_index: usize,
    font_index: usize,
    channel_picker_open: bool,
    emoji_open: bool,
    admin_channels: &[Arc<Chat>],
    window: &Window,
    cx: &mut Context<StatusOverlay>,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let viewport = window.viewport_size();
    let bg = cx.product().status_bg(bg_index);
    let fg = cx.product().status_fg();
    let bg_count = cx.product().status_bg_count();
    let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());
    let icon_md = Pixels::from(f32::from(metrics.icon_media()).round());

    let pill_label = if for_channel {
        selected_channel_jid
            .and_then(|jid| admin_channels.iter().find(|c| c.jid == jid))
            .map(|c| c.name.clone())
            .unwrap_or_else(|| crate::tr!(SelectChannel).to_string())
    } else {
        stores::status(cx).read(cx).privacy_pill_label()
    };
    let bg_argb = cx.product().status_bg_argb(bg_index);
    let send_font = font_index as i32;
    let text_input = page.composer_text_input.clone();
    let account = stores::session(cx).read(cx).active_account();
    let destination = PostTarget::resolve(for_channel, selected_channel_jid, admin_channels)
        .filter(|_| for_channel || stores::status(cx).read(cx).can_publish_personal())
        .filter(|_| !text_input.read(cx).value().trim().is_empty());
    let can_send = destination.is_some();
    let send_input = text_input.clone();

    let weight = match font_index % 3 {
        0 => FontWeight::NORMAL,
        1 => FontWeight::SEMIBOLD,
        _ => FontWeight::BOLD,
    };

    deferred(
        anchored()
            .position(point(Pixels::ZERO, Pixels::ZERO))
            .child(
                div()
                    .id("status-text-composer")
                    .w(viewport.width)
                    .h(viewport.height)
                    .bg(bg)
                    .occlude()
                    .flex()
                    .flex_col()
                    .justify_between()
                    .p(metrics.space_xl())
                    .relative()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .id("stc-close")
                                    .size(metrics.media_control())
                                    .rounded_full()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(fg.opacity(0.16)))
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        stores::status(cx).update(cx, |st, cx| {
                                            st.close_composer(cx);
                                        });
                                    }))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        svg().path(IconName::X.path()).size(icon_md).text_color(fg),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_sm())
                                    .child(
                                        div()
                                            .id("stc-emoji")
                                            .size(metrics.media_control())
                                            .rounded_full()
                                            .cursor_pointer()
                                            .hover(|s| s.bg(fg.opacity(0.16)))
                                            .on_click(cx.listener(|_, _, _, cx| {
                                                stores::status(cx).update(cx, |st, cx| {
                                                    st.update_composer(
                                                        |c| {
                                                            if let StatusComposerState::Text {
                                                                emoji_open,
                                                                ..
                                                            } = c
                                                            {
                                                                *emoji_open = !*emoji_open;
                                                            }
                                                        },
                                                        cx,
                                                    );
                                                });
                                            }))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                svg()
                                                    .path(IconName::Smile.path())
                                                    .size(icon_md)
                                                    .text_color(fg),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id("stc-font")
                                            .size(metrics.media_control())
                                            .rounded_full()
                                            .cursor_pointer()
                                            .hover(|s| s.bg(fg.opacity(0.16)))
                                            .on_click(cx.listener(|_, _, _, cx| {
                                                stores::status(cx).update(cx, |st, cx| {
                                                    st.update_composer(
                                                        |c| {
                                                            if let StatusComposerState::Text {
                                                                font_index,
                                                                ..
                                                            } = c
                                                            {
                                                                *font_index =
                                                                    font_index.wrapping_add(1);
                                                            }
                                                        },
                                                        cx,
                                                    );
                                                });
                                            }))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(metrics.text_heading())
                                            .font_weight(weight)
                                            .text_color(fg)
                                            .child("Aa"),
                                    )
                                    .child(
                                        div()
                                            .id("stc-palette")
                                            .size(metrics.media_control())
                                            .rounded_full()
                                            .cursor_pointer()
                                            .hover(|s| s.bg(fg.opacity(0.16)))
                                            .on_click(cx.listener(move |_, _, _, cx| {
                                                stores::status(cx).update(cx, |st, cx| {
                                                    st.update_composer(
                                                        |c| {
                                                            if let StatusComposerState::Text {
                                                                bg_index,
                                                                ..
                                                            } = c
                                                            {
                                                                *bg_index =
                                                                    (*bg_index + 1) % bg_count;
                                                            }
                                                        },
                                                        cx,
                                                    );
                                                });
                                            }))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                svg()
                                                    .path(IconName::Sun.path())
                                                    .size(icon_md)
                                                    .text_color(fg),
                                            ),
                                    ),
                            ),
                    )
                    .when(emoji_open, |el| {
                        let target_input = page.composer_text_input.clone();
                        el.child(
                            div()
                                .id("stc-emoji-popover")
                                .absolute()
                                .top(metrics.space_xxl() + metrics.media_control())
                                .right(metrics.space_xl())
                                .p(metrics.space_sm())
                                .rounded(theme.radius_lg)
                                .bg(theme.elevated)
                                .border_1()
                                .border_color(theme.border)
                                .flex()
                                .flex_wrap()
                                .gap(metrics.space_xs())
                                .max_w(crate::stores::LayoutMode::clamp_extent(
                                    metrics.status_menu_width(),
                                    viewport.width,
                                    metrics,
                                ))
                                .children(COMPOSER_EMOJIS.into_iter().map(|em| {
                                    let ti = target_input.clone();
                                    div()
                                        .id(SharedString::from(format!("stc-em-{em}")))
                                        .p(metrics.space_xs())
                                        .rounded(theme.radius_sm)
                                        .cursor_pointer()
                                        .hover(|s| s.bg(theme.list_hover))
                                        .on_click(move |_, _, cx| {
                                            ti.update(cx, |i, cx| {
                                                let next = format!("{}{em}", i.value());
                                                i.set_value(next, cx);
                                            });
                                        })
                                        .text_size(metrics.text_heading())
                                        .child(em)
                                })),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .px(metrics.space_xxl())
                            .child(
                                div().w_full().max_w(metrics.reading_width()).child(
                                    TextInput::new("stc-input", text_input)
                                        .borderless()
                                        .centered()
                                        .text_size(metrics.status_composer_text())
                                        .font_weight(weight)
                                        .ink(fg),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .id("stc-audience-pill")
                                    .px(metrics.space_lg())
                                    .py(metrics.space_sm())
                                    .rounded_full()
                                    .border_1()
                                    .border_color(fg.opacity(0.65))
                                    .bg(fg.opacity(0.14))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(fg.opacity(0.22)))
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        if for_channel {
                                            stores::status(cx).update(cx, |st, cx| {
                                                st.update_composer(
                                                    |c| {
                                                        if let StatusComposerState::Text {
                                                            channel_picker_open,
                                                            ..
                                                        } = c
                                                        {
                                                            *channel_picker_open =
                                                                !*channel_picker_open;
                                                        }
                                                    },
                                                    cx,
                                                );
                                            });
                                        } else {
                                            stores::status(cx).update(cx, |st, cx| {
                                                st.set_sub_page(stores::StatusSubPage::Privacy, cx);
                                            });
                                            stores::nav(cx).update(cx, |nav, cx| {
                                                nav.open_page(stores::NavPage::Status, cx)
                                            });
                                        }
                                    }))
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_xs())
                                    .child(
                                        svg()
                                            .path(if for_channel {
                                                IconName::NavChannels.path()
                                            } else {
                                                IconName::NavStatus.path()
                                            })
                                            .size(icon_sm)
                                            .text_color(fg),
                                    )
                                    .child(
                                        div()
                                            .text_size(metrics.text_small())
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(fg)
                                            .child(pill_label),
                                    ),
                            )
                            .child(
                                div()
                                    .id("stc-send")
                                    .size(metrics.media_control())
                                    .rounded_full()
                                    .bg(if can_send {
                                        theme.primary
                                    } else {
                                        fg.opacity(0.25)
                                    })
                                    .when_some(destination, |el, target| {
                                        el.cursor_pointer().hover(|s| s.opacity(0.92)).on_click(
                                            cx.listener(move |_, _, _, cx| {
                                                if !current_target(account, &target, cx) {
                                                    return;
                                                }
                                                let body = send_input.read(cx).value().to_string();
                                                crate::hooks::publish_text_status(
                                                    body,
                                                    target.clone(),
                                                    Some(bg_argb),
                                                    Some(send_font),
                                                    cx,
                                                );
                                                send_input.update(cx, |i, cx| i.clear(cx));
                                                stores::status(cx).update(cx, |st, cx| {
                                                    st.close_composer(cx);
                                                });
                                            }),
                                        )
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        svg()
                                            .path(IconName::Forward.path())
                                            .size(icon_md)
                                            .text_color(theme.primary_foreground),
                                    ),
                            ),
                    )
                    .when(for_channel && channel_picker_open, |el| {
                        el.child(render_channel_picker_modal(
                            selected_channel_jid,
                            admin_channels,
                            cx,
                        ))
                    }),
            ),
    )
    .with_priority(42)
    .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_media_composer(
    page: &StatusOverlay,
    for_channel: bool,
    selected_channel_jid: Option<&str>,
    items: &[stores::PickedStatusMedia],
    active_index: usize,
    active_tool: Option<StatusMediaTool>,
    hd_warning: Option<&str>,
    channel_picker_open: bool,
    _emoji_open: bool,
    admin_channels: &[Arc<Chat>],
    window: &Window,
    cx: &mut Context<StatusOverlay>,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let viewport = window.viewport_size();
    let active_item = items.get(active_index);
    let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());
    let icon_md = Pixels::from(f32::from(metrics.icon_media()).round());

    let preview = active_item.map(|item| {
        if item.kind == OutgoingMedia::Image {
            let preview_el = if let Some(src) = crate::utils::decode_photo_buffer(&item.bytes) {
                img(src)
                    .max_w_full()
                    .max_h_full()
                    .object_fit(ObjectFit::Contain)
                    .into_any_element()
            } else {
                svg()
                    .path(IconName::Image.path())
                    .size(icon_md)
                    .text_color(theme.muted_foreground)
                    .into_any_element()
            };
            div()
                .flex_1()
                .min_h(Pixels::ZERO)
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .child(preview_el)
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_h(Pixels::ZERO)
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(metrics.space_sm())
                .child(
                    svg()
                        .path(IconName::Video.path())
                        .size(metrics.avatar_call())
                        .text_color(theme.foreground),
                )
                .child(
                    Text::new(item.file_name.clone())
                        .scale(TextScale::Body)
                        .relevancy(Relevancy::Secondary),
                )
                .into_any_element()
        }
    });

    let pill_label = if for_channel {
        selected_channel_jid
            .and_then(|jid| admin_channels.iter().find(|c| c.jid == jid))
            .map(|c| c.name.clone())
            .unwrap_or_else(|| crate::tr!(SelectChannel).to_string())
    } else {
        stores::status(cx).read(cx).privacy_pill_label()
    };

    let toolbar_btn = |id: &'static str, icon: IconName, tool: StatusMediaTool| {
        let is_on = active_tool == Some(tool);
        div()
            .id(id)
            .size(metrics.media_control())
            .rounded_full()
            .cursor_pointer()
            .when(is_on, |el| {
                el.border_1()
                    .border_color(theme.primary)
                    .bg(theme.primary_soft)
            })
            .hover(|s| s.bg(theme.list_hover))
            .on_click(cx.listener(move |_, _, _, cx| {
                stores::status(cx).update(cx, |st, cx| {
                    st.update_composer(
                        |c| {
                            if let StatusComposerState::Media { active_tool, .. } = c {
                                *active_tool = if *active_tool == Some(tool) {
                                    None
                                } else {
                                    Some(tool)
                                };
                            }
                        },
                        cx,
                    );
                });
            }))
            .flex()
            .items_center()
            .justify_center()
            .child(svg().path(icon.path()).size(icon_sm).text_color(if is_on {
                theme.primary
            } else {
                theme.foreground
            }))
    };

    let send_items = items.to_vec();
    let account = stores::session(cx).read(cx).active_account();
    let destination = PostTarget::resolve(for_channel, selected_channel_jid, admin_channels)
        .filter(|_| for_channel || stores::status(cx).read(cx).can_publish_personal());
    let send_caption_input = page.composer_caption_input.clone();

    deferred(
        anchored()
            .position(point(Pixels::ZERO, Pixels::ZERO))
            .child(
                div()
                    .id("status-media-composer")
                    .w(viewport.width)
                    .h(viewport.height)
                    .bg(theme.surface)
                    .occlude()
                    .flex()
                    .flex_col()
                    .justify_between()
                    .relative()
                    .child(
                        div()
                            .w_full()
                            .px(metrics.space_lg())
                            .py(metrics.space_sm())
                            .border_b_1()
                            .border_color(theme.border_subtle)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                IconButton::new("smc-close", IconName::X)
                                    .circular()
                                    .on_click(|_, cx| {
                                        stores::status(cx).update(cx, |st, cx| {
                                            st.close_composer(cx);
                                        });
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_xs())
                                    .child(toolbar_btn(
                                        "smc-crop",
                                        IconName::Refresh,
                                        StatusMediaTool::Crop,
                                    ))
                                    .child(toolbar_btn(
                                        "smc-filters",
                                        IconName::Sun,
                                        StatusMediaTool::Filters,
                                    ))
                                    .child(toolbar_btn(
                                        "smc-draw",
                                        IconName::Edit,
                                        StatusMediaTool::Draw,
                                    ))
                                    .child(toolbar_btn(
                                        "smc-emoji",
                                        IconName::Smile,
                                        StatusMediaTool::Emoji,
                                    ))
                                    .child(toolbar_btn(
                                        "smc-sticker",
                                        IconName::Sticker,
                                        StatusMediaTool::Sticker,
                                    ))
                                    .child(
                                        div()
                                            .id("smc-hd")
                                            .px(metrics.space_sm())
                                            .py(metrics.space_xs())
                                            .rounded(theme.radius_md)
                                            .border_1()
                                            .border_color(theme.border_subtle)
                                            .cursor_pointer()
                                            .hover(|s| s.bg(theme.list_hover))
                                            .on_click(cx.listener(|_, _, _, cx| {
                                                stores::status(cx).update(cx, |st, cx| {
                                                    st.update_composer(
                                                        |c| {
                                                            if let StatusComposerState::Media {
                                                                items,
                                                                active_index,
                                                                hd_warning,
                                                                ..
                                                            } = c
                                                                && let Some(item) =
                                                                    items.get_mut(*active_index)
                                                            {
                                                                let low_res = item
                                                                    .image_dimensions()
                                                                    .is_some_and(|(w, h)| {
                                                                        w.max(h) < 1280
                                                                    });
                                                                if low_res {
                                                                    *hd_warning = Some(
                                                                        crate::tr!(CantSetToHd)
                                                                            .to_string(),
                                                                    );
                                                                } else {
                                                                    item.hd = !item.hd;
                                                                    *hd_warning = None;
                                                                }
                                                            }
                                                        },
                                                        cx,
                                                    );
                                                });
                                            }))
                                            .text_size(metrics.text_micro())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.foreground)
                                            .child("HD"),
                                    ),
                            )
                            .child(div().w(metrics.media_control())),
                    )
                    .when(active_tool == Some(StatusMediaTool::Filters), |el| {
                        let current_filter = active_item.map(|i| i.filter).unwrap_or_default();
                        el.child(
                            div()
                                .w_full()
                                .py(metrics.space_sm())
                                .flex()
                                .items_center()
                                .justify_center()
                                .gap(metrics.space_sm())
                                .children(StatusMediaFilter::ALL.into_iter().map(|f| {
                                    let selected = current_filter == f;
                                    div()
                                        .id(SharedString::from(format!("smc-flt-{f:?}")))
                                        .px(metrics.space_md())
                                        .py(metrics.space_xs())
                                        .rounded_full()
                                        .border_1()
                                        .border_color(if selected {
                                            theme.primary
                                        } else {
                                            theme.border_subtle
                                        })
                                        .when(selected, |el| el.bg(theme.primary_soft))
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            stores::status(cx).update(cx, |st, cx| {
                                                st.update_composer(
                                                    |c| {
                                                        if let StatusComposerState::Media {
                                                            items,
                                                            active_index,
                                                            ..
                                                        } = c
                                                            && let Some(item) =
                                                                items.get_mut(*active_index)
                                                        {
                                                            item.filter = f;
                                                        }
                                                    },
                                                    cx,
                                                );
                                            });
                                        }))
                                        .text_size(metrics.text_small())
                                        .text_color(if selected {
                                            theme.primary
                                        } else {
                                            theme.foreground
                                        })
                                        .child(f.label())
                                })),
                        )
                    })
                    .when_some(hd_warning, |el, warn| {
                        el.child(
                            div()
                                .w_full()
                                .py(metrics.space_xs())
                                .flex()
                                .justify_center()
                                .child(
                                    Text::new(warn.to_string())
                                        .scale(TextScale::Meta)
                                        .relevancy(Relevancy::Warning),
                                ),
                        )
                    })
                    .when_some(preview, |el, p| el.child(p))
                    .child(
                        div()
                            .w_full()
                            .px(metrics.space_xxl())
                            .py(metrics.space_sm())
                            .flex()
                            .justify_center()
                            .child(div().w_full().max_w(metrics.reading_width()).child(
                                TextInput::new("smc-caption", page.composer_caption_input.clone()),
                            )),
                    )
                    .child(
                        div()
                            .w_full()
                            .px(metrics.space_lg())
                            .py(metrics.space_md())
                            .border_t_1()
                            .border_color(theme.border_subtle)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .id("smc-privacy-pill")
                                    .px(metrics.space_lg())
                                    .py(metrics.space_sm())
                                    .rounded_full()
                                    .border_1()
                                    .border_color(theme.border)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.list_hover))
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        if for_channel {
                                            stores::status(cx).update(cx, |st, cx| {
                                                st.update_composer(
                                                    |c| {
                                                        if let StatusComposerState::Media {
                                                            channel_picker_open,
                                                            ..
                                                        } = c
                                                        {
                                                            *channel_picker_open =
                                                                !*channel_picker_open;
                                                        }
                                                    },
                                                    cx,
                                                );
                                            });
                                        } else {
                                            stores::status(cx).update(cx, |st, cx| {
                                                st.set_sub_page(stores::StatusSubPage::Privacy, cx);
                                            });
                                            stores::nav(cx).update(cx, |nav, cx| {
                                                nav.open_page(stores::NavPage::Status, cx)
                                            });
                                        }
                                    }))
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_xs())
                                    .child(
                                        svg()
                                            .path(if for_channel {
                                                IconName::NavChannels.path()
                                            } else {
                                                IconName::NavStatus.path()
                                            })
                                            .size(icon_sm)
                                            .text_color(theme.primary),
                                    )
                                    .child(
                                        Text::new(pill_label)
                                            .scale(TextScale::Meta)
                                            .medium()
                                            .relevancy(Relevancy::Primary),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_xs())
                                    .children(items.iter().enumerate().map(|(idx, item)| {
                                        let is_cur = idx == active_index;
                                        div()
                                            .id(SharedString::from(format!("smc-th-{idx}")))
                                            .size(metrics.status_thumb_size())
                                            .rounded(theme.radius_md)
                                            .overflow_hidden()
                                            .border_2()
                                            .border_color(if is_cur {
                                                theme.primary
                                            } else {
                                                theme.border_subtle
                                            })
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |_, _, _, cx| {
                                                stores::status(cx).update(cx, |st, cx| {
                                                    st.update_composer(
                                                        |c| {
                                                            if let StatusComposerState::Media {
                                                                active_index,
                                                                ..
                                                            } = c
                                                            {
                                                                *active_index = idx;
                                                            }
                                                        },
                                                        cx,
                                                    );
                                                });
                                            }))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(if item.kind == OutgoingMedia::Image {
                                                if let Some(src) =
                                                    crate::utils::decode_photo_buffer(&item.bytes)
                                                {
                                                    img(src)
                                                        .size_full()
                                                        .object_fit(ObjectFit::Cover)
                                                        .into_any_element()
                                                } else {
                                                    svg()
                                                        .path(IconName::Image.path())
                                                        .size(icon_sm)
                                                        .text_color(theme.foreground)
                                                        .into_any_element()
                                                }
                                            } else {
                                                svg()
                                                    .path(IconName::Video.path())
                                                    .size(icon_sm)
                                                    .text_color(theme.foreground)
                                                    .into_any_element()
                                            })
                                    }))
                                    .child(
                                        div()
                                            .id("smc-add-more")
                                            .size(metrics.status_thumb_size())
                                            .rounded(theme.radius_md)
                                            .border_1()
                                            .border_color(theme.border_subtle)
                                            .cursor_pointer()
                                            .hover(|s| s.bg(theme.list_hover))
                                            .on_click(cx.listener(move |_, _, _, cx| {
                                                crate::hooks::pick_status_media_and_open_composer(
                                                    for_channel,
                                                    cx,
                                                );
                                            }))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                svg()
                                                    .path(IconName::Plus.path())
                                                    .size(icon_md)
                                                    .text_color(theme.foreground),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .id("smc-send")
                                    .size(metrics.media_control())
                                    .rounded_full()
                                    .bg(if destination.is_some() {
                                        theme.primary
                                    } else {
                                        theme.foreground.opacity(0.25)
                                    })
                                    .when_some(destination, |el, target| {
                                        el.cursor_pointer().hover(|s| s.opacity(0.92)).on_click(
                                            cx.listener(move |_, _, _, cx| {
                                                if !current_target(account, &target, cx) {
                                                    return;
                                                }
                                                let cap =
                                                    send_caption_input.read(cx).value().to_string();
                                                crate::hooks::publish_media_status(
                                                    send_items.clone(),
                                                    cap,
                                                    target.clone(),
                                                    cx,
                                                );
                                                send_caption_input.update(cx, |i, cx| i.clear(cx));
                                                stores::status(cx).update(cx, |st, cx| {
                                                    st.close_composer(cx);
                                                });
                                            }),
                                        )
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        svg()
                                            .path(IconName::Forward.path())
                                            .size(icon_md)
                                            .text_color(theme.primary_foreground),
                                    ),
                            ),
                    )
                    .when(for_channel && channel_picker_open, |el| {
                        el.child(render_channel_picker_modal(
                            selected_channel_jid,
                            admin_channels,
                            cx,
                        ))
                    }),
            ),
    )
    .with_priority(42)
    .into_any_element()
}

/// Modal listing ONLY owned/admin channels when posting a channel status.
fn render_channel_picker_modal(
    selected_channel_jid: Option<&str>,
    admin_channels: &[Arc<Chat>],
    cx: &mut Context<StatusOverlay>,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let hover_bg = theme.list_hover;

    div()
        .id("st-channel-picker-backdrop")
        .absolute()
        .inset_0()
        .size_full()
        .bg(theme.scrim.opacity(0.45))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|_, _, _, cx| {
                stores::status(cx).update(cx, |st, cx| {
                    st.update_composer(
                        |c| match c {
                            StatusComposerState::Text {
                                channel_picker_open,
                                ..
                            }
                            | StatusComposerState::Media {
                                channel_picker_open,
                                ..
                            } => *channel_picker_open = false,
                        },
                        cx,
                    );
                });
            }),
        )
        .flex()
        .items_center()
        .justify_center()
        .p(metrics.space_xl())
        .child(
            div()
                .id("st-channel-picker-card")
                .w(metrics.status_picker_max_w())
                .max_w_full()
                .max_h(metrics.status_picker_max_h())
                .max_h_full()
                .overflow_y_scroll()
                .rounded(theme.radius_lg)
                .bg(theme.elevated)
                .border_1()
                .border_color(theme.border)
                .p(metrics.space_md())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .flex()
                .flex_col()
                .gap(metrics.space_sm())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(metrics.space_sm())
                        .child(
                            IconButton::new("st-ch-picker-close", IconName::X)
                                .circular()
                                .on_click(|_, cx| {
                                    stores::status(cx).update(cx, |st, cx| {
                                        st.update_composer(
                                            |c| match c {
                                                StatusComposerState::Text {
                                                    channel_picker_open,
                                                    ..
                                                }
                                                | StatusComposerState::Media {
                                                    channel_picker_open,
                                                    ..
                                                } => *channel_picker_open = false,
                                            },
                                            cx,
                                        );
                                    });
                                }),
                        )
                        .child(Heading::subtitle(crate::tr!(PostToChannel))),
                )
                .children(admin_channels.iter().map(|ch| {
                    let selected = selected_channel_jid == Some(ch.jid.as_str());
                    let jid = ch.jid.clone();
                    div()
                        .id(SharedString::from(format!("st-ch-opt-{}", ch.jid)))
                        .w_full()
                        .px(metrics.space_md())
                        .py(metrics.space_sm())
                        .rounded(theme.radius_md)
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            let target = jid.clone();
                            stores::status(cx).update(cx, |st, cx| {
                                st.update_composer(
                                    |c| match c {
                                        StatusComposerState::Text {
                                            selected_channel_jid,
                                            channel_picker_open,
                                            ..
                                        }
                                        | StatusComposerState::Media {
                                            selected_channel_jid,
                                            channel_picker_open,
                                            ..
                                        } => {
                                            *selected_channel_jid = Some(target.clone());
                                            *channel_picker_open = false;
                                        }
                                    },
                                    cx,
                                );
                            });
                        }))
                        .flex()
                        .items_center()
                        .gap(metrics.space_md())
                        .child(
                            div()
                                .size(metrics.checkbox_size())
                                .rounded_full()
                                .border_2()
                                .border_color(if selected {
                                    theme.primary
                                } else {
                                    theme.muted_foreground.opacity(0.6)
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(selected, |el| {
                                    el.child(
                                        div()
                                            .size(metrics.checkbox_size_sm() * 0.6)
                                            .rounded_full()
                                            .bg(theme.primary),
                                    )
                                }),
                        )
                        .child(
                            Text::new(ch.name.clone())
                                .scale(TextScale::Body)
                                .medium()
                                .relevancy(Relevancy::Primary),
                        )
                })),
        )
        .into_any_element()
}
