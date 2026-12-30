//! Dedicated WhatsApp-style `Channel info` panel for `@newsletter` chats.
//!
//! Covers both Follower and Owner/Admin layouts, sub-pages (`Notifications`,
//! `Settings`, `Link`, `TransferOwnership`), and modals (`Profile privacy`,
//! 2-step `Invite admins`, `Channel QR`, `Delete confirm`). Strictly uses
//! `cx.theme()`, `Metrics`, and `crate::tr!` — zero hardcoded colours or `px`.

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use chrono::{DateTime, Local, Utc};
use gpui::{
    App, Entity, FontWeight, Image, ImageFormat, ImageSource, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Pixels, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, anchored, deferred, div, point,
    prelude::FluentBuilder as _, svg,
};
use oxidezap_core::{ChannelRole, Chat};

use crate::session::ChannelAdminInfoPayload;
use crate::stores;
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::{
    Avatar, Button, CustomScrollbar, Divider, IconButton, IconName, QrFrame, Switch, TextInput,
    TextInputState,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ChannelInfoSubPage {
    #[default]
    Main,
    Notifications,
    Settings,
    Link,
    TransferOwnership,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelModal {
    Privacy,
    InviteSelect,
    InviteConfirm,
    QrCode,
    DeleteConfirm,
}

pub fn format_followers_compact(count: u64) -> String {
    if count >= 1_000_000 {
        let m = count as f64 / 1_000_000.0;
        let label = format!("{m:.1}");
        let trimmed = label.strip_suffix(".0").unwrap_or(&label);
        format!("{trimmed}m followers")
    } else if count >= 1_000 {
        let k = count as f64 / 1_000.0;
        let label = format!("{k:.1}");
        let trimmed = label.strip_suffix(".0").unwrap_or(&label);
        format!("{trimmed}k followers")
    } else if count == 1 {
        "1 follower".to_string()
    } else {
        format!("{count} followers")
    }
}

pub fn format_followers_exact(count: u64) -> String {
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

pub struct ChannelInfoProps {
    pub chat: Chat,
    pub display_name: String,
    pub avatar: Option<ImageSource>,
    pub sub_page: ChannelInfoSubPage,
    pub modal: Option<ChannelModal>,
    pub admin_info: Option<ChannelAdminInfoPayload>,
    pub reaction_mode: String,
    pub follower_alerts_muted: bool,
    pub admin_alerts_muted: bool,
    pub description_expanded: bool,
    pub editing_name: bool,
    pub editing_desc: bool,
    pub name_input: Entity<TextInputState>,
    pub desc_input: Entity<TextInputState>,
    pub transfer_search_input: Entity<TextInputState>,
    pub invite_search_input: Entity<TextInputState>,
    pub invite_caption_input: Entity<TextInputState>,
    pub invite_selected: HashSet<String>,
    pub created_at: Option<DateTime<Utc>>,
    pub scroll: ScrollHandle,
}

pub struct ChannelInfoCallbacks {
    pub on_close: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_set_sub_page: Rc<dyn Fn(ChannelInfoSubPage, &mut Window, &mut App)>,
    pub on_set_modal: Rc<dyn Fn(Option<ChannelModal>, &mut Window, &mut App)>,
    pub on_toggle_follow: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_toggle_mute: Rc<dyn Fn(bool, &mut Window, &mut App)>,
    pub on_toggle_follower_alerts: Rc<dyn Fn(bool, &mut Window, &mut App)>,
    pub on_toggle_admin_alerts: Rc<dyn Fn(bool, &mut Window, &mut App)>,
    pub on_set_reaction_mode: Rc<dyn Fn(&'static str, &mut Window, &mut App)>,
    pub on_copy_link: Rc<dyn Fn(String, &mut Window, &mut App)>,
    pub on_open_search: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_toggle_desc_expand: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_start_edit_name: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_save_name: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_start_edit_desc: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_save_desc: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_toggle_invite_jid: Rc<dyn Fn(String, &mut Window, &mut App)>,
    pub on_send_invites: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_revoke_invite: Rc<dyn Fn(String, &mut Window, &mut App)>,
    pub on_delete_channel: Rc<dyn Fn(&mut Window, &mut App)>,
}

fn action_circle(
    id: impl Into<SharedString>,
    icon: IconName,
    label: &'static str,
    cx: &App,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let icon_sz = Pixels::from(f32::from(metrics.space_xl()).round());

    div()
        .id(id.into())
        .cursor_pointer()
        .on_click(move |_, w, cx| on_click(w, cx))
        .flex()
        .flex_col()
        .items_center()
        .gap(metrics.space_xs())
        .child(
            div()
                .size(metrics.avatar_header() + metrics.space_sm())
                .rounded_full()
                .bg(theme.elevated)
                .border_1()
                .border_color(theme.border_subtle)
                .hover(|s| s.bg(theme.list_hover))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .path(icon.path())
                        .size(icon_sz)
                        .text_color(theme.foreground),
                ),
        )
        .child(
            div()
                .text_size(metrics.text_micro())
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.muted_foreground)
                .child(label),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn panel_row(
    id: impl Into<SharedString>,
    icon: IconName,
    title: impl Into<SharedString>,
    subtitle: Option<SharedString>,
    danger: bool,
    accent: bool,
    trailing: Option<gpui::AnyElement>,
    cx: &App,
    on_click: Option<Box<dyn Fn(&mut Window, &mut App) + 'static>>,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let icon_sz = Pixels::from(f32::from(metrics.space_xl()).round());
    let fg = if danger {
        theme.danger
    } else if accent {
        theme.primary
    } else {
        theme.foreground
    };

    div()
        .id(id.into())
        .w_full()
        .px(metrics.space_lg())
        .py(metrics.space_md())
        .when_some(on_click, |el, cb| {
            el.cursor_pointer()
                .hover(|s| s.bg(theme.list_hover))
                .on_click(move |_, w, cx| cb(w, cx))
        })
        .flex()
        .items_center()
        .justify_between()
        .gap(metrics.space_md())
        .child(
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .flex()
                .items_center()
                .gap(metrics.space_md())
                .child(
                    svg()
                        .path(icon.path())
                        .size(icon_sz)
                        .flex_shrink_0()
                        .text_color(if danger || accent {
                            fg
                        } else {
                            theme.muted_foreground
                        }),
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
                                .font_weight(if danger || accent {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(fg)
                                .child(title.into()),
                        )
                        .when_some(subtitle, |el, sub| {
                            el.child(
                                div()
                                    .text_size(metrics.text_small())
                                    .text_color(theme.muted_foreground)
                                    .child(sub),
                            )
                        }),
                ),
        )
        .when_some(trailing, |el, tr| el.child(tr))
        .into_any_element()
}

pub fn render_channel_info_panel(
    props: ChannelInfoProps,
    cb: ChannelInfoCallbacks,
    window: &Window,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let viewport = window.viewport_size();
    let is_mobile = stores::LayoutMode::for_viewport(viewport.width, metrics).is_phone();
    let info = props.chat.channel_info.as_ref();
    let is_admin = info.is_some_and(|c| matches!(c.role, ChannelRole::Owner | ChannelRole::Admin));
    let is_owner = info.is_some_and(|c| matches!(c.role, ChannelRole::Owner));
    let is_verified = info.is_some_and(|c| c.verified);
    let is_following = info.is_some_and(|c| c.following);
    let follower_count = info.map_or(0, |c| c.subscriber_count);
    let is_muted =
        crate::utils::mute_active(props.chat.muted_until, oxidezap_core::time::now_utc());
    let invite_link = info
        .and_then(|c| c.invite_code.as_deref())
        .filter(|s| !s.trim().is_empty())
        .map(|code| format!("https://whatsapp.com/channel/{code}"))
        .unwrap_or_else(|| "https://whatsapp.com/channel/".to_string());

    let header_title = match props.sub_page {
        ChannelInfoSubPage::Main => crate::tr!(ChannelInfo),
        ChannelInfoSubPage::Notifications => crate::tr!(NotificationsLabel),
        ChannelInfoSubPage::Settings => crate::tr!(ChannelSettings),
        ChannelInfoSubPage::Link => crate::tr!(ChannelLink),
        ChannelInfoSubPage::TransferOwnership => crate::tr!(SelectNewOwner),
    };

    let on_close = cb.on_close.clone();
    let on_set_sub_back = cb.on_set_sub_page.clone();
    let cur_sub = props.sub_page;

    let top_bar = div()
        .w_full()
        .h(metrics.header_height())
        .px(metrics.space_md())
        .flex()
        .items_center()
        .gap(metrics.space_sm())
        .child(
            IconButton::new("ch-info-back", IconName::ArrowLeft)
                .circular()
                .on_click(move |w, cx| {
                    if cur_sub == ChannelInfoSubPage::Main {
                        on_close(w, cx);
                    } else {
                        on_set_sub_back(ChannelInfoSubPage::Main, w, cx);
                    }
                }),
        )
        .child(
            div()
                .text_size(metrics.text_strong())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(header_title),
        );

    let body: gpui::AnyElement = match props.sub_page {
        ChannelInfoSubPage::Main => render_main_page(
            &props,
            &cb,
            is_admin,
            is_owner,
            is_verified,
            is_following,
            is_muted,
            follower_count,
            &invite_link,
            cx,
        ),
        ChannelInfoSubPage::Notifications => render_notifications_page(&props, &cb, cx),
        ChannelInfoSubPage::Settings => render_settings_page(&props, &cb, cx),
        ChannelInfoSubPage::Link => render_link_page(&props, &cb, &invite_link, cx),
        ChannelInfoSubPage::TransferOwnership => render_transfer_page(&props, &cb, cx),
    };

    let modal_overlay = props
        .modal
        .as_ref()
        .map(|m| render_modal(m, &props, &cb, &invite_link, window, cx));

    div()
        .id("channel-info-panel")
        .when(is_mobile, |el| el.w_full())
        .when(!is_mobile, |el| {
            el.w(stores::LayoutMode::clamp_extent(
                metrics.sidebar_width() + metrics.space_xl(),
                viewport.width,
                metrics,
            ))
            .flex_shrink_0()
        })
        .h_full()
        .bg(theme.surface)
        .border_l_1()
        .border_color(theme.border_subtle)
        .relative()
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .child(top_bar)
        .child(Divider::new())
        .child(
            div()
                .relative()
                .flex_1()
                .min_h(Pixels::ZERO)
                .w_full()
                .child(
                    div()
                        .id("ch-info-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&props.scroll)
                        .child(body),
                )
                .child(CustomScrollbar::vertical(
                    "ch-info-scrollbar",
                    props.scroll.clone(),
                )),
        )
        .when_some(modal_overlay, |el, ov| el.child(ov))
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_main_page(
    props: &ChannelInfoProps,
    cb: &ChannelInfoCallbacks,
    is_admin: bool,
    is_owner: bool,
    is_verified: bool,
    is_following: bool,
    is_muted: bool,
    follower_count: u64,
    invite_link: &str,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());
    let icon_md = Pixels::from(f32::from(metrics.space_xl()).round());

    let avatar = if props.avatar.is_some() {
        Avatar::user_placeholder().photo(props.avatar.clone())
    } else {
        Avatar::from_name(&props.display_name)
    };

    let desc_raw = props
        .chat
        .channel_info
        .as_ref()
        .and_then(|c| c.description.as_deref())
        .unwrap_or("")
        .trim();
    let desc_too_long = desc_raw.chars().count() > 110;
    let desc_shown = if !props.description_expanded && desc_too_long {
        let cut: String = desc_raw.chars().take(110).collect();
        format!("{cut}...")
    } else {
        desc_raw.to_string()
    };

    let created_label = props.created_at.map(|ts| {
        let local = ts.with_timezone(&Local);
        format!("Created {}", local.format("%d/%m/%Y at %H:%M"))
    });

    let copy_link_val = invite_link.to_string();
    let on_copy_link = cb.on_copy_link.clone();
    let on_open_search = cb.on_open_search.clone();
    let on_toggle_follow = cb.on_toggle_follow.clone();
    let on_toggle_mute = cb.on_toggle_mute.clone();
    let on_set_modal_priv = cb.on_set_modal.clone();
    let on_set_modal_del = cb.on_set_modal.clone();
    let on_set_modal_inv = cb.on_set_modal.clone();
    let on_set_sub_notif = cb.on_set_sub_page.clone();
    let on_set_sub_settings = cb.on_set_sub_page.clone();
    let on_set_sub_link = cb.on_set_sub_page.clone();
    let on_set_sub_transfer = cb.on_set_sub_page.clone();
    let on_start_edit_name = cb.on_start_edit_name.clone();
    let on_save_name = cb.on_save_name.clone();
    let on_start_edit_desc = cb.on_start_edit_desc.clone();
    let on_save_desc = cb.on_save_desc.clone();
    let on_toggle_desc = cb.on_toggle_desc_expand.clone();
    let on_leave_btn = cb.on_toggle_follow.clone();

    let admins = props
        .admin_info
        .as_ref()
        .map(|i| i.admins.clone())
        .unwrap_or_default();
    let pending_invites = props
        .admin_info
        .as_ref()
        .map(|i| i.pending_invites.clone())
        .unwrap_or_default();

    div()
        .w_full()
        .pb(metrics.space_xxl())
        .flex()
        .flex_col()
        .child(
            div()
                .w_full()
                .px(metrics.space_lg())
                .py(metrics.space_xl())
                .flex()
                .flex_col()
                .items_center()
                .gap(metrics.space_md())
                .child(avatar)
                .child(if props.editing_name {
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(metrics.space_sm())
                        .child(
                            div().flex_1().child(
                                TextInput::new("ch-edit-name-input", props.name_input.clone())
                                    .underline(),
                            ),
                        )
                        .child(
                            IconButton::new("ch-save-name", IconName::Check)
                                .circular()
                                .on_click(move |w, cx| on_save_name(w, cx)),
                        )
                        .into_any_element()
                } else {
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(metrics.space_xs())
                        .child(
                            div()
                                .text_size(metrics.text_title())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .text_center()
                                .child(props.display_name.clone()),
                        )
                        .when(is_verified, |el| {
                            el.child(
                                svg()
                                    .path(IconName::VerifiedBadge.path())
                                    .size(icon_md)
                                    .text_color(theme.ring),
                            )
                        })
                        .when(is_admin, |el| {
                            el.child(
                                IconButton::new("ch-edit-name", IconName::Edit)
                                    .circular()
                                    .on_click(move |w, cx| on_start_edit_name(w, cx)),
                            )
                        })
                        .into_any_element()
                })
                .child(
                    div()
                        .text_size(metrics.text_secondary())
                        .text_color(theme.muted_foreground)
                        .child(format!(
                            "Channel · {}",
                            format_followers_exact(follower_count)
                        )),
                )
                .child(
                    div()
                        .pt(metrics.space_sm())
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(metrics.space_lg())
                        .when(!is_admin, |el| {
                            el.child(action_circle(
                                "ch-act-follow",
                                if is_following {
                                    IconName::Check
                                } else {
                                    IconName::Plus
                                },
                                if is_following {
                                    crate::tr!(Following)
                                } else {
                                    "Follow"
                                },
                                cx,
                                move |w, cx| on_toggle_follow(w, cx),
                            ))
                        })
                        .child(action_circle(
                            "ch-act-forward",
                            IconName::Forward,
                            crate::tr!(Forward),
                            cx,
                            |_, _| {},
                        ))
                        .child(action_circle(
                            "ch-act-copy",
                            IconName::Link,
                            crate::tr!(CopyLink),
                            cx,
                            move |w, cx| on_copy_link(copy_link_val.clone(), w, cx),
                        ))
                        .child(action_circle(
                            "ch-act-search",
                            IconName::Search,
                            crate::tr!(Search),
                            cx,
                            move |w, cx| on_open_search(w, cx),
                        )),
                ),
        )
        .child(Divider::new())
        // Description + created timestamp
        .child(
            div()
                .w_full()
                .px(metrics.space_lg())
                .py(metrics.space_md())
                .flex()
                .flex_col()
                .gap(metrics.space_sm())
                .child(if props.editing_desc {
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(metrics.space_sm())
                        .child(
                            div().flex_1().child(
                                TextInput::new("ch-edit-desc-input", props.desc_input.clone())
                                    .underline(),
                            ),
                        )
                        .child(
                            IconButton::new("ch-save-desc", IconName::Check)
                                .circular()
                                .on_click(move |w, cx| on_save_desc(w, cx)),
                        )
                        .into_any_element()
                } else {
                    div()
                        .w_full()
                        .flex()
                        .items_start()
                        .justify_between()
                        .gap(metrics.space_sm())
                        .child(
                            div()
                                .id("ch-desc-edit-empty")
                                .flex_1()
                                .min_w(Pixels::ZERO)
                                .text_size(metrics.text_body())
                                .text_color(if desc_raw.is_empty() && is_admin {
                                    theme.primary
                                } else {
                                    theme.foreground
                                })
                                .when(desc_raw.is_empty() && is_admin, |el| {
                                    let on_ed = on_start_edit_desc.clone();
                                    el.cursor_pointer().on_click(move |_, w, cx| on_ed(w, cx))
                                })
                                .child(if desc_raw.is_empty() && is_admin {
                                    crate::tr!(AddChannelDescription).to_string()
                                } else {
                                    desc_shown
                                })
                                .when(!is_admin && desc_too_long, |el| {
                                    el.child(
                                        div()
                                            .id("ch-desc-read-more")
                                            .mt(metrics.space_xxs())
                                            .cursor_pointer()
                                            .text_size(metrics.text_small())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.primary)
                                            .on_click(move |_, w, cx| on_toggle_desc(w, cx))
                                            .child(if props.description_expanded {
                                                "Show less"
                                            } else {
                                                crate::tr!(ReadMore)
                                            }),
                                    )
                                }),
                        )
                        .when(is_admin, |el| {
                            el.child(
                                IconButton::new("ch-edit-desc", IconName::Edit)
                                    .circular()
                                    .on_click(move |w, cx| on_start_edit_desc(w, cx)),
                            )
                        })
                        .into_any_element()
                })
                .when_some(created_label, |el, label| {
                    el.child(
                        div()
                            .text_size(metrics.text_small())
                            .text_color(theme.muted_foreground)
                            .child(label),
                    )
                }),
        )
        .child(Divider::new())
        // Role-specific middle sections
        .when(!is_admin, |el| {
            let on_priv = on_set_modal_priv.clone();
            el.when(is_following, |el| {
                el.child(panel_row(
                    "ch-row-muted",
                    IconName::BellOff,
                    "Muted",
                    None,
                    false,
                    false,
                    Some(
                        Switch::new("ch-mute-switch", is_muted)
                            .on_toggle(move |next, w, cx| on_toggle_mute(next, w, cx))
                            .into_any_element(),
                    ),
                    cx,
                    None,
                ))
            })
            .child(panel_row(
                "ch-row-public",
                IconName::Globe,
                crate::tr!(PublicChannel),
                Some(crate::tr!(PublicChannelFollowerDesc).into()),
                false,
                false,
                None,
                cx,
                None,
            ))
            .child(panel_row(
                "ch-row-privacy",
                IconName::Shield,
                crate::tr!(ProfilePrivacy),
                Some(crate::tr!(ProfilePrivacyDesc).into()),
                false,
                false,
                None,
                cx,
                Some(Box::new(move |w, cx| {
                    on_priv(Some(ChannelModal::Privacy), w, cx);
                })),
            ))
            .child(Divider::new())
            .when(is_following, |el| {
                el.child(panel_row(
                    "ch-row-unfollow",
                    IconName::Unfollow,
                    crate::tr!(UnfollowChannel),
                    None,
                    true,
                    false,
                    None,
                    cx,
                    Some(Box::new(move |w, cx| on_leave_btn(w, cx))),
                ))
            })
            .child(panel_row(
                "ch-row-report-f",
                IconName::Info,
                crate::tr!(ReportChannel),
                None,
                true,
                false,
                None,
                cx,
                None,
            ))
        })
        .when(is_admin, |el| {
            let on_priv = on_set_modal_priv.clone();
            let on_inv = on_set_modal_inv.clone();
            let on_del = on_set_modal_del.clone();
            el.child(
                div()
                    .w_full()
                    .px(metrics.space_lg())
                    .py(metrics.space_md())
                    .flex()
                    .flex_col()
                    .gap(metrics.space_sm())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(metrics.space_xs())
                            .text_size(metrics.text_small())
                            .text_color(theme.muted_foreground)
                            .child(crate::tr!(InsightsLast30Days))
                            .child(
                                svg()
                                    .path(IconName::Info.path())
                                    .size(icon_sm)
                                    .text_color(theme.muted_foreground),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .gap(metrics.space_sm())
                            .child(insight_card(
                                crate::tr!(AccountsReached),
                                if follower_count >= 100 {
                                    "—"
                                } else {
                                    "— —"
                                },
                                cx,
                            ))
                            .child(insight_card(
                                crate::tr!(NetFollows),
                                if follower_count >= 100 {
                                    "—"
                                } else {
                                    "— —"
                                },
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .text_size(metrics.text_small())
                            .text_color(theme.muted_foreground)
                            .child(crate::tr!(InsightsThresholdNote)),
                    ),
            )
            .child(Divider::new())
            .child(panel_row(
                "ch-row-notif",
                IconName::BellOff,
                crate::tr!(NotificationsLabel),
                None,
                false,
                false,
                Some(
                    svg()
                        .path(IconName::ChevronRight.path())
                        .size(icon_sm)
                        .text_color(theme.muted_foreground)
                        .into_any_element(),
                ),
                cx,
                Some(Box::new(move |w, cx| {
                    on_set_sub_notif(ChannelInfoSubPage::Notifications, w, cx);
                })),
            ))
            .child(panel_row(
                "ch-row-public-admin",
                IconName::Globe,
                crate::tr!(PublicChannel),
                Some(crate::tr!(PublicChannelAdminDesc).into()),
                false,
                false,
                None,
                cx,
                Some(Box::new(move |w, cx| {
                    on_priv(Some(ChannelModal::Privacy), w, cx);
                })),
            ))
            .child(panel_row(
                "ch-row-settings",
                IconName::FilterLines,
                crate::tr!(ChannelSettings),
                None,
                false,
                false,
                None,
                cx,
                Some(Box::new(move |w, cx| {
                    on_set_sub_settings(ChannelInfoSubPage::Settings, w, cx);
                })),
            ))
            .child(panel_row(
                "ch-row-alerts",
                IconName::Info,
                crate::tr!(ChannelAlerts),
                None,
                false,
                false,
                None,
                cx,
                None,
            ))
            .child(Divider::new())
            .child(
                div()
                    .w_full()
                    .px(metrics.space_lg())
                    .pt(metrics.space_md())
                    .pb(metrics.space_xs())
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(metrics.text_small())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted_foreground)
                            .child(format_followers_exact(follower_count)),
                    )
                    .child(
                        svg()
                            .path(IconName::Search.path())
                            .size(icon_sm)
                            .text_color(theme.muted_foreground),
                    ),
            )
            .child(
                div()
                    .id("ch-invite-admins")
                    .w_full()
                    .px(metrics.space_lg())
                    .py(metrics.space_sm())
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.list_hover))
                    .on_click(move |_, w, cx| on_inv(Some(ChannelModal::InviteSelect), w, cx))
                    .flex()
                    .items_center()
                    .gap(metrics.space_md())
                    .child(
                        div()
                            .size(metrics.avatar_header())
                            .rounded_full()
                            .bg(theme.primary)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                svg()
                                    .path(IconName::Plus.path())
                                    .size(icon_md)
                                    .text_color(theme.primary_foreground),
                            ),
                    )
                    .child(
                        div()
                            .text_size(metrics.text_body())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(crate::tr!(InviteAdmins)),
                    ),
            )
            .child(
                div()
                    .id("ch-link-row")
                    .w_full()
                    .px(metrics.space_lg())
                    .py(metrics.space_sm())
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.list_hover))
                    .on_click(move |_, w, cx| {
                        on_set_sub_link(ChannelInfoSubPage::Link, w, cx);
                    })
                    .flex()
                    .items_center()
                    .gap(metrics.space_md())
                    .child(
                        div()
                            .size(metrics.avatar_header())
                            .rounded_full()
                            .bg(theme.primary)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                svg()
                                    .path(IconName::Link.path())
                                    .size(icon_md)
                                    .text_color(theme.primary_foreground),
                            ),
                    )
                    .child(
                        div()
                            .text_size(metrics.text_body())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(crate::tr!(ChannelLink)),
                    ),
            )
            // You (Owner) row
            .child(
                div()
                    .w_full()
                    .px(metrics.space_lg())
                    .py(metrics.space_sm())
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(metrics.space_md())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(metrics.space_md())
                            .child(Avatar::from_name("You").small())
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(metrics.text_body())
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .child("You"),
                                    )
                                    .child(
                                        div()
                                            .text_size(metrics.text_small())
                                            .text_color(theme.muted_foreground)
                                            .child(crate::tr!(OwnerNotVisibleNote)),
                                    ),
                            ),
                    )
                    .when(is_owner, |b| {
                        b.child(
                            div()
                                .px(metrics.space_sm())
                                .py(metrics.space_xxs())
                                .rounded(theme.radius_sm)
                                .bg(theme.primary.opacity(0.16))
                                .text_size(metrics.text_micro())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.primary)
                                .child(crate::tr!(OwnerBadge)),
                        )
                    }),
            )
            .children(admins.into_iter().map(|jid| {
                let name = resolve_contact_name(&jid, cx);
                div()
                    .w_full()
                    .px(metrics.space_lg())
                    .py(metrics.space_sm())
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(metrics.space_md())
                            .child(Avatar::from_name(&name).small())
                            .child(
                                div()
                                    .text_size(metrics.text_body())
                                    .text_color(theme.foreground)
                                    .child(name),
                            ),
                    )
                    .child(
                        div()
                            .px(metrics.space_sm())
                            .py(metrics.space_xxs())
                            .rounded(theme.radius_sm)
                            .bg(theme.elevated)
                            .text_size(metrics.text_micro())
                            .text_color(theme.muted_foreground)
                            .child("Admin"),
                    )
            }))
            .children(pending_invites.into_iter().map(|jid| {
                let name = resolve_contact_name(&jid, cx);
                let on_revoke = cb.on_revoke_invite.clone();
                let jid_r = jid.clone();
                div()
                    .w_full()
                    .px(metrics.space_lg())
                    .py(metrics.space_sm())
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(metrics.space_sm())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(metrics.space_md())
                            .child(Avatar::from_name(&name).small())
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(metrics.text_body())
                                            .text_color(theme.foreground)
                                            .child(name),
                                    )
                                    .child(
                                        div()
                                            .text_size(metrics.text_small())
                                            .text_color(theme.muted_foreground)
                                            .child(crate::tr!(PendingInvite)),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("ch-revoke-{jid}")))
                            .cursor_pointer()
                            .px(metrics.space_sm())
                            .py(metrics.space_xxs())
                            .rounded(theme.radius_sm)
                            .hover(|s| s.bg(theme.list_hover))
                            .on_click(move |_, w, cx| on_revoke(jid_r.clone(), w, cx))
                            .text_size(metrics.text_small())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.danger)
                            .child(crate::tr!(RevokeInvite)),
                    )
            }))
            .child(
                div()
                    .px(metrics.space_lg())
                    .py(metrics.space_sm())
                    .text_size(metrics.text_small())
                    .text_color(theme.muted_foreground)
                    .child(crate::tr!(FollowersCannotViewNote)),
            )
            .child(Divider::new())
            .when(is_owner, |b| {
                b.child(panel_row(
                    "ch-row-transfer",
                    IconName::UserPlus,
                    crate::tr!(TransferOwnership),
                    None,
                    false,
                    true,
                    None,
                    cx,
                    Some(Box::new(move |w, cx| {
                        on_set_sub_transfer(ChannelInfoSubPage::TransferOwnership, w, cx);
                    })),
                ))
                .child(panel_row(
                    "ch-row-delete",
                    IconName::Trash,
                    crate::tr!(DeleteChannel),
                    None,
                    true,
                    false,
                    None,
                    cx,
                    Some(Box::new(move |w, cx| {
                        on_del(Some(ChannelModal::DeleteConfirm), w, cx);
                    })),
                ))
            })
            .child(panel_row(
                "ch-row-report-a",
                IconName::Info,
                crate::tr!(ReportChannel),
                None,
                true,
                false,
                None,
                cx,
                None,
            ))
        })
        .into_any_element()
}

fn insight_card(label: &'static str, value: &'static str, cx: &App) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    div()
        .flex_1()
        .p(metrics.space_md())
        .rounded(theme.radius_md)
        .border_1()
        .border_color(theme.border_subtle)
        .bg(theme.elevated)
        .flex()
        .flex_col()
        .gap(metrics.space_xxs())
        .child(
            div()
                .text_size(metrics.text_heading())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(value),
        )
        .child(
            div()
                .text_size(metrics.text_small())
                .text_color(theme.muted_foreground)
                .child(label),
        )
        .into_any_element()
}

fn render_notifications_page(
    props: &ChannelInfoProps,
    cb: &ChannelInfoCallbacks,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let on_f = cb.on_toggle_follower_alerts.clone();
    let on_a = cb.on_toggle_admin_alerts.clone();

    div()
        .w_full()
        .py(metrics.space_md())
        .flex()
        .flex_col()
        .child(
            div()
                .px(metrics.space_lg())
                .py(metrics.space_sm())
                .text_size(metrics.text_small())
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.muted_foreground)
                .child(crate::tr!(FollowerActivity)),
        )
        .child(
            div()
                .w_full()
                .px(metrics.space_lg())
                .py(metrics.space_md())
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(metrics.text_body())
                        .text_color(theme.foreground)
                        .child(crate::tr!(MuteNotifications)),
                )
                .child(
                    Switch::new("ch-notif-follower", props.follower_alerts_muted)
                        .on_toggle(move |next, w, cx| on_f(next, w, cx)),
                ),
        )
        .child(Divider::new())
        .child(
            div()
                .px(metrics.space_lg())
                .pt(metrics.space_md())
                .pb(metrics.space_sm())
                .text_size(metrics.text_small())
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.muted_foreground)
                .child(crate::tr!(AdminActivity)),
        )
        .child(
            div()
                .w_full()
                .px(metrics.space_lg())
                .py(metrics.space_md())
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(metrics.text_body())
                        .text_color(theme.foreground)
                        .child(crate::tr!(MuteNotifications)),
                )
                .child(
                    Switch::new("ch-notif-admin", props.admin_alerts_muted)
                        .on_toggle(move |next, w, cx| on_a(next, w, cx)),
                ),
        )
        .into_any_element()
}

fn render_settings_page(
    props: &ChannelInfoProps,
    cb: &ChannelInfoCallbacks,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let cur = props.reaction_mode.as_str();
    let options: [(&'static str, String); 3] = [
        ("ALL", crate::tr!(ReactionsAnyEmoji).to_string()),
        (
            "BASIC",
            format!("{} (👍 ❤️ 😂 😮 😢 🙏)", crate::tr!(ReactionsDefaultOnly)),
        ),
        ("NONE", crate::tr!(ReactionsNone).to_string()),
    ];

    div()
        .w_full()
        .py(metrics.space_md())
        .flex()
        .flex_col()
        .child(
            div()
                .px(metrics.space_lg())
                .py(metrics.space_sm())
                .text_size(metrics.text_small())
                .text_color(theme.muted_foreground)
                .child(crate::tr!(WhichReactionsAllowed)),
        )
        .children(options.into_iter().map(|(val, label)| {
            let selected = cur.eq_ignore_ascii_case(val);
            let on_set = cb.on_set_reaction_mode.clone();
            div()
                .id(SharedString::from(format!("ch-react-opt-{val}")))
                .w_full()
                .px(metrics.space_lg())
                .py(metrics.space_md())
                .cursor_pointer()
                .hover(|s| s.bg(theme.list_hover))
                .on_click(move |_, w, cx| on_set(val, w, cx))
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
                            theme.muted_foreground
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(selected, |el| {
                            el.child(
                                div()
                                    .size(metrics.radio_dot())
                                    .rounded_full()
                                    .bg(theme.primary),
                            )
                        }),
                )
                .child(
                    div()
                        .text_size(metrics.text_body())
                        .text_color(theme.foreground)
                        .child(label),
                )
        }))
        .into_any_element()
}

fn render_link_page(
    props: &ChannelInfoProps,
    cb: &ChannelInfoCallbacks,
    invite_link: &str,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let copy_val = invite_link.to_string();
    let on_copy = cb.on_copy_link.clone();
    let on_qr = cb.on_set_modal.clone();
    let avatar = if props.avatar.is_some() {
        Avatar::user_placeholder()
            .small()
            .photo(props.avatar.clone())
    } else {
        Avatar::from_name(&props.display_name).small()
    };

    div()
        .w_full()
        .p(metrics.space_lg())
        .flex()
        .flex_col()
        .gap(metrics.space_md())
        .child(
            div()
                .w_full()
                .p(metrics.space_md())
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border_subtle)
                .bg(theme.elevated)
                .flex()
                .items_center()
                .gap(metrics.space_md())
                .child(avatar)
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
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(props.display_name.clone()),
                        )
                        .child(
                            div()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_size(metrics.text_small())
                                .text_color(theme.primary)
                                .child(invite_link.to_string()),
                        ),
                ),
        )
        .child(
            div()
                .text_size(metrics.text_small())
                .text_color(theme.muted_foreground)
                .child(crate::tr!(ChannelLinkNote)),
        )
        .child(Divider::new())
        .child(panel_row(
            "ch-link-send",
            IconName::Forward,
            crate::tr!(SendLinkViaWhatsapp),
            None,
            false,
            false,
            None,
            cx,
            None,
        ))
        .child(panel_row(
            "ch-link-copy",
            IconName::Copy,
            crate::tr!(CopyLink),
            None,
            false,
            false,
            None,
            cx,
            Some(Box::new(move |w, cx| on_copy(copy_val.clone(), w, cx))),
        ))
        .child(panel_row(
            "ch-link-qr",
            IconName::QrCode,
            crate::tr!(QrCodeLabel),
            None,
            false,
            false,
            None,
            cx,
            Some(Box::new(move |w, cx| {
                on_qr(Some(ChannelModal::QrCode), w, cx);
            })),
        ))
        .into_any_element()
}

fn render_transfer_page(
    props: &ChannelInfoProps,
    cb: &ChannelInfoCallbacks,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let q = props.transfer_search_input.read(cx).value().to_lowercase();
    let admins: Vec<(String, String)> = props
        .admin_info
        .as_ref()
        .map(|i| i.admins.as_slice())
        .unwrap_or(&[])
        .iter()
        .map(|j| (j.clone(), resolve_contact_name(j, cx)))
        .filter(|(_, name)| q.is_empty() || name.to_lowercase().contains(&q))
        .collect();
    let on_inv = cb.on_set_modal.clone();

    div()
        .w_full()
        .p(metrics.space_lg())
        .flex()
        .flex_col()
        .gap(metrics.space_lg())
        .child(
            TextInput::new("ch-transfer-search", props.transfer_search_input.clone())
                .pill()
                .leading_icon(IconName::Search),
        )
        .child(if admins.is_empty() {
            div()
                .py(metrics.space_xxl())
                .flex()
                .flex_col()
                .items_center()
                .gap(metrics.space_md())
                .child(
                    div()
                        .text_size(metrics.text_body())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .text_center()
                        .child(crate::tr!(NoAdminsForTransfer)),
                )
                .child(
                    div()
                        .id("ch-transfer-invite-cta")
                        .cursor_pointer()
                        .text_size(metrics.text_body())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.primary)
                        .on_click(move |_, w, cx| {
                            on_inv(Some(ChannelModal::InviteSelect), w, cx);
                        })
                        .child(crate::tr!(InviteAdmins)),
                )
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .gap(metrics.space_xs())
                .child(
                    div()
                        .text_size(metrics.text_small())
                        .text_color(theme.muted_foreground)
                        .child("Admins"),
                )
                .children(admins.into_iter().map(|(jid, name)| {
                    div()
                        .id(SharedString::from(format!("ch-transfer-adm-{jid}")))
                        .w_full()
                        .p(metrics.space_sm())
                        .rounded(theme.radius_md)
                        .hover(|s| s.bg(theme.list_hover))
                        .flex()
                        .items_center()
                        .gap(metrics.space_md())
                        .child(Avatar::from_name(&name).small())
                        .child(
                            div()
                                .text_size(metrics.text_body())
                                .text_color(theme.foreground)
                                .child(name),
                        )
                }))
                .into_any_element()
        })
        .into_any_element()
}

fn render_modal(
    modal: &ChannelModal,
    props: &ChannelInfoProps,
    cb: &ChannelInfoCallbacks,
    invite_link: &str,
    window: &Window,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let viewport = window.viewport_size();
    let icon_md = Pixels::from(f32::from(metrics.space_xl()).round());
    let on_close_bg = cb.on_set_modal.clone();
    let on_close_btn = cb.on_set_modal.clone();

    let card: gpui::AnyElement = match modal {
        ChannelModal::Privacy => div()
            .id("ch-modal-privacy")
            .w(stores::LayoutMode::clamp_extent(
                metrics.modal_min_width() * 0.72,
                viewport.width,
                metrics,
            ))
            .max_h(stores::LayoutMode::clamp_extent(
                viewport.height,
                viewport.height,
                metrics,
            ))
            .overflow_y_scroll()
            .p(metrics.space_xl())
            .rounded(theme.radius_lg)
            .bg(theme.elevated)
            .border_1()
            .border_color(theme.border)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .gap(metrics.space_lg())
            .child(
                div()
                    .text_size(metrics.text_title())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .text_center()
                    .child(crate::tr!(AddedPrivacyTitle)),
            )
            .child(privacy_bullet(
                IconName::BellOff,
                crate::tr!(NotVisibleToFollowers),
                crate::tr!(NotVisibleToFollowersDesc),
                cx,
            ))
            .child(privacy_bullet(
                IconName::Shield,
                crate::tr!(PhoneProtected),
                crate::tr!(PhoneProtectedDesc),
                cx,
            ))
            .child(privacy_bullet(
                IconName::User,
                crate::tr!(AdminsSeeProfileName),
                crate::tr!(AdminsSeeProfileNameDesc),
                cx,
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(metrics.space_sm())
                    .child(Button::new("ch-priv-learn", crate::tr!(LearnMore)).ghost())
                    .child(
                        Button::new("ch-priv-ok", crate::tr!(OkLabel))
                            .primary()
                            .on_click(move |w, cx| on_close_btn(None, w, cx)),
                    ),
            )
            .into_any_element(),
        ChannelModal::QrCode => {
            let qr_img = stores::session(cx)
                .read(cx)
                .client_arc()
                .and(crate::stores::session::generate_qr_png(invite_link))
                .map(|bytes| Arc::new(Image::from_bytes(ImageFormat::Png, bytes)));
            let copy_val = invite_link.to_string();
            let on_copy = cb.on_copy_link.clone();
            div()
                .id("ch-modal-qr")
                .max_h(stores::LayoutMode::clamp_extent(
                    viewport.height,
                    viewport.height,
                    metrics,
                ))
                .overflow_y_scroll()
                .p(metrics.space_xl())
                .rounded(theme.radius_lg)
                .bg(theme.elevated)
                .border_1()
                .border_color(theme.border)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .flex()
                .flex_col()
                .items_center()
                .gap(metrics.space_md())
                .child(
                    div()
                        .text_size(metrics.text_heading())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(props.display_name.clone()),
                )
                .child(QrFrame::new(qr_img, crate::tr!(QrCodeLabel)).size(
                    stores::LayoutMode::clamp_extent(
                        metrics.qr_size() + metrics.space_xl() * 2.0,
                        viewport.width,
                        metrics,
                    ) - metrics.space_xl() * 2.0,
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(metrics.space_sm())
                        .child(
                            Button::new("ch-qr-copy", crate::tr!(CopyLink))
                                .secondary()
                                .on_click(move |w, cx| on_copy(copy_val.clone(), w, cx)),
                        )
                        .child(
                            Button::new("ch-qr-close", crate::tr!(OkLabel))
                                .primary()
                                .on_click(move |w, cx| on_close_btn(None, w, cx)),
                        ),
                )
                .into_any_element()
        }
        ChannelModal::DeleteConfirm => {
            let on_del = cb.on_delete_channel.clone();
            div()
                .id("ch-modal-delete")
                .w(stores::LayoutMode::clamp_extent(
                    metrics.modal_min_width() * 0.68,
                    viewport.width,
                    metrics,
                ))
                .max_h(stores::LayoutMode::clamp_extent(
                    viewport.height,
                    viewport.height,
                    metrics,
                ))
                .overflow_y_scroll()
                .p(metrics.space_xl())
                .rounded(theme.radius_lg)
                .bg(theme.elevated)
                .border_1()
                .border_color(theme.border)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .flex()
                .flex_col()
                .gap(metrics.space_md())
                .child(
                    div()
                        .text_size(metrics.text_heading())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(crate::tr!(DeleteChannel)),
                )
                .child(
                    div()
                        .text_size(metrics.text_body())
                        .text_color(theme.muted_foreground)
                        .child(crate::tr!(DeleteChannelConfirm)),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(metrics.space_sm())
                        .child(
                            Button::new("ch-del-cancel", crate::tr!(CancelLabel))
                                .ghost()
                                .on_click(move |w, cx| on_close_btn(None, w, cx)),
                        )
                        .child(
                            Button::new("ch-del-confirm", crate::tr!(ConfirmLabel))
                                .danger()
                                .on_click(move |w, cx| on_del(w, cx)),
                        ),
                )
                .into_any_element()
        }
        ChannelModal::InviteSelect => {
            let q = props.invite_search_input.read(cx).value().to_lowercase();
            let (own_jid, own_lid) = {
                let s = stores::session(cx);
                let st = s.read(cx);
                (
                    st.account().and_then(|a| a.jid.clone()),
                    st.account().and_then(|a| a.lid.clone()),
                )
            };
            let contacts: Vec<(String, String)> = stores::chats(cx)
                .read(cx)
                .contacts_for_new_chat(own_lid.as_deref(), own_jid.as_deref(), &q)
                .into_iter()
                .map(|c| {
                    let name = stores::chats(cx).read(cx).display_name_for(
                        &c,
                        own_jid.as_deref(),
                        own_lid.as_deref(),
                    );
                    (c.jid.clone(), name)
                })
                .collect();
            let sel_count = props.invite_selected.len();
            let on_next = cb.on_set_modal.clone();
            div()
                .id("ch-modal-invite-select")
                .w(stores::LayoutMode::clamp_extent(
                    metrics.modal_min_width() * 0.72,
                    viewport.width,
                    metrics,
                ))
                .max_h(Pixels::from(f32::from(viewport.height) * 0.78))
                .p(metrics.space_lg())
                .rounded(theme.radius_lg)
                .bg(theme.elevated)
                .border_1()
                .border_color(theme.border)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .flex()
                .flex_col()
                .gap(metrics.space_md())
                .child(
                    div().flex().items_center().justify_between().child(
                        div()
                            .flex()
                            .items_center()
                            .gap(metrics.space_sm())
                            .child(
                                IconButton::new("ch-inv-close", IconName::X)
                                    .circular()
                                    .on_click(move |w, cx| on_close_btn(None, w, cx)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(metrics.text_heading())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.foreground)
                                            .child(crate::tr!(InviteAdmins)),
                                    )
                                    .child(
                                        div()
                                            .text_size(metrics.text_small())
                                            .text_color(theme.muted_foreground)
                                            .child(format!("{sel_count} of 16 selected")),
                                    ),
                            ),
                    ),
                )
                .child(
                    TextInput::new("ch-inv-search", props.invite_search_input.clone())
                        .pill()
                        .leading_icon(IconName::Search),
                )
                .child(
                    div()
                        .id("ch-inv-contacts-scroll")
                        .flex_1()
                        .min_h(Pixels::ZERO)
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap(metrics.space_xxs())
                        .children(contacts.into_iter().map(|(jid, name)| {
                            let is_sel = props.invite_selected.contains(&jid);
                            let on_tog = cb.on_toggle_invite_jid.clone();
                            let jid_c = jid.clone();
                            div()
                                .id(SharedString::from(format!("ch-inv-row-{jid}")))
                                .w_full()
                                .px(metrics.space_sm())
                                .py(metrics.space_sm())
                                .rounded(theme.radius_md)
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.list_hover))
                                .on_click(move |_, w, cx| on_tog(jid_c.clone(), w, cx))
                                .flex()
                                .items_center()
                                .gap(metrics.space_md())
                                .child(
                                    div()
                                        .size(metrics.checkbox_size())
                                        .rounded(theme.radius_sm)
                                        .border_2()
                                        .border_color(if is_sel {
                                            theme.primary
                                        } else {
                                            theme.muted_foreground
                                        })
                                        .bg(if is_sel { theme.primary } else { theme.surface })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .when(is_sel, |el| {
                                            el.child(
                                                svg()
                                                    .path(IconName::Check.path())
                                                    .size(metrics.icon_micro())
                                                    .text_color(theme.primary_foreground),
                                            )
                                        }),
                                )
                                .child(Avatar::from_name(&name).small())
                                .child(
                                    div()
                                        .text_size(metrics.text_body())
                                        .text_color(theme.foreground)
                                        .child(name),
                                )
                        })),
                )
                .child(
                    div().flex().justify_end().child(
                        Button::new("ch-inv-next", crate::tr!(OkLabel))
                            .primary()
                            .when(sel_count > 0, |b| {
                                b.on_click(move |w, cx| {
                                    on_next(Some(ChannelModal::InviteConfirm), w, cx);
                                })
                            }),
                    ),
                )
                .into_any_element()
        }
        ChannelModal::InviteConfirm => {
            let first_name = props
                .invite_selected
                .iter()
                .next()
                .map(|j| resolve_contact_name(j, cx))
                .unwrap_or_else(|| "contact".to_string());
            let on_send = cb.on_send_invites.clone();
            let avatar = if props.avatar.is_some() {
                Avatar::user_placeholder()
                    .small()
                    .photo(props.avatar.clone())
            } else {
                Avatar::from_name(&props.display_name).small()
            };

            div()
                .id("ch-modal-invite-confirm")
                .w(stores::LayoutMode::clamp_extent(
                    metrics.modal_min_width() * 0.72,
                    viewport.width,
                    metrics,
                ))
                .max_h(stores::LayoutMode::clamp_extent(
                    viewport.height,
                    viewport.height,
                    metrics,
                ))
                .overflow_y_scroll()
                .p(metrics.space_lg())
                .rounded(theme.radius_lg)
                .bg(theme.elevated)
                .border_1()
                .border_color(theme.border)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .flex()
                .flex_col()
                .gap(metrics.space_md())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(metrics.space_sm())
                        .child(
                            IconButton::new("ch-invc-close", IconName::X)
                                .circular()
                                .on_click(move |w, cx| on_close_btn(None, w, cx)),
                        )
                        .child(
                            div()
                                .text_size(metrics.text_heading())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(format!("Invite {first_name} as admin?")),
                        ),
                )
                .child(
                    TextInput::new("ch-invc-caption", props.invite_caption_input.clone())
                        .underline(),
                )
                .child(
                    div()
                        .p(metrics.space_md())
                        .rounded(theme.radius_md)
                        .bg(theme.surface)
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(metrics.space_md())
                                .child(avatar)
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .text_size(metrics.text_body())
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.foreground)
                                                .child(props.display_name.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_size(metrics.text_small())
                                                .text_color(theme.muted_foreground)
                                                .child(crate::tr!(ChannelAdminInvite)),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .id("ch-invc-send")
                                .size(metrics.media_control())
                                .rounded_full()
                                .bg(theme.primary)
                                .cursor_pointer()
                                .on_click(move |_, w, cx| on_send(w, cx))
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
                .into_any_element()
        }
    };

    deferred(
        anchored()
            .position(point(Pixels::ZERO, Pixels::ZERO))
            .child(
                div()
                    .id("ch-modal-backdrop")
                    .w(viewport.width)
                    .h(viewport.height)
                    .bg(theme.background.opacity(0.65))
                    .occlude()
                    .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                        on_close_bg(None, w, cx);
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(metrics.space_lg())
                    .child(card),
            ),
    )
    .with_priority(35)
    .into_any_element()
}

fn privacy_bullet(
    icon: IconName,
    title: &'static str,
    desc: &'static str,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    div()
        .w_full()
        .flex()
        .items_start()
        .gap(metrics.space_md())
        .child(
            svg()
                .path(icon.path())
                .size(Pixels::from(f32::from(metrics.space_xl()).round()))
                .flex_shrink_0()
                .text_color(theme.primary),
        )
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(metrics.space_xxs())
                .child(
                    div()
                        .text_size(metrics.text_body())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(metrics.text_small())
                        .text_color(theme.muted_foreground)
                        .child(desc),
                ),
        )
        .into_any_element()
}

fn resolve_contact_name(jid: &str, cx: &App) -> String {
    let (own_jid, own_lid) = {
        let s = stores::session(cx);
        let st = s.read(cx);
        (
            st.account().and_then(|a| a.jid.clone()),
            st.account().and_then(|a| a.lid.clone()),
        )
    };
    stores::chats(cx)
        .read(cx)
        .sender_display_name(jid, None, false, own_jid.as_deref(), own_lid.as_deref())
        .0
}
