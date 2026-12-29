//! Status sidebar matching WhatsApp Desktop: bold header with overflow menu +
//! circled `+`, `My status` & `Add channel status` rows with green `+` badges,
//! clean `Recent` list with segmented arc status rings, and UI font typography.

use std::{cell::RefCell, rc::Rc};

use gpui::prelude::*;
use gpui::{App, Entity, FontWeight, IntoElement, Pixels, SharedString, Size, div, size};
use gpui_component::ActiveTheme as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::Input;
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::scroll::Scrollbar;
use gpui_component::{Disableable as _, Icon, IconName, Selectable as _};
use gpui_component::{VirtualListScrollHandle, v_virtual_list};
use oxidezap_core::{StatusAuthor, StatusFeed};

use super::status_ring;
use crate::state::WhatsAppApp;
use crate::theme::Metrics;
use crate::ui::{
    AvatarNode, EmptyState, OverlayLayer, PageHeader, Panel, ProductIcon, ResponsiveLayout,
    SelectionCheckbox, SpacingScale, SurfaceRole, parts,
};
use crate::utils::format_status_time;

pub struct StatusListProps {
    pub feed: StatusFeed,
    pub author_avatars: std::collections::HashMap<String, String>,
    pub self_avatar_key: Option<String>,
    pub selected: StatusSelection,
    pub scroll: gpui::ScrollHandle,
    pub privacy_open: bool,
    pub privacy: Option<oxidezap_ipc::StatusPrivacyDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum StatusSelection {
    #[default]
    None,
    Mine,
    Author(String),
}

impl StatusSelection {
    #[must_use]
    pub fn of(author: Option<&str>) -> Self {
        match author {
            None => Self::None,
            Some("") => Self::Mine,
            Some(jid) => Self::Author(jid.to_string()),
        }
    }

    fn is(&self, jid: &str) -> bool {
        matches!(self, Self::Author(open) if open == jid)
    }
}

pub fn render_status_list(
    props: StatusListProps,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    _cx: &App,
) -> impl IntoElement + use<> {
    StatusList {
        props,
        entity,
        layout,
    }
}

#[derive(IntoElement)]
struct StatusList {
    props: StatusListProps,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
}

impl gpui::RenderOnce for StatusList {
    fn render(self, window: &mut gpui::Window, cx: &mut App) -> impl IntoElement {
        let Self {
            props,
            entity,
            layout,
        } = self;
        let focus = window
            .use_keyed_state("status-list-focus", cx, |_, cx| {
                cx.focus_handle().tab_stop(false)
            })
            .read(cx)
            .clone();
        let eager = window.last_input_was_keyboard()
            || window.is_a11y_active()
            || focus.contains_focused(window, cx);
        let metrics = *layout.metrics();
        if props.privacy_open {
            return render_status_privacy_panel(props.privacy.as_ref(), entity, layout, cx)
                .into_any_element();
        }
        let scroll = props.scroll.clone();

        let mut panel = Panel::new(metrics).surface(SurfaceRole::Sidebar);
        if !layout.is_mobile() {
            panel = panel.width(layout.sidebar_width()).border_right(true);
        }

        panel
            .child(
                div()
                    .id("status-list-focus")
                    .track_focus(&focus)
                    .flex()
                    .flex_col()
                    .size_full()
                    .min_h(Pixels::ZERO)
                    .child(render_title_bar(entity.clone(), metrics, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_h(Pixels::ZERO)
                            .relative()
                            .child(render_rows(props, entity, layout, eager, cx))
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .child(Scrollbar::vertical(&scroll)),
                            ),
                    ),
            )
            .into_any_element()
    }
}

fn render_rows(
    props: StatusListProps,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    eager: bool,
    cx: &App,
) -> gpui::AnyElement {
    let metrics = *layout.metrics();
    let authors = props.feed.authors().len();
    let content_height = layout.chat_item_height() * (authors as f32 + 2.0)
        + metrics.space_sm()
        + metrics.space_lg() * 2.
        + section_height(metrics);
    let long_list =
        authors > 0 && content_height > layout.viewport().height - metrics.sidebar_header_height();
    if eager || !long_list {
        return div()
            .id("status-list")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&props.scroll)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .px(metrics.space_md())
                    .pb(metrics.space_lg())
                    .child(render_mine(&props, entity.clone(), layout, false, cx))
                    .child(render_add_channel_status(entity.clone(), layout, cx))
                    .children(render_recent(&props, entity, layout, cx)),
            )
            .into_any_element();
    }
    let total_rows = authors + 3;
    let sizes = status_row_sizes(authors, layout);
    let scroll = VirtualListScrollHandle::from(props.scroll.clone());
    let rows_entity = entity.clone();
    v_virtual_list(entity, "status-list", sizes, move |_, range, _, cx| {
        range
            .map(|ix| {
                let row = match ix {
                    0 => render_mine(&props, rows_entity.clone(), layout, true, cx)
                        .into_any_element(),
                    1 => render_add_channel_status(rows_entity.clone(), layout, cx)
                        .into_any_element(),
                    2 => section_label(crate::tr!(Recent), metrics, cx).into_any_element(),
                    _ => {
                        let author = &props.feed.authors()[ix - 3];
                        let avatar_key = props.author_avatars.get(&author.jid).map(String::as_str);
                        render_author_row(
                            author,
                            avatar_key,
                            props.selected.is(&author.jid),
                            None,
                            rows_entity.clone(),
                            layout,
                            cx,
                        )
                        .into_any_element()
                    }
                };
                div()
                    .px(metrics.space_md())
                    .when(ix == total_rows - 1, |el| el.pb(metrics.space_lg()))
                    .child(row)
            })
            .collect()
    })
    .track_scroll(&scroll)
    .size_full()
    .into_any_element()
}

fn section_height(metrics: Metrics) -> Pixels {
    metrics.text_secondary() * 1.5 + metrics.space_md()
}

fn status_row_sizes(authors: usize, layout: ResponsiveLayout) -> Rc<Vec<Size<Pixels>>> {
    type Cached = (usize, Pixels, Metrics, Rc<Vec<Size<Pixels>>>);
    thread_local! { static SIZES: RefCell<Option<Cached>> = const { RefCell::new(None) }; }
    let width = layout.sidebar_width();
    let metrics = *layout.metrics();
    SIZES.with(|held| {
        let mut held = held.borrow_mut();
        if let Some((count, old_width, old_metrics, sizes)) = held.as_ref()
            && *count == authors
            && *old_width == width
            && *old_metrics == metrics
        {
            return Rc::clone(sizes);
        }
        let mut sizes = vec![size(width, layout.chat_item_height()); authors + 3];
        sizes[0].height += metrics.space_xs();
        sizes[1].height += metrics.space_sm();
        sizes[2].height = section_height(metrics);
        let last = sizes.len() - 1;
        sizes[last].height += metrics.space_lg();
        let sizes = Rc::new(sizes);
        *held = Some((authors, width, metrics, Rc::clone(&sizes)));
        sizes
    })
}

fn render_title_bar(
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let can_post = entity.read(cx).can_send();
    let menu_entity = entity.clone();
    let add_entity = entity;

    PageHeader::new(crate::tr!(Status), metrics)
        .surface(SurfaceRole::Sidebar)
        .height(metrics.sidebar_header_height())
        .padding_x(SpacingScale::Xl)
        .bordered(false)
        .trailing(
            div()
                .flex()
                .items_center()
                .gap(metrics.space_xxs())
                .child(
                    parts::icon_button(
                        "status-menu",
                        Icon::new(IconName::EllipsisVertical),
                        crate::tr!(More),
                        metrics.icon_button(),
                    )
                    .rounded_full()
                    .cursor_pointer()
                    .dropdown_menu(move |menu, _, _| {
                        let e_privacy = menu_entity.clone();
                        menu.item(
                            PopupMenuItem::new("Status privacy")
                                .icon(Icon::new(ProductIcon::Lock))
                                .on_click(move |_, _, cx| {
                                    e_privacy.update(cx, |app, cx| app.open_status_privacy(cx));
                                }),
                        )
                    }),
                )
                .child(
                    parts::icon_button(
                        "status-add",
                        Icon::new(ProductIcon::CirclePlus),
                        crate::tr!(AddStatus),
                        metrics.icon_button(),
                    )
                    .rounded_full()
                    .cursor_pointer()
                    .disabled(!can_post)
                    .on_click(move |_, window, cx| {
                        add_entity.update(cx, |app, cx| app.begin_status_post(window, cx));
                    }),
                ),
        )
}

fn render_plus_badge(ground: gpui::Hsla, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    let badge_sz = (metrics.icon() * 1.05).max(metrics.checkbox_size_sm());
    div()
        .absolute()
        .bottom(-metrics.hairline())
        .right(-metrics.hairline())
        .size(badge_sz)
        .rounded_full()
        .bg(cx.theme().primary)
        .border_2()
        .border_color(ground)
        .flex()
        .items_center()
        .justify_center()
        .child(
            Icon::new(IconName::Plus)
                .size(badge_sz * 0.62)
                .text_color(cx.theme().primary_foreground),
        )
}

fn render_mine(
    props: &StatusListProps,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    bounded: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = *layout.metrics();
    let mine = props.feed.mine();
    let is_selected = props.selected == StatusSelection::Mine;
    let ground = if is_selected {
        cx.theme().list_active
    } else {
        cx.theme().sidebar
    };
    let avatar_sz = layout.avatar_size() - metrics.space_xs();
    let subtitle: SharedString = match mine {
        Some(author) => format_status_time(&author.latest).into(),
        None => "Click to add status update".into(),
    };
    let avatar_src = props
        .self_avatar_key
        .as_deref()
        .and_then(crate::session::get_avatar_image);
    let avatar = div()
        .relative()
        .flex_shrink_0()
        .size(avatar_sz)
        .child(match mine {
            Some(author) => status_ring(
                "my-status",
                "Me",
                avatar_sz,
                author.count(),
                author.unseen,
                avatar_src,
                ground,
                cx,
            )
            .into_any_element(),
            None => AvatarNode::new("my-status", "Me", avatar_sz)
                .image(avatar_src)
                .on(ground)
                .into_any_element(),
        })
        .child(render_plus_badge(ground, metrics, cx));

    let open_mine = mine.is_some();
    div().flex_shrink_0().pt(metrics.space_xs()).child(
        Button::new("status-mine")
            .debug_selector(|| {
                if open_mine {
                    "status-".into()
                } else {
                    "status-placeholder".into()
                }
            })
            .ghost()
            .selected(is_selected)
            .when(bounded, |el| el.h(layout.chat_item_height()))
            .w_full()
            .h(layout.chat_item_height())
            .flex()
            .items_center()
            .justify_start()
            .gap(metrics.space_lg())
            .px(metrics.chat_row_padding_x())
            .rounded(metrics.radius_lg())
            .when(is_selected, |el| el.bg(cx.theme().list_active))
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                entity.update(cx, |app, cx| {
                    if open_mine {
                        app.open_status(String::new(), cx);
                    } else {
                        app.begin_status_post(window, cx);
                    }
                });
            })
            .child(avatar)
            .child(
                parts::detail_stack()
                    .gap(metrics.space_xxs())
                    .child(
                        parts::one_line()
                            .text_size(metrics.text_body())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(cx.theme().foreground)
                            .child("My status"),
                    )
                    .child(
                        parts::one_line()
                            .text_size(metrics.text_secondary())
                            .text_color(parts::subtle(cx))
                            .child(subtitle),
                    ),
            ),
    )
}

fn render_add_channel_status(
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = *layout.metrics();
    let ground = cx.theme().sidebar;
    let avatar_sz = layout.avatar_size() - metrics.space_xs();

    div().flex_shrink_0().pb(metrics.space_sm()).child(
        Button::new("status-add-channel")
            .ghost()
            .w_full()
            .h(layout.chat_item_height())
            .flex()
            .items_center()
            .justify_start()
            .gap(metrics.space_lg())
            .px(metrics.chat_row_padding_x())
            .rounded(metrics.radius_lg())
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                entity.update(cx, |app, cx| app.begin_status_post(window, cx));
            })
            .child(
                div()
                    .relative()
                    .flex_shrink_0()
                    .size(avatar_sz)
                    .rounded_full()
                    .bg(parts::primary_soft(cx))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(ProductIcon::Channels)
                            .size(metrics.icon() * 1.1)
                            .text_color(cx.theme().primary),
                    )
                    .child(render_plus_badge(ground, metrics, cx)),
            )
            .child(
                parts::detail_stack()
                    .gap(metrics.space_xxs())
                    .child(
                        parts::one_line()
                            .text_size(metrics.text_body())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(cx.theme().foreground)
                            .child("Add channel status"),
                    )
                    .child(
                        parts::one_line()
                            .text_size(metrics.text_secondary())
                            .text_color(parts::subtle(cx))
                            .child("Click to add status update"),
                    ),
            ),
    )
}

fn render_recent(
    props: &StatusListProps,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    cx: &App,
) -> Vec<gpui::AnyElement> {
    let metrics = *layout.metrics();
    let authors = props.feed.authors();

    if authors.is_empty() {
        return vec![
            div()
                .pt(metrics.space_xxxl())
                .flex()
                .justify_center()
                .child(
                    EmptyState::new(crate::tr!(NoStatusUpdates))
                        .icon(ProductIcon::CircleDashed)
                        .description(crate::tr!(UpdatesFromYourContactsShowUpHereFor24Hours)),
                )
                .into_any_element(),
        ];
    }

    let mut rows: Vec<gpui::AnyElement> = Vec::with_capacity(authors.len() + 1);
    rows.push(section_label(crate::tr!(Recent), metrics, cx).into_any_element());
    rows.extend(authors.iter().map(|author| {
        let is_selected = props.selected.is(&author.jid);
        let avatar_key = props.author_avatars.get(&author.jid).map(String::as_str);
        render_author_row(
            author,
            avatar_key,
            is_selected,
            None,
            entity.clone(),
            layout,
            cx,
        )
        .into_any_element()
    }));
    rows
}

fn section_label(label: &'static str, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    div()
        .h(section_height(metrics))
        .px(metrics.chat_row_padding_x())
        .pt(metrics.space_md())
        .pb(metrics.space_xs())
        .flex()
        .items_center()
        .text_size(metrics.text_secondary())
        .font_weight(FontWeight::MEDIUM)
        .text_color(parts::subtle(cx))
        .child(label)
}

fn render_author_row(
    author: &StatusAuthor,
    avatar_key: Option<&str>,
    is_selected: bool,
    subtitle: Option<SharedString>,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = *layout.metrics();
    let jid = author.jid.clone();
    let name: SharedString = if author.jid.is_empty() {
        "My status".into()
    } else {
        author.name.clone().into()
    };
    let subtitle: SharedString =
        subtitle.unwrap_or_else(|| format_status_time(&author.latest).into());
    let ground = if is_selected {
        cx.theme().list_active
    } else {
        cx.theme().sidebar
    };
    let avatar = layout.avatar_size() - metrics.space_xs();

    Button::new(SharedString::from(format!("status-{jid}")))
        .debug_selector(|| format!("status-{jid}"))
        .ghost()
        .selected(is_selected)
        .w_full()
        .h(layout.chat_item_height())
        .flex()
        .items_center()
        .justify_start()
        .gap(metrics.space_lg())
        .px(metrics.chat_row_padding_x())
        .rounded(metrics.radius_lg())
        .when(is_selected, |el| el.bg(cx.theme().list_active))
        .cursor_pointer()
        .on_click(move |_, _window, cx| {
            entity.update(cx, |app, cx| app.open_status(jid.clone(), cx));
        })
        .child(status_ring(
            &author.jid,
            &author.name,
            avatar,
            author.count(),
            author.unseen,
            avatar_key.and_then(crate::session::get_avatar_image),
            ground,
            cx,
        ))
        .child(
            parts::detail_stack()
                .gap(metrics.space_xxs())
                .child(
                    parts::one_line()
                        .text_size(metrics.text_body())
                        .text_color(cx.theme().foreground)
                        .font_weight(if author.has_unseen() {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .child(name),
                )
                .child(
                    parts::one_line()
                        .text_size(metrics.text_secondary())
                        .text_color(parts::subtle(cx))
                        .child(subtitle),
                ),
        )
}

fn render_status_privacy_panel(
    privacy: Option<&oxidezap_ipc::StatusPrivacyDto>,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = *layout.metrics();
    let mode = privacy.map(|p| p.mode.as_str()).unwrap_or("unknown");
    let count = privacy.map(|p| p.user_jids.len()).unwrap_or(0);
    let close_friends = privacy.and_then(|p| {
        p.custom_lists
            .iter()
            .find(|l| l.list_id.as_deref() == Some("close_friends"))
    });
    let close_friends_selected = close_friends.is_some_and(|l| l.is_selected);
    let close_friends_count = close_friends.map(|l| l.user_jids.len()).unwrap_or(0);

    let back_entity = entity.clone();
    let header = PageHeader::new("Status privacy", metrics)
        .surface(SurfaceRole::Sidebar)
        .height(metrics.sidebar_header_height())
        .padding_x(SpacingScale::Xl)
        .bordered(false)
        .leading(
            parts::icon_button(
                "status-privacy-back",
                Icon::new(IconName::ArrowLeft),
                "Back",
                metrics.icon_button(),
            )
            .rounded_full()
            .cursor_pointer()
            .on_click(move |_, _, cx| {
                back_entity.update(cx, |app, cx| app.close_status_privacy(cx));
            }),
        );

    let options: [(&'static str, String, String, bool); 4] = [
        (
            "contacts",
            "My contacts".to_string(),
            "Share with all of your contacts".to_string(),
            mode == "contacts" && !close_friends_selected,
        ),
        (
            "blacklist",
            "My contacts except...".to_string(),
            if mode == "blacklist" && count > 0 {
                format!("{count} contacts excluded")
            } else {
                "Exclude selected contacts".to_string()
            },
            mode == "blacklist" && !close_friends_selected,
        ),
        (
            "allowlist",
            "Only share with...".to_string(),
            if mode == "allowlist" && count > 0 {
                format!("{count} contacts selected")
            } else {
                "Only share with selected contacts".to_string()
            },
            mode == "allowlist" && !close_friends_selected,
        ),
        (
            "close_friends",
            "💜 Close friends".to_string(),
            if close_friends_count > 0 {
                format!("{close_friends_count} people selected")
            } else {
                "Share with a list of people you choose".to_string()
            },
            close_friends_selected,
        ),
    ];

    let options = options.into_iter().filter(|_| privacy.is_some());
    Panel::new(metrics)
        .surface(SurfaceRole::Sidebar)
        .child(header)
        .child(
            div()
                .flex()
                .flex_col()
                .px(metrics.space_xl())
                .py(metrics.space_lg())
                .gap(metrics.space_md())
                .child(
                    div()
                        .text_size(metrics.text_secondary())
                        .text_color(cx.theme().muted_foreground)
                        .child(if privacy.is_some() {
                            "Who can see my statuses on WhatsApp"
                        } else {
                            crate::tr!(Loading)
                        }),
                )
                .children(options.map(|(key, title, desc, selected)| {
                    let row_entity = entity.clone();
                    let hover = cx.theme().list_hover;
                    div()
                        .id(SharedString::from(format!("status-privacy-opt-{key}")))
                        .flex()
                        .items_center()
                        .gap(metrics.space_lg())
                        .px(metrics.space_md())
                        .py(metrics.space_md())
                        .rounded(metrics.radius_md())
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .on_click(move |_, window, cx| {
                            row_entity.update(cx, |app, cx| {
                                app.set_status_privacy_mode(key, window, cx);
                            });
                        })
                        .child(
                            div()
                                .size(metrics.space_xl())
                                .rounded_full()
                                .border_2()
                                .border_color(if selected {
                                    cx.theme().primary
                                } else {
                                    cx.theme().border
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(selected, |el| {
                                    el.child(
                                        div()
                                            .size(metrics.space_md())
                                            .rounded_full()
                                            .bg(cx.theme().primary),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(metrics.text_body())
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(cx.theme().foreground)
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .text_size(metrics.text_small())
                                        .text_color(cx.theme().muted_foreground)
                                        .child(desc),
                                ),
                        )
                })),
        )
}

#[derive(Clone)]
struct PickerContact {
    jid: String,
    name: String,
    avatar_key: Option<String>,
}

/// Contact-picker modal for `My contacts except...`, `Only share with...`, and `Close friends`.
pub fn render_status_privacy_picker_modal(
    app: &WhatsAppApp,
    entity: Entity<WhatsAppApp>,
    viewport: Size<Pixels>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let mode = app.status_privacy_picker_mode().unwrap_or("blacklist");
    let title = match mode {
        "allowlist" => "Only share with...",
        "close_friends" => "Close friends",
        _ => "My contacts except...",
    };
    let selected: Vec<String> = app.status_privacy_draft_jids().to_vec();
    let query = app.status_privacy_search().trim().to_ascii_lowercase();
    let scroll = app.status_privacy_picker_scroll().clone();
    let search_input = app.status_privacy_search_input().cloned();

    let mut contacts: Vec<PickerContact> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for chat in app.all_chats() {
        if chat.is_group
            || chat.is_status
            || chat.jid.ends_with("@newsletter")
            || chat.jid.ends_with("@bot")
            || chat.jid == "13135550002@s.whatsapp.net"
        {
            continue;
        }
        if !seen.insert(chat.jid.clone()) {
            continue;
        }
        let name = if chat.name.trim().is_empty() {
            chat.jid.split('@').next().unwrap_or(&chat.jid).to_string()
        } else {
            chat.name.clone()
        };
        contacts.push(PickerContact {
            jid: chat.jid.clone(),
            name,
            avatar_key: app.sender_avatar_key_for(&chat.jid).map(str::to_owned),
        });
    }
    contacts.sort_by_cached_key(|contact| contact.name.to_lowercase());

    let name_by_jid: std::collections::HashMap<String, (String, Option<String>)> = contacts
        .iter()
        .map(|c| (c.jid.clone(), (c.name.clone(), c.avatar_key.clone())))
        .collect();

    let filtered: Vec<PickerContact> = if query.is_empty() {
        contacts
    } else {
        contacts
            .into_iter()
            .filter(|c| {
                c.name.to_ascii_lowercase().contains(&query)
                    || c.jid.to_ascii_lowercase().contains(&query)
            })
            .collect()
    };

    let visible_jids: Vec<String> = filtered.iter().map(|c| c.jid.clone()).collect();
    let selected_count = selected.len();
    let footer_label = match (mode, selected_count) {
        ("blacklist", 1) => "1 contact excluded".to_string(),
        ("blacklist", n) => format!("{n} contacts excluded"),
        ("close_friends", 1) => "1 person selected".to_string(),
        ("close_friends", n) => format!("{n} people selected"),
        (_, 1) => "1 contact selected".to_string(),
        (_, n) => format!("{n} contacts selected"),
    };

    let modal_w =
        (metrics.modal_max_width() * 0.92).min(viewport.width - metrics.space_xxl() * 2.0);
    let modal_h = (viewport.height * 0.78).min(metrics.nav_item_height() * 14.0);
    let theme = cx.theme();
    let bg_elevated = theme.background;
    let border_subtle = parts::border_subtle(cx);
    let hover_bg = theme.list_hover;
    let fg = theme.foreground;
    let subtle = parts::subtle(cx);
    let primary = theme.primary;
    let primary_fg = theme.primary_foreground;
    let chip_bg = theme.muted;

    let dismiss_entity = entity.clone();
    let close_entity = entity.clone();
    let toggle_all_entity = entity.clone();
    let save_entity = entity.clone();

    let chips = (!selected.is_empty()).then(|| {
        div()
            .flex()
            .flex_wrap()
            .gap(metrics.space_xs())
            .px(metrics.space_xl())
            .pb(metrics.space_sm())
            .children(selected.iter().map(|jid| {
                let (label, avatar_key) = name_by_jid.get(jid).cloned().unwrap_or_else(|| {
                    let fallback = jid.split('@').next().unwrap_or(jid).to_string();
                    (fallback, None)
                });
                let avatar_src = avatar_key
                    .as_deref()
                    .and_then(crate::session::get_avatar_image);
                let rm_entity = entity.clone();
                let rm_jid = jid.clone();
                div()
                    .id(SharedString::from(format!("sp-chip-{jid}")))
                    .flex()
                    .items_center()
                    .gap(metrics.space_xs())
                    .pl(metrics.space_xxs())
                    .pr(metrics.space_xs())
                    .py(metrics.space_xxs())
                    .rounded_full()
                    .bg(chip_bg)
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        rm_entity.update(cx, |app, cx| {
                            app.toggle_status_privacy_jid(rm_jid.clone(), cx);
                        });
                    })
                    .child(
                        AvatarNode::new(format!("sp-chip-av-{jid}"), &label, metrics.icon() * 1.1)
                            .image(avatar_src)
                            .on(chip_bg),
                    )
                    .child(
                        div()
                            .text_size(metrics.text_small())
                            .text_color(fg)
                            .child(label),
                    )
                    .child(
                        Icon::new(IconName::Close)
                            .size(metrics.icon_small() * 0.85)
                            .text_color(subtle),
                    )
            }))
    });

    OverlayLayer::fullscreen(metrics)
        .id("status-privacy-picker-layer")
        .scrim(false)
        .child(
            div()
                .id("status-privacy-picker-backdrop")
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(parts::scrim(cx).opacity(0.45))
                .on_click(move |_, _, cx| {
                    dismiss_entity.update(cx, |app, cx| app.close_status_privacy_picker(cx));
                })
                .child(
                    div()
                        .id("status-privacy-picker-card")
                        .w(modal_w)
                        .h(modal_h)
                        .flex()
                        .flex_col()
                        .rounded(metrics.radius_xl())
                        .bg(bg_elevated)
                        .border_1()
                        .border_color(border_subtle)
                        .shadow_lg()
                        .overflow_hidden()
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .px(metrics.space_lg())
                                .py(metrics.space_md())
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(metrics.space_md())
                                        .child(
                                            parts::icon_button(
                                                "sp-picker-close",
                                                Icon::new(IconName::Close),
                                                "Close",
                                                metrics.icon_button(),
                                            )
                                            .rounded_full()
                                            .cursor_pointer()
                                            .on_click(
                                                move |_, _, cx| {
                                                    close_entity.update(cx, |app, cx| {
                                                        app.close_status_privacy_picker(cx);
                                                    });
                                                },
                                            ),
                                        )
                                        .child(
                                            div()
                                                .text_size(metrics.text_title())
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(fg)
                                                .child(title),
                                        ),
                                )
                                .child(
                                    parts::icon_button(
                                        "sp-picker-toggle-all",
                                        Icon::new(ProductIcon::CheckCheck),
                                        "Toggle all",
                                        metrics.icon_button(),
                                    )
                                    .rounded_full()
                                    .cursor_pointer()
                                    .on_click(
                                        move |_, _, cx| {
                                            toggle_all_entity.update(cx, |app, cx| {
                                                app.toggle_all_status_privacy_jids(
                                                    visible_jids.clone(),
                                                    cx,
                                                );
                                            });
                                        },
                                    ),
                                ),
                        )
                        .children(search_input.map(|input| {
                            div().px(metrics.space_xl()).pb(metrics.space_md()).child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_sm())
                                    .px(metrics.space_md())
                                    .rounded_full()
                                    .border_1()
                                    .border_color(primary)
                                    .bg(bg_elevated)
                                    .child(
                                        Icon::new(IconName::Search)
                                            .size(metrics.icon_small())
                                            .text_color(subtle),
                                    )
                                    .child(
                                        div().flex_1().child(Input::new(&input).appearance(false)),
                                    ),
                            )
                        }))
                        .children(chips)
                        .child(
                            div()
                                .flex_1()
                                .min_h(Pixels::ZERO)
                                .relative()
                                .child(
                                    div()
                                        .id("sp-picker-list")
                                        .size_full()
                                        .overflow_y_scroll()
                                        .track_scroll(&scroll)
                                        .px(metrics.space_md())
                                        .child(
                                            div()
                                                .px(metrics.space_md())
                                                .py(metrics.space_xs())
                                                .text_size(metrics.text_small())
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(subtle)
                                                .child("Contacts"),
                                        )
                                        .children(filtered.into_iter().map(|contact| {
                                            let is_checked = selected.contains(&contact.jid);
                                            let row_entity = entity.clone();
                                            let row_jid = contact.jid.clone();
                                            let avatar_src = contact
                                                .avatar_key
                                                .as_deref()
                                                .and_then(crate::session::get_avatar_image);
                                            let phone_sub = contact
                                                .jid
                                                .split('@')
                                                .next()
                                                .unwrap_or(&contact.jid)
                                                .to_string();
                                            div()
                                                .id(SharedString::from(format!(
                                                    "sp-row-{}",
                                                    contact.jid
                                                )))
                                                .flex()
                                                .items_center()
                                                .gap(metrics.space_md())
                                                .px(metrics.space_md())
                                                .py(metrics.space_sm())
                                                .rounded(metrics.radius_md())
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(hover_bg))
                                                .on_click(move |_, _, cx| {
                                                    row_entity.update(cx, |app, cx| {
                                                        app.toggle_status_privacy_jid(
                                                            row_jid.clone(),
                                                            cx,
                                                        );
                                                    });
                                                })
                                                .child(SelectionCheckbox::new(
                                                    SharedString::from(format!(
                                                        "sp-cb-{}",
                                                        contact.jid
                                                    )),
                                                    is_checked,
                                                    metrics,
                                                ))
                                                .child(
                                                    AvatarNode::new(
                                                        format!("sp-av-{}", contact.jid),
                                                        &contact.name,
                                                        metrics.icon() * 2.0,
                                                    )
                                                    .image(avatar_src)
                                                    .on(bg_elevated),
                                                )
                                                .child(
                                                    parts::detail_stack()
                                                        .child(
                                                            parts::one_line()
                                                                .text_size(metrics.text_body())
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .text_color(fg)
                                                                .child(contact.name),
                                                        )
                                                        .child(
                                                            parts::one_line()
                                                                .text_size(metrics.text_small())
                                                                .text_color(subtle)
                                                                .child(phone_sub),
                                                        ),
                                                )
                                        })),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .inset_0()
                                        .child(Scrollbar::vertical(&scroll)),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .px(metrics.space_xl())
                                .py(metrics.space_md())
                                .border_t_1()
                                .border_color(border_subtle)
                                .child(
                                    div()
                                        .text_size(metrics.text_body())
                                        .text_color(fg)
                                        .child(footer_label),
                                )
                                .child(
                                    Button::new("sp-picker-save")
                                        .size(metrics.icon_button() * 1.2)
                                        .rounded_full()
                                        .bg(primary)
                                        .text_color(primary_fg)
                                        .cursor_pointer()
                                        .child(
                                            Icon::new(IconName::Check)
                                                .size(metrics.icon())
                                                .text_color(primary_fg),
                                        )
                                        .on_click(move |_, _, cx| {
                                            save_entity.update(cx, |app, cx| {
                                                app.save_status_privacy_picker(cx);
                                            });
                                        }),
                                ),
                        ),
                ),
        )
}
