//! Channel Info detail view (both Follower and Owner/Admin layouts).
//!
//! Opened by clicking the channel name/avatar in the channel header or
//! selecting "Channel info" from the channel overflow menu.

use gpui::prelude::*;
use gpui::{App, Entity, IntoElement, Pixels, SharedString, div};
use gpui_component::ActiveTheme as _;
use gpui_component::switch::Switch;
use gpui_component::{Icon, IconName};
use oxidezap_core::{ChannelRole, Chat};

use crate::state::WhatsAppApp;
use crate::theme::{ActiveProductTheme as _, Metrics};
use crate::ui::{AvatarNode, ProductIcon, ResponsiveLayout, SurfaceRole, parts};

/// Compact follower count for headers (`18.3m followers`, `492k followers`, `0 followers`).
pub fn format_followers_compact(count: u64) -> String {
    if count >= 1_000_000 {
        let m = count as f64 / 1_000_000.0;
        format!("{m:.1}m followers")
    } else if count >= 1_000 {
        let k = count as f64 / 1_000.0;
        if k >= 10.0 {
            format!("{:.0}k followers", k)
        } else {
            format!("{k:.1}k followers")
        }
    } else if count == 1 {
        "1 follower".to_string()
    } else {
        format!("{count} followers")
    }
}

/// Exact comma-separated follower count for Channel Info hero (`2,712,429 followers`).
fn format_followers_exact(count: u64) -> String {
    let s = count.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    let formatted: String = out.chars().rev().collect();
    if count == 1 {
        format!("{formatted} follower")
    } else {
        format!("{formatted} followers")
    }
}

pub fn render_channel_info(
    chat: &Chat,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = *layout.metrics();
    let theme = cx.theme();
    let info = chat.channel_info.as_ref();
    let is_owner = matches!(
        info.map(|i| i.role),
        Some(ChannelRole::Owner | ChannelRole::Admin)
    );
    let verified = info.is_some_and(|i| i.verified);
    let followers = info.map_or(0, |i| i.subscriber_count);
    let description = info
        .and_then(|i| i.description.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let invite_link = info
        .and_then(|i| i.invite_code.as_deref())
        .filter(|s| !s.is_empty())
        .map(|code| format!("https://whatsapp.com/channel/{code}"));
    let muted = chat.muted_until.is_some();
    let jid = chat.jid.clone();
    let name = chat.name.clone();
    let avatar_source = chat
        .avatar_cache_key
        .as_deref()
        .and_then(crate::session::get_avatar_image);

    let back_entity = entity.clone();
    let mute_entity = entity.clone();
    let mute_jid = jid.clone();
    let search_entity = entity.clone();
    let unfollow_entity = entity.clone();
    let unfollow_jid = jid.clone();
    let copy_link_url = invite_link.clone();
    let link_row_url = invite_link;

    let hero_avatar = AvatarNode::new(jid, &name, metrics.icon_button() * 2.6)
        .image(avatar_source)
        .on(theme.background);

    div()
        .id("channel-info-panel")
        .flex_1()
        .min_w(Pixels::ZERO)
        .h_full()
        .flex()
        .flex_col()
        .bg(theme.background)
        // Top header bar: "← Channel info"
        .child(
            div()
                .h(metrics.header_height())
                .w_full()
                .px(metrics.space_lg())
                .flex()
                .items_center()
                .gap(metrics.space_md())
                .bg(SurfaceRole::Sidebar.bg(cx))
                .border_b_1()
                .border_color(parts::border_subtle(cx))
                .child(
                    parts::icon_button(
                        "channel-info-back",
                        Icon::new(IconName::ArrowLeft),
                        "Back",
                        layout.icon_button_size(),
                    )
                    .rounded_full()
                    .cursor_pointer()
                    .on_click(move |_, _window, cx| {
                        back_entity.update(cx, |app, cx| app.close_channel_info(cx));
                    }),
                )
                .child(
                    div()
                        .text_size(metrics.text_title())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("Channel info"),
                ),
        )
        // Scrollable body
        .child(
            div()
                .id("channel-info-scroll")
                .flex_1()
                .min_h(Pixels::ZERO)
                .overflow_y_scroll()
                .px(metrics.space_xxl())
                .py(metrics.space_xxl())
                .flex()
                .flex_col()
                .gap(metrics.space_xl())
                // Hero: Avatar + Name + Verified + Follower count + Action buttons
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(metrics.space_md())
                        .child(hero_avatar)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(metrics.space_xs())
                                .child(
                                    div()
                                        .text_size(metrics.text_heading())
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child(name),
                                )
                                .when(verified, |el| {
                                    el.child(
                                        Icon::new(IconName::CircleCheck)
                                            .size(metrics.icon_small())
                                            .text_color(theme.primary),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .text_size(metrics.text_small())
                                .text_color(parts::subtle(cx))
                                .child(format!("Channel · {}", format_followers_exact(followers))),
                        )
                        .child(
                            div()
                                .pt(metrics.space_sm())
                                .flex()
                                .items_center()
                                .justify_center()
                                .gap(metrics.space_xl())
                                .when(!is_owner, |el| {
                                    el.child(render_circle_action(
                                        "ch-info-following",
                                        Icon::new(IconName::Check),
                                        "Following",
                                        metrics,
                                        cx,
                                        None,
                                    ))
                                })
                                .child(render_circle_action(
                                    "ch-info-copy-link",
                                    Icon::new(IconName::ExternalLink),
                                    "Copy link",
                                    metrics,
                                    cx,
                                    copy_link_url.map(|url| {
                                        Box::new(move |_window: &mut gpui::Window, cx: &mut App| {
                                            cx.write_to_clipboard(
                                                gpui::ClipboardItem::new_string(url.clone()),
                                            );
                                        })
                                            as Box<dyn Fn(&mut gpui::Window, &mut App) + 'static>
                                    }),
                                ))
                                .child(render_circle_action(
                                    "ch-info-search",
                                    Icon::new(IconName::Search),
                                    "Search",
                                    metrics,
                                    cx,
                                    Some(Box::new(move |window, cx| {
                                        search_entity.update(cx, |app, cx| {
                                            app.close_channel_info(cx);
                                            app.toggle_conversation_search(window, cx);
                                        });
                                    })),
                                )),
                        ),
                )
                // Description
                .child(
                    div()
                        .w_full()
                        .py(metrics.space_md())
                        .border_t_1()
                        .border_color(parts::border_subtle(cx))
                        .child(if let Some(desc) = description {
                            div()
                                .text_size(metrics.text_body())
                                .text_color(theme.foreground)
                                .child(desc)
                        } else if is_owner {
                            div()
                                .text_size(metrics.text_body())
                                .text_color(theme.primary)
                                .child("Add channel description")
                        } else {
                            div()
                                .text_size(metrics.text_small())
                                .text_color(parts::subtle(cx))
                                .child("No channel description.")
                        }),
                )
                // Owner-only: Insights cards
                .when(is_owner, |el| {
                    el.child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(metrics.space_sm())
                            .child(
                                div()
                                    .text_size(metrics.text_small())
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(parts::subtle(cx))
                                    .child("Insights for the last 30 days"),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .gap(metrics.space_md())
                                    .child(render_insight_card(
                                        "Accounts reached",
                                        "— —",
                                        metrics,
                                        cx,
                                    ))
                                    .child(render_insight_card("Net follows", "— —", metrics, cx)),
                            )
                            .when(followers < 100, |el| {
                                el.child(
                                    div()
                                        .text_size(metrics.text_small())
                                        .text_color(parts::subtle(cx))
                                        .child(
                                            "Insights are available after reaching 100 followers.",
                                        ),
                                )
                            }),
                    )
                })
                // Settings / Privacy rows
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(metrics.space_md())
                        .border_t_1()
                        .border_color(parts::border_subtle(cx))
                        .pt(metrics.space_md())
                        // Mute notifications toggle
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_between()
                                .py(metrics.space_xs())
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(metrics.space_md())
                                        .child(
                                            Icon::new(IconName::Bell)
                                                .size(metrics.icon())
                                                .text_color(parts::subtle(cx)),
                                        )
                                        .child(
                                            div()
                                                .text_size(metrics.text_body())
                                                .text_color(theme.foreground)
                                                .child("Mute notifications"),
                                        ),
                                )
                                .child(
                                    Switch::new("channel-info-mute-switch")
                                        .checked(muted)
                                        .on_click(move |checked, _window, cx| {
                                            mute_entity.update(cx, |app, cx| {
                                                app.toggle_channel_mute(
                                                    mute_jid.clone(),
                                                    *checked,
                                                    cx,
                                                );
                                            });
                                        }),
                                ),
                        )
                        // Public channel
                        .child(render_info_row(
                            Icon::new(IconName::Globe),
                            "Public channel",
                            if is_owner {
                                "What you share is visible to anyone, but your phone number isn't."
                            } else {
                                "Anyone can find this channel and see what's been shared."
                            },
                            metrics,
                            cx,
                        ))
                        // Follower-only: Profile privacy
                        .when(!is_owner, |el| {
                            el.child(render_info_row(
                                Icon::new(ProductIcon::Shield),
                                "Profile privacy",
                                "This channel has added privacy for your profile and phone number.",
                                metrics,
                                cx,
                            ))
                        })
                        // Owner-only: Channel link + You (Owner) row
                        .when(is_owner, |el| {
                            el.child(
                                div()
                                    .w_full()
                                    .pt(metrics.space_md())
                                    .border_t_1()
                                    .border_color(parts::border_subtle(cx))
                                    .flex()
                                    .flex_col()
                                    .gap(metrics.space_md())
                                    .child(
                                        div()
                                            .text_size(metrics.text_small())
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(parts::subtle(cx))
                                            .child(format_followers_exact(followers)),
                                    )
                                    .when_some(link_row_url, |el, url| {
                                        el.child(
                                            div()
                                                .id("channel-info-link-row")
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .gap(metrics.space_md())
                                                .py(metrics.space_xs())
                                                .on_click(move |_, _window, cx| {
                                                    cx.write_to_clipboard(
                                                        gpui::ClipboardItem::new_string(
                                                            url.clone(),
                                                        ),
                                                    );
                                                })
                                                .child(
                                                    div()
                                                        .size(metrics.icon_button())
                                                        .rounded_full()
                                                        .bg(theme.primary)
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .child(
                                                            Icon::new(IconName::ExternalLink)
                                                                .size(metrics.icon_small())
                                                                .text_color(
                                                                    theme.primary_foreground,
                                                                ),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(metrics.text_body())
                                                        .text_color(theme.foreground)
                                                        .child("Channel link"),
                                                ),
                                        )
                                    })
                                    .child(
                                        div()
                                            .w_full()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .py(metrics.space_xs())
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .child(
                                                        div()
                                                            .text_size(metrics.text_body())
                                                            .font_weight(gpui::FontWeight::MEDIUM)
                                                            .text_color(theme.foreground)
                                                            .child("You"),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(metrics.text_small())
                                                            .text_color(parts::subtle(cx))
                                                            .child("You're not visible to followers"),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .px(metrics.space_sm())
                                                    .py(metrics.space_xxs())
                                                    .rounded(metrics.radius_sm())
                                                    .bg(parts::primary_soft(cx))
                                                    .text_size(metrics.text_micro())
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(theme.primary)
                                                    .child("Owner"),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(metrics.text_small())
                                            .text_color(parts::subtle(cx))
                                            .child(
                                                "You can only view individual followers who are contacts or admins.",
                                            ),
                                    ),
                            )
                        })
                        // Follower-only: Unfollow channel
                        .when(!is_owner, |el| {
                            el.child(
                                div()
                                    .id("channel-info-unfollow")
                                    .pt(metrics.space_md())
                                    .border_t_1()
                                    .border_color(parts::border_subtle(cx))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_md())
                                    .py(metrics.space_xs())
                                    .on_click(move |_, _window, cx| {
                                        unfollow_entity.update(cx, |app, cx| {
                                            app.unfollow_channel(unfollow_jid.clone(), cx);
                                        });
                                    })
                                    .child(
                                        Icon::new(ProductIcon::Trash)
                                            .size(metrics.icon())
                                            .text_color(theme.danger),
                                    )
                                    .child(
                                        div()
                                            .text_size(metrics.text_body())
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(theme.danger)
                                            .child("Unfollow channel"),
                                    ),
                            )
                        }),
                ),
        )
}

type CircleActionClick = Box<dyn Fn(&mut gpui::Window, &mut App) + 'static>;

fn render_circle_action(
    id: &'static str,
    icon: Icon,
    label: &'static str,
    metrics: Metrics,
    cx: &App,
    on_click: Option<CircleActionClick>,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let surface = cx.product().input();
    div()
        .id(SharedString::from(id))
        .flex()
        .flex_col()
        .items_center()
        .gap(metrics.space_xs())
        .when_some(on_click, |el, cb| {
            el.cursor_pointer()
                .on_click(move |_, window, cx| cb(window, cx))
        })
        .child(
            div()
                .size(metrics.icon_button() * 1.25)
                .rounded_full()
                .bg(surface)
                .flex()
                .items_center()
                .justify_center()
                .child(icon.size(metrics.icon()).text_color(theme.foreground)),
        )
        .child(
            div()
                .text_size(metrics.text_small())
                .text_color(theme.foreground)
                .child(label),
        )
}

fn render_insight_card(
    label: &'static str,
    value: &'static str,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    div()
        .flex_1()
        .min_w(Pixels::ZERO)
        .p(metrics.space_lg())
        .rounded(metrics.radius_lg())
        .border_1()
        .border_color(parts::border_subtle(cx))
        .flex()
        .flex_col()
        .gap(metrics.space_xs())
        .child(
            div()
                .text_size(metrics.text_title())
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(value),
        )
        .child(
            div()
                .text_size(metrics.text_small())
                .text_color(parts::subtle(cx))
                .child(label),
        )
}

fn render_info_row(
    icon: Icon,
    title: &'static str,
    subtitle: &'static str,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    div()
        .w_full()
        .flex()
        .items_start()
        .gap(metrics.space_md())
        .py(metrics.space_xs())
        .child(
            div()
                .pt(metrics.space_xxs())
                .child(icon.size(metrics.icon()).text_color(parts::subtle(cx))),
        )
        .child(
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .flex()
                .flex_col()
                .gap(metrics.space_xxs())
                .child(
                    div()
                        .text_size(metrics.text_body())
                        .text_color(theme.foreground)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(metrics.text_small())
                        .text_color(parts::subtle(cx))
                        .child(subtitle),
                ),
        )
}
