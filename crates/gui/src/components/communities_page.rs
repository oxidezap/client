//! Communities workspace column and sub-pages:
//! - `Main`: `Communities` + `+`, `New community`, community cards with
//!   `Announcements`, linked subgroups (up to 3), and `View all`
//! - `Detail(parent_jid)`: `← {Community Name}` + `:` menu, pinned
//!   `Announcements`, `Groups you're in` (`+ Add group` + joined subgroups),
//!   and `Groups you can join`
//! - `AddGroups(parent_jid)`: `← Add groups (N/101)`, `Create new group`,
//!   `Add existing group`, approval notice, and `Groups in this community`
//! - `AddExistingGroups(parent_jid)`: `← Add existing groups (sel/max)`,
//!   search `"Type group name"`, checkboxes (dimmed if already in a community)
//! - `NewGroup(parent_jid)`: `← New group` form inside community
//! - `NewCommunity`: `← New community` form calling `hooks::create_community`

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, App, AppContext as _, Context, Entity, FontWeight,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Pixels, Render,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Window, anchored,
    deferred, div, point, prelude::FluentBuilder as _, svg,
};
use oxidezap_core::{Chat, GroupHierarchy, SubgroupKind};

use crate::stores;
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::motion::{FAST_MS, ease_out_cubic};
use crate::widgets::{
    Avatar, Button, CustomScrollbar, Divider, Heading, IconButton, IconName, Relevancy, Text,
    TextInput, TextInputState, TextScale,
};

const MAX_COMMUNITY_GROUPS: usize = 101;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum CommunitiesSubPage {
    #[default]
    Main,
    Detail(String),
    AddGroups(String),
    AddExistingGroups(String),
    NewGroup(String),
    NewCommunity,
}

pub struct CommunitiesPage {
    scroll: ScrollHandle,
    sub_page: CommunitiesSubPage,
    nav_seq: u64,
    detail_menu_open: bool,
    existing_search_input: Entity<TextInputState>,
    existing_selected: HashSet<String>,
    new_group_name: Entity<TextInputState>,
    new_group_desc: Entity<TextInputState>,
    new_comm_name: Entity<TextInputState>,
    new_comm_desc: Entity<TextInputState>,
}

impl CommunitiesPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let chats = stores::chats(cx);
        let ui = stores::ui(cx);
        cx.observe(&chats, |_, _, cx| cx.notify()).detach();
        cx.observe(&ui, |_, _, cx| cx.notify()).detach();

        let existing_search_input = cx.new(|cx| TextInputState::new("Type group name", cx));
        let new_group_name = cx.new(|cx| TextInputState::new("What's this group's name?", cx));
        let new_group_desc = cx.new(|cx| TextInputState::new("Group description (optional)", cx));
        let new_comm_name = cx.new(|cx| TextInputState::new("Community name", cx));
        let new_comm_desc =
            cx.new(|cx| TextInputState::new("Community description (optional)", cx));

        cx.observe(&existing_search_input, |_, _, cx| cx.notify())
            .detach();
        cx.observe(&new_group_name, |_, _, cx| cx.notify()).detach();
        cx.observe(&new_comm_name, |_, _, cx| cx.notify()).detach();

        Self {
            scroll: ScrollHandle::new(),
            sub_page: CommunitiesSubPage::Main,
            nav_seq: 0,
            detail_menu_open: false,
            existing_search_input,
            existing_selected: HashSet::new(),
            new_group_name,
            new_group_desc,
            new_comm_name,
            new_comm_desc,
        }
    }

    pub fn handle_escape(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.detail_menu_open {
            self.detail_menu_open = false;
            cx.notify();
            return true;
        }
        match &self.sub_page {
            CommunitiesSubPage::Main => false,
            CommunitiesSubPage::Detail(_) | CommunitiesSubPage::NewCommunity => {
                self.set_sub_page(CommunitiesSubPage::Main, cx);
                true
            }
            CommunitiesSubPage::AddGroups(pid) => {
                self.set_sub_page(CommunitiesSubPage::Detail(pid.clone()), cx);
                true
            }
            CommunitiesSubPage::AddExistingGroups(pid) | CommunitiesSubPage::NewGroup(pid) => {
                self.set_sub_page(CommunitiesSubPage::AddGroups(pid.clone()), cx);
                true
            }
        }
    }

    fn set_sub_page(&mut self, next: CommunitiesSubPage, cx: &mut Context<Self>) {
        self.detail_menu_open = false;
        self.sub_page = next;
        self.nav_seq = self.nav_seq.wrapping_add(1);
        self.scroll.set_offset(point(Pixels::ZERO, Pixels::ZERO));
        cx.notify();
    }

    fn subgroup_avatar(
        &self,
        sub: &Chat,
        label: &str,
        is_announcement: bool,
        cx: &App,
    ) -> gpui::AnyElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let photo = crate::hooks::resolve_avatar_image(sub.avatar_cache_key.as_deref(), cx);
        if is_announcement {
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
                        .path(IconName::Megaphone.path())
                        .size(metrics.icon_media())
                        .text_color(theme.primary),
                )
                .into_any_element()
        } else if photo.is_some() {
            Avatar::user_placeholder().photo(photo).into_any_element()
        } else {
            Avatar::from_name(label).group().into_any_element()
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_subgroup_row(
        &self,
        sub: Arc<Chat>,
        label: String,
        is_announcement: bool,
        pinned: bool,
        preview: String,
        ts: String,
        selected: bool,
        cx: &App,
    ) -> gpui::AnyElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let hover_bg = theme.list_hover;
        let active_bg = theme.list_active;
        let sjid = sub.jid.clone();
        let unread = sub.unread_count;
        let avatar = self.subgroup_avatar(&sub, &label, is_announcement, cx);

        div()
            .id(SharedString::from(format!("comm-sub-{sjid}")))
            .w_full()
            .flex_shrink_0()
            .px(metrics.space_md())
            .py(metrics.space_sm())
            .rounded(theme.radius_md)
            .bg(if selected {
                active_bg
            } else {
                theme.surface.opacity(0.0)
            })
            .cursor_pointer()
            .hover(move |s| s.bg(if selected { active_bg } else { hover_bg }))
            .on_click(move |_, _, cx| {
                crate::hooks::select_chat(Some(sjid.clone()), cx);
            })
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
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(metrics.space_sm())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(Pixels::ZERO)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_size(metrics.text_body())
                                    .font_weight(if unread > 0 {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(theme.foreground)
                                    .child(label),
                            )
                            .when(!ts.is_empty(), |el| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .font_family(theme.mono_font_family.clone())
                                        .text_size(metrics.text_micro())
                                        .text_color(if unread > 0 {
                                            theme.primary
                                        } else {
                                            theme.muted_foreground
                                        })
                                        .child(ts),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(metrics.space_sm())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(Pixels::ZERO)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_size(metrics.text_small())
                                    .text_color(theme.muted_foreground)
                                    .child(preview),
                            )
                            .when(pinned, |el| {
                                el.child(
                                    svg()
                                        .path(IconName::Pin.path())
                                        .size(Pixels::from(f32::from(metrics.icon_small()).round()))
                                        .flex_shrink_0()
                                        .text_color(theme.muted_foreground),
                                )
                            })
                            .when(unread > 0, |el| {
                                el.child(
                                    div()
                                        .min_w(metrics.checkbox_size())
                                        .h(metrics.checkbox_size())
                                        .px(metrics.space_xs())
                                        .rounded_full()
                                        .bg(theme.primary)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .font_family(theme.mono_font_family.clone())
                                        .text_size(metrics.text_micro())
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.primary_foreground)
                                        .child(if unread > 99 {
                                            "99+".to_string()
                                        } else {
                                            unread.to_string()
                                        }),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }

    fn render_main(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let now = oxidezap_core::time::now_utc();
        let hover_bg = theme.list_hover;
        let this = cx.entity();

        let (own_jid, own_lid) = {
            let s = stores::session(cx);
            let store = s.read(cx);
            (
                store.account().and_then(|a| a.jid.clone()),
                store.account().and_then(|a| a.lid.clone()),
            )
        };
        let selected_jid = stores::chats(cx).read(cx).selected_jid().map(str::to_owned);

        let groups = {
            let c = stores::chats(cx);
            let store = c.read(cx);
            store
                .communities()
                .into_iter()
                .map(|grp| {
                    let parent_name =
                        store.display_name_for(&grp.parent, own_jid.as_deref(), own_lid.as_deref());
                    let subs = grp
                        .subgroups
                        .into_iter()
                        .map(|sub| {
                            let sname = store.display_name_for(
                                &sub,
                                own_jid.as_deref(),
                                own_lid.as_deref(),
                            );
                            (sub, sname)
                        })
                        .collect::<Vec<_>>();
                    (grp.parent, parent_name, subs)
                })
                .collect::<Vec<_>>()
        };

        let is_empty = groups.is_empty();
        let e_new_hdr = this.clone();
        let e_new_row = this.clone();

        div()
            .size_full()
            .flex()
            .flex_col()
            .min_h(Pixels::ZERO)
            .child(
                div()
                    .w_full()
                    .px(metrics.space_lg())
                    .pt(metrics.space_lg())
                    .pb(metrics.space_sm())
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(Heading::title(crate::tr!(Communities)))
                    .child(
                        IconButton::new("communities-add", IconName::CirclePlus)
                            .circular()
                            .on_click(move |_, cx| {
                                e_new_hdr.update(cx, |v, cx| {
                                    v.set_sub_page(CommunitiesSubPage::NewCommunity, cx);
                                });
                            }),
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
                            .id("communities-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .px(metrics.space_sm())
                            .pb(metrics.space_md())
                            .flex()
                            .flex_col()
                            .gap(metrics.space_sm())
                            .child(
                                div()
                                    .id("comm-new-row")
                                    .w_full()
                                    .flex_shrink_0()
                                    .px(metrics.space_md())
                                    .py(metrics.space_sm())
                                    .rounded(theme.radius_md)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_click(move |_, _, cx| {
                                        e_new_row.update(cx, |v, cx| {
                                            v.set_sub_page(CommunitiesSubPage::NewCommunity, cx);
                                        });
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_md())
                                    .child(
                                        div()
                                            .size(metrics.avatar_row())
                                            .rounded(theme.radius_md)
                                            .bg(theme.primary)
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                svg()
                                                    .path(IconName::NavCommunities.path())
                                                    .size(metrics.icon_media())
                                                    .text_color(theme.primary_foreground),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(metrics.text_strong())
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .child(crate::tr!(NewCommunity)),
                                    ),
                            )
                            .child(Divider::new())
                            .when(is_empty, |el| {
                                el.child(
                                    div().py(metrics.space_xxl()).flex().justify_center().child(
                                        Text::new(crate::tr!(NoCommunitiesYet))
                                            .scale(TextScale::Body)
                                            .relevancy(Relevancy::Muted),
                                    ),
                                )
                            })
                            .children(groups.into_iter().map(|(parent, parent_name, subs)| {
                                let pid = parent.jid.clone();
                                let pid_detail = pid.clone();
                                let pid_hdr = pid.clone();
                                let e_view_all = this.clone();
                                let e_hdr = this.clone();

                                let parent_photo = crate::hooks::resolve_avatar_image(
                                    parent.avatar_cache_key.as_deref(),
                                    cx,
                                );

                                div()
                                    .w_full()
                                    .flex_shrink_0()
                                    .flex()
                                    .flex_col()
                                    .gap(metrics.space_xxs())
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("comm-hdr-{pid_hdr}")))
                                            .w_full()
                                            .px(metrics.space_md())
                                            .py(metrics.space_sm())
                                            .rounded(theme.radius_md)
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(hover_bg))
                                            .on_click(move |_, _, cx| {
                                                e_hdr.update(cx, |v, cx| {
                                                    v.set_sub_page(
                                                        CommunitiesSubPage::Detail(pid_hdr.clone()),
                                                        cx,
                                                    );
                                                });
                                            })
                                            .flex()
                                            .items_center()
                                            .gap(metrics.space_md())
                                            .child(if parent_photo.is_some() {
                                                Avatar::user_placeholder()
                                                    .photo(parent_photo)
                                                    .into_any_element()
                                            } else {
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
                                                    )
                                                    .into_any_element()
                                            })
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w(Pixels::ZERO)
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .whitespace_nowrap()
                                                    .text_size(metrics.text_strong())
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme.foreground)
                                                    .child(parent_name),
                                            ),
                                    )
                                    .children(subs.into_iter().take(3).map(|(sub, sname)| {
                                        let is_announcement = matches!(
                                            sub.group_hierarchy,
                                            Some(GroupHierarchy::Subgroup {
                                                kind: SubgroupKind::Announcement,
                                                ..
                                            })
                                        );
                                        let label = if is_announcement {
                                            crate::tr!(Announcements).to_string()
                                        } else {
                                            sname
                                        };
                                        let preview = sub
                                            .last_message
                                            .as_deref()
                                            .map(|m| {
                                                crate::components::chat_list::single_line_preview(
                                                    m, 52,
                                                )
                                            })
                                            .unwrap_or_else(|| "You were added".to_string());
                                        let ts = sub
                                            .last_message_time
                                            .map(|t| {
                                                crate::components::chat_list::format_timestamp(
                                                    t, now,
                                                )
                                            })
                                            .unwrap_or_default();
                                        let is_sel = selected_jid.as_deref() == Some(&sub.jid);
                                        self.render_subgroup_row(
                                            sub,
                                            label,
                                            is_announcement,
                                            false,
                                            preview,
                                            ts,
                                            is_sel,
                                            cx,
                                        )
                                    }))
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "comm-view-all-{pid_detail}"
                                            )))
                                            .px(metrics.space_md())
                                            .py(metrics.space_xs())
                                            .rounded(theme.radius_sm)
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(hover_bg))
                                            .on_click(move |_, _, cx| {
                                                e_view_all.update(cx, |v, cx| {
                                                    v.set_sub_page(
                                                        CommunitiesSubPage::Detail(
                                                            pid_detail.clone(),
                                                        ),
                                                        cx,
                                                    );
                                                });
                                            })
                                            .child(
                                                Text::new(crate::tr!(ViewAll))
                                                    .scale(TextScale::Meta)
                                                    .semibold()
                                                    .relevancy(Relevancy::Accent),
                                            ),
                                    )
                                    .child(div().pt(metrics.space_xs()).child(Divider::new()))
                            })),
                    )
                    .child(CustomScrollbar::vertical(
                        "communities-scrollbar",
                        self.scroll.clone(),
                    )),
            )
            .into_any_element()
    }

    fn render_sub_header(
        &self,
        title: String,
        back_target: CommunitiesSubPage,
        trailing: Option<gpui::AnyElement>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let this = cx.entity();

        div()
            .w_full()
            .h(metrics.header_height())
            .flex_shrink_0()
            .px(metrics.space_md())
            .flex()
            .items_center()
            .justify_between()
            .gap(metrics.space_sm())
            .child(
                div()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .flex()
                    .items_center()
                    .gap(metrics.space_sm())
                    .child(
                        IconButton::new("comm-sub-back", IconName::ArrowLeft)
                            .circular()
                            .on_click(move |_, cx| {
                                this.update(cx, |v, cx| {
                                    v.set_sub_page(back_target.clone(), cx);
                                });
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(Pixels::ZERO)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(metrics.text_strong())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child(title),
                    ),
            )
            .when_some(trailing, |el, t| el.child(t))
            .into_any_element()
    }

    fn render_detail(&self, parent_jid: String, cx: &mut Context<Self>) -> gpui::AnyElement {
        let now = oxidezap_core::time::now_utc();
        let this = cx.entity();

        let (own_jid, own_lid) = {
            let s = stores::session(cx);
            let store = s.read(cx);
            (
                store.account().and_then(|a| a.jid.clone()),
                store.account().and_then(|a| a.lid.clone()),
            )
        };
        let selected_jid = stores::chats(cx).read(cx).selected_jid().map(str::to_owned);

        let (parent_name, announcements, joined) = {
            let c = stores::chats(cx);
            let store = c.read(cx);
            let Some(grp) = store
                .communities()
                .into_iter()
                .find(|g| g.parent.jid == parent_jid)
            else {
                return self.render_main(cx);
            };
            let pname = store.display_name_for(&grp.parent, own_jid.as_deref(), own_lid.as_deref());
            let mut anns = Vec::new();
            let mut regs = Vec::new();
            for sub in grp.subgroups {
                let sname = store.display_name_for(&sub, own_jid.as_deref(), own_lid.as_deref());
                let is_ann = matches!(
                    sub.group_hierarchy,
                    Some(GroupHierarchy::Subgroup {
                        kind: SubgroupKind::Announcement,
                        ..
                    })
                );
                if is_ann {
                    anns.push((sub, crate::tr!(Announcements).to_string()));
                } else {
                    regs.push((sub, sname));
                }
            }
            (pname, anns, regs)
        };

        let e_menu = this.clone();
        let e_add_row = this.clone();
        let pid_add_row = parent_jid.clone();
        let pid_menu_add = parent_jid.clone();
        let e_menu_add = this.clone();
        let e_menu_close = this;
        let menu_open = self.detail_menu_open;

        let more_btn = IconButton::new("comm-detail-more", IconName::MoreVertical)
            .circular()
            .on_click(move |_, cx| {
                e_menu.update(cx, |v, cx| {
                    v.detail_menu_open = !v.detail_menu_open;
                    cx.notify();
                });
            })
            .into_any_element();

        let header =
            self.render_sub_header(parent_name, CommunitiesSubPage::Main, Some(more_btn), cx);
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let hover_bg = theme.list_hover;
        let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());

        let menu_popover = menu_open.then(|| {
            deferred(
                anchored()
                    .position(point(
                        metrics.nav_rail_width() + metrics.sidebar_width_min() - metrics.space_lg(),
                        metrics.header_height(),
                    ))
                    .snap_to_window_with_margin(metrics.space_md())
                    .child(
                        div()
                            .id("comm-detail-menu-panel")
                            .min_w(metrics.gallery_col_date())
                            .p(metrics.space_xs())
                            .rounded(theme.radius_lg)
                            .bg(theme.elevated)
                            .border_1()
                            .border_color(theme.border)
                            .occlude()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .flex_col()
                            .gap(metrics.space_xxs())
                            .child(
                                div()
                                    .id("comm-menu-add-group")
                                    .px(metrics.space_md())
                                    .py(metrics.space_sm())
                                    .rounded(theme.radius_sm)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_click(move |_, _, cx| {
                                        e_menu_add.update(cx, |v, cx| {
                                            v.set_sub_page(
                                                CommunitiesSubPage::AddGroups(pid_menu_add.clone()),
                                                cx,
                                            );
                                        });
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_md())
                                    .child(
                                        svg()
                                            .path(IconName::UserPlus.path())
                                            .size(icon_sm)
                                            .text_color(theme.foreground),
                                    )
                                    .child(
                                        div()
                                            .text_size(metrics.text_secondary())
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .child("Add group"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("comm-menu-dismiss")
                                    .px(metrics.space_md())
                                    .py(metrics.space_sm())
                                    .rounded(theme.radius_sm)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_click(move |_, _, cx| {
                                        e_menu_close.update(cx, |v, cx| {
                                            v.detail_menu_open = false;
                                            cx.notify();
                                        });
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_md())
                                    .child(
                                        svg()
                                            .path(IconName::X.path())
                                            .size(icon_sm)
                                            .text_color(theme.muted_foreground),
                                    )
                                    .child(
                                        div()
                                            .text_size(metrics.text_secondary())
                                            .text_color(theme.muted_foreground)
                                            .child(crate::tr!(Cancel)),
                                    ),
                            ),
                    ),
            )
            .with_priority(30)
        });

        div()
            .relative()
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
                            .id("comm-detail-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .px(metrics.space_sm())
                            .pb(metrics.space_md())
                            .flex()
                            .flex_col()
                            .gap(metrics.space_xs())
                            .children(announcements.into_iter().map(|(sub, label)| {
                                let preview = sub
                                    .last_message
                                    .as_deref()
                                    .map(|m| {
                                        crate::components::chat_list::single_line_preview(m, 48)
                                    })
                                    .unwrap_or_else(|| "You were added".to_string());
                                let ts = sub
                                    .last_message_time
                                    .map(|t| crate::components::chat_list::format_timestamp(t, now))
                                    .unwrap_or_default();
                                let is_sel = selected_jid.as_deref() == Some(&sub.jid);
                                self.render_subgroup_row(
                                    sub, label, true, true, preview, ts, is_sel, cx,
                                )
                            }))
                            .child(
                                div()
                                    .px(metrics.space_md())
                                    .pt(metrics.space_md())
                                    .pb(metrics.space_xs())
                                    .text_size(metrics.text_small())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.muted_foreground)
                                    .child("Groups you're in"),
                            )
                            .child(
                                div()
                                    .id("comm-detail-add-group")
                                    .w_full()
                                    .flex_shrink_0()
                                    .px(metrics.space_md())
                                    .py(metrics.space_sm())
                                    .rounded(theme.radius_md)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_click(move |_, _, cx| {
                                        e_add_row.update(cx, |v, cx| {
                                            v.set_sub_page(
                                                CommunitiesSubPage::AddGroups(pid_add_row.clone()),
                                                cx,
                                            );
                                        });
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_md())
                                    .child(
                                        div()
                                            .size(metrics.avatar_row())
                                            .rounded_full()
                                            .bg(theme.primary)
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                svg()
                                                    .path(IconName::UserPlus.path())
                                                    .size(metrics.icon_media())
                                                    .text_color(theme.primary_foreground),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(metrics.text_body())
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .child("Add group"),
                                    ),
                            )
                            .children(joined.into_iter().map(|(sub, label)| {
                                let preview = sub
                                    .last_message
                                    .as_deref()
                                    .map(|m| {
                                        crate::components::chat_list::single_line_preview(m, 48)
                                    })
                                    .unwrap_or_else(|| "You were added".to_string());
                                let ts = sub
                                    .last_message_time
                                    .map(|t| crate::components::chat_list::format_timestamp(t, now))
                                    .unwrap_or_default();
                                let is_sel = selected_jid.as_deref() == Some(&sub.jid);
                                self.render_subgroup_row(
                                    sub, label, false, false, preview, ts, is_sel, cx,
                                )
                            }))
                            .child(
                                div()
                                    .px(metrics.space_md())
                                    .pt(metrics.space_lg())
                                    .pb(metrics.space_xs())
                                    .text_size(metrics.text_small())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.muted_foreground)
                                    .child("Groups you can join"),
                            )
                            .child(
                                div()
                                    .px(metrics.space_md())
                                    .py(metrics.space_sm())
                                    .text_size(metrics.text_small())
                                    .text_color(theme.muted_foreground)
                                    .child("No other groups to join right now."),
                            ),
                    )
                    .child(CustomScrollbar::vertical(
                        "comm-detail-scrollbar",
                        self.scroll.clone(),
                    )),
            )
            .when_some(menu_popover, |el, pop| el.child(pop))
            .into_any_element()
    }

    fn render_add_groups(&self, parent_jid: String, cx: &mut Context<Self>) -> gpui::AnyElement {
        let this = cx.entity();

        let (own_jid, own_lid) = {
            let s = stores::session(cx);
            let store = s.read(cx);
            (
                store.account().and_then(|a| a.jid.clone()),
                store.account().and_then(|a| a.lid.clone()),
            )
        };

        let existing_subs = {
            let c = stores::chats(cx);
            let store = c.read(cx);
            store
                .communities()
                .into_iter()
                .find(|g| g.parent.jid == parent_jid)
                .map(|grp| {
                    grp.subgroups
                        .into_iter()
                        .map(|sub| {
                            let sname = store.display_name_for(
                                &sub,
                                own_jid.as_deref(),
                                own_lid.as_deref(),
                            );
                            (sub, sname)
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        };

        let header = self.render_sub_header(
            format!(
                "Add groups ({}/{MAX_COMMUNITY_GROUPS})",
                existing_subs.len()
            ),
            CommunitiesSubPage::Detail(parent_jid.clone()),
            None,
            cx,
        );
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let hover_bg = theme.list_hover;

        let e_new = this.clone();
        let pid_new = parent_jid.clone();
        let e_exist = this;
        let pid_exist = parent_jid;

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
                            .id("comm-add-groups-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .px(metrics.space_sm())
                            .pb(metrics.space_md())
                            .flex()
                            .flex_col()
                            .gap(metrics.space_xs())
                            .child(
                                div()
                                    .id("comm-add-create-new")
                                    .w_full()
                                    .px(metrics.space_md())
                                    .py(metrics.space_sm())
                                    .rounded(theme.radius_md)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_click(move |_, _, cx| {
                                        e_new.update(cx, |v, cx| {
                                            v.set_sub_page(
                                                CommunitiesSubPage::NewGroup(pid_new.clone()),
                                                cx,
                                            );
                                        });
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_md())
                                    .child(
                                        div()
                                            .size(metrics.avatar_row())
                                            .rounded_full()
                                            .bg(theme.primary)
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                svg()
                                                    .path(IconName::UserPlus.path())
                                                    .size(metrics.icon_media())
                                                    .text_color(theme.primary_foreground),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(metrics.text_body())
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .child("Create new group"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("comm-add-existing")
                                    .w_full()
                                    .px(metrics.space_md())
                                    .py(metrics.space_sm())
                                    .rounded(theme.radius_md)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_click(move |_, _, cx| {
                                        e_exist.update(cx, |v, cx| {
                                            v.existing_selected.clear();
                                            v.existing_search_input.update(cx, |i, cx| i.clear(cx));
                                            v.set_sub_page(
                                                CommunitiesSubPage::AddExistingGroups(
                                                    pid_exist.clone(),
                                                ),
                                                cx,
                                            );
                                        });
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_md())
                                    .child(
                                        div()
                                            .size(metrics.avatar_row())
                                            .rounded_full()
                                            .bg(theme.primary)
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                svg()
                                                    .path(IconName::Plus.path())
                                                    .size(metrics.icon_media())
                                                    .text_color(theme.primary_foreground),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(metrics.text_body())
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .child("Add existing group"),
                                    ),
                            )
                            .child(
                                div()
                                    .px(metrics.space_md())
                                    .py(metrics.space_sm())
                                    .text_size(metrics.text_small())
                                    .text_color(theme.muted_foreground)
                                    .child(
                                        "Based on this community's settings, members can suggest groups for admin approval.",
                                    ),
                            )
                            .child(
                                div()
                                    .px(metrics.space_md())
                                    .pt(metrics.space_md())
                                    .pb(metrics.space_xs())
                                    .text_size(metrics.text_small())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.muted_foreground)
                                    .child("Groups in this community"),
                            )
                            .children(existing_subs.into_iter().map(|(sub, sname)| {
                                let is_ann = matches!(
                                    sub.group_hierarchy,
                                    Some(GroupHierarchy::Subgroup {
                                        kind: SubgroupKind::Announcement,
                                        ..
                                    })
                                );
                                let label = if is_ann {
                                    crate::tr!(Announcements).to_string()
                                } else {
                                    sname
                                };
                                let avatar = self.subgroup_avatar(&sub, &label, is_ann, cx);
                                div()
                                    .w_full()
                                    .px(metrics.space_md())
                                    .py(metrics.space_sm())
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_md())
                                    .child(avatar)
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
                                            .child(label),
                                    )
                            })),
                    )
                    .child(CustomScrollbar::vertical(
                        "comm-add-groups-scrollbar",
                        self.scroll.clone(),
                    )),
            )
            .into_any_element()
    }

    fn render_add_existing_groups(
        &self,
        parent_jid: String,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let this = cx.entity();
        let query = self
            .existing_search_input
            .read(cx)
            .value()
            .trim()
            .to_lowercase();

        let (own_jid, own_lid) = {
            let s = stores::session(cx);
            let store = s.read(cx);
            (
                store.account().and_then(|a| a.jid.clone()),
                store.account().and_then(|a| a.lid.clone()),
            )
        };

        let (remaining, candidates) = {
            let c = stores::chats(cx);
            let store = c.read(cx);
            let communities = store.communities();
            let mut parent_names: HashMap<String, String> = HashMap::new();
            let mut in_comm: HashMap<String, String> = HashMap::new();
            let mut current_count = 0usize;
            for grp in &communities {
                let pname =
                    store.display_name_for(&grp.parent, own_jid.as_deref(), own_lid.as_deref());
                parent_names.insert(grp.parent.jid.clone(), pname.clone());
                if grp.parent.jid == parent_jid {
                    current_count = grp.subgroups.len();
                }
                for sub in &grp.subgroups {
                    in_comm.insert(sub.jid.clone(), pname.clone());
                }
            }
            let rem = MAX_COMMUNITY_GROUPS.saturating_sub(current_count);
            let list = store
                .visible_chats(own_jid.as_deref(), own_lid.as_deref())
                .into_iter()
                .filter(|ch| ch.is_group && !parent_names.contains_key(&ch.jid))
                .filter_map(|ch| {
                    let name = store.display_name_for(&ch, own_jid.as_deref(), own_lid.as_deref());
                    if !query.is_empty() && !name.to_lowercase().contains(&query) {
                        return None;
                    }
                    let already_in = in_comm.get(&ch.jid).cloned();
                    Some((ch, name, already_in))
                })
                .collect::<Vec<_>>();
            (rem, list)
        };

        let selected_count = self.existing_selected.len();
        let header = self.render_sub_header(
            format!("Add existing groups ({selected_count}/{remaining})"),
            CommunitiesSubPage::AddGroups(parent_jid.clone()),
            None,
            cx,
        );
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let hover_bg = theme.list_hover;

        let e_submit = this.clone();
        let pid_done = parent_jid;

        div()
            .size_full()
            .flex()
            .flex_col()
            .min_h(Pixels::ZERO)
            .child(header)
            .child(
                div()
                    .px(metrics.space_lg())
                    .py(metrics.space_sm())
                    .text_center()
                    .text_size(metrics.text_small())
                    .text_color(theme.muted_foreground)
                    .child(
                        "If approved by community admins, everyone in the groups will be added to the community.",
                    ),
            )
            .child(
                div()
                    .px(metrics.space_lg())
                    .pb(metrics.space_sm())
                    .child(TextInput::new(
                        "comm-existing-search",
                        self.existing_search_input.clone(),
                    )),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(Pixels::ZERO)
                    .w_full()
                    .child(
                        div()
                            .id("comm-existing-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .px(metrics.space_sm())
                            .pb(metrics.space_md())
                            .flex()
                            .flex_col()
                            .gap(metrics.space_xxs())
                            .children(candidates.into_iter().map(|(ch, name, already_in)| {
                                let cjid = ch.jid.clone();
                                let disabled = already_in.is_some();
                                let checked = self.existing_selected.contains(&cjid);
                                let e_tog = this.clone();
                                let cjid_tog = cjid.clone();
                                let sub_text = already_in
                                    .as_deref()
                                    .map(|p| format!("Already added to \"{p}\""))
                                    .unwrap_or_else(|| {
                                        if ch.participants.is_empty() {
                                            "Group".to_string()
                                        } else {
                                            format!("{} members", ch.participants.len())
                                        }
                                    });
                                let photo = crate::hooks::resolve_avatar_image(
                                    ch.avatar_cache_key.as_deref(),
                                    cx,
                                );

                                div()
                                    .id(SharedString::from(format!("comm-exist-{cjid}")))
                                    .w_full()
                                    .px(metrics.space_md())
                                    .py(metrics.space_sm())
                                    .rounded(theme.radius_md)
                                    .when(disabled, |el| el.opacity(0.5))
                                    .when(!disabled, |el| {
                                        el.cursor_pointer()
                                            .hover(move |s| s.bg(hover_bg))
                                            .on_click(move |_, _, cx| {
                                                e_tog.update(cx, |v, cx| {
                                                    if !v.existing_selected.remove(&cjid_tog)
                                                        && v.existing_selected.len() < remaining
                                                    {
                                                        v.existing_selected
                                                            .insert(cjid_tog.clone());
                                                    }
                                                    cx.notify();
                                                });
                                            })
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_md())
                                    .child(
                                        div()
                                            .size(metrics.checkbox_size())
                                            .flex_shrink_0()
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
                                    .child(if photo.is_some() {
                                        Avatar::user_placeholder().photo(photo).into_any_element()
                                    } else {
                                        Avatar::from_name(&name).group().into_any_element()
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
                                                    .child(name),
                                            )
                                            .child(
                                                div()
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .whitespace_nowrap()
                                                    .text_size(metrics.text_small())
                                                    .text_color(theme.muted_foreground)
                                                    .child(sub_text),
                                            ),
                                    )
                            })),
                    )
                    .child(CustomScrollbar::vertical(
                        "comm-existing-scrollbar",
                        self.scroll.clone(),
                    )),
            )
            .when(selected_count > 0, |el| {
                el.child(
                    div()
                        .p(metrics.space_md())
                        .border_t_1()
                        .border_color(theme.border_subtle)
                        .flex()
                        .justify_center()
                        .child(
                            Button::new(
                                "comm-existing-confirm",
                                format!("Add {selected_count} selected"),
                            )
                            .on_click(move |_, cx| {
                                e_submit.update(cx, |v, cx| {
                                    v.existing_selected.clear();
                                    v.set_sub_page(
                                        CommunitiesSubPage::Detail(pid_done.clone()),
                                        cx,
                                    );
                                });
                            }),
                        ),
                )
            })
            .into_any_element()
    }

    fn render_new_group(&self, parent_jid: String, cx: &mut Context<Self>) -> gpui::AnyElement {
        let header = self.render_sub_header(
            crate::tr!(NewGroup).to_string(),
            CommunitiesSubPage::AddGroups(parent_jid),
            None,
            cx,
        );
        let theme = cx.theme();
        let metrics = cx.product().metrics;

        div()
            .size_full()
            .flex()
            .flex_col()
            .min_h(Pixels::ZERO)
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h(Pixels::ZERO)
                    .px(metrics.space_lg())
                    .py(metrics.space_lg())
                    .flex()
                    .flex_col()
                    .gap(metrics.space_lg())
                    .child(
                        div().w_full().flex().justify_center().child(
                            div()
                                .size(metrics.avatar_call() + metrics.space_xxl())
                                .rounded_full()
                                .bg(theme.elevated)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    svg()
                                        .path(IconName::Users.path())
                                        .size(metrics.avatar_header())
                                        .text_color(theme.muted_foreground),
                                ),
                        ),
                    )
                    .child(TextInput::new(
                        "comm-new-group-name",
                        self.new_group_name.clone(),
                    ))
                    .child(
                        div()
                            .p(metrics.space_md())
                            .rounded(theme.radius_md)
                            .bg(theme.elevated)
                            .child(TextInput::new(
                                "comm-new-group-desc",
                                self.new_group_desc.clone(),
                            )),
                    )
                    .child(
                        div()
                            .text_size(metrics.text_small())
                            .text_color(theme.muted_foreground)
                            .child(
                                "This group suggestion must be approved by a community admin. If approved, anyone in the community can join it.",
                            ),
                    )
                    .child(Divider::new())
                    .child(
                        div()
                            .py(metrics.space_xs())
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(metrics.text_body())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child("Group permissions"),
                            )
                            .child(
                                svg()
                                    .path(IconName::ChevronRight.path())
                                    .size(Pixels::from(f32::from(metrics.icon_small()).round()))
                                    .text_color(theme.muted_foreground),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_new_community(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let this = cx.entity();
        let can_create = !self.new_comm_name.read(cx).value().trim().is_empty();
        let header = self.render_sub_header(
            crate::tr!(NewCommunity).to_string(),
            CommunitiesSubPage::Main,
            None,
            cx,
        );
        let theme = cx.theme();
        let metrics = cx.product().metrics;

        div()
            .size_full()
            .flex()
            .flex_col()
            .min_h(Pixels::ZERO)
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h(Pixels::ZERO)
                    .px(metrics.space_lg())
                    .py(metrics.space_lg())
                    .flex()
                    .flex_col()
                    .gap(metrics.space_lg())
                    .child(
                        div().w_full().flex().justify_center().child(
                            div()
                                .size(metrics.avatar_call() + metrics.space_xxl())
                                .rounded(theme.radius_lg)
                                .bg(theme.elevated)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    svg()
                                        .path(IconName::NavCommunities.path())
                                        .size(metrics.avatar_header())
                                        .text_color(theme.muted_foreground),
                                ),
                        ),
                    )
                    .child(TextInput::new("comm-new-name", self.new_comm_name.clone()))
                    .child(
                        div()
                            .p(metrics.space_md())
                            .rounded(theme.radius_md)
                            .bg(theme.elevated)
                            .child(TextInput::new("comm-new-desc", self.new_comm_desc.clone())),
                    )
                    .child(
                        div().pt(metrics.space_md()).flex().justify_center().child(
                            Button::new("comm-create-submit", "Create community")
                                .disabled(!can_create)
                                .on_click(move |_, cx| {
                                    this.update(cx, |v, cx| {
                                        let name =
                                            v.new_comm_name.read(cx).value().trim().to_string();
                                        let desc_raw =
                                            v.new_comm_desc.read(cx).value().trim().to_string();
                                        let desc = (!desc_raw.is_empty()).then_some(desc_raw);
                                        if !name.is_empty() {
                                            crate::hooks::create_community(name, desc, cx);
                                            v.new_comm_name.update(cx, |i, cx| i.clear(cx));
                                            v.new_comm_desc.update(cx, |i, cx| i.clear(cx));
                                            v.set_sub_page(CommunitiesSubPage::Main, cx);
                                        }
                                    });
                                }),
                        ),
                    ),
            )
            .into_any_element()
    }
}

impl Render for CommunitiesPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = crate::hooks::perf_monitor::ElementRenderGuard::begin(
            crate::hooks::perf_monitor::ElementKind::CommunitiesPage,
        );
        let body = match self.sub_page.clone() {
            CommunitiesSubPage::Main => self.render_main(cx),
            CommunitiesSubPage::Detail(pid) => self.render_detail(pid, cx),
            CommunitiesSubPage::AddGroups(pid) => self.render_add_groups(pid, cx),
            CommunitiesSubPage::AddExistingGroups(pid) => self.render_add_existing_groups(pid, cx),
            CommunitiesSubPage::NewGroup(pid) => self.render_new_group(pid, cx),
            CommunitiesSubPage::NewCommunity => self.render_new_community(cx),
        };
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let viewport_w = window.viewport_size().width;
        let is_narrow = stores::UiStore::is_narrow_viewport(viewport_w, metrics);
        let sidebar_width = if is_narrow {
            Pixels::from(
                (f32::from(viewport_w) - f32::from(metrics.nav_rail_width()))
                    .max(f32::from(metrics.sidebar_width_min())),
            )
        } else {
            stores::ui(cx)
                .read(cx)
                .effective_sidebar_width(viewport_w, metrics)
        };

        div()
            .id("communities-column")
            .when(is_narrow, |el| el.flex_1().min_w(Pixels::ZERO))
            .when(!is_narrow, |el| el.w(sidebar_width).flex_shrink_0())
            .h_full()
            .bg(theme.surface)
            .overflow_hidden()
            .child(div().size_full().child(body).with_animation(
                SharedString::from(format!("comm-sub-enter-{}", self.nav_seq)),
                Animation::new(Duration::from_millis(FAST_MS)).with_easing(ease_out_cubic),
                |el, delta| el.opacity(0.65 + 0.35 * delta),
            ))
    }
}

/// Right-hand Communities overview pane (`Create communities` + E2E footer).
pub fn render_communities_detail(cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;

    div()
        .id("communities-detail-pane")
        .flex_1()
        .h_full()
        .bg(theme.surface)
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(metrics.space_lg())
                .p(metrics.space_xxl())
                .child(
                    svg()
                        .path(IconName::NavCommunities.path())
                        .size(metrics.avatar_call())
                        .text_color(theme.muted_foreground.opacity(0.45)),
                )
                .child(Heading::display(crate::tr!(CreateCommunities)).centered())
                .child(
                    div().max_w(metrics.notice_width()).child(
                        Text::new(crate::tr!(CreateCommunitiesDesc))
                            .scale(TextScale::Body)
                            .relevancy(Relevancy::Muted)
                            .centered(),
                    ),
                ),
        )
        .child(
            div()
                .pb(metrics.space_lg())
                .flex()
                .items_center()
                .justify_center()
                .gap(metrics.space_xs())
                .child(
                    svg()
                        .path(IconName::Lock.path())
                        .size(Pixels::from(f32::from(metrics.icon_micro()).round()))
                        .text_color(theme.muted_foreground),
                )
                .child(
                    Text::new(crate::tr!(PersonalCommunitiesEncrypted))
                        .scale(TextScale::Micro)
                        .relevancy(Relevancy::Muted),
                ),
        )
}
