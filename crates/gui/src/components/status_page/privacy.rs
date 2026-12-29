//! Status Privacy sub-page and full-window Contact Picker modal.

use gpui::{
    App, Entity, FontWeight, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    Pixels, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, anchored,
    deferred, div, point, prelude::FluentBuilder as _, svg,
};

use super::own_identity;
use crate::stores::status::PrivacyState;
use crate::stores::{self, StatusPrivacyOption, StatusSubPage};
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::{
    Avatar, CustomScrollbar, Heading, IconButton, IconName, Relevancy, Text, TextInput,
    TextInputState, TextScale,
};

/// Render the `Status privacy` left-column sub-page.
pub(super) fn render_privacy_subpage(cx: &App) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let close_friends_accent = cx.product().status_close_friends_accent();
    let hover_bg = theme.list_hover;

    let (active, excluded_len, included_len, cf_len) = {
        let st = stores::status(cx);
        let store = st.read(cx);
        (
            store.privacy_mode(),
            store.excluded_jids().len(),
            store.included_jids().len(),
            store.close_friends_jids().len(),
        )
    };

    let state = stores::status(cx).read(cx).privacy_state();
    let editable = stores::status(cx).read(cx).privacy_loaded();
    let can_retry = stores::status(cx).read(cx).can_retry_privacy();
    let radio = |selected: bool| {
        div()
            .size(metrics.checkbox_size())
            .rounded_full()
            .border_2()
            .border_color(if selected {
                theme.primary
            } else {
                theme.muted_foreground.opacity(0.6)
            })
            .flex()
            .items_center()
            .justify_center()
            .when(selected, |el| {
                el.child(
                    div()
                        .size(metrics.checkbox_size_sm() * 0.6)
                        .rounded_full()
                        .bg(theme.primary),
                )
            })
    };

    let row = |id: &'static str,
               option: StatusPrivacyOption,
               title: &'static str,
               subtitle: String,
               with_heart: bool,
               on_pick: Box<dyn Fn(&mut App)>| {
        let selected = editable && active == Some(option);
        div()
            .id(id)
            .w_full()
            .px(metrics.space_lg())
            .py(metrics.space_md())
            .rounded(theme.radius_md)
            .when(!editable, |el| el.opacity(0.5))
            .when(editable, |el| {
                el.cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(move |_, _, cx| {
                        if stores::status(cx).read(cx).privacy_loaded() {
                            on_pick(cx);
                        }
                    })
            })
            .flex()
            .items_center()
            .gap(metrics.space_md())
            .child(radio(selected))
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
                            .when(with_heart, |el| {
                                el.child(
                                    svg()
                                        .path(IconName::Heart.path())
                                        .size(metrics.icon_small())
                                        .text_color(close_friends_accent),
                                )
                            })
                            .child(
                                Text::new(title)
                                    .scale(TextScale::Body)
                                    .semibold()
                                    .relevancy(Relevancy::Primary),
                            ),
                    )
                    .child(
                        Text::new(subtitle)
                            .scale(TextScale::Meta)
                            .relevancy(Relevancy::Muted),
                    ),
            )
    };

    let except_sub = if excluded_len == 0 {
        crate::tr!(MyContactsExceptDesc).to_string()
    } else {
        crate::tr!(contacts_excluded_count, excluded_len)
    };
    let only_sub = if included_len == 0 {
        crate::tr!(OnlyShareWithDesc).to_string()
    } else {
        crate::tr!(contacts_selected_count, included_len)
    };
    let cf_sub = if cf_len == 0 {
        crate::tr!(CloseFriendsDesc).to_string()
    } else {
        crate::tr!(contacts_selected_count, cf_len)
    };

    div()
        .size_full()
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .child(
            div()
                .w_full()
                .px(metrics.space_md())
                .pt(metrics.space_lg())
                .pb(metrics.space_md())
                .flex()
                .items_center()
                .gap(metrics.space_md())
                .child(
                    IconButton::new("status-privacy-back", IconName::ArrowLeft)
                        .circular()
                        .on_click(|_, cx| {
                            stores::status(cx).update(cx, |st, cx| {
                                st.set_sub_page(StatusSubPage::Main, cx);
                            });
                        }),
                )
                .child(Heading::subtitle(crate::tr!(StatusPrivacy))),
        )
        .when(can_retry, |el| {
            el.child(
                crate::widgets::Button::new("retry-status-privacy", crate::tr!(TryAgain))
                    .secondary()
                    .on_click(|_, cx| {
                        crate::hooks::sync_status_data(cx);
                    }),
            )
        })
        .child(
            div().px(metrics.space_lg()).pb(metrics.space_md()).child(
                Text::new(match state {
                    PrivacyState::Loading => crate::tr!(Loading),
                    PrivacyState::Unloaded => crate::tr!(StatusPrivacyLoadFailed),
                    PrivacyState::Saving => crate::tr!(Saving),
                    PrivacyState::SaveFailed => crate::tr!(StatusPrivacySaveFailed),
                    PrivacyState::Ready if active == Some(StatusPrivacyOption::CloseFriends) => {
                        crate::tr!(CloseFriendsPublishUnavailable)
                    }
                    PrivacyState::Ready => crate::tr!(WhoCanSeeStatuses),
                })
                .scale(TextScale::Meta)
                .semibold()
                .relevancy(Relevancy::Muted),
            ),
        )
        .child(
            div()
                .px(metrics.space_xs())
                .flex()
                .flex_col()
                .gap(metrics.space_xxs())
                .child(row(
                    "sp-my-contacts",
                    StatusPrivacyOption::MyContacts,
                    crate::tr!(MyContacts),
                    crate::tr!(MyContactsDesc).to_string(),
                    false,
                    Box::new(|cx| {
                        crate::hooks::save_status_privacy(
                            StatusPrivacyOption::MyContacts,
                            Vec::new(),
                            cx,
                        );
                    }),
                ))
                .child(row(
                    "sp-except",
                    StatusPrivacyOption::MyContactsExcept,
                    crate::tr!(MyContactsExcept),
                    except_sub,
                    false,
                    Box::new(|cx| {
                        crate::hooks::sync_contact_avatars(cx);
                        stores::status(cx).update(cx, |st, cx| {
                            st.open_privacy_picker(StatusPrivacyOption::MyContactsExcept, cx);
                        });
                    }),
                ))
                .child(row(
                    "sp-only",
                    StatusPrivacyOption::OnlyShareWith,
                    crate::tr!(OnlyShareWith),
                    only_sub,
                    false,
                    Box::new(|cx| {
                        crate::hooks::sync_contact_avatars(cx);
                        stores::status(cx).update(cx, |st, cx| {
                            st.open_privacy_picker(StatusPrivacyOption::OnlyShareWith, cx);
                        });
                    }),
                ))
                .child(row(
                    "sp-close-friends",
                    StatusPrivacyOption::CloseFriends,
                    crate::tr!(CloseFriends),
                    cf_sub,
                    true,
                    Box::new(|cx| {
                        crate::hooks::sync_contact_avatars(cx);
                        stores::status(cx).update(cx, |st, cx| {
                            st.open_privacy_picker(StatusPrivacyOption::CloseFriends, cx);
                        });
                    }),
                )),
        )
        .into_any_element()
}

/// Render the centered Contact Picker modal for Status privacy lists.
pub(super) fn render_privacy_picker_modal(
    mode: StatusPrivacyOption,
    search_input: Entity<TextInputState>,
    scroll: ScrollHandle,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let query = search_input.read(cx).value().to_string();
    let (own_jid, own_lid) = own_identity(cx);
    let hover_bg = theme.list_hover;

    let draft: Vec<String> = stores::status(cx).read(cx).privacy_picker_draft().to_vec();
    let contacts: Vec<(String, String, Option<String>)> = {
        let c = stores::chats(cx);
        let store = c.read(cx);
        store
            .contacts_for_new_chat(own_jid.as_deref(), own_lid.as_deref(), &query)
            .into_iter()
            .map(|chat| {
                let name = store.display_name_for(&chat, own_jid.as_deref(), own_lid.as_deref());
                (chat.jid.clone(), name, chat.avatar_cache_key.clone())
            })
            .collect()
    };
    let visible: Vec<String> = contacts
        .iter()
        .map(|(j, _, _)| stores::chats::bare_jid(j))
        .collect();
    let selected: std::collections::HashSet<_> =
        draft.iter().map(|j| stores::chats::bare_jid(j)).collect();

    let title = match mode {
        StatusPrivacyOption::MyContactsExcept => crate::tr!(HideStatusFrom),
        StatusPrivacyOption::OnlyShareWith => crate::tr!(ShareStatusWith),
        StatusPrivacyOption::CloseFriends => crate::tr!(CloseFriends),
        StatusPrivacyOption::MyContacts => crate::tr!(StatusPrivacy),
    };
    let state = stores::status(cx).read(cx).privacy_state();
    let selected_count = draft.len();

    deferred(
        anchored()
            .position(point(Pixels::ZERO, Pixels::ZERO))
            .child(
                div()
                    .id("status-picker-backdrop")
                    .size_full()
                    .min_w(metrics.status_picker_max_w())
                    .min_h(metrics.status_picker_max_h())
                    .bg(theme.scrim)
                    .occlude()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(metrics.space_xl())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        stores::status(cx).update(cx, |st, cx| st.close_privacy_picker(cx));
                    })
                    .child(
                        div()
                            .id("status-picker-card")
                            .w(metrics.status_picker_max_w())
                            .h(metrics.status_picker_max_h())
                            .max_w_full()
                            .max_h_full()
                            .rounded(theme.radius_lg)
                            .bg(theme.elevated)
                            .border_1()
                            .border_color(theme.border)
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .child(
                                div()
                                    .w_full()
                                    .px(metrics.space_md())
                                    .py(metrics.space_md())
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(metrics.space_sm())
                                            .child(
                                                IconButton::new("sp-picker-close", IconName::X)
                                                    .circular()
                                                    .on_click(|_, cx| {
                                                        stores::status(cx).update(cx, |st, cx| {
                                                            st.close_privacy_picker(cx);
                                                        });
                                                    }),
                                            )
                                            .child(Heading::subtitle(title)),
                                    )
                                    .child(
                                        IconButton::new(
                                            "sp-picker-select-all",
                                            IconName::CheckSquare,
                                        )
                                        .circular()
                                        .on_click(
                                            move |_, cx| {
                                                stores::status(cx).update(cx, |st, cx| {
                                                    st.toggle_visible_privacy_contacts(
                                                        &visible, cx,
                                                    );
                                                });
                                            },
                                        ),
                                    ),
                            )
                            .child(
                                div().px(metrics.space_md()).pb(metrics.space_sm()).child(
                                    TextInput::new("sp-picker-search", search_input)
                                        .leading_icon(IconName::Search),
                                ),
                            )
                            .when(!draft.is_empty(), |el| {
                                el.child(
                                    div()
                                        .px(metrics.space_md())
                                        .pb(metrics.space_sm())
                                        .flex()
                                        .flex_wrap()
                                        .gap(metrics.space_xs())
                                        .children(draft.iter().take(6).map(|jid| {
                                            let label = stores::chats(cx)
                                                .read(cx)
                                                .sender_display_name(
                                                    jid,
                                                    None,
                                                    false,
                                                    own_jid.as_deref(),
                                                    own_lid.as_deref(),
                                                )
                                                .0;
                                            let jid_rm = jid.clone();
                                            div()
                                                .id(SharedString::from(format!("sp-chip-{jid}")))
                                                .px(metrics.space_sm())
                                                .py(metrics.space_xxs())
                                                .rounded_full()
                                                .bg(theme.primary_soft)
                                                .cursor_pointer()
                                                .on_click(move |_, _, cx| {
                                                    let j = jid_rm.clone();
                                                    stores::status(cx).update(cx, |st, cx| {
                                                        st.toggle_privacy_draft_jid(&j, cx);
                                                    });
                                                })
                                                .flex()
                                                .items_center()
                                                .gap(metrics.space_xs())
                                                .child(
                                                    Text::new(label)
                                                        .scale(TextScale::Micro)
                                                        .relevancy(Relevancy::Primary),
                                                )
                                                .child(
                                                    svg()
                                                        .path(IconName::X.path())
                                                        .size(metrics.icon_micro())
                                                        .text_color(theme.muted_foreground),
                                                )
                                        })),
                                )
                            })
                            .child(
                                div().px(metrics.space_lg()).py(metrics.space_xs()).child(
                                    Text::new(crate::tr!(Contacts))
                                        .scale(TextScale::Meta)
                                        .semibold()
                                        .relevancy(Relevancy::Muted),
                                ),
                            )
                            .child(
                                div()
                                    .relative()
                                    .flex_1()
                                    .min_h(Pixels::ZERO)
                                    .child(
                                        div()
                                            .id("sp-picker-scroll")
                                            .size_full()
                                            .overflow_y_scroll()
                                            .track_scroll(&scroll)
                                            .px(metrics.space_sm())
                                            .flex()
                                            .flex_col()
                                            .children(contacts.into_iter().map(
                                                |(jid, name, avatar_key)| {
                                                    let checked = selected
                                                        .contains(&stores::chats::bare_jid(&jid));
                                                    let photo = crate::hooks::resolve_avatar_image(
                                                        avatar_key.as_deref(),
                                                        cx,
                                                    );
                                                    let avatar = if photo.is_some() {
                                                        Avatar::user_placeholder()
                                                            .small()
                                                            .photo(photo)
                                                    } else {
                                                        Avatar::from_name(&name).small()
                                                    };
                                                    let jid_toggle = jid.clone();
                                                    div()
                                                        .id(SharedString::from(format!(
                                                            "sp-row-{jid}"
                                                        )))
                                                        .w_full()
                                                        .px(metrics.space_sm())
                                                        .py(metrics.space_sm())
                                                        .rounded(theme.radius_md)
                                                        .cursor_pointer()
                                                        .hover(move |s| s.bg(hover_bg))
                                                        .on_click(move |_, _, cx| {
                                                            let j = jid_toggle.clone();
                                                            stores::status(cx).update(
                                                                cx,
                                                                |st, cx| {
                                                                    st.toggle_privacy_draft_jid(
                                                                        &j, cx,
                                                                    );
                                                                },
                                                            );
                                                        })
                                                        .flex()
                                                        .items_center()
                                                        .gap(metrics.space_md())
                                                        .child(
                                                            div()
                                                                .size(metrics.checkbox_size_sm())
                                                                .rounded(theme.radius_sm)
                                                                .border_1()
                                                                .border_color(if checked {
                                                                    theme.primary
                                                                } else {
                                                                    theme
                                                                        .muted_foreground
                                                                        .opacity(0.6)
                                                                })
                                                                .when(checked, |el| {
                                                                    el.bg(theme.primary)
                                                                })
                                                                .flex()
                                                                .items_center()
                                                                .justify_center()
                                                                .when(checked, |el| {
                                                                    el.child(
                                                                    svg()
                                                                        .path(
                                                                            IconName::Check.path(),
                                                                        )
                                                                        .size(metrics.icon_micro())
                                                                        .text_color(
                                                                            theme
                                                                                .primary_foreground,
                                                                        ),
                                                                )
                                                                }),
                                                        )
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
                                                                .child(name),
                                                        )
                                                },
                                            )),
                                    )
                                    .child(CustomScrollbar::vertical(
                                        "sp-picker-scrollbar",
                                        scroll,
                                    )),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .px(metrics.space_lg())
                                    .py(metrics.space_md())
                                    .border_t_1()
                                    .border_color(theme.border_subtle)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        Text::new(match state {
                                            PrivacyState::Saving => crate::tr!(Saving).to_owned(),
                                            PrivacyState::SaveFailed => {
                                                crate::tr!(StatusPrivacySaveFailed).to_owned()
                                            }
                                            _ => {
                                                crate::tr!(contacts_selected_count, selected_count)
                                            }
                                        })
                                        .scale(TextScale::Meta)
                                        .relevancy(Relevancy::Muted),
                                    )
                                    .child(
                                        div()
                                            .id("sp-picker-save")
                                            .size(metrics.media_control())
                                            .rounded_full()
                                            .bg(theme.primary)
                                            .when(state == PrivacyState::Saving, |el| {
                                                el.opacity(0.5)
                                            })
                                            .when(state != PrivacyState::Saving, |el| {
                                                el.cursor_pointer()
                                                    .hover(|s| s.opacity(0.92))
                                                    .on_click(move |_, _, cx| {
                                                        let status = stores::status(cx);
                                                        if status.read(cx).privacy_picker_mode()
                                                            == Some(mode)
                                                        {
                                                            let selected = status
                                                                .read(cx)
                                                                .privacy_picker_draft()
                                                                .to_vec();
                                                            crate::hooks::save_status_privacy(
                                                                mode, selected, cx,
                                                            );
                                                        }
                                                    })
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                svg()
                                                    .path(IconName::Check.path())
                                                    .size(metrics.icon_media())
                                                    .text_color(theme.primary_foreground),
                                            ),
                                    ),
                            ),
                    ),
            ),
    )
    .with_priority(45)
    .into_any_element()
}
