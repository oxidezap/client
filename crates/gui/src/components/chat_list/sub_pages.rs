//! Sub-pages inside the Chats list column:
//! `Search` (with Recent searches), `NewChat`, `PhoneNumber` (formatted live preview + 3×4 dialpad),
//! `StarredMessages`, and `NewList`.

use std::sync::Arc;

use gpui::{
    App, Entity, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, div,
    prelude::FluentBuilder as _, svg,
};
use oxidezap_core::Chat;
use oxidezap_ipc::StarredMessage;

use crate::data::countries::format_phone_number;
use crate::stores::{self, ChatListSubPage};
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::{
    Avatar, Button, CustomScrollbar, Divider, Heading, IconButton, IconName, Relevancy, Text,
    TextInput, TextInputState, TextScale,
};

fn sub_page_header(
    id: impl Into<SharedString>,
    title: impl Into<SharedString>,
    trailing: Option<gpui::AnyElement>,
    on_back: impl Fn(&mut gpui::Window, &mut App) + 'static,
    cx: &App,
) -> gpui::AnyElement {
    let metrics = cx.product().metrics;
    div()
        .id(id.into())
        .w_full()
        .flex_shrink_0()
        .px(metrics.space_md())
        .py(metrics.space_md())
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
                    IconButton::new("subpage-back", IconName::ArrowLeft)
                        .circular()
                        .on_click(on_back),
                )
                .child(Heading::subtitle(title)),
        )
        .when_some(trailing, |el, right| el.child(right))
        .into_any_element()
}

fn action_row(
    id: impl Into<SharedString>,
    icon: IconName,
    label: impl Into<SharedString>,
    cx: &App,
    on_click: impl Fn(&mut gpui::Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let icon_size = Pixels::from(f32::from(metrics.space_xl()).round());
    let hover_bg = theme.list_hover;

    div()
        .id(id.into())
        .w_full()
        .flex_shrink_0()
        .px(metrics.space_md())
        .py(metrics.space_sm())
        .rounded(theme.radius_md)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(move |_, w, cx| on_click(w, cx))
        .flex()
        .items_center()
        .gap(metrics.space_md())
        .child(
            div()
                .size(metrics.avatar_row())
                .flex_shrink_0()
                .rounded_full()
                .bg(theme.primary)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .path(icon.path())
                        .size(icon_size)
                        .text_color(theme.primary_foreground),
                ),
        )
        .child(
            div()
                .text_size(metrics.text_strong())
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.foreground)
                .child(label.into()),
        )
        .into_any_element()
}

fn contact_row(
    id_prefix: &'static str,
    chat: &Chat,
    display_name: String,
    subtitle: Option<String>,
    cx: &App,
    on_click: impl Fn(&mut gpui::Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let hover_bg = theme.list_hover;
    let photo = crate::hooks::resolve_avatar_image(chat.avatar_cache_key.as_deref(), cx);
    let avatar = if photo.is_some() {
        Avatar::user_placeholder().photo(photo)
    } else {
        Avatar::from_name(&display_name)
    };

    div()
        .id(SharedString::from(format!("{id_prefix}-{}", chat.jid)))
        .w_full()
        .flex_shrink_0()
        .px(metrics.space_md())
        .py(metrics.space_sm())
        .rounded(theme.radius_md)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(move |_, w, cx| on_click(w, cx))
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
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(metrics.text_strong())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(display_name),
                )
                .when_some(subtitle, |el, sub| {
                    el.child(
                        div()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(metrics.text_small())
                            .text_color(theme.muted_foreground)
                            .child(sub),
                    )
                }),
        )
        .into_any_element()
}

pub fn render_search_subpage(
    search_input: Entity<TextInputState>,
    recent_chats: Vec<(Arc<Chat>, String)>,
    matching_rows: Vec<gpui::AnyElement>,
    query_empty: bool,
    scroll_handle: ScrollHandle,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;

    div()
        .id("subpage-search")
        .size_full()
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .child(sub_page_header(
            "search-subpage-hdr",
            crate::tr!(Search),
            None,
            |window, cx| {
                window.blur(cx);
                stores::chats(cx).update(cx, |c, cx| {
                    c.set_search(String::new(), cx);
                    c.pop_sub_page(cx);
                });
            },
            cx,
        ))
        .child(
            div().px(metrics.space_lg()).pb(metrics.space_md()).child(
                TextInput::new("chat-search-input-sub", search_input)
                    .pill()
                    .leading_icon(IconName::Search),
            ),
        )
        .child(Divider::new())
        .child(
            div()
                .relative()
                .flex_1()
                .min_h(Pixels::ZERO)
                .w_full()
                .child(
                    div()
                        .id("search-subpage-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&scroll_handle)
                        .p(metrics.space_sm())
                        .when(query_empty, |el| {
                            el.child(
                                div()
                                    .px(metrics.space_md())
                                    .py(metrics.space_sm())
                                    .flex()
                                    .flex_col()
                                    .gap(metrics.space_md())
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                Text::new(crate::tr!(RecentSearches))
                                                    .scale(TextScale::Body)
                                                    .semibold()
                                                    .relevancy(Relevancy::Primary),
                                            )
                                            .when(!recent_chats.is_empty(), |row| {
                                                row.child(
                                                    Button::new(
                                                        "recent-clear-all",
                                                        crate::tr!(ClearAll),
                                                    )
                                                    .secondary()
                                                    .on_click(|_, cx| {
                                                        stores::chats(cx).update(cx, |c, cx| {
                                                            c.clear_recent_searches(cx);
                                                        });
                                                    }),
                                                )
                                            }),
                                    )
                                    .when(!recent_chats.is_empty(), |col| {
                                        col.child(
                                            div()
                                                .flex()
                                                .flex_wrap()
                                                .gap(metrics.space_lg())
                                                .children(recent_chats.into_iter().map(
                                                    |(chat, name)| {
                                                        let jid = chat.jid.clone();
                                                        let photo =
                                                            crate::hooks::resolve_avatar_image(
                                                                chat.avatar_cache_key.as_deref(),
                                                                cx,
                                                            );
                                                        let avatar = if photo.is_some() {
                                                            Avatar::user_placeholder().photo(photo)
                                                        } else {
                                                            Avatar::from_name(&name)
                                                        };
                                                        div()
                                                            .id(SharedString::from(format!(
                                                                "recent-{jid}"
                                                            )))
                                                            .cursor_pointer()
                                                            .on_click(move |_, _, cx| {
                                                                crate::hooks::select_chat(
                                                                    Some(jid.clone()),
                                                                    cx,
                                                                );
                                                                stores::chats(cx)
                                                                    .update(cx, |c, cx| {
                                                                        c.reset_sub_pages(cx)
                                                                    });
                                                            })
                                                            .flex()
                                                            .flex_col()
                                                            .items_center()
                                                            .gap(metrics.space_xs())
                                                            .child(avatar)
                                                            .child(
                                                                div()
                                                                    .max_w(metrics.avatar_call())
                                                                    .overflow_hidden()
                                                                    .text_ellipsis()
                                                                    .whitespace_nowrap()
                                                                    .text_size(metrics.text_micro())
                                                                    .text_color(
                                                                        theme.muted_foreground,
                                                                    )
                                                                    .child(name),
                                                            )
                                                    },
                                                )),
                                        )
                                    }),
                            )
                        })
                        .when(!query_empty, |el| {
                            if matching_rows.is_empty() {
                                el.child(
                                    div()
                                        .py(metrics.space_xxl())
                                        .px(metrics.space_lg())
                                        .flex()
                                        .justify_center()
                                        .child(
                                            Text::new(crate::tr!(
                                                NoConversationOrMessageMatchesYourSearch
                                            ))
                                            .scale(TextScale::Body)
                                            .relevancy(Relevancy::Muted)
                                            .centered(),
                                        ),
                                )
                            } else {
                                el.flex()
                                    .flex_col()
                                    .gap(metrics.space_xxs())
                                    .children(matching_rows)
                            }
                        }),
                )
                .child(CustomScrollbar::vertical("search-scrollbar", scroll_handle)),
        )
}

pub fn render_new_chat_subpage(
    search_input: Entity<TextInputState>,
    self_chat: Option<(Arc<Chat>, String)>,
    contacts: Vec<(Arc<Chat>, String, Option<String>)>,
    scroll_handle: ScrollHandle,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;

    let mut list = div()
        .id("new-chat-scroll")
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&scroll_handle)
        .p(metrics.space_sm())
        .flex()
        .flex_col()
        .gap(metrics.space_xxs())
        .child(action_row(
            "nc-new-group",
            IconName::Users,
            crate::tr!(NewGroup),
            cx,
            |_, cx| {
                stores::chats(cx).update(cx, |c, cx| {
                    c.push_sub_page(ChatListSubPage::NewGroupMembers, cx);
                });
            },
        ))
        .child(action_row(
            "nc-new-contact",
            IconName::User,
            crate::tr!(NewContact),
            cx,
            |_, cx| {
                stores::chats(cx).update(cx, |c, cx| {
                    c.push_sub_page(ChatListSubPage::NewContact, cx);
                });
            },
        ))
        .child(action_row(
            "nc-new-community",
            IconName::NavCommunities,
            crate::tr!(NewCommunity),
            cx,
            |_, cx| {
                stores::chats(cx).update(cx, |c, cx| {
                    c.push_sub_page(ChatListSubPage::NewCommunityIntro, cx);
                });
            },
        ));

    if let Some((chat, name)) = self_chat {
        let jid = chat.jid.clone();
        list = list.child(contact_row(
            "nc-self",
            &chat,
            name,
            Some(crate::tr!(MessageYourself).to_string()),
            cx,
            move |_, cx| {
                crate::hooks::select_chat(Some(jid.clone()), cx);
                stores::chats(cx).update(cx, |c, cx| c.reset_sub_pages(cx));
            },
        ));
    }

    let mut current_letter: Option<char> = None;
    for (chat, name, sub) in contacts {
        let letter = name
            .chars()
            .find(|c| c.is_alphabetic())
            .map(|c| c.to_ascii_uppercase())
            .unwrap_or('#');
        if current_letter != Some(letter) {
            current_letter = Some(letter);
            list = list.child(
                div()
                    .px(metrics.space_md())
                    .pt(metrics.space_md())
                    .pb(metrics.space_xs())
                    .text_size(metrics.text_small())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child(letter.to_string()),
            );
        }
        let jid = chat.jid.clone();
        list = list.child(contact_row(
            "nc-peer",
            &chat,
            name,
            sub,
            cx,
            move |_, cx| {
                crate::hooks::select_chat(Some(jid.clone()), cx);
                stores::chats(cx).update(cx, |c, cx| c.reset_sub_pages(cx));
            },
        ));
    }

    let dialpad_btn = IconButton::new("nc-dialpad", IconName::Dialpad)
        .circular()
        .on_click(|_, cx| {
            stores::chats(cx).update(cx, |c, cx| {
                c.push_sub_page(ChatListSubPage::PhoneNumber, cx);
            });
        })
        .into_any_element();

    div()
        .id("subpage-new-chat")
        .size_full()
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .child(sub_page_header(
            "nc-hdr",
            crate::tr!(NewChat),
            Some(dialpad_btn),
            |_, cx| {
                stores::chats(cx).update(cx, |c, cx| {
                    c.pop_sub_page(cx);
                });
            },
            cx,
        ))
        .child(
            div().px(metrics.space_lg()).pb(metrics.space_md()).child(
                TextInput::new("nc-search-input", search_input)
                    .pill()
                    .leading_icon(IconName::Search),
            ),
        )
        .child(Divider::new())
        .child(
            div()
                .relative()
                .flex_1()
                .min_h(Pixels::ZERO)
                .w_full()
                .child(list)
                .child(CustomScrollbar::vertical("nc-scrollbar", scroll_handle)),
        )
}

pub fn render_phone_number_subpage(
    phone_input: Entity<TextInputState>,
    default_dial_code: &'static str,
    status: Option<String>,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let dialing = stores::chats(cx).read(cx).sub_page() == ChatListSubPage::DialNumber;
    let placing = dialing && crate::hooks::daemon_sync::dial_in_progress(cx);
    let raw_val = phone_input.read(cx).value().to_string();
    let formatted = format_phone_number(&raw_val, default_dial_code);

    let keys: [[(&str, &str); 3]; 4] = [
        [("1", ""), ("2", "ABC"), ("3", "DEF")],
        [("4", "GHI"), ("5", "JKL"), ("6", "MNO")],
        [("7", "PQRS"), ("8", "TUV"), ("9", "WXYZ")],
        [("+", ""), ("0", ""), ("BKSP", "")],
    ];

    let keypad = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(metrics.space_sm())
        .children(keys.into_iter().map(|row| {
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(metrics.space_sm())
                .children(row.into_iter().map(|(digit, letters)| {
                    let input = phone_input.clone();
                    let is_bksp = digit == "BKSP";
                    let id = SharedString::from(format!("dial-{digit}"));
                    div()
                        .id(id)
                        .flex_1()
                        .h(metrics.touch_target())
                        .rounded(theme.radius_md)
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.list_hover))
                        .on_click(move |_, _, cx| {
                            if crate::hooks::daemon_sync::dial_in_progress(cx) {
                                return;
                            }
                            input.update(cx, |state, cx| {
                                let mut next = state.value().to_string();
                                if is_bksp {
                                    next.pop();
                                } else {
                                    next.push_str(digit);
                                }
                                state.set_value(next, cx);
                            });
                        })
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .child(if is_bksp {
                            svg()
                                .path(IconName::Backspace.path())
                                .size(Pixels::from(f32::from(metrics.space_xl()).round()))
                                .text_color(theme.foreground)
                                .into_any_element()
                        } else {
                            div()
                                .text_size(metrics.text_title())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child(digit)
                                .into_any_element()
                        })
                        .when(!letters.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(metrics.text_micro())
                                    .text_color(theme.muted_foreground)
                                    .child(letters),
                            )
                        })
                }))
        }));

    let mono_family = theme.mono_font_family.clone();
    let preview_row = formatted.map(|(e164, display)| {
        let e164_click = e164.clone();
        div()
            .id("pn-preview-row")
            .w_full()
            .p(metrics.space_sm())
            .rounded(theme.radius_md)
            .cursor_pointer()
            .hover(|s| s.bg(theme.list_hover))
            .on_click(move |_, _, cx| {
                crate::hooks::check_and_open_phone(e164_click.clone(), cx);
            })
            .flex()
            .items_center()
            .justify_between()
            .gap(metrics.space_md())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(metrics.space_md())
                    .child(Avatar::user_placeholder())
                    .child(
                        div()
                            .font_family(mono_family)
                            .text_size(metrics.text_strong())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child(display),
                    ),
            )
            .when(dialing, |el| {
                el.child(
                    svg()
                        .path(IconName::Phone.path())
                        .size(metrics.icon_media())
                        .text_color(theme.primary),
                )
            })
            .when(!dialing, |el| {
                el.child(
                    IconButton::new("pn-add-contact", IconName::UserPlus)
                        .circular()
                        .on_click(|_, cx| {
                            cx.stop_propagation();
                            stores::chats(cx).update(cx, |c, cx| {
                                c.push_sub_page(ChatListSubPage::NewContact, cx);
                            });
                        }),
                )
            })
    });

    div()
        .id("subpage-phone-number")
        .size_full()
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .child(sub_page_header(
            "pn-hdr",
            if dialing {
                crate::tr!(CallANumber)
            } else {
                crate::tr!(PhoneNumberTitle)
            },
            None,
            |_, cx| {
                stores::chats(cx).update(cx, |c, cx| {
                    c.pop_sub_page(cx);
                });
            },
            cx,
        ))
        .child(
            div()
                .flex_1()
                .p(metrics.space_lg())
                .flex()
                .flex_col()
                .gap(metrics.space_lg())
                .child(
                    TextInput::new("pn-phone-input", phone_input)
                        .kind(crate::widgets::InputKind::Phone)
                        .pill()
                        .disabled(placing),
                )
                .when_some(preview_row, |el, row| el.child(row))
                .when_some(status, |el, msg| {
                    el.child(
                        Text::new(msg)
                            .scale(TextScale::Meta)
                            .relevancy(Relevancy::Muted)
                            .centered(),
                    )
                })
                .when(!dialing && raw_val.len() < 4, |el| {
                    el.child(
                        Text::new(crate::tr!(EnterPhoneToStartChat))
                            .scale(TextScale::Meta)
                            .relevancy(Relevancy::Muted)
                            .centered(),
                    )
                })
                .child(keypad.when(placing, |el| el.opacity(0.5))),
        )
}

pub fn render_starred_subpage(
    items: Vec<StarredMessage>,
    loading: bool,
    scroll_handle: ScrollHandle,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;

    div()
        .id("subpage-starred")
        .size_full()
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .child(sub_page_header(
            "starred-hdr",
            crate::tr!(StarredMessages),
            None,
            |_, cx| {
                stores::chats(cx).update(cx, |c, cx| {
                    c.pop_sub_page(cx);
                });
            },
            cx,
        ))
        .child(Divider::new())
        .child(
            div()
                .relative()
                .flex_1()
                .min_h(Pixels::ZERO)
                .w_full()
                .child(
                    div()
                        .id("starred-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&scroll_handle)
                        .p(metrics.space_md())
                        .flex()
                        .flex_col()
                        .gap(metrics.space_sm())
                        .when(loading || items.is_empty(), |el| {
                            el.child(
                                div().py(metrics.space_xxl()).flex().justify_center().child(
                                    Text::new(if loading {
                                        "Loading…"
                                    } else {
                                        crate::tr!(NoMessages)
                                    })
                                    .scale(TextScale::Body)
                                    .relevancy(Relevancy::Muted),
                                ),
                            )
                        })
                        .children(items.into_iter().map(|item| {
                            div()
                                .p(metrics.space_md())
                                .rounded(theme.radius_md)
                                .bg(theme.elevated)
                                .border_1()
                                .border_color(theme.border_subtle)
                                .child(
                                    Text::new(item.message.public_content())
                                        .scale(TextScale::Body)
                                        .relevancy(Relevancy::Primary),
                                )
                        })),
                )
                .child(CustomScrollbar::vertical(
                    "starred-scrollbar",
                    scroll_handle,
                )),
        )
}

pub fn render_new_list_subpage(
    name_input: Entity<TextInputState>,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = cx.product().metrics;
    let submit_input = name_input.clone();

    div()
        .id("subpage-new-list")
        .size_full()
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .child(sub_page_header(
            "nl-hdr",
            crate::tr!(NewList),
            None,
            |_, cx| {
                stores::chats(cx).update(cx, |c, cx| {
                    c.pop_sub_page(cx);
                });
            },
            cx,
        ))
        .child(Divider::new())
        .child(
            div()
                .p(metrics.space_lg())
                .flex()
                .flex_col()
                .gap(metrics.space_md())
                .child(TextInput::new("nl-name-input", name_input).underline())
                .child(
                    Button::new("nl-create-btn", crate::tr!(CreateList))
                        .primary()
                        .full_width()
                        .on_click(move |_, cx| {
                            let name = submit_input.read(cx).value().to_string();
                            crate::hooks::create_chat_list(name, cx);
                            submit_input.update(cx, |input, cx| input.clear(cx));
                            stores::chats(cx).update(cx, |c, cx| c.pop_sub_page(cx));
                        }),
                ),
        )
}
