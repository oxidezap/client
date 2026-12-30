//! Dedicated WhatsApp-style `Group info` panel with full sub-pages:
//! - `Main`: hero avatar/name/subtitle, circular `Add`/`Search`, parent community card,
//!   `Media, links and docs` preview row, `Starred messages`, settings rows,
//!   `Add group to a community`, admin-first member list, `See member changes`, and actions
//! - `MediaDocsLinks(MediaTab)`: `Media | Docs | Links` tabs + `"View all"` footer button
//! - `Starred`: searchable starred messages list + `:` menu (`Unstar all`)
//! - `Disappearing`: `Off / 24 hours / 7 days / 90 days` radio selector
//! - `Permissions`: server settings and administrator roles
//! - `MemberChanges`: 60-day timeline of `SystemNotice::GroupMembership`/`GroupChanged` events
//! - Modals: `SearchMembers` (alphabetical) & `EditAdmins` (removable chips + checklist)

use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

use chrono::{DateTime, Local, Utc};
use gpui::{
    App, Entity, FontWeight, ImageSource, InteractiveElement as _, IntoElement, MouseButton,
    ObjectFit, ParentElement as _, Pixels, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window, deferred, div, img,
    prelude::FluentBuilder as _, svg,
};
use oxidezap_core::{Chat, ChatMessage, GroupHierarchy, MediaType, SubgroupKind, SystemNotice};

use crate::components::media_modal::MediaTab;
use crate::stores;
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::{
    Avatar, CustomScrollbar, Divider, IconButton, IconName, TextInput, TextInputState,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GroupInfoSubPage {
    #[default]
    Main,
    MediaDocsLinks(MediaTab),
    Starred,
    Disappearing,
    Permissions,
    MemberChanges,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupInfoModal {
    SearchMembers,
    EditAdmins,
}

#[derive(Clone)]
pub struct GroupMemberEntry {
    pub jid: String,
    pub display_name: String,
    pub phone_display: Option<String>,
    pub avatar: Option<ImageSource>,
    pub is_admin: bool,
    pub is_self: bool,
}

pub(super) fn members(
    store: &stores::ChatsStore,
    jid: &str,
    pn: Option<&str>,
    lid: Option<&str>,
    cx: &App,
) -> Vec<GroupMemberEntry> {
    let Some(roster) = store.group_roster(jid) else {
        return Vec::new();
    };
    let settings = store.chat_info_for(jid).and_then(|i| i.group.as_deref());
    let mut members = roster
        .members
        .iter()
        .map(|member| {
            let bare = stores::chats::bare_jid(&member.jid);
            let is_self = member.is_self
                || [pn, lid]
                    .into_iter()
                    .flatten()
                    .any(|j| stores::chats::bare_jid(j) == bare);
            let (display_name, phone_display) = if is_self {
                (crate::tr!(You).to_owned(), None)
            } else {
                store.sender_display_name(&member.jid, member.name.as_deref(), false, pn, lid)
            };
            GroupMemberEntry {
                jid: member.jid.clone(),
                display_name,
                phone_display,
                avatar: crate::hooks::resolve_avatar_image(
                    store.avatar_key_for_sender(&member.jid).as_deref(),
                    cx,
                ),
                is_admin: settings.is_some_and(|group| {
                    group.admins.contains(&bare) || (is_self && group.own_admin)
                }),
                is_self,
            }
        })
        .collect::<Vec<_>>();
    members.sort_by_cached_key(|m| (!m.is_self, !m.is_admin, m.display_name.to_lowercase()));
    members
}

pub struct GroupInfoProps {
    pub chat: Chat,
    pub display_name: String,
    pub avatar: Option<ImageSource>,
    pub parent_community: Option<(String, String, usize)>,
    pub members: Vec<GroupMemberEntry>,
    pub messages: Vec<std::sync::Arc<ChatMessage>>,
    pub media_previews: Vec<Option<ImageSource>>,
    pub total_media_count: usize,
    pub starred_count: usize,
    pub is_muted: bool,
    pub is_favorite: bool,
    pub ephemeral_seconds: u32,
    pub sub_page: GroupInfoSubPage,
    pub modal: Option<GroupInfoModal>,
    pub starred_menu_open: bool,
    pub member_search: Entity<TextInputState>,
    pub starred_search: Entity<TextInputState>,
    pub admin_search: Entity<TextInputState>,
    pub info: Option<oxidezap_core::ChatInfo>,
    pub scroll: ScrollHandle,
}

pub struct GroupInfoCallbacks {
    pub on_close: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_set_sub_page: Rc<dyn Fn(GroupInfoSubPage, &mut Window, &mut App)>,
    pub on_set_modal: Rc<dyn Fn(Option<GroupInfoModal>, &mut Window, &mut App)>,
    pub on_open_search: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_open_media_hub: Rc<dyn Fn(MediaTab, &mut Window, &mut App)>,
    pub on_open_community: Rc<dyn Fn(String, &mut Window, &mut App)>,
    pub on_toggle_favorite: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_export_chat: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_clear_chat: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_exit_group: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_set_ephemeral: Rc<dyn Fn(u32, &mut Window, &mut App)>,
    pub on_toggle_starred_menu: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_unstar_all: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_jump_to_msg: Rc<dyn Fn(String, &mut Window, &mut App)>,
}

fn format_ephemeral_label(secs: u32) -> &'static str {
    match secs {
        86_400 => "24 hours",
        604_800 => "7 days",
        7_776_000 => "90 days",
        _ => "Off",
    }
}

fn format_ts_24(ts: DateTime<Utc>) -> String {
    ts.with_timezone(&Local).format("%H:%M").to_string()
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

#[allow(clippy::too_many_arguments)]
fn info_row(
    id: impl Into<SharedString>,
    icon: IconName,
    title: impl Into<SharedString>,
    subtitle: Option<SharedString>,
    trailing: Option<SharedString>,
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
        .when_some(on_click, |el, h| el.on_click(move |_, w, cx| h(w, cx)))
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
        .when_some(trailing, |el, tr| {
            el.child(
                div()
                    .flex_shrink_0()
                    .font_family(theme.mono_font_family.clone())
                    .text_size(metrics.text_small())
                    .text_color(theme.muted_foreground)
                    .child(tr),
            )
        })
        .into_any_element()
}

fn sub_header(
    id: &'static str,
    title: String,
    trailing: Option<gpui::AnyElement>,
    cx: &App,
    on_back: Rc<dyn Fn(&mut Window, &mut App)>,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;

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
        .gap(metrics.space_sm())
        .child(
            div()
                .flex()
                .items_center()
                .gap(metrics.space_sm())
                .child(
                    IconButton::new(id, IconName::ArrowLeft)
                        .circular()
                        .on_click(move |w, cx| on_back(w, cx)),
                )
                .child(
                    div()
                        .text_size(metrics.text_strong())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(title),
                ),
        )
        .when_some(trailing, |el, t| el.child(t))
        .into_any_element()
}

pub fn render_group_info_panel(
    props: GroupInfoProps,
    cb: GroupInfoCallbacks,
    window: &Window,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;

    let base = match props.sub_page {
        GroupInfoSubPage::Main => render_main(&props, &cb, cx),
        GroupInfoSubPage::MediaDocsLinks(tab) => render_media_docs_links(&props, &cb, tab, cx),
        GroupInfoSubPage::Starred => render_starred(&props, &cb, cx),
        GroupInfoSubPage::Disappearing => render_disappearing(&props, &cb, cx),
        GroupInfoSubPage::Permissions => render_permissions(&props, &cb, cx),
        GroupInfoSubPage::MemberChanges => render_member_changes(&props, &cb, cx),
    };

    let modal_overlay = props.modal.map(|m| match m {
        GroupInfoModal::SearchMembers => render_search_members_modal(&props, &cb, window, cx),
        GroupInfoModal::EditAdmins => render_edit_admins_modal(&props, &cb, window, cx),
    });

    div()
        .id("group-info-panel")
        .relative()
        .size_full()
        .bg(theme.surface)
        .border_l_1()
        .border_color(theme.border_subtle)
        .overflow_hidden()
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .child(base)
        .when_some(modal_overlay, |el, ov| {
            let _ = metrics;
            el.child(ov)
        })
}

fn render_main(props: &GroupInfoProps, cb: &GroupInfoCallbacks, cx: &App) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let hover_bg = theme.list_hover;
    let hero_av_size = metrics.avatar_call() + metrics.space_xxl();
    let is_announcement = matches!(
        props.chat.group_hierarchy,
        Some(GroupHierarchy::Subgroup {
            kind: SubgroupKind::Announcement,
            ..
        })
    );

    let on_close = cb.on_close.clone();
    let on_search = cb.on_open_search.clone();
    let on_open_add = cb.on_set_modal.clone();
    let on_media = cb.on_set_sub_page.clone();
    let on_starred = cb.on_set_sub_page.clone();
    let on_disapp = cb.on_set_sub_page.clone();
    let on_perms = cb.on_set_sub_page.clone();
    let on_changes = cb.on_set_sub_page.clone();
    let on_all_members = cb.on_set_modal.clone();
    let on_search_members = cb.on_set_modal.clone();
    let on_fav = cb.on_toggle_favorite.clone();
    let on_export = cb.on_export_chat.clone();
    let on_clear = cb.on_clear_chat.clone();
    let on_exit = cb.on_exit_group.clone();
    let on_comm = cb.on_open_community.clone();

    let header = sub_header(
        "gi-back",
        crate::tr!(GroupInfoTitle).to_owned(),
        None,
        cx,
        on_close,
    );
    let count = props
        .info
        .as_ref()
        .and_then(|i| i.participant_count)
        .or_else(|| (!props.members.is_empty()).then_some(props.members.len()));
    let description = props.info.as_ref().and_then(|i| i.description.clone());
    let label = if is_announcement {
        crate::tr!(Announcements)
    } else {
        crate::tr!(Group)
    };
    let subtitle = count.map_or_else(
        || label.to_owned(),
        |n| format!("{label} · {n} {}", crate::tr!(GroupMemberCount)),
    );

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
                    .path(if is_announcement {
                        IconName::Megaphone.path()
                    } else {
                        IconName::Users.path()
                    })
                    .size(metrics.avatar_header())
                    .text_color(if is_announcement {
                        theme.primary
                    } else {
                        theme.muted_foreground
                    }),
            )
            .into_any_element()
    };

    let hero = div()
        .w_full()
        .py(metrics.space_xl())
        .px(metrics.space_lg())
        .flex()
        .flex_col()
        .items_center()
        .gap(metrics.space_sm())
        .child(hero_avatar)
        .child(
            div()
                .text_size(metrics.text_title())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .text_center()
                .child(props.display_name.clone()),
        )
        .child(
            div()
                .text_size(metrics.text_small())
                .text_color(theme.muted_foreground)
                .text_center()
                .child(subtitle),
        )
        .child(
            div()
                .pt(metrics.space_md())
                .flex()
                .items_center()
                .justify_center()
                .gap(metrics.space_xl())
                .child(action_circle(
                    "gi-act-add",
                    IconName::UserPlus,
                    crate::tr!(AddLabel),
                    cx,
                    move |w, cx| on_open_add(Some(GroupInfoModal::SearchMembers), w, cx),
                ))
                .child(action_circle(
                    "gi-act-search",
                    IconName::Search,
                    crate::tr!(Search),
                    cx,
                    move |w, cx| on_search(w, cx),
                )),
        );

    let parent_card = props
        .parent_community
        .clone()
        .map(|(pjid, pname, sub_count)| {
            div()
                .id("gi-parent-comm-card")
                .mx(metrics.space_md())
                .my(metrics.space_xs())
                .px(metrics.space_md())
                .py(metrics.space_sm())
                .rounded(theme.radius_md)
                .bg(theme.elevated)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(move |_, w, cx| on_comm(pjid.clone(), w, cx))
                .flex()
                .items_center()
                .gap(metrics.space_md())
                .child(
                    div()
                        .size(metrics.avatar_row())
                        .rounded(theme.radius_md)
                        .bg(theme.primary_soft)
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .path(IconName::NavCommunities.path())
                                .size(metrics.icon_media())
                                .text_color(theme.primary),
                        ),
                )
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
                                .child(pname),
                        )
                        .child(
                            div()
                                .text_size(metrics.text_small())
                                .text_color(theme.muted_foreground)
                                .child(format!("Community · {sub_count} Groups")),
                        ),
                )
        });

    let media_preview_strip = (!props.media_previews.is_empty()).then(|| {
        let on_m = cb.on_set_sub_page.clone();
        div()
            .px(metrics.space_lg())
            .pb(metrics.space_md())
            .flex()
            .items_center()
            .gap(metrics.space_xs())
            .children(
                props
                    .media_previews
                    .iter()
                    .take(4)
                    .enumerate()
                    .map(|(i, src_opt)| {
                        let on_t = on_m.clone();
                        div()
                            .id(SharedString::from(format!("gi-med-prev-{i}")))
                            .size(metrics.thumb_preview())
                            .rounded(theme.radius_sm)
                            .overflow_hidden()
                            .bg(theme.elevated)
                            .cursor_pointer()
                            .on_click(move |_, w, cx| {
                                on_t(GroupInfoSubPage::MediaDocsLinks(MediaTab::Media), w, cx);
                            })
                            .when_some(src_opt.clone(), |el, src| {
                                el.child(img(src).size_full().object_fit(ObjectFit::Cover))
                            })
                    }),
            )
    });

    let member_section = (!props.members.is_empty()).then(|| {
        let total = props.members.len();
        let shown: Vec<GroupMemberEntry> = props.members.iter().take(10).cloned().collect();
        let more_count = total.saturating_sub(shown.len());
        let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());
        let on_add_mem = cb.on_set_modal.clone();

        div()
            .w_full()
            .flex()
            .flex_col()
            .child(
                div()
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
                            .child(format!("{total} {}", crate::tr!(GroupMemberCount))),
                    )
                    .child(
                        IconButton::new("gi-members-search-btn", IconName::Search)
                            .circular()
                            .on_click(move |w, cx| {
                                on_search_members(Some(GroupInfoModal::SearchMembers), w, cx);
                            }),
                    ),
            )
            .child(info_row(
                "gi-members-add",
                IconName::UserPlus,
                "Add member",
                None,
                None,
                false,
                cx,
                Some(Box::new(move |w, cx| {
                    on_add_mem(Some(GroupInfoModal::SearchMembers), w, cx);
                })),
            ))
            .children(shown.into_iter().map(|m| {
                let is_admin = m.is_admin;
                let sub = if m.is_self {
                    Some("Add member tag".to_string())
                } else {
                    m.phone_display.clone()
                };
                div()
                    .w_full()
                    .px(metrics.space_lg())
                    .py(metrics.space_sm())
                    .flex()
                    .items_center()
                    .gap(metrics.space_md())
                    .child(if m.avatar.is_some() {
                        Avatar::user_placeholder()
                            .photo(m.avatar)
                            .into_any_element()
                    } else {
                        Avatar::from_name(&m.display_name).into_any_element()
                    })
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
                                    .child(m.display_name),
                            )
                            .when_some(sub, |el, s| {
                                el.child(
                                    div()
                                        .text_size(metrics.text_micro())
                                        .text_color(if m.is_self {
                                            theme.primary
                                        } else {
                                            theme.muted_foreground
                                        })
                                        .child(s),
                                )
                            }),
                    )
                    .when(is_admin, |el| {
                        el.child(
                            div()
                                .px(metrics.space_sm())
                                .py(metrics.space_xxs())
                                .rounded(theme.radius_sm)
                                .bg(theme.primary_soft)
                                .text_size(metrics.text_micro())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.primary)
                                .child(crate::tr!(GroupAdminLabel)),
                        )
                    })
            }))
            .when(more_count > 0, |el| {
                el.child(
                    div()
                        .id("gi-members-view-all")
                        .px(metrics.space_lg())
                        .py(metrics.space_sm())
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(move |_, w, cx| {
                            on_all_members(Some(GroupInfoModal::SearchMembers), w, cx);
                        })
                        .text_size(metrics.text_body())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.primary)
                        .child(format!("View all ({more_count} more)")),
                )
            })
            .child(
                div()
                    .id("gi-member-changes")
                    .px(metrics.space_lg())
                    .py(metrics.space_md())
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(move |_, w, cx| {
                        on_changes(GroupInfoSubPage::MemberChanges, w, cx);
                    })
                    .flex()
                    .items_center()
                    .gap(metrics.space_lg())
                    .child(
                        svg()
                            .path(IconName::FilterLines.path())
                            .size(icon_sm)
                            .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .text_size(metrics.text_body())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child("See member changes"),
                    ),
            )
    });

    div()
        .size_full()
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .child(header)
        .child(
            div()
                .relative()
                .flex_1()
                .min_h(Pixels::ZERO)
                .w_full()
                .child(
                    div()
                        .id("gi-main-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&props.scroll)
                        .flex()
                        .flex_col()
                        .child(hero)
                        .when_some(description, |el, text| {
                            el.child(
                                div()
                                    .debug_selector(|| "group-description".into())
                                    .w_full()
                                    .flex_shrink_0()
                                    .px(metrics.space_lg())
                                    .pb(metrics.space_md())
                                    .text_color(theme.foreground)
                                    .text_size(metrics.text_body())
                                    .child(text),
                            )
                        })
                        .when_some(parent_card, |el, c| el.child(c))
                        .child(Divider::new())
                        .child(info_row(
                            "gi-media-links-docs",
                            IconName::Image,
                            "Media, links and docs",
                            None,
                            Some(SharedString::from(props.total_media_count.to_string())),
                            false,
                            cx,
                            Some(Box::new(move |w, cx| {
                                on_media(GroupInfoSubPage::MediaDocsLinks(MediaTab::Media), w, cx);
                            })),
                        ))
                        .when_some(media_preview_strip, |el, s| el.child(s))
                        .child(Divider::new())
                        .child(info_row(
                            "gi-starred",
                            IconName::Star,
                            crate::tr!(StarredMessages),
                            None,
                            (props.starred_count > 0)
                                .then(|| SharedString::from(props.starred_count.to_string())),
                            false,
                            cx,
                            Some(Box::new(move |w, cx| {
                                on_starred(GroupInfoSubPage::Starred, w, cx);
                            })),
                        ))
                        .child(info_row(
                            "gi-notif",
                            IconName::BellOff,
                            "Notification settings",
                            props.is_muted.then(|| SharedString::from("Muted always")),
                            None,
                            false,
                            cx,
                            None,
                        ))
                        .child(info_row(
                            "gi-theme",
                            IconName::Sun,
                            "Chat theme",
                            None,
                            None,
                            false,
                            cx,
                            None,
                        ))
                        .child(info_row(
                            "gi-encryption",
                            IconName::Lock,
                            "Encryption",
                            Some(SharedString::from(
                                "Messages are end-to-end encrypted. Click to learn more.",
                            )),
                            None,
                            false,
                            cx,
                            None,
                        ))
                        .child(info_row(
                            "gi-disappearing",
                            IconName::Clock,
                            "Disappearing messages",
                            Some(SharedString::from(format_ephemeral_label(
                                props.ephemeral_seconds,
                            ))),
                            None,
                            false,
                            cx,
                            Some(Box::new(move |w, cx| {
                                on_disapp(GroupInfoSubPage::Disappearing, w, cx);
                            })),
                        ))
                        .child(info_row(
                            "gi-restricted",
                            IconName::Shield,
                            "Restricted chat",
                            Some(SharedString::from("Off")),
                            None,
                            false,
                            cx,
                            None,
                        ))
                        .child(info_row(
                            "gi-permissions",
                            IconName::Users,
                            crate::tr!(GroupPermissions),
                            None,
                            None,
                            false,
                            cx,
                            Some(Box::new(move |w, cx| {
                                on_perms(GroupInfoSubPage::Permissions, w, cx);
                            })),
                        ))
                        .when(props.parent_community.is_none() && !is_announcement, |el| {
                            el.child(Divider::new()).child(info_row(
                                "gi-add-to-comm",
                                IconName::NavCommunities,
                                "Add group to a community",
                                Some(SharedString::from(
                                    "Bring members together in topic-based groups",
                                )),
                                None,
                                false,
                                cx,
                                Some(Box::new(|_, cx| {
                                    stores::nav(cx).update(cx, |n, cx| {
                                        n.open_page(stores::NavPage::Communities, cx);
                                    });
                                })),
                            ))
                        })
                        .when_some(member_section, |el, s| el.child(Divider::new()).child(s))
                        .child(Divider::new())
                        .child(info_row(
                            "gi-fav",
                            IconName::Heart,
                            if props.is_favorite {
                                crate::tr!(RemoveFromFavourites)
                            } else {
                                crate::tr!(AddToFavourites)
                            },
                            None,
                            None,
                            false,
                            cx,
                            Some(Box::new(move |w, cx| on_fav(w, cx))),
                        ))
                        .child(info_row(
                            "gi-export",
                            IconName::Download,
                            "Export chat",
                            None,
                            None,
                            false,
                            cx,
                            Some(Box::new(move |w, cx| on_export(w, cx))),
                        ))
                        .child(info_row(
                            "gi-clear",
                            IconName::MinusCircle,
                            crate::tr!(ClearChat),
                            None,
                            None,
                            true,
                            cx,
                            Some(Box::new(move |w, cx| on_clear(w, cx))),
                        ))
                        .child(info_row(
                            "gi-exit",
                            IconName::LogOut,
                            "Exit group",
                            None,
                            None,
                            true,
                            cx,
                            Some(Box::new(move |w, cx| on_exit(w, cx))),
                        ))
                        .child(div().h(metrics.space_xl())),
                )
                .child(CustomScrollbar::vertical(
                    "gi-main-scrollbar",
                    props.scroll.clone(),
                )),
        )
        .into_any_element()
}

fn render_media_docs_links(
    props: &GroupInfoProps,
    cb: &GroupInfoCallbacks,
    active_tab: MediaTab,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let on_back = cb.on_set_sub_page.clone();
    let on_tab_m = cb.on_set_sub_page.clone();
    let on_tab_d = cb.on_set_sub_page.clone();
    let on_tab_l = cb.on_set_sub_page.clone();
    let on_hub = cb.on_open_media_hub.clone();

    let tab_bar = div()
        .w_full()
        .h(metrics.header_height())
        .flex_shrink_0()
        .border_b_1()
        .border_color(theme.border_subtle)
        .flex()
        .items_center()
        .child(
            div()
                .id("gi-mdl-tab-media")
                .flex_1()
                .h_full()
                .cursor_pointer()
                .border_b_2()
                .border_color(if active_tab == MediaTab::Media {
                    theme.primary
                } else {
                    theme.surface.opacity(0.0)
                })
                .on_click(move |_, w, cx| {
                    on_tab_m(GroupInfoSubPage::MediaDocsLinks(MediaTab::Media), w, cx);
                })
                .flex()
                .items_center()
                .justify_center()
                .text_size(metrics.text_body())
                .font_weight(FontWeight::MEDIUM)
                .text_color(if active_tab == MediaTab::Media {
                    theme.primary
                } else {
                    theme.muted_foreground
                })
                .child("Media"),
        )
        .child(
            div()
                .id("gi-mdl-tab-docs")
                .flex_1()
                .h_full()
                .cursor_pointer()
                .border_b_2()
                .border_color(if active_tab == MediaTab::Docs {
                    theme.primary
                } else {
                    theme.surface.opacity(0.0)
                })
                .on_click(move |_, w, cx| {
                    on_tab_d(GroupInfoSubPage::MediaDocsLinks(MediaTab::Docs), w, cx);
                })
                .flex()
                .items_center()
                .justify_center()
                .text_size(metrics.text_body())
                .font_weight(FontWeight::MEDIUM)
                .text_color(if active_tab == MediaTab::Docs {
                    theme.primary
                } else {
                    theme.muted_foreground
                })
                .child("Docs"),
        )
        .child(
            div()
                .id("gi-mdl-tab-links")
                .flex_1()
                .h_full()
                .cursor_pointer()
                .border_b_2()
                .border_color(if active_tab == MediaTab::Links {
                    theme.primary
                } else {
                    theme.surface.opacity(0.0)
                })
                .on_click(move |_, w, cx| {
                    on_tab_l(GroupInfoSubPage::MediaDocsLinks(MediaTab::Links), w, cx);
                })
                .flex()
                .items_center()
                .justify_center()
                .text_size(metrics.text_body())
                .font_weight(FontWeight::MEDIUM)
                .text_color(if active_tab == MediaTab::Links {
                    theme.primary
                } else {
                    theme.muted_foreground
                })
                .child("Links"),
        );

    let body_content: gpui::AnyElement = match active_tab {
        MediaTab::Media => {
            let items: Vec<_> = props
                .messages
                .iter()
                .filter(|m| {
                    m.media.as_ref().is_some_and(|md| {
                        matches!(md.media_type, MediaType::Image | MediaType::Video)
                    })
                })
                .rev()
                .take(40)
                .cloned()
                .collect();
            if items.is_empty() {
                div()
                    .py(metrics.space_xxxl())
                    .flex()
                    .justify_center()
                    .text_size(metrics.text_body())
                    .text_color(theme.muted_foreground)
                    .child("No media yet")
                    .into_any_element()
            } else {
                div()
                    .p(metrics.space_md())
                    .flex()
                    .flex_wrap()
                    .gap(metrics.space_xs())
                    .children(items.into_iter().map(|m| {
                        let thumb = m.media.as_ref().and_then(|md| {
                            (!md.data.is_empty())
                                .then_some(md.data.as_slice())
                                .and_then(crate::utils::decode_photo_buffer)
                        });
                        div()
                            .size(metrics.thumb_preview())
                            .rounded(theme.radius_sm)
                            .overflow_hidden()
                            .bg(theme.elevated)
                            .when_some(thumb, |el, src| {
                                el.child(img(src).size_full().object_fit(ObjectFit::Cover))
                            })
                    }))
                    .into_any_element()
            }
        }
        MediaTab::Docs => {
            let docs: Vec<_> = props
                .messages
                .iter()
                .filter(|m| {
                    m.media
                        .as_ref()
                        .is_some_and(|md| md.media_type == MediaType::Document)
                })
                .rev()
                .collect();
            if docs.is_empty() {
                div()
                    .py(metrics.space_xxxl())
                    .flex()
                    .justify_center()
                    .text_size(metrics.text_body())
                    .text_color(theme.muted_foreground)
                    .child("No documents yet")
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .children(docs.into_iter().map(|m| {
                        let name = m
                            .media
                            .as_ref()
                            .and_then(|md| md.file_name.clone())
                            .unwrap_or_else(|| "Document".to_string());
                        info_row(
                            SharedString::from(format!("gi-doc-{}", m.id)),
                            IconName::FileText,
                            name,
                            Some(SharedString::from(format_ts_24(m.timestamp))),
                            None,
                            false,
                            cx,
                            None,
                        )
                    }))
                    .into_any_element()
            }
        }
        MediaTab::Links => {
            let links: Vec<_> = props
                .messages
                .iter()
                .filter(|m| m.content.contains("https://") || m.content.contains("http://"))
                .rev()
                .collect();
            if links.is_empty() {
                div()
                    .py(metrics.space_xxxl())
                    .flex()
                    .justify_center()
                    .text_size(metrics.text_body())
                    .text_color(theme.muted_foreground)
                    .child("No links yet")
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .children(links.into_iter().map(|m| {
                        let url = m
                            .content
                            .split_whitespace()
                            .find(|w| w.starts_with("https://") || w.starts_with("http://"))
                            .unwrap_or(&m.content)
                            .to_string();
                        info_row(
                            SharedString::from(format!("gi-link-{}", m.id)),
                            IconName::Link,
                            url,
                            Some(SharedString::from(format_ts_24(m.timestamp))),
                            None,
                            false,
                            cx,
                            None,
                        )
                    }))
                    .into_any_element()
            }
        }
    };

    let footer_label = match active_tab {
        MediaTab::Media => "View media from all chats",
        MediaTab::Docs => "View docs from all chats",
        MediaTab::Links => "View links from all chats",
    };

    div()
        .size_full()
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .child(sub_header(
            "gi-mdl-back",
            String::new(),
            None,
            cx,
            Rc::new(move |w, cx| on_back(GroupInfoSubPage::Main, w, cx)),
        ))
        .child(tab_bar)
        .child(
            div()
                .relative()
                .flex_1()
                .min_h(Pixels::ZERO)
                .w_full()
                .child(
                    div()
                        .id("gi-mdl-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&props.scroll)
                        .child(body_content),
                )
                .child(CustomScrollbar::vertical(
                    "gi-mdl-scrollbar",
                    props.scroll.clone(),
                )),
        )
        .child(
            div()
                .id("gi-mdl-view-all")
                .w_full()
                .flex_shrink_0()
                .py(metrics.space_md())
                .border_t_1()
                .border_color(theme.border_subtle)
                .cursor_pointer()
                .hover(|s| s.bg(theme.list_hover))
                .on_click(move |_, w, cx| on_hub(active_tab, w, cx))
                .flex()
                .items_center()
                .justify_center()
                .gap(metrics.space_sm())
                .child(
                    svg()
                        .path(IconName::Image.path())
                        .size(Pixels::from(f32::from(metrics.icon_small()).round()))
                        .text_color(theme.primary),
                )
                .child(
                    div()
                        .text_size(metrics.text_body())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.primary)
                        .child(footer_label),
                ),
        )
        .into_any_element()
}

fn render_starred(props: &GroupInfoProps, cb: &GroupInfoCallbacks, cx: &App) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let hover_bg = theme.list_hover;
    let q = props.starred_search.read(cx).value().trim().to_lowercase();
    let starred: Vec<_> = props
        .messages
        .iter()
        .filter(|m| m.starred)
        .filter(|m| q.is_empty() || m.content.to_lowercase().contains(&q))
        .rev()
        .cloned()
        .collect();

    let on_back = cb.on_set_sub_page.clone();
    let on_menu = cb.on_toggle_starred_menu.clone();
    let on_unstar_all = cb.on_unstar_all.clone();
    let on_jump = cb.on_jump_to_msg.clone();

    let more_btn = IconButton::new("gi-starred-more", IconName::MoreVertical)
        .circular()
        .on_click(move |w, cx| on_menu(w, cx))
        .into_any_element();

    div()
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .child(sub_header(
            "gi-starred-back",
            crate::tr!(StarredMessages).to_string(),
            Some(more_btn),
            cx,
            Rc::new(move |w, cx| on_back(GroupInfoSubPage::Main, w, cx)),
        ))
        .when(props.starred_menu_open, |el| {
            el.child(
                div()
                    .id("gi-starred-menu")
                    .absolute()
                    .top(metrics.header_height())
                    .right(metrics.space_md())
                    .min_w(metrics.gallery_col_date())
                    .p(metrics.space_xs())
                    .rounded(theme.radius_lg)
                    .bg(theme.elevated)
                    .border_1()
                    .border_color(theme.border)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(move |_, w, cx| on_unstar_all(w, cx))
                    .px(metrics.space_md())
                    .py(metrics.space_sm())
                    .flex()
                    .items_center()
                    .gap(metrics.space_sm())
                    .child(
                        svg()
                            .path(IconName::Star.path())
                            .size(Pixels::from(f32::from(metrics.icon_small()).round()))
                            .text_color(theme.foreground),
                    )
                    .child(
                        div()
                            .text_size(metrics.text_secondary())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child("Unstar all"),
                    ),
            )
        })
        .child(
            div().px(metrics.space_md()).py(metrics.space_sm()).child(
                TextInput::new("gi-starred-search", props.starred_search.clone())
                    .pill()
                    .leading_icon(IconName::Search),
            ),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_h(Pixels::ZERO)
                .w_full()
                .child(
                    div()
                        .id("gi-starred-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&props.scroll)
                        .px(metrics.space_md())
                        .flex()
                        .flex_col()
                        .gap(metrics.space_sm())
                        .when(starred.is_empty(), |el| {
                            el.child(
                                div()
                                    .py(metrics.space_xxxl())
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap(metrics.space_md())
                                    .child(
                                        div()
                                            .size(metrics.avatar_call())
                                            .rounded_full()
                                            .bg(theme.primary_soft)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                svg()
                                                    .path(IconName::Star.path())
                                                    .size(metrics.avatar_header())
                                                    .text_color(theme.primary),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(metrics.text_strong())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.foreground)
                                            .child("No starred messages"),
                                    ),
                            )
                        })
                        .children(starred.into_iter().map(|m| {
                            let mid = m.id.clone();
                            let on_j = on_jump.clone();
                            div()
                                .id(SharedString::from(format!("gi-star-{mid}")))
                                .p(metrics.space_md())
                                .rounded(theme.radius_md)
                                .bg(theme.elevated)
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(move |_, w, cx| on_j(mid.clone(), w, cx))
                                .flex()
                                .flex_col()
                                .gap(metrics.space_xs())
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_size(metrics.text_micro())
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.muted_foreground)
                                                .child(props.display_name.clone()),
                                        )
                                        .child(
                                            div()
                                                .font_family(theme.mono_font_family.clone())
                                                .text_size(metrics.text_micro())
                                                .text_color(theme.muted_foreground)
                                                .child(format_ts_24(m.timestamp)),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(metrics.text_body())
                                        .text_color(theme.foreground)
                                        .child(m.content.clone()),
                                )
                        })),
                )
                .child(CustomScrollbar::vertical(
                    "gi-starred-scrollbar",
                    props.scroll.clone(),
                )),
        )
        .into_any_element()
}

fn render_disappearing(
    props: &GroupInfoProps,
    cb: &GroupInfoCallbacks,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let hover_bg = theme.list_hover;
    let on_back = cb.on_set_sub_page.clone();
    let on_set = cb.on_set_ephemeral.clone();

    let options: &[(u32, &str)] = &[
        (0, "Off"),
        (86_400, "24 hours"),
        (604_800, "7 days"),
        (7_776_000, "90 days"),
    ];

    div()
        .size_full()
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .child(sub_header(
            "gi-disapp-back",
            "Disappearing messages".to_string(),
            None,
            cx,
            Rc::new(move |w, cx| on_back(GroupInfoSubPage::Main, w, cx)),
        ))
        .child(
            div()
                .flex_1()
                .p(metrics.space_xl())
                .flex()
                .flex_col()
                .gap(metrics.space_md())
                .child(
                    div().w_full().flex().justify_center().child(
                        div()
                            .size(metrics.avatar_call() + metrics.space_lg())
                            .rounded_full()
                            .bg(theme.primary_soft)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                svg()
                                    .path(IconName::Clock.path())
                                    .size(metrics.avatar_header())
                                    .text_color(theme.primary),
                            ),
                    ),
                )
                .child(
                    div()
                        .text_size(metrics.text_body())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("Make messages in this chat disappear"),
                )
                .child(
                    div()
                        .text_size(metrics.text_small())
                        .text_color(theme.muted_foreground)
                        .child(
                            "For more privacy and storage, all new messages will disappear from this chat for everyone after the selected duration, except when kept.",
                        ),
                )
                .children(options.iter().map(|&(secs, label)| {
                    let active = props.ephemeral_seconds == secs;
                    let on_s = on_set.clone();
                    div()
                        .id(SharedString::from(format!("gi-eph-{secs}")))
                        .px(metrics.space_sm())
                        .py(metrics.space_sm())
                        .rounded(theme.radius_md)
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(move |_, w, cx| on_s(secs, w, cx))
                        .flex()
                        .items_center()
                        .gap(metrics.space_md())
                        .child(
                            div()
                                .size(metrics.checkbox_size())
                                .rounded_full()
                                .border_2()
                                .border_color(if active {
                                    theme.primary
                                } else {
                                    theme.border
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(active, |el| {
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
                })),
        )
        .into_any_element()
}

fn render_permissions(
    props: &GroupInfoProps,
    cb: &GroupInfoCallbacks,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let on_back = cb.on_set_sub_page.clone();
    let on_admins = cb.on_set_modal.clone();
    let settings = props.info.as_ref().and_then(|info| info.group.as_deref());
    let permission =
        |id: &'static str, icon: IconName, title: &'static str, allowed: Option<bool>| {
            let answer = match allowed {
                Some(true) => crate::tr!(GroupAllowed),
                Some(false) => crate::tr!(GroupNotAllowed),
                None => crate::tr!(Unavailable),
            };
            info_row(id, icon, title, None, Some(answer.into()), false, cx, None)
        };

    let admin_names: String = props
        .members
        .iter()
        .filter(|m| m.is_admin)
        .take(6)
        .map(|m| m.display_name.clone())
        .collect::<Vec<_>>()
        .join(", ");

    div()
        .size_full()
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .child(sub_header(
            "gi-perms-back",
            crate::tr!(GroupPermissions).to_string(),
            None,
            cx,
            Rc::new(move |w, cx| on_back(GroupInfoSubPage::Main, w, cx)),
        ))
        .child(
            div()
                .id("gi-perms-scroll")
                .flex_1()
                .overflow_y_scroll()
                .track_scroll(&props.scroll)
                .flex()
                .flex_col()
                .child(
                    div()
                        .px(metrics.space_lg())
                        .pt(metrics.space_md())
                        .pb(metrics.space_xs())
                        .text_size(metrics.text_small())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted_foreground)
                        .child(crate::tr!(MembersCan)),
                )
                .child(permission(
                    "gi-perm-edit",
                    IconName::Edit,
                    crate::tr!(EditGroupSettings),
                    settings.map(|g| !g.locked),
                ))
                .child(permission(
                    "gi-perm-send",
                    IconName::MessageSquare,
                    crate::tr!(SendNewMessages),
                    settings.map(|g| !g.announcement),
                ))
                .child(permission(
                    "gi-perm-add",
                    IconName::UserPlus,
                    crate::tr!(AddOtherMembers),
                    settings.and_then(|g| g.add_members),
                ))
                .child(permission(
                    "gi-perm-history",
                    IconName::Clock,
                    crate::tr!(GroupMembersCanShareHistory),
                    settings.and_then(|g| g.share_history),
                ))
                .child(Divider::new())
                .child(
                    div()
                        .px(metrics.space_lg())
                        .pt(metrics.space_md())
                        .pb(metrics.space_xs())
                        .text_size(metrics.text_small())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted_foreground)
                        .child(crate::tr!(AdminsCan)),
                )
                .child(permission(
                    "gi-perm-approve",
                    IconName::UserCheck,
                    crate::tr!(ApproveNewMembers),
                    settings.map(|g| g.membership_approval),
                ))
                .child(Divider::new())
                .child(
                    div()
                        .px(metrics.space_lg())
                        .pt(metrics.space_md())
                        .pb(metrics.space_xs())
                        .text_size(metrics.text_small())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted_foreground)
                        .child("Group admins"),
                )
                .child(info_row(
                    "gi-edit-admins",
                    IconName::Users,
                    "Edit group admins",
                    (!admin_names.is_empty()).then(|| SharedString::from(admin_names)),
                    None,
                    false,
                    cx,
                    Some(Box::new(move |w, cx| {
                        on_admins(Some(GroupInfoModal::EditAdmins), w, cx);
                    })),
                )),
        )
        .into_any_element()
}

fn render_member_changes(
    props: &GroupInfoProps,
    cb: &GroupInfoCallbacks,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let on_back = cb.on_set_sub_page.clone();

    let changes: Vec<_> = props
        .messages
        .iter()
        .filter(|m| {
            matches!(
                m.system,
                Some(SystemNotice::GroupMembership(_) | SystemNotice::GroupChanged(_))
            )
        })
        .rev()
        .collect();

    div()
        .size_full()
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .child(sub_header(
            "gi-changes-back",
            "Member changes".to_string(),
            None,
            cx,
            Rc::new(move |w, cx| on_back(GroupInfoSubPage::Main, w, cx)),
        ))
        .child(
            div()
                .px(metrics.space_lg())
                .py(metrics.space_md())
                .text_center()
                .text_size(metrics.text_small())
                .text_color(theme.muted_foreground)
                .child("See updates from the last 60 days like username changes or who has left or been removed."),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_h(Pixels::ZERO)
                .w_full()
                .child(
                    div()
                        .id("gi-changes-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&props.scroll)
                        .when(changes.is_empty(), |el| {
                            el.child(
                                div()
                                    .py(metrics.space_xxxl())
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap(metrics.space_md())
                                    .child(
                                        div()
                                            .size(metrics.avatar_call())
                                            .rounded_full()
                                            .bg(theme.primary_soft)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                svg()
                                                    .path(IconName::Users.path())
                                                    .size(metrics.avatar_header())
                                                    .text_color(theme.primary),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(metrics.text_strong())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.foreground)
                                            .child("No member changes"),
                                    ),
                            )
                        })
                        .children(changes.into_iter().map(|m| {
                            let label = match &m.system {
                                Some(SystemNotice::GroupChanged(d)) => d.clone(),
                                _ => {
                                    if !m.content.trim().is_empty() {
                                        m.content.clone()
                                    } else {
                                        "Group membership updated".to_string()
                                    }
                                }
                            };
                            info_row(
                                SharedString::from(format!("gi-chg-{}", m.id)),
                                IconName::Users,
                                label,
                                Some(SharedString::from(format_ts_24(m.timestamp))),
                                None,
                                false,
                                cx,
                                None,
                            )
                        })),
                )
                .child(CustomScrollbar::vertical(
                    "gi-changes-scrollbar",
                    props.scroll.clone(),
                )),
        )
        .into_any_element()
}

fn render_search_members_modal(
    props: &GroupInfoProps,
    cb: &GroupInfoCallbacks,
    _window: &Window,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let on_close = cb.on_set_modal.clone();
    let q = props.member_search.read(cx).value().trim().to_lowercase();

    let mut grouped: BTreeMap<char, Vec<GroupMemberEntry>> = BTreeMap::new();
    for m in &props.members {
        if !q.is_empty() && !m.display_name.to_lowercase().contains(&q) {
            continue;
        }
        let ch = m
            .display_name
            .chars()
            .next()
            .map(|c| {
                if c.is_ascii_alphabetic() {
                    c.to_ascii_uppercase()
                } else {
                    '#'
                }
            })
            .unwrap_or('#');
        grouped.entry(ch).or_default().push(m.clone());
    }

    deferred(
        div()
            .id("gi-search-members-modal")
            .absolute()
            .inset_0()
            .bg(theme.surface)
            .flex()
            .flex_col()
            .min_h(Pixels::ZERO)
            .child(
                div()
                    .h(metrics.header_height())
                    .flex_shrink_0()
                    .px(metrics.space_md())
                    .flex()
                    .items_center()
                    .gap(metrics.space_sm())
                    .child(
                        IconButton::new("gi-sm-close", IconName::X)
                            .circular()
                            .on_click(move |w, cx| on_close(None, w, cx)),
                    )
                    .child(
                        div()
                            .text_size(metrics.text_strong())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child("Search members"),
                    ),
            )
            .child(
                div().px(metrics.space_md()).pb(metrics.space_sm()).child(
                    TextInput::new("gi-sm-input", props.member_search.clone())
                        .pill()
                        .leading_icon(IconName::Search),
                ),
            )
            .child(
                div()
                    .id("gi-sm-scroll")
                    .flex_1()
                    .min_h(Pixels::ZERO)
                    .overflow_y_scroll()
                    .px(metrics.space_md())
                    .flex()
                    .flex_col()
                    .children(grouped.into_iter().map(|(letter, list)| {
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .py(metrics.space_xs())
                                    .text_size(metrics.text_small())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.muted_foreground)
                                    .child(letter.to_string()),
                            )
                            .children(list.into_iter().map(|m| {
                                div()
                                    .py(metrics.space_sm())
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_md())
                                    .child(if m.avatar.is_some() {
                                        Avatar::user_placeholder()
                                            .photo(m.avatar)
                                            .into_any_element()
                                    } else {
                                        Avatar::from_name(&m.display_name).into_any_element()
                                    })
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(Pixels::ZERO)
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .text_size(metrics.text_body())
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .child(m.display_name),
                                    )
                                    .when(m.is_admin, |el| {
                                        el.child(
                                            div()
                                                .px(metrics.space_sm())
                                                .py(metrics.space_xxs())
                                                .rounded(theme.radius_sm)
                                                .bg(theme.primary_soft)
                                                .text_size(metrics.text_micro())
                                                .text_color(theme.primary)
                                                .child(crate::tr!(GroupAdminLabel)),
                                        )
                                    })
                            }))
                    })),
            ),
    )
    .with_priority(35)
    .into_any_element()
}

fn render_edit_admins_modal(
    props: &GroupInfoProps,
    cb: &GroupInfoCallbacks,
    _window: &Window,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let on_close = cb.on_set_modal.clone();
    let on_done = cb.on_set_modal.clone();
    let q = props.admin_search.read(cx).value().trim().to_lowercase();
    let admin_set: HashSet<&str> = props
        .members
        .iter()
        .filter(|m| m.is_admin)
        .map(|m| m.jid.as_str())
        .collect();

    let chips: Vec<GroupMemberEntry> = props
        .members
        .iter()
        .filter(|m| m.is_admin)
        .cloned()
        .collect();
    let rows: Vec<GroupMemberEntry> = props
        .members
        .iter()
        .filter(|m| q.is_empty() || m.display_name.to_lowercase().contains(&q))
        .cloned()
        .collect();

    deferred(
        div()
            .id("gi-edit-admins-modal")
            .absolute()
            .inset_0()
            .bg(theme.surface)
            .flex()
            .flex_col()
            .min_h(Pixels::ZERO)
            .child(
                div()
                    .h(metrics.header_height())
                    .flex_shrink_0()
                    .px(metrics.space_md())
                    .flex()
                    .items_center()
                    .gap(metrics.space_sm())
                    .child(
                        IconButton::new("gi-ea-close", IconName::X)
                            .circular()
                            .on_click(move |w, cx| on_close(None, w, cx)),
                    )
                    .child(
                        div()
                            .text_size(metrics.text_strong())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child("Edit group admins"),
                    ),
            )
            .child(
                div().px(metrics.space_md()).pb(metrics.space_sm()).child(
                    TextInput::new("gi-ea-input", props.admin_search.clone())
                        .pill()
                        .leading_icon(IconName::Search),
                ),
            )
            .when(!chips.is_empty(), |el| {
                el.child(
                    div()
                        .px(metrics.space_md())
                        .pb(metrics.space_sm())
                        .flex()
                        .flex_wrap()
                        .gap(metrics.space_xs())
                        .children(chips.into_iter().map(|m| {
                            div()
                                .px(metrics.space_sm())
                                .py(metrics.space_xxs())
                                .rounded_full()
                                .bg(theme.elevated)
                                .text_size(metrics.text_small())
                                .text_color(theme.foreground)
                                .child(m.display_name)
                        })),
                )
            })
            .child(
                div()
                    .id("gi-ea-scroll")
                    .flex_1()
                    .min_h(Pixels::ZERO)
                    .overflow_y_scroll()
                    .px(metrics.space_md())
                    .flex()
                    .flex_col()
                    .children(rows.into_iter().map(|m| {
                        let checked = admin_set.contains(m.jid.as_str());
                        div()
                            .py(metrics.space_sm())
                            .flex()
                            .items_center()
                            .gap(metrics.space_md())
                            .child(
                                div()
                                    .size(metrics.checkbox_size())
                                    .rounded(theme.radius_sm)
                                    .border_1()
                                    .border_color(if checked {
                                        theme.primary
                                    } else {
                                        theme.border
                                    })
                                    .bg(if checked {
                                        theme.primary
                                    } else {
                                        theme.surface.opacity(0.0)
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(checked, |el| {
                                        el.child(
                                            svg()
                                                .path(IconName::Check.path())
                                                .size(Pixels::from(
                                                    f32::from(metrics.icon_micro()).round(),
                                                ))
                                                .text_color(theme.primary_foreground),
                                        )
                                    }),
                            )
                            .child(if m.avatar.is_some() {
                                Avatar::user_placeholder()
                                    .photo(m.avatar)
                                    .into_any_element()
                            } else {
                                Avatar::from_name(&m.display_name).into_any_element()
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(Pixels::ZERO)
                                    .text_size(metrics.text_body())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child(m.display_name),
                            )
                    })),
            )
            .child(
                div().p(metrics.space_md()).flex().justify_end().child(
                    div()
                        .id("gi-ea-confirm")
                        .size(metrics.avatar_header() + metrics.space_sm())
                        .rounded_full()
                        .bg(theme.primary)
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, w, cx| on_done(None, w, cx))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .path(IconName::Check.path())
                                .size(Pixels::from(f32::from(metrics.space_xl()).round()))
                                .text_color(theme.primary_foreground),
                        ),
                ),
            ),
    )
    .with_priority(35)
    .into_any_element()
}
