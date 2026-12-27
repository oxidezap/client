//! Conversation sidebar: `Panel`, `PageHeader`, `SearchInput`, `FilterBar`, virtualized `ListRow`s, and `AccountSummary` footer.

mod filters;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, Entity, FocusHandle, Focusable as _, IntoElement, ParentElement as _, Pixels, RenderOnce,
    SharedString, Size, Styled as _, StyledImage as _, Window, div, prelude::*, size,
};
use gpui_component::ActiveTheme as _;
use gpui_component::Disableable as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::{Icon, IconName, VirtualListScrollHandle};
use gpui_component::{scroll::Scrollbar, v_virtual_list};

use crate::features::chat_item::render_chat_item_with_reveal;
use crate::state::{
    AccountSummary, CHAT_LIST_CONTEXT, ChatFilter, ChatListCache, ChatOpen, CreateChannelAvatar,
    CreateChannelEmojiTarget, Destination, SelectDown, SelectUp, SidebarActionPanel,
    ToggleSelectedCommunity, WhatsAppApp, nearing_end,
};
use crate::theme::{ActiveProductTheme as _, Metrics};
use crate::ui::{
    ActionButton, AvatarNode, EmptyState, KeycapHint, PageHeader, Panel, ProductIcon,
    ResponsiveLayout, ScrollPane, SpacingScale, SurfaceRole, TransitionKind, animate_layer, parts,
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
    app: &WhatsAppApp,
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

    let action_panel = app.sidebar_action_panel();
    if action_panel == Some(SidebarActionPanel::CreateChannel)
        && props.destination == Destination::Channels
    {
        return panel.child(animate_layer(
            "create-channel-panel",
            TransitionKind::Detail {
                from_trailing: true,
            },
            metrics,
            render_create_channel_panel(app, entity, layout, metrics, cx),
        ));
    }
    if action_panel == Some(SidebarActionPanel::NewChat)
        && matches!(
            props.destination,
            Destination::Chats | Destination::Archived
        )
    {
        return panel.child(animate_layer(
            "new-chat-panel",
            TransitionKind::Detail {
                from_trailing: true,
            },
            metrics,
            render_new_chat_panel(app, entity, layout, metrics, cx),
        ));
    }
    if action_panel == Some(SidebarActionPanel::FindChannels)
        && props.destination == Destination::Channels
    {
        return panel.child(animate_layer(
            "find-channels-panel",
            TransitionKind::Detail {
                from_trailing: true,
            },
            metrics,
            render_find_channels_panel(app, entity, layout, metrics, cx),
        ));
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
            .child(if props.destination == Destination::Channels && !props.is_searching {
                render_channels_scroll_list(app, &props, entity, layout, metrics, cx)
                    .into_any_element()
            } else {
                render_rows(&props, scroll_handle, entity, layout, metrics, cx).into_any_element()
            }),
    )
}

fn render_title_bar(
    destination: Destination,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
) -> impl IntoElement + use<> {
    let settings_entity = entity.clone();
    let plus_entity = entity;
    let plus_tooltip = match destination {
        Destination::Channels => "Create channel",
        Destination::Communities => "New community",
        _ => "New chat",
    };
    PageHeader::new(destination.label(), metrics)
        .surface(SurfaceRole::Sidebar)
        .height(metrics.sidebar_header_height())
        .padding_x(SpacingScale::Xl)
        .bordered(false)
        .trailing(
            ActionButton::new("new-chat")
                .ghost()
                .small(true)
                .icon(Icon::from(ProductIcon::CirclePlus))
                .tooltip(plus_tooltip)
                .on_click(move |_, window, cx| {
                    plus_entity.update(cx, |app, cx| match destination {
                        Destination::Channels => app.open_create_channel(window, cx),
                        Destination::Communities => app.open_new_community(cx),
                        _ => app.open_new_chat(window, cx),
                    });
                }),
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

const CREATE_CHANNEL_AVATAR_COLORS: [u32; 11] = [
    0xD7C8FF, 0x9BE2FB, 0xA9F7B0, 0xFFE8B3, 0xFFCEB6, 0xFFB5D0, 0xD8DADD, 0x98CEFF, 0x9CE5DA,
    0xFA969E, 0xE9DFD3,
];

fn render_inline_emoji_popover(
    target: CreateChannelEmojiTarget,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let choices: Vec<&'static str> = emojis::iter()
        .filter(|e| e.emoji_version() <= crate::emoji::VERSION)
        .take(48)
        .map(|e| e.as_str())
        .collect();
    div()
        .id(SharedString::from(format!(
            "cc-emoji-popover-{}",
            match target {
                CreateChannelEmojiTarget::Name => "name",
                CreateChannelEmojiTarget::Description => "desc",
            }
        )))
        .mt(metrics.space_xs())
        .p(metrics.space_sm())
        .rounded(metrics.radius_md())
        .bg(theme.popover)
        .border_1()
        .border_color(parts::border_subtle(cx))
        .shadow_md()
        .flex()
        .flex_wrap()
        .gap(metrics.space_xxs())
        .children(choices.into_iter().enumerate().map(|(ix, emoji)| {
            let pick_entity = entity.clone();
            let pick_emoji = emoji.to_string();
            div()
                .id(SharedString::from(format!("cc-inline-emoji-{ix}")))
                .size(metrics.icon_button() * 0.85)
                .rounded(metrics.radius_sm())
                .cursor_pointer()
                .hover(|s| s.bg(theme.list_hover))
                .flex()
                .items_center()
                .justify_center()
                .on_click(move |_, window, cx| {
                    pick_entity.update(cx, |app, cx| {
                        app.insert_create_channel_emoji(target, &pick_emoji, window, cx);
                    });
                })
                .child(crate::emoji::Artwork::new(
                    emoji,
                    metrics.text_heading() * 0.88,
                ))
        }))
}

pub fn render_create_channel_emoji_modal(
    app: &WhatsAppApp,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let (draft_emoji, color_ix) = app.create_channel_emoji_draft();
    let color_ix = color_ix.min(CREATE_CHANNEL_AVATAR_COLORS.len() - 1);
    let color_hex = CREATE_CHANNEL_AVATAR_COLORS[color_ix];
    let close_entity = entity.clone();
    let confirm_entity = entity.clone();
    let can_confirm = draft_emoji.is_some();
    let preview_bg = gpui::rgb(color_hex);

    let emojis_list: Vec<&'static str> = emojis::iter()
        .filter(|e| e.emoji_version() <= crate::emoji::VERSION)
        .take(80)
        .map(|e| e.as_str())
        .collect();

    div()
        .id("cc-emoji-modal-backdrop")
        .occlude()
        .absolute()
        .inset_0()
        .bg(parts::scrim(cx).opacity(0.35))
        .flex()
        .items_center()
        .justify_center()
        .on_click(move |_, _window, cx| {
            close_entity.update(cx, |app, cx| app.close_create_channel_emoji_modal(cx));
        })
        .child(
            div()
                .id("cc-emoji-modal-card")
                .w(metrics.icon_button() * 14.5)
                .max_w_full()
                .rounded(metrics.radius_lg() * 1.2)
                .bg(theme.popover)
                .border_1()
                .border_color(parts::border_subtle(cx))
                .shadow_lg()
                .overflow_hidden()
                .flex()
                .flex_col()
                .on_click(|_, _, cx| cx.stop_propagation())
                // Header: "×  Emoji and sticker"
                .child(
                    div()
                        .w_full()
                        .px(metrics.space_lg())
                        .py(metrics.space_md())
                        .flex()
                        .items_center()
                        .gap(metrics.space_md())
                        .child(
                            parts::icon_button(
                                "cc-emoji-modal-close",
                                Icon::new(IconName::Close),
                                "Close",
                                layout_btn(metrics),
                            )
                            .rounded_full()
                            .on_click({
                                let e = entity.clone();
                                move |_, _window, cx| {
                                    e.update(cx, |app, cx| app.close_create_channel_emoji_modal(cx));
                                }
                            }),
                        )
                        .child(
                            div()
                                .text_size(metrics.text_title())
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("Emoji and sticker"),
                        ),
                )
                // Centered pastel preview circle
                .child(
                    div()
                        .w_full()
                        .py(metrics.space_md())
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .size(metrics.icon_button() * 3.8)
                                .rounded_full()
                                .bg(preview_bg)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(if let Some(em) = draft_emoji {
                                    crate::emoji::Artwork::new(
                                        SharedString::from(em.to_string()),
                                        metrics.icon_button() * 1.9,
                                    )
                                    .into_any_element()
                                } else {
                                    div()
                                        .px(metrics.space_md())
                                        .text_center()
                                        .text_size(metrics.text_small())
                                        .text_color(parts::subtle(cx))
                                        .child("Choose an emoji")
                                        .into_any_element()
                                }),
                        ),
                )
                // 2 rows of pastel color swatches
                .child(
                    div()
                        .w_full()
                        .px(metrics.space_xxl())
                        .pb(metrics.space_md())
                        .flex()
                        .flex_wrap()
                        .justify_center()
                        .gap(metrics.space_sm())
                        .children(
                            CREATE_CHANNEL_AVATAR_COLORS
                                .iter()
                                .enumerate()
                                .map(|(ix, &hex)| {
                                    let active = ix == color_ix;
                                    let sw_entity = entity.clone();
                                    div()
                                        .id(SharedString::from(format!("cc-emoji-swatch-{ix}")))
                                        .size(metrics.icon_button() * 0.78)
                                        .rounded_full()
                                        .bg(gpui::rgb(hex))
                                        .cursor_pointer()
                                        .when(active, |el| {
                                            el.border_2().border_color(theme.primary)
                                        })
                                        .hover(|s| s.opacity(0.85))
                                        .on_click(move |_, _window, cx| {
                                            sw_entity.update(cx, |app, cx| {
                                                app.set_create_channel_emoji_draft_color(ix, cx);
                                            });
                                        })
                                }),
                        ),
                )
                // Scrollable emoji grid
                .child(
                    div()
                        .w_full()
                        .h(metrics.icon_button() * 5.2)
                        .px(metrics.space_lg())
                        .child(
                            ScrollPane::new("cc-emoji-modal-grid", metrics)
                                .surface(SurfaceRole::Elevated)
                                .padding(SpacingScale::Zero)
                                .gap(SpacingScale::Zero)
                                .child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .flex_wrap()
                                        .justify_center()
                                        .gap(metrics.space_xxs())
                                        .pb(metrics.space_md())
                                        .children(emojis_list.into_iter().enumerate().map(
                                            |(ix, emoji)| {
                                                let pick_entity = entity.clone();
                                                let pick_emoji = emoji.to_string();
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "cc-modal-emoji-{ix}"
                                                    )))
                                                    .size(metrics.icon_button() * 0.96)
                                                    .rounded(metrics.radius_md())
                                                    .cursor_pointer()
                                                    .hover(|s| s.bg(theme.list_hover))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .on_click(move |_, _window, cx| {
                                                        pick_entity.update(cx, |app, cx| {
                                                            app.set_create_channel_emoji_draft_emoji(
                                                                pick_emoji.clone(),
                                                                cx,
                                                            );
                                                        });
                                                    })
                                                    .child(crate::emoji::Artwork::new(
                                                        emoji,
                                                        metrics.text_heading(),
                                                    ))
                                            },
                                        )),
                                ),
                        ),
                )
                // Bottom confirm bar with circular checkmark button
                .child(
                    div()
                        .w_full()
                        .py(metrics.space_md())
                        .bg(theme.secondary)
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .id("cc-emoji-modal-confirm")
                                .size(metrics.icon_button() * 1.25)
                                .rounded_full()
                                .bg(if can_confirm {
                                    theme.primary
                                } else {
                                    cx.product().input()
                                })
                                .when(can_confirm, |el| {
                                    el.cursor_pointer()
                                        .hover(|s| s.opacity(0.9))
                                        .on_click(move |_, _window, cx| {
                                            confirm_entity.update(cx, |app, cx| {
                                                app.confirm_create_channel_emoji_modal(
                                                    color_hex, cx,
                                                );
                                            });
                                        })
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(IconName::Check)
                                        .size(metrics.icon())
                                        .text_color(if can_confirm {
                                            theme.primary_foreground
                                        } else {
                                            parts::faint(cx)
                                        }),
                                ),
                        ),
                ),
        )
}

fn layout_btn(metrics: Metrics) -> Pixels {
    metrics.icon_button()
}

fn render_create_channel_panel(
    app: &WhatsAppApp,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let back_entity = entity.clone();
    let submit_entity = entity.clone();
    let upload_entity = entity.clone();
    let emoji_modal_entity = entity.clone();
    let name_emoji_entity = entity.clone();
    let desc_emoji_entity = entity.clone();
    let (name_input, desc_input, status, busy) = (
        app.create_channel_name_input().cloned(),
        app.create_channel_desc_input().cloned(),
        app.create_channel_status().map(str::to_string),
        app.is_create_channel_busy(),
    );
    let avatar_preview = app.create_channel_avatar().cloned();
    let active_emoji_target = app.create_channel_emoji_for();
    let has_name = name_input
        .as_ref()
        .is_some_and(|i| !i.read(cx).value().trim().is_empty());
    let can_submit = has_name && !busy;

    let avatar_circle = match avatar_preview {
        Some(CreateChannelAvatar::Photo { image, .. }) => div()
            .size(metrics.icon_button() * 3.1)
            .rounded_full()
            .overflow_hidden()
            .child(
                gpui::img(image)
                    .size_full()
                    .object_fit(gpui::ObjectFit::Cover),
            )
            .into_any_element(),
        Some(CreateChannelAvatar::Emoji { emoji, color_hex }) => div()
            .size(metrics.icon_button() * 3.1)
            .rounded_full()
            .bg(gpui::rgb(color_hex))
            .flex()
            .items_center()
            .justify_center()
            .child(crate::emoji::Artwork::new(
                SharedString::from(emoji),
                metrics.icon_button() * 1.55,
            ))
            .into_any_element(),
        None => div()
            .size(metrics.icon_button() * 3.1)
            .rounded_full()
            .bg(cx.product().input())
            .hover(|s| s.bg(theme.list_hover))
            .flex()
            .items_center()
            .justify_center()
            .child(
                Icon::new(ProductIcon::Image)
                    .size(metrics.icon() * 2.0)
                    .text_color(parts::subtle(cx)),
            )
            .into_any_element(),
    };

    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(theme.sidebar)
        .child(
            div()
                .h(metrics.sidebar_header_height())
                .w_full()
                .px(metrics.space_lg())
                .flex()
                .items_center()
                .gap(metrics.space_md())
                .child(
                    parts::icon_button(
                        "create-channel-back",
                        Icon::new(IconName::ArrowLeft),
                        "Back",
                        layout.icon_button_size(),
                    )
                    .rounded_full()
                    .on_click(move |_, _window, cx| {
                        back_entity.update(cx, |app, cx| app.close_sidebar_action_panel(cx));
                    }),
                )
                .child(
                    div()
                        .text_size(metrics.text_title())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("New channel"),
                ),
        )
        .child(
            ScrollPane::new("create-channel-scroll", metrics)
                .surface(SurfaceRole::Sidebar)
                .padding(SpacingScale::Zero)
                .gap(SpacingScale::Zero)
                .child(
                    div()
                        .w_full()
                        .px(metrics.space_xxl())
                        .py(metrics.space_xl())
                        .flex()
                        .flex_col()
                        .gap(metrics.space_xxl())
                        // Centered circular photo placeholder with "Edit" hover tooltip & dropdown
                        .child(
                            div().w_full().flex().justify_center().child(
                                Button::new("create-channel-avatar-btn")
                                    .ghost()
                                    .w(metrics.icon_button() * 3.1)
                                    .h(metrics.icon_button() * 3.1)
                                    .p_0()
                                    .rounded_full()
                                    .cursor_pointer()
                                    .tooltip("Edit")
                                    .child(avatar_circle)
                                    .dropdown_menu(move |menu, _window, _cx| {
                                        let upload_e = upload_entity.clone();
                                        let emoji_e = emoji_modal_entity.clone();
                                        menu.item(
                                            PopupMenuItem::new("Upload photo")
                                                .icon(IconName::Folder)
                                                .on_click(move |_, _window, cx| {
                                                    upload_e.update(cx, |app, cx| {
                                                        app.choose_create_channel_photo(cx);
                                                    });
                                                }),
                                        )
                                        .item(
                                            PopupMenuItem::new("Emoji & sticker")
                                                .icon(Icon::from(ProductIcon::Smile))
                                                .on_click(move |_, _window, cx| {
                                                    emoji_e.update(cx, |app, cx| {
                                                        app.open_create_channel_emoji_modal(cx);
                                                    });
                                                }),
                                        )
                                    }),
                            ),
                        )
                        // Clean underline "Channel name" field with working emoji picker
                        .children(name_input.map(|input| {
                            div()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .w_full()
                                        .pb(metrics.space_xs())
                                        .border_b_1()
                                        .border_color(parts::subtle(cx))
                                        .flex()
                                        .items_center()
                                        .gap(metrics.space_sm())
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(Pixels::ZERO)
                                                .child(Input::new(&input).appearance(false)),
                                        )
                                        .child(
                                            div()
                                                .id("create-channel-name-emoji")
                                                .p(metrics.space_xxs())
                                                .rounded_full()
                                                .cursor_pointer()
                                                .hover(|s| s.bg(theme.list_hover))
                                                .tooltip(|window, cx| {
                                                    parts::smart_tooltip("Add emoji", window, cx)
                                                })
                                                .on_click(move |_, _window, cx| {
                                                    name_emoji_entity.update(cx, |app, cx| {
                                                        app.toggle_create_channel_emoji_picker(
                                                            CreateChannelEmojiTarget::Name,
                                                            cx,
                                                        );
                                                    });
                                                })
                                                .child(
                                                    Icon::new(ProductIcon::Smile)
                                                        .size(metrics.icon())
                                                        .text_color(parts::subtle(cx)),
                                                ),
                                        ),
                                )
                                .when(
                                    active_emoji_target == Some(CreateChannelEmojiTarget::Name),
                                    |el| {
                                        el.child(render_inline_emoji_popover(
                                            CreateChannelEmojiTarget::Name,
                                            entity.clone(),
                                            metrics,
                                            cx,
                                        ))
                                    },
                                )
                        }))
                        // Soft tinted multi-line "Channel description" box with working emoji picker
                        .children(desc_input.map(|input| {
                            div()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .w_full()
                                        .min_h(metrics.icon_button() * 3.2)
                                        .p(metrics.space_md())
                                        .rounded(metrics.radius_sm())
                                        .bg(cx.product().input())
                                        .flex()
                                        .flex_col()
                                        .gap(metrics.space_xs())
                                        .child(
                                            div()
                                                .text_size(metrics.text_micro())
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(parts::subtle(cx))
                                                .child("Channel description"),
                                        )
                                        .child(
                                            div()
                                                .w_full()
                                                .flex()
                                                .items_start()
                                                .gap(metrics.space_sm())
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w(Pixels::ZERO)
                                                        .child(
                                                            Input::new(&input).appearance(false),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .id("create-channel-desc-emoji")
                                                        .p(metrics.space_xxs())
                                                        .rounded_full()
                                                        .cursor_pointer()
                                                        .hover(|s| s.bg(theme.list_hover))
                                                        .tooltip(|window, cx| {
                                                            parts::smart_tooltip(
                                                                "Add emoji",
                                                                window,
                                                                cx,
                                                            )
                                                        })
                                                        .on_click(move |_, _window, cx| {
                                                            desc_emoji_entity.update(
                                                                cx,
                                                                |app, cx| {
                                                                    app.toggle_create_channel_emoji_picker(
                                                                        CreateChannelEmojiTarget::Description,
                                                                        cx,
                                                                    );
                                                                },
                                                            );
                                                        })
                                                        .child(
                                                            Icon::new(ProductIcon::Smile)
                                                                .size(metrics.icon())
                                                                .text_color(parts::subtle(cx)),
                                                        ),
                                                ),
                                        ),
                                )
                                .when(
                                    active_emoji_target
                                        == Some(CreateChannelEmojiTarget::Description),
                                    |el| {
                                        el.child(render_inline_emoji_popover(
                                            CreateChannelEmojiTarget::Description,
                                            entity.clone(),
                                            metrics,
                                            cx,
                                        ))
                                    },
                                )
                        }))
                        .children(status.map(|text| {
                            div()
                                .text_size(metrics.text_small())
                                .text_color(if busy {
                                    parts::subtle(cx)
                                } else {
                                    theme.danger
                                })
                                .child(text)
                        }))
                        // Centered pill "Create channel" button
                        .child(
                            div()
                                .w_full()
                                .pt(metrics.space_lg())
                                .flex()
                                .justify_center()
                                .child(
                                    div()
                                        .id("create-channel-submit")
                                        .px(metrics.space_xxl())
                                        .py(metrics.space_sm())
                                        .rounded_full()
                                        .bg(if can_submit {
                                            theme.primary
                                        } else {
                                            cx.product().input()
                                        })
                                        .text_size(metrics.text_body())
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(if can_submit {
                                            theme.primary_foreground
                                        } else {
                                            parts::faint(cx)
                                        })
                                        .when(can_submit, |el| {
                                            el.cursor_pointer()
                                                .hover(|s| s.opacity(0.9))
                                                .on_click(move |_, window, cx| {
                                                    submit_entity.update(cx, |app, cx| {
                                                        app.submit_create_channel(window, cx);
                                                    });
                                                })
                                        })
                                        .child(if busy {
                                            "Creating..."
                                        } else {
                                            "Create channel"
                                        }),
                                ),
                        ),
                ),
        )
}

fn render_new_chat_panel(
    app: &WhatsAppApp,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let back_entity = entity.clone();
    let submit_entity = entity.clone();
    let (phone_input, status, busy, contacts) = (
        app.new_chat_phone_input().cloned(),
        app.new_chat_status().map(str::to_string),
        app.is_new_chat_busy(),
        app.direct_contact_choices(),
    );

    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(theme.sidebar)
        .child(
            div()
                .h(metrics.sidebar_header_height())
                .w_full()
                .px(metrics.space_lg())
                .flex()
                .items_center()
                .gap(metrics.space_md())
                .child(
                    parts::icon_button(
                        "new-chat-back",
                        Icon::new(IconName::ArrowLeft),
                        "Back",
                        layout.icon_button_size(),
                    )
                    .rounded_full()
                    .cursor_pointer()
                    .on_click(move |_, _window, cx| {
                        back_entity.update(cx, |app, cx| app.close_sidebar_action_panel(cx));
                    }),
                )
                .child(
                    div()
                        .text_size(metrics.text_title())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("New chat"),
                ),
        )
        .child(
            div()
                .px(metrics.space_xl())
                .py(metrics.space_lg())
                .flex()
                .flex_col()
                .gap(metrics.space_md())
                .border_b_1()
                .border_color(parts::border_subtle(cx))
                .children(phone_input.map(|input| {
                    div()
                        .h(metrics.search_field_height())
                        .w_full()
                        .px(metrics.space_md())
                        .rounded_full()
                        .bg(cx.product().input())
                        .border_1()
                        .border_color(parts::border_subtle(cx))
                        .flex()
                        .items_center()
                        .gap(metrics.space_sm())
                        .child(
                            Icon::new(ProductIcon::Phone)
                                .size(metrics.icon_small())
                                .text_color(parts::subtle(cx)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(Pixels::ZERO)
                                .child(Input::new(&input).appearance(false)),
                        )
                }))
                .children(status.map(|text| {
                    div()
                        .text_size(metrics.text_small())
                        .text_color(if busy {
                            parts::subtle(cx)
                        } else {
                            theme.danger
                        })
                        .child(text)
                }))
                .child(
                    Button::new("new-chat-submit")
                        .primary()
                        .rounded_full()
                        .label(if busy { "Checking..." } else { "Start chat" })
                        .disabled(busy)
                        .cursor_pointer()
                        .on_click(move |_, window, cx| {
                            submit_entity.update(cx, |app, cx| app.submit_new_chat(window, cx));
                        }),
                ),
        )
        .child(
            ScrollPane::new("new-chat-contacts-scroll", metrics)
                .surface(SurfaceRole::Sidebar)
                .padding(SpacingScale::Zero)
                .gap(SpacingScale::Zero)
                .child(
                    div()
                        .w_full()
                        .px(metrics.space_md())
                        .py(metrics.space_sm())
                        .flex()
                        .flex_col()
                        .gap(metrics.space_xxs())
                        .when(!contacts.is_empty(), |el| {
                            el.child(
                                div()
                                    .px(metrics.space_md())
                                    .py(metrics.space_sm())
                                    .text_size(metrics.text_meta())
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(parts::subtle(cx))
                                    .child("Contacts on WhatsApp"),
                            )
                        })
                        .children(contacts.into_iter().map(|(jid, name, avatar_key)| {
                            let pick_entity = entity.clone();
                            let pick_jid = jid.clone();
                            let avatar_source = avatar_key
                                .as_deref()
                                .and_then(crate::session::get_avatar_image);
                            div()
                                .id(SharedString::from(format!("new-chat-contact-{jid}")))
                                .w_full()
                                .px(metrics.space_md())
                                .py(metrics.space_sm())
                                .rounded(metrics.radius_md())
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.list_hover))
                                .flex()
                                .items_center()
                                .gap(metrics.space_md())
                                .on_click(move |_, window, cx| {
                                    pick_entity.update(cx, |app, cx| {
                                        app.close_sidebar_action_panel(cx);
                                        app.set_destination(Destination::Chats, window, cx);
                                        app.select_chat(
                                            pick_jid.clone(),
                                            ChatOpen::ToCompose,
                                            window,
                                            cx,
                                        );
                                    });
                                })
                                .child(
                                    AvatarNode::new(
                                        jid.clone(),
                                        &name,
                                        layout.avatar_size() * 0.85,
                                    )
                                    .image(avatar_source)
                                    .on(theme.sidebar),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(Pixels::ZERO)
                                        .flex()
                                        .flex_col()
                                        .child(
                                            parts::one_line()
                                                .text_size(metrics.text_body())
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(theme.foreground)
                                                .child(name),
                                        )
                                        .child(
                                            parts::one_line()
                                                .text_size(metrics.text_meta())
                                                .text_color(parts::subtle(cx))
                                                .child(jid),
                                        ),
                                )
                        })),
                ),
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

fn render_channels_scroll_list(
    app: &WhatsAppApp,
    props: &ChatListProps<'_>,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let rows = Arc::clone(&props.cache.rows);
    let followed_jids: std::collections::HashSet<String> =
        rows.iter().map(|r| r.jid.clone()).collect();
    let recommended: Vec<oxidezap_core::Chat> = app
        .recommended_channels()
        .iter()
        .filter(|c| !followed_jids.contains(&c.jid))
        .take(5)
        .cloned()
        .collect();
    let loading_rec = app.discover_channels_loading();
    let selected = props.selected_jid.clone();
    let media = props.media.clone();
    let discover_entity = entity.clone();
    let create_entity = entity.clone();

    ScrollPane::new("channels-combined-scroll", metrics)
        .surface(SurfaceRole::Sidebar)
        .padding(SpacingScale::Zero)
        .gap(SpacingScale::Zero)
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .pb(metrics.space_xxl())
                .children(rows.iter().cloned().map(|row| {
                    let is_selected = selected.as_deref() == Some(row.jid.as_str());
                    let avatar_settled = row
                        .avatar_key
                        .as_deref()
                        .is_none_or(|key| app.media_reveal_settled(&format!("chat-av-{key}")));
                    div()
                        .pb(metrics.chat_row_gap())
                        .px(metrics.space_md())
                        .child(render_chat_item_with_reveal(
                            row,
                            is_selected,
                            avatar_settled,
                            entity.clone(),
                            layout,
                            media.clone(),
                            cx,
                        ))
                }))
                .child(
                    div()
                        .w_full()
                        .px(metrics.space_xl())
                        .pt(metrics.space_xl())
                        .pb(metrics.space_sm())
                        .text_size(metrics.text_small())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("Find channels to follow"),
                )
                .when(loading_rec && recommended.is_empty(), |el| {
                    el.child(
                        div()
                            .px(metrics.space_xl())
                            .py(metrics.space_md())
                            .text_size(metrics.text_small())
                            .text_color(parts::subtle(cx))
                            .child("Loading recommendations..."),
                    )
                })
                .children(recommended.into_iter().map(|channel| {
                    render_discover_channel_row(channel, entity.clone(), layout, metrics, cx)
                }))
                .child(
                    div()
                        .px(metrics.space_lg())
                        .pt(metrics.space_md())
                        .flex()
                        .flex_col()
                        .gap(metrics.space_sm())
                        .child(
                            div()
                                .id("channels-discover-more-btn")
                                .w_full()
                                .h(metrics.search_field_height())
                                .rounded_full()
                                .border_1()
                                .border_color(parts::border_subtle(cx))
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.list_hover))
                                .flex()
                                .items_center()
                                .justify_center()
                                .gap(metrics.space_sm())
                                .text_size(metrics.text_small())
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.primary)
                                .on_click(move |_, window, cx| {
                                    discover_entity
                                        .update(cx, |app, cx| app.open_find_channels(window, cx));
                                })
                                .child(
                                    Icon::new(ProductIcon::Grid)
                                        .size(metrics.icon_small())
                                        .text_color(theme.primary),
                                )
                                .child("Discover more"),
                        )
                        .child(
                            div()
                                .id("channels-create-pill-btn")
                                .w_full()
                                .h(metrics.search_field_height())
                                .rounded_full()
                                .border_1()
                                .border_color(parts::border_subtle(cx))
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.list_hover))
                                .flex()
                                .items_center()
                                .justify_center()
                                .gap(metrics.space_sm())
                                .text_size(metrics.text_small())
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.primary)
                                .on_click(move |_, window, cx| {
                                    create_entity
                                        .update(cx, |app, cx| app.open_create_channel(window, cx));
                                })
                                .child(
                                    Icon::new(ProductIcon::CirclePlus)
                                        .size(metrics.icon_small())
                                        .text_color(theme.primary),
                                )
                                .child("Create channel"),
                        ),
                ),
        )
}

fn render_find_channels_panel(
    app: &WhatsAppApp,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let back_entity = entity.clone();
    let input = app.discover_search_input().cloned();
    let searching = app.is_discover_searching();
    let loading = app.discover_channels_loading();
    let results: Vec<oxidezap_core::Chat> = if !app.discover_results().is_empty() {
        app.discover_results().to_vec()
    } else {
        app.recommended_channels().to_vec()
    };

    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(theme.sidebar)
        .child(
            div()
                .h(metrics.sidebar_header_height())
                .w_full()
                .px(metrics.space_lg())
                .flex()
                .items_center()
                .gap(metrics.space_md())
                .child(
                    parts::icon_button(
                        "find-channels-back",
                        Icon::new(IconName::ArrowLeft),
                        "Back",
                        layout.icon_button_size(),
                    )
                    .rounded_full()
                    .cursor_pointer()
                    .on_click(move |_, _window, cx| {
                        back_entity.update(cx, |app, cx| app.close_sidebar_action_panel(cx));
                    }),
                )
                .child(
                    div()
                        .text_size(metrics.text_title())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("Find channels"),
                ),
        )
        .children(input.map(|input| {
            div().px(metrics.space_lg()).py(metrics.space_md()).child(
                div()
                    .w_full()
                    .h(metrics.search_field_height())
                    .px(metrics.space_md())
                    .rounded_full()
                    .bg(cx.product().input())
                    .border_1()
                    .border_color(parts::border_subtle(cx))
                    .flex()
                    .items_center()
                    .gap(metrics.space_sm())
                    .child(
                        Icon::new(IconName::Search)
                            .size(metrics.icon_small())
                            .text_color(parts::subtle(cx)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(Pixels::ZERO)
                            .child(Input::new(&input).appearance(false).cleanable(true)),
                    ),
            )
        }))
        .child(
            ScrollPane::new("find-channels-results-scroll", metrics)
                .surface(SurfaceRole::Sidebar)
                .padding(SpacingScale::Zero)
                .gap(SpacingScale::Zero)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .pb(metrics.space_xxl())
                        .when(results.is_empty() && (loading || searching), |el| {
                            el.child(
                                div()
                                    .px(metrics.space_xl())
                                    .py(metrics.space_lg())
                                    .text_size(metrics.text_small())
                                    .text_color(parts::subtle(cx))
                                    .child("Searching channels..."),
                            )
                        })
                        .when(results.is_empty() && !loading && !searching, |el| {
                            el.child(
                                div()
                                    .px(metrics.space_xl())
                                    .py(metrics.space_lg())
                                    .text_size(metrics.text_small())
                                    .text_color(parts::subtle(cx))
                                    .child("No channels found."),
                            )
                        })
                        .children(results.into_iter().map(|channel| {
                            render_discover_channel_row(
                                channel,
                                entity.clone(),
                                layout,
                                metrics,
                                cx,
                            )
                        })),
                ),
        )
}

fn render_discover_channel_row(
    channel: oxidezap_core::Chat,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let jid = channel.jid.clone();
    let name = channel.name.clone();
    let verified = channel.channel_info.as_ref().is_some_and(|i| i.verified);
    let followers = channel
        .channel_info
        .as_ref()
        .map_or(0, |i| i.subscriber_count);
    let avatar_source = channel
        .avatar_cache_key
        .as_deref()
        .and_then(crate::session::get_avatar_image);
    let follow_channel = channel.clone();
    let open_channel = channel.clone();
    let hover_channel = channel;
    let open_entity = entity.clone();
    let hover_entity = entity.clone();

    div()
        .id(SharedString::from(format!("discover-ch-{jid}")))
        .w_full()
        .px(metrics.space_lg())
        .py(metrics.space_sm())
        .cursor_pointer()
        .hover(|s| s.bg(theme.list_hover))
        .on_hover(move |hovered, _window, cx| {
            if *hovered {
                hover_entity.update(cx, |app, _cx| {
                    app.demand_avatar_for_chat(&hover_channel);
                });
            }
        })
        .on_click(move |_, window, cx| {
            open_entity.update(cx, |app, cx| {
                app.open_unfollowed_channel(open_channel.clone(), window, cx);
            });
        })
        .flex()
        .items_center()
        .gap(metrics.space_md())
        .child(
            AvatarNode::new(jid.clone(), &name, layout.avatar_size() * 0.92)
                .image(avatar_source)
                .on(theme.sidebar),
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
                        .flex()
                        .items_center()
                        .gap(metrics.space_xs())
                        .child(
                            parts::one_line()
                                .min_w(Pixels::ZERO)
                                .text_size(metrics.text_body())
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child(name),
                        )
                        .when(verified, |el| {
                            el.child(
                                Icon::new(ProductIcon::VerifiedBadge)
                                    .size(metrics.icon_small())
                                    .flex_shrink_0()
                                    .text_color(cx.product().verified_badge()),
                            )
                        }),
                )
                .child(
                    parts::one_line()
                        .text_size(metrics.text_meta())
                        .text_color(parts::subtle(cx))
                        .child(crate::features::channel_info::format_followers_compact(
                            followers,
                        )),
                ),
        )
        .child(
            div()
                .id(SharedString::from(format!("follow-ch-{jid}")))
                .flex_shrink_0()
                .px(metrics.space_lg())
                .py(metrics.space_xs())
                .rounded_full()
                .bg(parts::primary_soft(cx))
                .cursor_pointer()
                .text_size(metrics.text_small())
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.primary)
                .on_click(move |_, _window, cx| {
                    cx.stop_propagation();
                    entity.update(cx, |app, cx| {
                        app.follow_channel(follow_channel.clone(), cx);
                    });
                })
                .child("Follow"),
        )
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
