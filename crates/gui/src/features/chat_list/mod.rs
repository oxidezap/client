//! Conversation sidebar: `Panel`, `PageHeader`, `SearchInput`, `FilterBar`, virtualized `ListRow`s, and `AccountSummary` footer.

mod filters;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, Entity, FocusHandle, Focusable as _, IntoElement, ParentElement as _, Pixels, RenderOnce,
    Size, Styled as _, Window, div, prelude::*, size,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{Input, InputState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::{Icon, IconName, VirtualListScrollHandle};
use gpui_component::{scroll::Scrollbar, v_virtual_list};

use crate::features::chat_item::render_chat_item_with_reveal;
use crate::state::{
    AccountSummary, CHAT_LIST_CONTEXT, ChatFilter, ChatListCache, Destination, SelectDown,
    SelectUp, ToggleSelectedCommunity, WhatsAppApp, nearing_end,
};
use crate::theme::{ActiveProductTheme as _, Metrics};
use crate::ui::{
    ActionButton, AvatarNode, EmptyState, KeycapHint, PageHeader, Panel, ProductIcon,
    ResponsiveLayout, SpacingScale, SurfaceRole, parts,
};

use filters::render_filters;

pub struct ChatListProps<'a> {
    pub cache: ChatListCache,
    pub destination: Destination,
    pub loading: bool,
    pub selected_jid: Option<String>,
    pub filter: ChatFilter,
    pub unread_count: usize,
    pub is_searching: bool,
    pub search_input: Option<&'a Entity<InputState>>,
    pub account: Option<AccountSummary>,
    pub media: Option<Arc<dyn crate::session::MediaCache>>,
}

fn row_sizes(rows: usize, width: Pixels, height: Pixels) -> Rc<Vec<Size<Pixels>>> {
    type Cached = (usize, Pixels, Pixels, Rc<Vec<Size<Pixels>>>);
    thread_local! {
        static SIZES: RefCell<Option<Cached>> = const { RefCell::new(None) };
    }
    SIZES.with(|held| {
        let mut held = held.borrow_mut();
        if let Some((count, w, h, sizes)) = held.as_ref()
            && *count == rows
            && *w == width
            && *h == height
        {
            return Rc::clone(sizes);
        }
        let sizes: Rc<Vec<Size<Pixels>>> = Rc::new(vec![size(width, height); rows]);
        *held = Some((rows, width, height, Rc::clone(&sizes)));
        sizes
    })
}

pub fn render_chat_list(
    props: ChatListProps<'_>,
    scroll_handle: &VirtualListScrollHandle,
    focus_handle: &FocusHandle,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = *layout.metrics();
    let entity_for_up = entity.clone();
    let entity_for_down = entity.clone();
    let entity_for_toggle = entity.clone();

    let mut panel = Panel::new(metrics).surface(SurfaceRole::Sidebar);
    if !layout.is_mobile() {
        panel = panel.width(layout.sidebar_width()).border_right(true);
    }

    panel.child(
        div()
            .id("chat-list-container")
            .key_context(CHAT_LIST_CONTEXT)
            .track_focus(focus_handle)
            .on_action(move |_: &SelectUp, window, cx| {
                entity_for_up.update(cx, |app, cx| app.select_previous_chat(window, cx));
            })
            .on_action(move |_: &SelectDown, window, cx| {
                entity_for_down.update(cx, |app, cx| app.select_next_chat(window, cx));
            })
            .on_action(move |_: &ToggleSelectedCommunity, window, cx| {
                entity_for_toggle.update(cx, |app, cx| app.toggle_selected_community(window, cx));
            })
            .size_full()
            .flex()
            .flex_col()
            .child(render_title_bar(props.destination, entity.clone(), metrics))
            .when(props.destination == Destination::Archived, |el| {
                el.child(
                    div()
                        .w_full()
                        .px(metrics.space_xl())
                        .py(metrics.space_md())
                        .border_b_1()
                        .border_color(parts::border_subtle(cx))
                        .text_size(metrics.text_small())
                        .text_color(parts::subtle(cx))
                        .child(
                            "These chats stay archived when new messages are received. To change this experience, go to Settings > Chats on your phone.",
                        ),
                )
            })
            .when(props.destination != Destination::Archived, |el| {
                el.children(
                    props
                        .search_input
                        .cloned()
                        .map(|input| render_search(input, metrics, cx)),
                )
            })
            .when(props.destination == Destination::Chats, |el| {
                el.child(render_filters(
                    props.filter,
                    props.unread_count,
                    entity.clone(),
                    metrics,
                    cx,
                ))
            })
            .child(render_rows(
                &props,
                scroll_handle,
                entity,
                layout,
                metrics,
                cx,
            )),
    )
}

fn render_title_bar(
    destination: Destination,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
) -> impl IntoElement + use<> {
    let settings_entity = entity;
    PageHeader::new(destination.label(), metrics)
        .surface(SurfaceRole::Sidebar)
        .height(metrics.sidebar_header_height())
        .padding_x(SpacingScale::Xl)
        .bordered(true)
        .trailing(
            ActionButton::new("new-chat")
                .ghost()
                .small(true)
                .icon(Icon::from(ProductIcon::CirclePlus))
                .disabled(true)
                .tooltip(crate::tr!(StartingANewConversationIsNotAvailableYet)),
        )
        .trailing(
            parts::icon_button(
                "chat-list-menu",
                Icon::new(IconName::EllipsisVertical),
                crate::tr!(More),
                metrics.icon_button(),
            )
            .rounded_full()
            .cursor_pointer()
            .dropdown_menu(move |menu, _window, _cx| {
                let settings_entity = settings_entity.clone();
                menu.item(
                    PopupMenuItem::new(crate::tr!(Settings))
                        .icon(IconName::Settings)
                        .on_click(move |_, window, cx| {
                            settings_entity.update(cx, |app, cx| app.open_settings(window, cx));
                        }),
                )
            }),
        )
}

#[derive(IntoElement)]
struct SidebarSearchField {
    input: Entity<InputState>,
    metrics: Metrics,
}

impl RenderOnce for SidebarSearchField {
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
            .child(KeycapHint::new(
                if cfg!(target_os = "macos") {
                    "⌘K"
                } else {
                    "Ctrl K"
                },
                metrics,
            ))
    }
}

fn render_search(
    input: Entity<InputState>,
    metrics: Metrics,
    _cx: &App,
) -> impl IntoElement + use<> {
    div()
        .flex_shrink_0()
        .px(metrics.space_lg())
        .pt(metrics.space_md())
        .pb(metrics.space_md())
        .child(SidebarSearchField { input, metrics })
}

fn render_rows(
    props: &ChatListProps<'_>,
    scroll_handle: &VirtualListScrollHandle,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let rows = Arc::clone(&props.cache.rows);
    let selected = props.selected_jid.clone();
    let media = props.media.clone();
    let row_height = layout.chat_item_height() + metrics.chat_row_gap();
    let item_sizes = row_sizes(rows.len(), layout.sidebar_width(), row_height);

    div().size_full().overflow_hidden().relative().map(|el| {
        if rows.is_empty() {
            el.child(render_empty(props, entity, metrics, cx))
        } else {
            let entity_for_rows = entity.clone();
            el.child(
                v_virtual_list(entity, "chat-list", item_sizes, {
                    move |view, visible_range, _scroll_handle, cx| {
                        if nearing_end(visible_range.end, rows.len()) {
                            view.want_more_chats(cx);
                        }
                        view.demand_avatars_for_visible_range(&rows, visible_range.clone(), cx);
                        visible_range
                            .map(|ix| {
                                let row = rows[ix].clone();
                                let is_selected = selected.as_deref() == Some(row.jid.as_str());
                                let avatar_settled = row.avatar_key.as_deref().is_none_or(|key| {
                                    view.media_reveal_settled(&format!("chat-av-{key}"))
                                });
                                div()
                                    .pb(metrics.chat_row_gap())
                                    .px(metrics.space_md())
                                    .child(render_chat_item_with_reveal(
                                        row,
                                        is_selected,
                                        avatar_settled,
                                        entity_for_rows.clone(),
                                        layout,
                                        media.clone(),
                                        cx,
                                    ))
                            })
                            .collect()
                    }
                })
                .track_scroll(scroll_handle)
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .child(Scrollbar::vertical(scroll_handle)),
            )
        }
    })
}

fn render_empty(
    props: &ChatListProps<'_>,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    _cx: &App,
) -> impl IntoElement + use<> {
    let clear_entity = entity.clone();
    let reset_entity = entity;

    let empty = if props.loading {
        EmptyState::new(crate::tr!(Loading))
            .icon(IconName::Inbox)
            .description(crate::tr!(FetchingMoreConversations))
    } else if props.is_searching {
        EmptyState::new(crate::tr!(NoMatches))
            .icon(IconName::Search)
            .description(crate::tr!(NoConversationOrMessageMatchesYourSearch))
            .action(crate::tr!(ClearSearch), move |window, cx| {
                clear_entity.update(cx, |app, cx| app.clear_search(window, cx));
            })
    } else if props.destination == Destination::Chats && props.filter != ChatFilter::All {
        EmptyState::new(match props.filter {
            ChatFilter::Unread => crate::tr!(NothingUnread),
            ChatFilter::Groups => crate::tr!(NoGroups),
            ChatFilter::Archived => crate::tr!(NoArchivedChats),
            ChatFilter::All => crate::tr!(NoChats),
        })
        .icon(IconName::Inbox)
        .description(crate::tr!(NothingHereUnderTheCurrentFilter))
        .action(crate::tr!(ShowAllChats), move |_window, cx| {
            reset_entity.update(cx, |app, cx| app.set_chat_filter(ChatFilter::All, cx));
        })
    } else {
        EmptyState::new(match props.destination {
            Destination::Channels => crate::tr!(NoChannelsYet),
            Destination::Communities => crate::tr!(NoCommunitiesYet),
            _ => crate::tr!(NoChatsYet),
        })
        .icon(IconName::Inbox)
        .description(crate::tr!(
            ConversationsAppearHereOnceYourPhoneFinishesSyncing
        ))
    };

    div()
        .size_full()
        .p(metrics.space_xl())
        .flex()
        .items_center()
        .justify_center()
        .child(empty.compact(true))
}

#[allow(dead_code)]
fn render_account(account: AccountSummary, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    div()
        .flex_shrink_0()
        .h(metrics.sidebar_footer_height())
        .flex()
        .items_center()
        .gap(metrics.space_lg())
        .px(metrics.space_xl())
        .border_t_1()
        .border_color(parts::border_subtle(cx))
        .bg(cx.theme().sidebar)
        .child(
            AvatarNode::new(account.name.clone(), &account.name, metrics.avatar_inline())
                .on(cx.theme().sidebar),
        )
        .child(
            parts::detail_stack()
                .child(
                    parts::one_line()
                        .text_size(metrics.text_secondary())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(cx.theme().foreground)
                        .child(account.name),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(metrics.space_sm())
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_size(metrics.text_micro())
                        .text_color(parts::subtle(cx))
                        .child(
                            div()
                                .size(metrics.space_sm())
                                .rounded_full()
                                .flex_shrink_0()
                                .bg(if account.is_healthy {
                                    parts::online(cx)
                                } else {
                                    cx.theme().warning
                                }),
                        )
                        .child(parts::one_line().min_w(Pixels::ZERO).child(account.status)),
                ),
        )
}
