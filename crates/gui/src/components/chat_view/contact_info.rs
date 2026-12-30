//! WhatsApp-style `Contact info` and `Edit contact` panel.
//!
//! Renders four contact variants cleanly using pure `cx.theme()` / `Metrics` tokens:
//! - Self-chat (`@username (You)` / phone / media previews / settings / actions)
//! - Business account (banner + `Message / Add / Share` + `This is a business account.` / `Open now`)
//! - Saved contact (pencil edit button + `Voice / Video / Search` + settings + common groups + actions)
//! - Unsaved participant (`Message / Add / Share` + `About and phone number` + common groups + actions)

use std::rc::Rc;

use gpui::{
    App, Entity, FontWeight, ImageSource, InteractiveElement as _, IntoElement, ObjectFit,
    ParentElement as _, Pixels, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, StyledImage as _, Window, div, img, prelude::FluentBuilder as _, svg,
};
use oxidezap_core::{ChatInfo, SharedMediaItem};

use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::{
    Avatar, CustomScrollbar, Divider, IconButton, IconName, Switch, TextInput, TextInputState,
};

pub struct ContactInfoProps {
    pub jid: String,
    pub display_name: String,
    pub phone_display: Option<String>,
    pub avatar: Option<ImageSource>,
    pub is_self: bool,
    pub is_bot: bool,
    pub is_saved_contact: bool,
    pub is_business: bool,
    pub is_favorite: bool,
    pub has_list: bool,
    pub ephemeral_label: String,
    pub info: Option<ChatInfo>,
    pub shared_media: Vec<SharedMediaItem>,
    pub shared_media_images: Vec<Option<ImageSource>>,
    pub edit_mode: bool,
    pub edit_first_name: Entity<TextInputState>,
    pub edit_last_name: Entity<TextInputState>,
    pub edit_phone: Entity<TextInputState>,
    pub edit_sync_to_phone: bool,
    pub scroll: ScrollHandle,
}

pub struct ContactInfoCallbacks {
    pub on_close: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_enter_edit: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_exit_edit: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_save_edit: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_toggle_sync_phone: Rc<dyn Fn(bool, &mut Window, &mut App)>,
    pub on_copy_phone: Rc<dyn Fn(String, &mut Window, &mut App)>,
    pub on_open_message: Rc<dyn Fn(String, &mut Window, &mut App)>,
    pub on_open_search: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_open_starred: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_open_media_modal: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_toggle_favorite: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_open_group: Rc<dyn Fn(String, &mut Window, &mut App)>,
    pub on_clear_chat: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_delete_chat: Rc<dyn Fn(&mut Window, &mut App)>,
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

fn info_row(
    id: impl Into<SharedString>,
    icon: IconName,
    title: impl Into<SharedString>,
    subtitle: Option<SharedString>,
    danger: bool,
    cx: &App,
    on_click: Option<Box<dyn Fn(&mut Window, &mut App) + 'static>>,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let icon_sz = Pixels::from(f32::from(metrics.space_xl()).round());
    let fg = if danger {
        theme.danger
    } else {
        theme.foreground
    };
    let hover_bg = theme.list_hover;

    div()
        .id(id.into())
        .w_full()
        .flex_shrink_0()
        .px(metrics.space_lg())
        .py(metrics.space_md())
        .when(on_click.is_some(), |el| {
            el.cursor_pointer().hover(move |s| s.bg(hover_bg))
        })
        .when_some(on_click, |el, handler| {
            el.on_click(move |_, w, cx| handler(w, cx))
        })
        .flex()
        .items_center()
        .gap(metrics.space_lg())
        .child(
            svg()
                .path(icon.path())
                .size(icon_sz)
                .flex_shrink_0()
                .text_color(if danger {
                    theme.danger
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
                        .font_weight(FontWeight::MEDIUM)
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
        )
        .into_any_element()
}

pub fn render_contact_info_panel(
    props: ContactInfoProps,
    cb: ContactInfoCallbacks,
    cx: &App,
) -> impl IntoElement + use<> {
    if props.edit_mode {
        return render_edit_contact(props, cb, cx).into_any_element();
    }

    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());
    let icon_md = Pixels::from(f32::from(metrics.space_xl()).round());
    let hero_av_size = metrics.avatar_call() + metrics.space_xxl();

    let on_close = cb.on_close.clone();
    let on_edit = cb.on_enter_edit.clone();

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
        .justify_between()
        .gap(metrics.space_sm())
        .child(
            div()
                .flex()
                .items_center()
                .gap(metrics.space_sm())
                .child(
                    IconButton::new("contact-info-back", IconName::ArrowLeft)
                        .circular()
                        .on_click(move |w, cx| on_close(w, cx)),
                )
                .child(
                    div()
                        .text_size(metrics.text_strong())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(crate::tr!(ContactInfo)),
                ),
        )
        .when(
            props.is_saved_contact && !props.is_self && !props.is_bot,
            |el| {
                el.child(
                    IconButton::new("contact-info-edit-btn", IconName::Edit)
                        .circular()
                        .on_click(move |w, cx| on_edit(w, cx)),
                )
            },
        );

    // Hero avatar + name + phone + action buttons
    let hero_avatar = if let Some(src) = props.avatar.clone() {
        div()
            .size(hero_av_size)
            .flex_shrink_0()
            .rounded_full()
            .overflow_hidden()
            .bg(theme.elevated)
            .child(img(src).size_full().object_fit(ObjectFit::Cover))
            .into_any_element()
    } else {
        div()
            .size(hero_av_size)
            .flex_shrink_0()
            .rounded_full()
            .bg(theme.elevated)
            .flex()
            .items_center()
            .justify_center()
            .child(
                svg()
                    .path(IconName::User.path())
                    .size(metrics.avatar_header())
                    .text_color(theme.muted_foreground),
            )
            .into_any_element()
    };

    let phone_for_copy = props.phone_display.clone();
    let on_copy_hero = cb.on_copy_phone.clone();
    let title_text = if props.is_self {
        format!("{} (You)", props.display_name)
    } else {
        props.display_name.clone()
    };

    let action_row = if props.is_self {
        None
    } else if props.is_bot {
        let on_search = cb.on_open_search.clone();
        Some(
            div()
                .pt(metrics.space_md())
                .flex()
                .items_center()
                .justify_center()
                .gap(metrics.space_xl())
                .child(action_circle(
                    "ci-act-search",
                    IconName::Search,
                    crate::tr!(Search),
                    cx,
                    move |w, cx| on_search(w, cx),
                ))
                .into_any_element(),
        )
    } else if props.is_saved_contact {
        let voice = props.jid.clone();
        let video = props.jid.clone();
        let on_search = cb.on_open_search.clone();
        Some(
            div()
                .pt(metrics.space_md())
                .flex()
                .items_center()
                .justify_center()
                .gap(metrics.space_xl())
                .child(action_circle(
                    "ci-act-voice",
                    IconName::Phone,
                    crate::tr!(VoiceLabel),
                    cx,
                    move |_, cx| {
                        crate::hooks::daemon_sync::start_call(&voice, false, cx);
                    },
                ))
                .child(action_circle(
                    "ci-act-video",
                    IconName::Video,
                    crate::tr!(Video),
                    cx,
                    move |_, cx| {
                        crate::hooks::daemon_sync::start_call(&video, true, cx);
                    },
                ))
                .child(action_circle(
                    "ci-act-search",
                    IconName::Search,
                    crate::tr!(Search),
                    cx,
                    move |w, cx| on_search(w, cx),
                ))
                .into_any_element(),
        )
    } else {
        let on_msg = cb.on_open_message.clone();
        let target_jid = props.jid.clone();
        let on_add = cb.on_enter_edit.clone();
        let on_share = cb.on_copy_phone.clone();
        let share_phone = props.phone_display.clone().unwrap_or_default();
        Some(
            div()
                .pt(metrics.space_md())
                .flex()
                .items_center()
                .justify_center()
                .gap(metrics.space_xl())
                .child(action_circle(
                    "ci-act-message",
                    IconName::MessageSquare,
                    crate::tr!(MessageAction),
                    cx,
                    move |w, cx| on_msg(target_jid.clone(), w, cx),
                ))
                .child(action_circle(
                    "ci-act-add",
                    IconName::UserPlus,
                    crate::tr!(AddLabel),
                    cx,
                    move |w, cx| on_add(w, cx),
                ))
                .child(action_circle(
                    "ci-act-share",
                    IconName::Forward,
                    crate::tr!(ShareLabel),
                    cx,
                    move |w, cx| {
                        if !share_phone.is_empty() {
                            on_share(share_phone.clone(), w, cx);
                        }
                    },
                ))
                .into_any_element(),
        )
    };

    let hero = div()
        .w_full()
        .flex_shrink_0()
        .py(metrics.space_xl())
        .px(metrics.space_lg())
        .flex()
        .flex_col()
        .items_center()
        .gap(metrics.space_sm())
        .child(hero_avatar)
        .child(
            div()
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
                        .child(title_text),
                )
                .when(props.is_bot, |el| {
                    el.child(
                        svg()
                            .path(IconName::VerifiedBadge.path())
                            .size(icon_md)
                            .flex_shrink_0()
                            .text_color(theme.ring),
                    )
                }),
        )
        .when(!props.is_self && !props.is_bot, |el| {
            el.when_some(phone_for_copy.clone(), |col, phone| {
                let phone_copy = phone.clone();
                let on_copy = on_copy_hero.clone();
                col.child(
                    div()
                        .id("ci-hero-phone")
                        .cursor_pointer()
                        .hover(|s| s.underline())
                        .on_click(move |_, w, cx| on_copy(phone_copy.clone(), w, cx))
                        .text_size(metrics.text_body())
                        .text_color(theme.muted_foreground)
                        .child(phone),
                )
            })
        })
        .when(props.is_business && !props.is_self && !props.is_bot, |el| {
            el.child(
                div()
                    .text_size(metrics.text_small())
                    .text_color(theme.primary)
                    .font_weight(FontWeight::MEDIUM)
                    .child(crate::tr!(Open24Hours)),
            )
        })
        .when_some(action_row, |el, row| el.child(row));

    let self_phone_block = (props.is_self && props.phone_display.is_some()).then(|| {
        let phone = props.phone_display.clone().unwrap_or_default();
        let phone_copy = phone.clone();
        let on_copy = cb.on_copy_phone.clone();
        div()
            .w_full()
            .flex_shrink_0()
            .px(metrics.space_lg())
            .pb(metrics.space_md())
            .flex()
            .flex_col()
            .gap(metrics.space_xxs())
            .child(
                div()
                    .text_size(metrics.text_small())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted_foreground)
                    .child(crate::tr!(PhoneNumber)),
            )
            .child(
                div()
                    .id("ci-self-phone")
                    .cursor_pointer()
                    .hover(|s| s.underline())
                    .on_click(move |_, w, cx| on_copy(phone_copy.clone(), w, cx))
                    .text_size(metrics.text_body())
                    .text_color(theme.foreground)
                    .child(phone),
            )
    });

    let business_section = (props.is_business && !props.is_self && !props.is_bot).then(|| {
        div()
            .w_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .child(Divider::new())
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
                            .child(crate::tr!(ThisIsABusinessAccount)),
                    )
                    .child(
                        svg()
                            .path(IconName::Info.path())
                            .size(icon_md)
                            .text_color(theme.primary),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .px(metrics.space_lg())
                    .pb(metrics.space_md())
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(metrics.text_body())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.primary)
                            .child(crate::tr!(OpenNow)),
                    )
                    .child(
                        div()
                            .text_size(metrics.text_small())
                            .text_color(theme.muted_foreground)
                            .child(crate::tr!(Open24Hours)),
                    ),
            )
    });

    // Media, links and docs section + up to 3 preview tiles
    let media_count = props.shared_media.len();
    let on_open_media = cb.on_open_media_modal.clone();
    let preview_tiles: Vec<gpui::AnyElement> = props
        .shared_media
        .iter()
        .take(3)
        .enumerate()
        .map(|(idx, item)| {
            let img_opt = props.shared_media_images.get(idx).cloned().flatten();
            let tile_icon = match item.kind.as_str() {
                "video" => IconName::Film,
                "document" => IconName::FileText,
                _ => IconName::Image,
            };
            div()
                .flex_1()
                .h(metrics.thumb_preview() + metrics.space_md())
                .rounded(theme.radius_md)
                .overflow_hidden()
                .bg(theme.inset)
                .border_1()
                .border_color(theme.border_subtle)
                .flex()
                .items_center()
                .justify_center()
                .child(if let Some(src) = img_opt {
                    img(src)
                        .size_full()
                        .object_fit(ObjectFit::Cover)
                        .into_any_element()
                } else {
                    svg()
                        .path(tile_icon.path())
                        .size(icon_md)
                        .text_color(theme.muted_foreground)
                        .into_any_element()
                })
                .into_any_element()
        })
        .collect();

    let media_section = div()
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .child(Divider::new())
        .child(
            div()
                .id("ci-media-row")
                .w_full()
                .px(metrics.space_lg())
                .py(metrics.space_md())
                .cursor_pointer()
                .hover(|s| s.bg(theme.list_hover))
                .on_click(move |_, w, cx| on_open_media(w, cx))
                .flex()
                .items_center()
                .justify_between()
                .gap(metrics.space_md())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(metrics.space_lg())
                        .child(
                            svg()
                                .path(IconName::Image.path())
                                .size(icon_md)
                                .text_color(theme.muted_foreground),
                        )
                        .child(
                            div()
                                .text_size(metrics.text_body())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child(crate::tr!(MediaLinksAndDocs)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(metrics.space_xs())
                        .child(
                            div()
                                .text_size(metrics.text_small())
                                .text_color(theme.muted_foreground)
                                .child(media_count.to_string()),
                        )
                        .child(
                            svg()
                                .path(IconName::ChevronRight.path())
                                .size(icon_sm)
                                .text_color(theme.muted_foreground),
                        ),
                ),
        )
        .when(!preview_tiles.is_empty(), |el| {
            el.child(
                div()
                    .w_full()
                    .px(metrics.space_lg())
                    .pb(metrics.space_md())
                    .flex()
                    .gap(metrics.space_sm())
                    .children(preview_tiles),
            )
        });

    let about_and_phone = (!props.is_self).then(|| {
        let about = props
            .info
            .as_ref()
            .and_then(|i| i.about.clone())
            .filter(|a| !a.trim().is_empty());
        let phone = props.phone_display.clone();
        let on_copy = cb.on_copy_phone.clone();
        div()
            .w_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .child(Divider::new())
            .child(
                div()
                    .w_full()
                    .px(metrics.space_lg())
                    .py(metrics.space_md())
                    .flex()
                    .flex_col()
                    .gap(metrics.space_xs())
                    .child(
                        div()
                            .text_size(metrics.text_small())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted_foreground)
                            .child(crate::tr!(AboutAndPhoneNumber)),
                    )
                    .when_some(about, |el, a| {
                        el.child(
                            div()
                                .text_size(metrics.text_body())
                                .text_color(theme.foreground)
                                .child(a),
                        )
                    })
                    .when_some(phone, |el, p| {
                        let p_copy = p.clone();
                        el.child(
                            div()
                                .id("ci-about-phone")
                                .cursor_pointer()
                                .hover(|s| s.underline())
                                .on_click(move |_, w, cx| on_copy(p_copy.clone(), w, cx))
                                .text_size(metrics.text_body())
                                .text_color(theme.foreground)
                                .child(p),
                        )
                    }),
            )
    });

    let common_groups = props
        .info
        .as_ref()
        .map(|i| i.common_groups.as_slice())
        .unwrap_or(&[]);
    let common_groups_section = (!props.is_self && !common_groups.is_empty()).then(|| {
        let heading = if common_groups.len() == 1 {
            "1 group in common".to_string()
        } else {
            format!("{} groups in common", common_groups.len())
        };
        let rows: Vec<gpui::AnyElement> = common_groups
            .iter()
            .map(|g| {
                let g_jid = g.jid.clone();
                let on_open = cb.on_open_group.clone();
                let members_label = g
                    .participant_count
                    .map(|n| format!("{n} members"))
                    .unwrap_or_default();
                div()
                    .id(SharedString::from(format!("ci-grp-{}", g.jid)))
                    .w_full()
                    .px(metrics.space_lg())
                    .py(metrics.space_sm())
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.list_hover))
                    .on_click(move |_, w, cx| on_open(g_jid.clone(), w, cx))
                    .flex()
                    .items_center()
                    .gap(metrics.space_md())
                    .child(Avatar::from_name(&g.name).group().small())
                    .child(
                        div()
                            .flex_1()
                            .min_w(Pixels::ZERO)
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_size(metrics.text_body())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child(g.name.clone()),
                            )
                            .when(!members_label.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(metrics.text_small())
                                        .text_color(theme.muted_foreground)
                                        .child(members_label),
                                )
                            }),
                    )
                    .into_any_element()
            })
            .collect();

        div()
            .w_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .child(Divider::new())
            .child(
                div()
                    .px(metrics.space_lg())
                    .pt(metrics.space_md())
                    .pb(metrics.space_xs())
                    .text_size(metrics.text_small())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted_foreground)
                    .child(heading),
            )
            .children(rows)
    });

    let target_label = if props.is_saved_contact {
        props.display_name.clone()
    } else {
        props
            .phone_display
            .clone()
            .unwrap_or_else(|| props.display_name.clone())
    };
    let on_starred = cb.on_open_starred.clone();
    let on_fav = cb.on_toggle_favorite.clone();
    let on_clear = cb.on_clear_chat.clone();
    let on_delete = cb.on_delete_chat.clone();
    let fav_label = if props.is_favorite {
        crate::tr!(RemoveFromFavourites)
    } else {
        crate::tr!(AddToFavourites)
    };
    let list_label = if props.has_list {
        crate::tr!(ChangeList)
    } else {
        crate::tr!(AddToList)
    };
    let report_label = if props.is_business {
        crate::tr!(ReportBusiness).to_string()
    } else {
        format!("{} {target_label}", crate::tr!(ReportPrefix))
    };

    div()
        .id("contact-info-panel")
        .size_full()
        .bg(theme.surface)
        .border_l_1()
        .border_color(theme.border_subtle)
        .flex()
        .flex_col()
        .child(header)
        .child(
            div()
                .relative()
                .flex_1()
                .min_h(Pixels::ZERO)
                .w_full()
                .child(
                    div()
                        .id("contact-info-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&props.scroll)
                        .flex()
                        .flex_col()
                        .pb(metrics.space_xxl())
                        .child(hero)
                        .when_some(self_phone_block, |el, b| el.child(b))
                        .when_some(business_section, |el, b| el.child(b))
                        .child(media_section)
                        .child(Divider::new())
                        .child(info_row(
                            "ci-row-starred",
                            IconName::Star,
                            crate::tr!(StarredMessages),
                            None,
                            false,
                            cx,
                            Some(Box::new(move |w, cx| on_starred(w, cx))),
                        ))
                        .child(info_row(
                            "ci-row-notif",
                            IconName::BellOff,
                            crate::tr!(NotificationSettings),
                            None,
                            false,
                            cx,
                            None,
                        ))
                        .child(info_row(
                            "ci-row-disappearing",
                            IconName::Clock,
                            crate::tr!(DisappearingMessages),
                            Some(SharedString::from(props.ephemeral_label)),
                            false,
                            cx,
                            None,
                        ))
                        .child(info_row(
                            "ci-row-restricted",
                            IconName::Shield,
                            crate::tr!(RestrictedChat),
                            Some(SharedString::from(crate::tr!(DisappearingOff))),
                            false,
                            cx,
                            None,
                        ))
                        .child(info_row(
                            "ci-row-theme",
                            IconName::Image,
                            crate::tr!(ChatTheme),
                            None,
                            false,
                            cx,
                            None,
                        ))
                        .child(info_row(
                            "ci-row-encryption",
                            IconName::Lock,
                            crate::tr!(EncryptionTitle),
                            Some(SharedString::from(crate::tr!(EncryptionDesc))),
                            false,
                            cx,
                            None,
                        ))
                        .when_some(about_and_phone, |el, b| el.child(b))
                        .when_some(common_groups_section, |el, b| el.child(b))
                        .child(Divider::new())
                        .child(info_row(
                            "ci-row-fav",
                            IconName::Heart,
                            fav_label,
                            None,
                            false,
                            cx,
                            Some(Box::new(move |w, cx| on_fav(w, cx))),
                        ))
                        .child(info_row(
                            "ci-row-list",
                            IconName::ListPlus,
                            list_label,
                            None,
                            false,
                            cx,
                            None,
                        ))
                        .child(info_row(
                            "ci-row-export",
                            IconName::FileText,
                            crate::tr!(ExportChat),
                            None,
                            false,
                            cx,
                            None,
                        ))
                        .child(info_row(
                            "ci-row-clear",
                            IconName::MinusCircle,
                            crate::tr!(ClearChat),
                            None,
                            true,
                            cx,
                            Some(Box::new(move |w, cx| on_clear(w, cx))),
                        ))
                        .when(!props.is_self, |el| {
                            el.child(info_row(
                                "ci-row-block",
                                IconName::MinusCircle,
                                format!("{} {target_label}", crate::tr!(BlockPrefix)),
                                None,
                                true,
                                cx,
                                None,
                            ))
                            .child(info_row(
                                "ci-row-report",
                                IconName::Info,
                                report_label,
                                None,
                                true,
                                cx,
                                None,
                            ))
                        })
                        .when(props.is_self || props.is_saved_contact, |el| {
                            el.child(info_row(
                                "ci-row-delete",
                                IconName::Trash,
                                crate::tr!(DeleteChat),
                                None,
                                true,
                                cx,
                                Some(Box::new(move |w, cx| on_delete(w, cx))),
                            ))
                        }),
                )
                .child(CustomScrollbar::vertical(
                    "contact-info-scrollbar",
                    props.scroll,
                )),
        )
        .into_any_element()
}

fn render_edit_contact(
    props: ContactInfoProps,
    cb: ContactInfoCallbacks,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());
    let icon_md = Pixels::from(f32::from(metrics.space_xl()).round());
    let on_exit = cb.on_exit_edit;
    let on_save = cb.on_save_edit;
    let on_toggle_sync = cb.on_toggle_sync_phone;

    div()
        .id("edit-contact-panel")
        .size_full()
        .bg(theme.surface)
        .border_l_1()
        .border_color(theme.border_subtle)
        .flex()
        .flex_col()
        .child(
            div()
                .w_full()
                .h(metrics.header_height())
                .flex_shrink_0()
                .px(metrics.space_md())
                .bg(theme.surface)
                .border_b_1()
                .border_color(theme.border_subtle)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(metrics.space_sm())
                        .child(
                            IconButton::new("edit-contact-back", IconName::ArrowLeft)
                                .circular()
                                .on_click(move |w, cx| on_exit(w, cx)),
                        )
                        .child(
                            div()
                                .text_size(metrics.text_strong())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(crate::tr!(EditContact)),
                        ),
                )
                .child(IconButton::new("edit-contact-delete", IconName::Trash).circular()),
        )
        .child(
            div()
                .flex_1()
                .min_h(Pixels::ZERO)
                .px(metrics.space_xl())
                .py(metrics.space_xl())
                .flex()
                .flex_col()
                .gap(metrics.space_xl())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(metrics.space_md())
                        .child(
                            svg()
                                .path(IconName::User.path())
                                .size(icon_md)
                                .text_color(theme.muted_foreground),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(Pixels::ZERO)
                                .flex()
                                .flex_col()
                                .gap(metrics.space_xs())
                                .child(
                                    div()
                                        .text_size(metrics.text_micro())
                                        .text_color(theme.muted_foreground)
                                        .child(crate::tr!(FirstName)),
                                )
                                .child(TextInput::new("edit-first-name", props.edit_first_name)),
                        ),
                )
                .child(
                    div()
                        .pl(icon_md + metrics.space_md())
                        .flex()
                        .flex_col()
                        .gap(metrics.space_xs())
                        .child(
                            div()
                                .text_size(metrics.text_micro())
                                .text_color(theme.muted_foreground)
                                .child(crate::tr!(LastName)),
                        )
                        .child(TextInput::new("edit-last-name", props.edit_last_name)),
                )
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(metrics.space_md())
                        .child(
                            svg()
                                .path(IconName::Phone.path())
                                .size(icon_md)
                                .mt(metrics.space_lg())
                                .text_color(theme.muted_foreground),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(Pixels::ZERO)
                                .flex()
                                .flex_col()
                                .gap(metrics.space_xs())
                                .child(
                                    div()
                                        .text_size(metrics.text_micro())
                                        .text_color(theme.muted_foreground)
                                        .child(crate::tr!(PhoneNumber)),
                                )
                                .child(
                                    TextInput::new("edit-phone", props.edit_phone)
                                        .kind(crate::widgets::InputKind::Phone),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(metrics.space_xs())
                                        .text_size(metrics.text_micro())
                                        .text_color(theme.primary)
                                        .child(
                                            svg()
                                                .path(IconName::Check.path())
                                                .size(icon_sm)
                                                .text_color(theme.primary),
                                        )
                                        .child(crate::tr!(OnWhatsApp)),
                                ),
                        ),
                )
                .child(
                    div()
                        .w_full()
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
                                        .path(IconName::Refresh.path())
                                        .size(icon_md)
                                        .text_color(theme.muted_foreground),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(Pixels::ZERO)
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .text_size(metrics.text_body())
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.foreground)
                                                .child(crate::tr!(SyncContactToPhone)),
                                        )
                                        .child(
                                            div()
                                                .text_size(metrics.text_micro())
                                                .text_color(theme.muted_foreground)
                                                .child(crate::tr!(SyncContactToPhoneDesc)),
                                        ),
                                ),
                        )
                        .child(
                            Switch::new("edit-sync-phone-switch", props.edit_sync_to_phone)
                                .on_toggle(move |next, w, cx| on_toggle_sync(next, w, cx)),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .py(metrics.space_sm())
                        .rounded_full()
                        .border_1()
                        .border_color(theme.border_subtle)
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(metrics.space_xs())
                        .text_size(metrics.text_secondary())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.primary)
                        .child(
                            svg()
                                .path(IconName::AtSign.path())
                                .size(icon_sm)
                                .text_color(theme.primary),
                        )
                        .child(crate::tr!(AddUsername)),
                )
                .child(
                    div()
                        .pt(metrics.space_lg())
                        .w_full()
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .id("edit-contact-save")
                                .size(metrics.avatar_header() + metrics.space_md())
                                .rounded_full()
                                .bg(theme.primary)
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.9))
                                .on_click(move |_, w, cx| on_save(w, cx))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    svg()
                                        .path(IconName::Check.path())
                                        .size(icon_md)
                                        .text_color(theme.primary_foreground),
                                ),
                        ),
                ),
        )
}
