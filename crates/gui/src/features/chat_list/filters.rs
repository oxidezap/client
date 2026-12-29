//! WhatsApp-style single-row filter bar: All, Unread, Favourites, and a dropdown
//! menu containing Groups, Communities, synced custom lists, and "+ New list".

use gpui::{App, Entity, IntoElement, ParentElement as _, SharedString, Styled as _};
use gpui_component::ActiveTheme as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::{Icon, IconName};
use oxidezap_core::ChatLabel;

use crate::state::{ChatFilter, WhatsAppApp};
use crate::theme::Metrics;
use crate::ui::{FilterBar, SpacingScale, filter_chip, parts};

pub fn render_filters(
    active: ChatFilter,
    unread_count: usize,
    labels: &[ChatLabel],
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let primary_filters = [
        (ChatFilter::All, None),
        (
            ChatFilter::Unread,
            (unread_count > 0).then_some(unread_count),
        ),
        (ChatFilter::Favorites, None),
    ];

    let dropdown_active_label: Option<String> = match &active {
        ChatFilter::Groups => Some(crate::tr!(Groups).to_string()),
        ChatFilter::Communities => Some("Communities".to_string()),
        ChatFilter::Archived => Some(crate::tr!(Archived).to_string()),
        ChatFilter::Label(id) => Some(
            labels
                .iter()
                .find(|l| &l.id == id)
                .map(|l| l.name.clone())
                .unwrap_or_else(|| "List".to_string()),
        ),
        _ => None,
    };

    let custom_labels: Vec<ChatLabel> = labels.to_vec();
    let menu_entity = entity.clone();
    let is_dropdown_selected = dropdown_active_label.is_some();

    let mut bar = FilterBar::new(metrics).gap(SpacingScale::Sm);
    for (filter, count) in primary_filters {
        let is_selected = active == filter;
        let click_entity = entity.clone();
        let click_filter = filter.clone();
        bar = bar.child(filter_chip(
            SharedString::from(format!("filter-{}", filter.id())),
            filter.label(),
            count,
            is_selected,
            metrics,
            move |_, _window, cx| {
                click_entity.update(cx, |app, cx| app.set_chat_filter(click_filter.clone(), cx));
            },
            cx,
        ));
    }

    if let Some(active_label) = dropdown_active_label {
        let clear_entity = entity.clone();
        bar = bar.child(filter_chip(
            "filter-dropdown-active",
            active_label,
            None,
            true,
            metrics,
            move |_, _window, cx| {
                clear_entity.update(cx, |app, cx| app.set_chat_filter(ChatFilter::All, cx));
            },
            cx,
        ));
    }

    let chip_h = metrics.icon_button() * 0.86;
    let dropdown_btn = Button::new("filter-more-dropdown")
        .ghost()
        .rounded_full()
        .size(chip_h)
        .border_1()
        .border_color(if is_dropdown_selected {
            cx.theme().primary
        } else {
            parts::border_subtle(cx)
        })
        .bg(if is_dropdown_selected {
            parts::primary_soft(cx)
        } else {
            cx.theme().secondary
        })
        .cursor_pointer()
        .tooltip("More lists")
        .icon(
            Icon::new(IconName::ChevronDown)
                .size(metrics.icon_small())
                .text_color(if is_dropdown_selected {
                    cx.theme().primary
                } else {
                    cx.theme().muted_foreground
                }),
        )
        .dropdown_menu(move |mut menu, _window, _cx| {
            let groups_entity = menu_entity.clone();
            let comm_entity = menu_entity.clone();
            let new_list_entity = menu_entity.clone();
            menu = menu
                .item(
                    PopupMenuItem::new(crate::tr!(Groups)).on_click(move |_, _window, cx| {
                        groups_entity
                            .update(cx, |app, cx| app.set_chat_filter(ChatFilter::Groups, cx));
                    }),
                )
                .item(
                    PopupMenuItem::new("Communities").on_click(move |_, _window, cx| {
                        comm_entity.update(cx, |app, cx| {
                            app.set_chat_filter(ChatFilter::Communities, cx)
                        });
                    }),
                );
            for label in &custom_labels {
                let label_entity = menu_entity.clone();
                let label_id = label.id.clone();
                menu = menu.item(PopupMenuItem::new(label.name.clone()).on_click(
                    move |_, _window, cx| {
                        label_entity.update(cx, |app, cx| {
                            app.set_chat_filter(ChatFilter::Label(label_id.clone()), cx);
                        });
                    },
                ));
            }
            menu.separator().item(
                PopupMenuItem::new("New list")
                    .icon(IconName::Plus)
                    .on_click(move |_, window, cx| {
                        new_list_entity.update(cx, |app, cx| {
                            app.open_new_list_modal(window, cx);
                        });
                    }),
            )
        });

    bar.child(dropdown_btn)
}
