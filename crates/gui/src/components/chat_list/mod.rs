//! Modular Chats column with sub-page navigation stack, LID-free identity display,
//! custom scrollbar, cursor-anchored animated menus, and Esc dismissal hooks.

mod context_menu;
mod group_pages;
mod header;
mod row;
mod sub_pages;

use std::rc::Rc;

use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Pixels, Point, Render, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, div, prelude::FluentBuilder as _, svg,
};

use self::context_menu::{ContextCallbacks, ContextMenuState, ContextSubmenu, render_context_menu};
use self::group_pages::{
    render_app_lock_subpage, render_community_form_subpage, render_community_intro_subpage,
    render_group_details_subpage, render_group_members_subpage, render_group_permissions_subpage,
    render_new_contact_subpage,
};
use self::header::{HeaderCallbacks, render_header};
pub(crate) use self::row::{RowProps, format_timestamp, render_chat_row, single_line_preview};
use self::sub_pages::{
    render_new_chat_subpage, render_new_list_subpage, render_phone_number_subpage,
    render_search_subpage, render_starred_subpage,
};
use crate::data::countries::infer_dial_code_from_jid;
use crate::i18n::Language;
use crate::stores::{self, ChatListFilter, ChatListSubPage};
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::motion::{FAST_MS, Motion, SlideDirection, is_active};
use crate::widgets::{
    CustomScrollbar, Divider, IconName, InputEvent, Relevancy, Text, TextInputState, TextScale,
};

/// Stateful Chats list column supporting all chat-list sub-pages, menus, and Esc handling.
pub struct ChatListColumn {
    search_input: Entity<TextInputState>,
    phone_input: Entity<TextInputState>,
    dial_input: Entity<TextInputState>,
    new_list_input: Entity<TextInputState>,
    group_subject_input: Entity<TextInputState>,
    contact_first_input: Entity<TextInputState>,
    contact_last_input: Entity<TextInputState>,
    contact_phone_input: Entity<TextInputState>,
    contact_username_input: Entity<TextInputState>,
    community_name_input: Entity<TextInputState>,
    community_desc_input: Entity<TextInputState>,
    app_lock_pw_input: Entity<TextInputState>,
    app_lock_confirm_input: Entity<TextInputState>,
    list_scroll: ScrollHandle,
    search_scroll: ScrollHandle,
    new_chat_scroll: ScrollHandle,
    group_members_scroll: ScrollHandle,
    starred_scroll: ScrollHandle,
    app_lock_scroll: ScrollHandle,
    header_menu_anchor: Option<(Point<Pixels>, u64)>,
    filter_menu_anchor: Option<(Point<Pixels>, u64)>,
    icon_menu_anchor: Option<(Point<Pixels>, u64)>,
    context_menu: Option<ContextMenuState>,
    menu_seq: u64,
}

impl ChatListColumn {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let search_input = cx.new(|cx| TextInputState::new(crate::tr!(SearchOrStartNewChat), cx));
        cx.subscribe(&search_input, |_, _, event: &InputEvent, cx| {
            if let InputEvent::Change(q) = event {
                stores::chats(cx).update(cx, |c, cx| c.set_search(q.clone(), cx));
            }
        })
        .detach();

        let phone_input =
            cx.new(|cx| TextInputState::new(crate::tr!(PhoneNumberTitle), cx).max_len(18));
        let dial_input =
            cx.new(|cx| TextInputState::new(crate::tr!(PhoneNumberTitle), cx).max_len(18));
        for (page, field) in [
            (ChatListSubPage::PhoneNumber, &phone_input),
            (ChatListSubPage::DialNumber, &dial_input),
        ] {
            cx.subscribe(field, move |_, _, event: &InputEvent, cx| {
                if stores::chats(cx).read(cx).sub_page() != page {
                    return;
                }
                match event {
                    InputEvent::Submit(val) => {
                        let session = stores::session(cx);
                        let dial = infer_dial_code_from_jid(
                            session.read(cx).account().and_then(|a| a.jid.as_deref()),
                            Language::current(),
                        );
                        let digits = crate::data::countries::format_phone_number(val, dial)
                            .map(|(digits, _)| digits)
                            .unwrap_or_default();
                        crate::hooks::check_and_open_phone(digits, cx);
                    }
                    InputEvent::Change(_) => crate::hooks::daemon_sync::cancel_phone_lookup(cx),
                }
            })
            .detach();
        }

        let new_list_input =
            cx.new(|cx| TextInputState::new(crate::tr!(ListNamePlaceholder), cx).max_len(32));
        cx.subscribe(&new_list_input, |_, input, event: &InputEvent, cx| {
            if let InputEvent::Submit(name) = event {
                crate::hooks::create_chat_list(name.clone(), cx);
                input.update(cx, |i, cx| i.clear(cx));
                stores::chats(cx).update(cx, |c, cx| {
                    c.pop_sub_page(cx);
                });
            }
        })
        .detach();

        let group_subject_input =
            cx.new(|cx| TextInputState::new(crate::tr!(GroupSubjectOptional), cx).max_len(100));
        let contact_first_input =
            cx.new(|cx| TextInputState::new(crate::tr!(FirstName), cx).max_len(64));
        let contact_last_input =
            cx.new(|cx| TextInputState::new(crate::tr!(LastName), cx).max_len(64));
        let contact_phone_input =
            cx.new(|cx| TextInputState::new(crate::tr!(PhoneNumberTitle), cx).max_len(18));
        let contact_username_input = cx.new(|cx| TextInputState::new("@username", cx).max_len(32));
        let community_name_input =
            cx.new(|cx| TextInputState::new(crate::tr!(CommunityName), cx).max_len(100));
        let community_desc_input = cx.new(|cx| {
            let mut input = TextInputState::new(crate::tr!(CommunityDescription), cx);
            input.set_value(crate::tr!(DefaultCommunityDesc), cx);
            input
        });
        let app_lock_pw_input =
            cx.new(|cx| TextInputState::new(crate::tr!(EnterPassword), cx).max_len(128));
        let app_lock_confirm_input =
            cx.new(|cx| TextInputState::new(crate::tr!(ReenterPassword), cx).max_len(128));

        let chats = stores::chats(cx);
        let session = stores::session(cx);
        let ui = stores::ui(cx);
        cx.subscribe(
            &stores::timeline(cx),
            |_, _, _: &stores::timeline::PreviewChanged, cx| cx.notify(),
        )
        .detach();
        let mut phone_page = chats.read(cx).sub_page_seq();
        cx.observe(&chats, move |this, chats, cx| {
            let page = chats.read(cx).sub_page_seq();
            if page != phone_page {
                phone_page = page;
                let chats = chats.read(cx);
                if chats.sub_page() == ChatListSubPage::Main {
                    this.phone_input.update(cx, |input, cx| input.clear(cx));
                    this.dial_input.update(cx, |input, cx| input.clear(cx));
                } else if chats.sub_page_forward()
                    && matches!(
                        chats.sub_page(),
                        ChatListSubPage::PhoneNumber | ChatListSubPage::DialNumber
                    )
                {
                    this.phone_field(chats.sub_page())
                        .update(cx, |i, cx| i.clear(cx));
                }
            }
            cx.notify();
        })
        .detach();
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        cx.observe(&ui, |_, _, cx| cx.notify()).detach();

        Self {
            search_input,
            phone_input,
            dial_input,
            new_list_input,
            group_subject_input,
            contact_first_input,
            contact_last_input,
            contact_phone_input,
            contact_username_input,
            community_name_input,
            community_desc_input,
            app_lock_pw_input,
            app_lock_confirm_input,
            list_scroll: ScrollHandle::new(),
            search_scroll: ScrollHandle::new(),
            new_chat_scroll: ScrollHandle::new(),
            group_members_scroll: ScrollHandle::new(),
            starred_scroll: ScrollHandle::new(),
            app_lock_scroll: ScrollHandle::new(),
            header_menu_anchor: None,
            filter_menu_anchor: None,
            icon_menu_anchor: None,
            context_menu: None,
            menu_seq: 1,
        }
    }

    fn phone_field(&self, page: ChatListSubPage) -> &Entity<TextInputState> {
        if page == ChatListSubPage::DialNumber {
            &self.dial_input
        } else {
            &self.phone_input
        }
    }

    fn next_seq(&mut self) -> u64 {
        let s = self.menu_seq;
        self.menu_seq = self.menu_seq.wrapping_add(1);
        s
    }

    fn close_all_popovers(&mut self) -> bool {
        let had_any = self.context_menu.is_some()
            || self.header_menu_anchor.is_some()
            || self.filter_menu_anchor.is_some()
            || self.icon_menu_anchor.is_some();
        self.context_menu = None;
        self.header_menu_anchor = None;
        self.filter_menu_anchor = None;
        self.icon_menu_anchor = None;
        had_any
    }

    /// Close the topmost focused/transient layer on `Esc`.
    pub fn handle_escape(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        let closed_modal = stores::chats(cx).update(cx, |c, cx| {
            if c.is_set_password_modal_open() {
                c.set_password_modal_open(false, cx);
                true
            } else if c.is_disappearing_modal_open() {
                c.set_disappearing_modal_open(false, cx);
                true
            } else {
                false
            }
        });
        if closed_modal {
            return true;
        }
        if self.close_all_popovers() {
            cx.notify();
            return true;
        }
        if stores::chats(cx).update(cx, |c, cx| c.exit_multi_select(cx)) {
            return true;
        }
        stores::chats(cx).update(cx, |c, cx| c.pop_sub_page(cx))
    }

    /// Exit transient popovers or empty `Select chats` mode when clicking away.
    pub fn dismiss_transient_on_outside_click(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.blur(cx);
        if self.close_all_popovers() {
            cx.notify();
        }
        stores::chats(cx).update(cx, |c, cx| {
            if c.is_multi_select() && c.selected_count() == 0 {
                c.exit_multi_select(cx);
            }
        });
    }
}

impl Render for ChatListColumn {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = crate::hooks::perf_monitor::ElementRenderGuard::begin(
            crate::hooks::perf_monitor::ElementKind::ChatListColumn,
        );
        let this = cx.entity();

        let (own_jid, own_lid) = {
            let sess = stores::session(cx);
            let s = sess.read(cx);
            (
                s.account().and_then(|a| a.jid.clone()),
                s.account().and_then(|a| a.lid.clone()),
            )
        };
        let default_dial = infer_dial_code_from_jid(own_jid.as_deref(), Language::current());

        let (
            sub_page,
            sub_seq,
            sub_forward,
            sub_active,
            active_filter,
            labels,
            hydrated,
            unread_chats_count,
            search_query,
            selected_jid,
            multi_select,
            selected_count,
            phone_status,
            starred_items,
            starred_loading,
            group_members,
            group_disappearing,
            group_permissions,
            disappearing_open,
            set_password_open,
            contact_show_phone,
            contact_show_username,
        ) = {
            let c = stores::chats(cx);
            let s = c.read(cx);
            (
                s.sub_page(),
                s.sub_page_seq(),
                s.sub_page_forward(),
                is_active(s.sub_page_changed_at(), FAST_MS + 40),
                s.filter().clone(),
                s.labels().to_vec(),
                s.hydrated(),
                s.unread_chats_count(),
                s.search_query().to_string(),
                s.selected_jid().map(str::to_owned),
                s.is_multi_select(),
                s.selected_count(),
                s.phone_check_status().map(str::to_owned),
                s.starred_messages().to_vec(),
                s.starred_loading(),
                s.group_members().to_vec(),
                s.group_disappearing(),
                s.group_permissions(),
                s.is_disappearing_modal_open(),
                s.is_set_password_modal_open(),
                s.contact_show_phone(),
                s.contact_show_username(),
            )
        };

        let placeholder = match &active_filter {
            ChatListFilter::CustomList(id) => labels
                .iter()
                .find(|l| &l.id == id)
                .map(|l| format!("Search in {}…", l.name))
                .unwrap_or_else(|| crate::tr!(SearchOrStartNewChat).to_string()),
            _ if matches!(
                sub_page,
                ChatListSubPage::NewChat | ChatListSubPage::NewGroupMembers
            ) =>
            {
                crate::tr!(SearchNameNumberOrUsername).to_string()
            }
            _ => crate::tr!(SearchOrStartNewChat).to_string(),
        };
        self.search_input.update(cx, |input, cx| {
            input.set_placeholder(placeholder, cx);
        });

        let surface_bg = cx.theme().surface;
        let metrics = cx.product().metrics;
        let viewport_w = window.viewport_size().width;
        let is_narrow = stores::UiStore::is_narrow_viewport(viewport_w, metrics);
        let (sidebar_width, app_lock_enabled) = {
            let ui = stores::ui(cx);
            let store = ui.read(cx);
            let w = if is_narrow {
                Pixels::from(
                    (f32::from(viewport_w) - f32::from(metrics.nav_rail_width()))
                        .max(f32::from(metrics.sidebar_width_min())),
                )
            } else {
                store.effective_sidebar_width(viewport_w, metrics)
            };
            (w, store.is_app_lock_enabled())
        };
        let collapse_favourites = f32::from(sidebar_width)
            < f32::from(metrics.sidebar_width_compact() + metrics.space_lg());
        let show_groups_chip =
            f32::from(sidebar_width) >= f32::from(metrics.sidebar_width() + metrics.space_xl());
        let show_communities_chip = f32::from(sidebar_width)
            >= f32::from(metrics.sidebar_width() + metrics.space_xxxl() + metrics.space_xxxl());

        let content: gpui::AnyElement = match sub_page {
            ChatListSubPage::Main => {
                let now = oxidezap_core::time::now_utc();
                let status_feed = {
                    let status_msgs = stores::timeline(cx)
                        .read(cx)
                        .messages_for(oxidezap_core::STATUS_BROADCAST_JID);
                    stores::status(cx).read(cx).build_feed(
                        &status_msgs,
                        stores::chats(cx).read(cx),
                        own_jid.as_deref(),
                        own_lid.as_deref(),
                        now,
                    )
                };
                let visible = stores::chats(cx)
                    .read(cx)
                    .visible_chats(own_jid.as_deref(), own_lid.as_deref());

                let header_cb = HeaderCallbacks {
                    on_toggle_header_menu: {
                        let e = this.clone();
                        Rc::new(move |pos, _, cx| {
                            e.update(cx, |view, cx| {
                                view.filter_menu_anchor = None;
                                view.context_menu = None;
                                if view.header_menu_anchor.is_some() {
                                    view.header_menu_anchor = None;
                                } else {
                                    let seq = view.next_seq();
                                    view.header_menu_anchor = Some((pos, seq));
                                }
                                cx.notify();
                            });
                        })
                    },
                    on_new_chat: {
                        let e = this.clone();
                        Rc::new(move |_, cx| {
                            e.update(cx, |view, cx| {
                                view.close_all_popovers();
                                cx.notify();
                            });
                            stores::chats(cx).update(cx, |c, cx| {
                                c.push_sub_page(ChatListSubPage::NewChat, cx);
                            });
                            crate::hooks::sync_contact_avatars(cx);
                        })
                    },
                    on_new_group: {
                        let e = this.clone();
                        Rc::new(move |_, cx| {
                            e.update(cx, |view, cx| {
                                view.close_all_popovers();
                                cx.notify();
                            });
                            stores::chats(cx).update(cx, |c, cx| {
                                c.push_sub_page(ChatListSubPage::NewGroupMembers, cx);
                            });
                            crate::hooks::sync_contact_avatars(cx);
                        })
                    },
                    on_starred: {
                        let e = this.clone();
                        Rc::new(move |_, cx| {
                            e.update(cx, |view, cx| {
                                view.close_all_popovers();
                                cx.notify();
                            });
                            stores::chats(cx).update(cx, |c, cx| {
                                c.push_sub_page(ChatListSubPage::StarredMessages, cx);
                            });
                            crate::hooks::load_starred_messages(cx);
                        })
                    },
                    on_select_chats: {
                        let e = this.clone();
                        Rc::new(move |_, cx| {
                            e.update(cx, |view, cx| {
                                view.close_all_popovers();
                                cx.notify();
                            });
                            stores::chats(cx).update(cx, |c, cx| c.toggle_multi_select(cx));
                        })
                    },
                    on_exit_select: Rc::new(|_, cx| {
                        stores::chats(cx).update(cx, |c, cx| {
                            c.exit_multi_select(cx);
                        });
                    }),
                    on_app_lock: {
                        let e = this.clone();
                        Rc::new(move |_, cx| {
                            e.update(cx, |view, cx| {
                                view.close_all_popovers();
                                cx.notify();
                            });
                            stores::chats(cx).update(cx, |c, cx| {
                                c.push_sub_page(ChatListSubPage::AppLock, cx);
                            });
                        })
                    },
                    on_lock_now: {
                        let e = this.clone();
                        Rc::new(move |_, cx| {
                            e.update(cx, |view, cx| {
                                view.close_all_popovers();
                                cx.notify();
                            });
                            stores::ui(cx).update(cx, |u, cx| {
                                u.lock_app(cx);
                            });
                        })
                    },
                    on_logout: {
                        let e = this.clone();
                        Rc::new(move |_, cx| {
                            e.update(cx, |view, cx| {
                                view.close_all_popovers();
                                cx.notify();
                            });
                            crate::hooks::logout_session(cx);
                        })
                    },
                    on_open_search: {
                        let e = this.clone();
                        Rc::new(move |window, cx| {
                            let input = e.update(cx, |view, cx| {
                                view.close_all_popovers();
                                cx.notify();
                                view.search_input.clone()
                            });
                            stores::chats(cx).update(cx, |c, cx| {
                                c.push_sub_page(ChatListSubPage::Search, cx);
                            });
                            let fh = gpui::Focusable::focus_handle(input.read(cx), cx);
                            fh.focus(window, cx);
                        })
                    },
                    on_select_filter: {
                        let e = this.clone();
                        Rc::new(move |filter, window, cx| {
                            window.blur(cx);
                            e.update(cx, |view, cx| {
                                view.filter_menu_anchor = None;
                                cx.notify();
                            });
                            stores::chats(cx).update(cx, |c, cx| c.set_filter(filter, cx));
                        })
                    },
                    on_toggle_filter_menu: {
                        let e = this.clone();
                        Rc::new(move |pos, _, cx| {
                            e.update(cx, |view, cx| {
                                view.header_menu_anchor = None;
                                view.context_menu = None;
                                if view.filter_menu_anchor.is_some() {
                                    view.filter_menu_anchor = None;
                                } else {
                                    let seq = view.next_seq();
                                    view.filter_menu_anchor = Some((pos, seq));
                                }
                                cx.notify();
                            });
                        })
                    },
                    on_new_list: {
                        let e = this.clone();
                        Rc::new(move |_, cx| {
                            e.update(cx, |view, cx| {
                                view.close_all_popovers();
                                cx.notify();
                            });
                            stores::chats(cx).update(cx, |c, cx| {
                                c.push_sub_page(ChatListSubPage::NewList, cx);
                            });
                        })
                    },
                    on_close_menus: {
                        let e = this.clone();
                        Rc::new(move |_, cx| {
                            e.update(cx, |view, cx| {
                                view.close_all_popovers();
                                cx.notify();
                            });
                        })
                    },
                };

                let media_cache = stores::session(cx)
                    .read(cx)
                    .client_arc()
                    .map(|c| c.media_cache());
                let mut sticker_downloads = Vec::new();
                let rows: Vec<gpui::AnyElement> = {
                    let c_entity = stores::chats(cx);
                    let tl_entity = stores::timeline(cx);
                    let store = c_entity.read(cx);
                    let tl = tl_entity.read(cx);
                    visible
                        .into_iter()
                        .map(|chat| {
                            let jid = chat.jid.clone();
                            let jid_ctx = jid.clone();
                            let display_name = store.display_name_for(
                                &chat,
                                own_jid.as_deref(),
                                own_lid.as_deref(),
                            );
                            let community_parent = store.community_parent_name(
                                &chat,
                                own_jid.as_deref(),
                                own_lid.as_deref(),
                            );
                            let parent_avatar_key = store.parent_avatar_key_for(&chat);
                            let presence = store.presence_for(&jid);
                            let preview_sticker = chat.messages.last().and_then(|msg| {
                                let media = msg.media.as_ref()?;
                                if media.media_type != oxidezap_core::MediaType::Sticker {
                                    return None;
                                }
                                let found = tl
                                    .downloaded_media_for(&msg.id)
                                    .and_then(|b| crate::utils::decode_photo_buffer_preview(&b))
                                    .or_else(|| {
                                        let cache = media_cache.as_ref()?;
                                        media
                                            .cache_key
                                            .as_deref()
                                            .or(media.preview_cache_key.as_deref())
                                            .and_then(|k| cache.static_image_source(k))
                                    });
                                if found.is_none()
                                    && let Some(dl) = media.downloadable.clone()
                                {
                                    sticker_downloads.push((msg.id.clone(), dl));
                                }
                                found
                            });
                            let checked = store.is_jid_selected(&jid);
                            let selected = selected_jid.as_deref() == Some(jid.as_str());
                            let e_ctx = this.clone();

                            let status_ring =
                                stores::StatusStore::author_for_chat(&status_feed, &chat, store)
                                    .map(|author| {
                                        let first_unseen = status_feed
                                            .updates_of(author)
                                            .position(|m| !m.is_read)
                                            .unwrap_or(0);
                                        (author.jid.clone(), first_unseen, author.unseen)
                                    });

                            render_chat_row(
                                RowProps {
                                    chat,
                                    display_name,
                                    community_parent,
                                    parent_avatar_key,
                                    presence,
                                    preview_sticker,
                                    status_ring,
                                    selected,
                                    multi_select,
                                    checked,
                                    now,
                                    _marker: std::marker::PhantomData,
                                },
                                move |window, cx| {
                                    window.blur(cx);
                                    if multi_select {
                                        stores::chats(cx).update(cx, |c, cx| {
                                            c.toggle_selected_jid(jid.clone(), cx);
                                        });
                                    } else {
                                        crate::hooks::select_chat(Some(jid.clone()), cx);
                                    }
                                },
                                move |pos, _, cx| {
                                    e_ctx.update(cx, |view, cx| {
                                        view.header_menu_anchor = None;
                                        view.filter_menu_anchor = None;
                                        let seq = view.next_seq();
                                        view.context_menu = Some(ContextMenuState {
                                            jid: jid_ctx.clone(),
                                            anchor: pos,
                                            seq,
                                            submenu: None,
                                            submenu_seq: 0,
                                        });
                                        cx.notify();
                                    });
                                },
                                cx,
                            )
                            .into_any_element()
                        })
                        .collect()
                };
                for (mid, dl) in sticker_downloads {
                    crate::hooks::ensure_message_media_downloaded(mid, dl, cx);
                }
                let theme = cx.theme();

                let is_empty = rows.is_empty();
                let header = render_header(
                    &active_filter,
                    &labels,
                    unread_chats_count,
                    multi_select,
                    selected_count,
                    collapse_favourites,
                    show_groups_chip,
                    show_communities_chip,
                    app_lock_enabled,
                    self.header_menu_anchor,
                    self.filter_menu_anchor,
                    header_cb,
                    window,
                    cx,
                );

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
                                    .id("chat-list-scroll")
                                    .size_full()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.list_scroll)
                                    .pl(metrics.space_sm())
                                    .pr(metrics.space_md())
                                    .pt(metrics.space_xs())
                                    .pb(metrics.space_md())
                                    .flex()
                                    .flex_col()
                                    .gap(metrics.space_xs())
                                    .when(is_empty, |el| {
                                        el.child(
                                            div()
                                                .py(metrics.space_xxl())
                                                .px(metrics.space_lg())
                                                .flex()
                                                .justify_center()
                                                .child(
                                                    Text::new(if hydrated {
                                                        crate::tr!(NoChatsYet)
                                                    } else {
                                                        crate::tr!(SyncingRecentChats)
                                                    })
                                                    .scale(TextScale::Body)
                                                    .relevancy(Relevancy::Muted)
                                                    .centered(),
                                                ),
                                        )
                                    })
                                    .children(rows),
                            )
                            .child(CustomScrollbar::vertical(
                                "chat-list-scrollbar",
                                self.list_scroll.clone(),
                            )),
                    )
                    .child(Divider::new())
                    .child(
                        div()
                            .w_full()
                            .py(metrics.space_md())
                            .px(metrics.space_md())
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
                                Text::new(crate::tr!(PersonalMessagesEncrypted))
                                    .scale(TextScale::Micro)
                                    .relevancy(Relevancy::Muted),
                            ),
                    )
                    .into_any_element()
            }
            ChatListSubPage::Search => {
                let c_entity = stores::chats(cx);
                let store = c_entity.read(cx);
                let recents = store
                    .recent_searches()
                    .iter()
                    .filter_map(|jid| {
                        let chat = store.chat_by_jid(jid)?;
                        let name =
                            store.display_name_for(&chat, own_jid.as_deref(), own_lid.as_deref());
                        Some((chat, name))
                    })
                    .collect();
                let now = oxidezap_core::time::now_utc();
                let matching_rows = if search_query.trim().is_empty() {
                    Vec::new()
                } else {
                    store
                        .visible_chats(own_jid.as_deref(), own_lid.as_deref())
                        .into_iter()
                        .map(|chat| {
                            let jid = chat.jid.clone();
                            let name = store.display_name_for(
                                &chat,
                                own_jid.as_deref(),
                                own_lid.as_deref(),
                            );
                            render_chat_row(
                                RowProps {
                                    chat,
                                    display_name: name,
                                    community_parent: None,
                                    parent_avatar_key: None,
                                    presence: None,
                                    preview_sticker: None,
                                    status_ring: None,
                                    selected: false,
                                    multi_select: false,
                                    checked: false,
                                    now,
                                    _marker: std::marker::PhantomData,
                                },
                                move |window, cx| {
                                    window.blur(cx);
                                    stores::chats(cx).update(cx, |c, cx| {
                                        c.push_recent_search(jid.clone(), cx);
                                        c.reset_sub_pages(cx);
                                    });
                                    crate::hooks::select_chat(Some(jid.clone()), cx);
                                },
                                |_, _, _| {},
                                cx,
                            )
                            .into_any_element()
                        })
                        .collect()
                };
                render_search_subpage(
                    self.search_input.clone(),
                    recents,
                    matching_rows,
                    search_query.trim().is_empty(),
                    self.search_scroll.clone(),
                    cx,
                )
                .into_any_element()
            }
            ChatListSubPage::NewChat => {
                let c_entity = stores::chats(cx);
                let store = c_entity.read(cx);
                let self_chat =
                    store
                        .self_chat(own_jid.as_deref(), own_lid.as_deref())
                        .map(|chat| {
                            let name = store.display_name_for(
                                &chat,
                                own_jid.as_deref(),
                                own_lid.as_deref(),
                            );
                            (chat, name)
                        });
                let contacts = store
                    .contacts_for_new_chat(own_jid.as_deref(), own_lid.as_deref(), &search_query)
                    .into_iter()
                    .map(|chat| {
                        let name =
                            store.display_name_for(&chat, own_jid.as_deref(), own_lid.as_deref());
                        let sub = store.resolved_phone_for(&chat).filter(|p| p != &name);
                        (chat, name, sub)
                    })
                    .collect();
                render_new_chat_subpage(
                    self.search_input.clone(),
                    self_chat,
                    contacts,
                    self.new_chat_scroll.clone(),
                    cx,
                )
                .into_any_element()
            }
            ChatListSubPage::PhoneNumber | ChatListSubPage::DialNumber => {
                render_phone_number_subpage(
                    self.phone_field(sub_page).clone(),
                    default_dial,
                    phone_status,
                    cx,
                )
                .into_any_element()
            }
            ChatListSubPage::NewGroupMembers => {
                let c_entity = stores::chats(cx);
                let store = c_entity.read(cx);
                let chips = group_members
                    .iter()
                    .filter_map(|jid| {
                        let chat = store.chat_by_jid(jid)?;
                        let name =
                            store.display_name_for(&chat, own_jid.as_deref(), own_lid.as_deref());
                        Some((jid.clone(), name))
                    })
                    .collect();
                let contacts = store
                    .contacts_for_new_chat(own_jid.as_deref(), own_lid.as_deref(), &search_query)
                    .into_iter()
                    .map(|chat| {
                        let checked = group_members.contains(&chat.jid);
                        let name =
                            store.display_name_for(&chat, own_jid.as_deref(), own_lid.as_deref());
                        let sub = store.resolved_phone_for(&chat).filter(|p| p != &name);
                        (chat, name, sub, checked)
                    })
                    .collect();
                render_group_members_subpage(
                    self.search_input.clone(),
                    chips,
                    contacts,
                    self.group_members_scroll.clone(),
                    cx,
                )
                .into_any_element()
            }
            ChatListSubPage::NewGroupDetails => {
                let open_icon = {
                    let e = this.clone();
                    Rc::new(move |pos, _: &mut Window, cx: &mut gpui::App| {
                        e.update(cx, |v, cx| {
                            let seq = v.next_seq();
                            v.icon_menu_anchor = Some((pos, seq));
                            cx.notify();
                        });
                    })
                };
                let close_icon = {
                    let e = this.clone();
                    Rc::new(move |_: &mut Window, cx: &mut gpui::App| {
                        e.update(cx, |v, cx| {
                            v.icon_menu_anchor = None;
                            cx.notify();
                        });
                    })
                };
                render_group_details_subpage(
                    self.group_subject_input.clone(),
                    group_disappearing,
                    disappearing_open,
                    self.icon_menu_anchor,
                    open_icon,
                    close_icon,
                    window,
                    cx,
                )
                .into_any_element()
            }
            ChatListSubPage::NewGroupPermissions => {
                render_group_permissions_subpage(group_permissions, cx).into_any_element()
            }
            ChatListSubPage::NewContact => render_new_contact_subpage(
                self.contact_first_input.clone(),
                self.contact_last_input.clone(),
                self.contact_phone_input.clone(),
                self.contact_username_input.clone(),
                contact_show_phone,
                contact_show_username,
                cx,
            )
            .into_any_element(),
            ChatListSubPage::NewCommunityIntro => {
                render_community_intro_subpage(cx).into_any_element()
            }
            ChatListSubPage::NewCommunityForm => {
                let open_icon = {
                    let e = this.clone();
                    Rc::new(move |pos, _: &mut Window, cx: &mut gpui::App| {
                        e.update(cx, |v, cx| {
                            let seq = v.next_seq();
                            v.icon_menu_anchor = Some((pos, seq));
                            cx.notify();
                        });
                    })
                };
                let close_icon = {
                    let e = this.clone();
                    Rc::new(move |_: &mut Window, cx: &mut gpui::App| {
                        e.update(cx, |v, cx| {
                            v.icon_menu_anchor = None;
                            cx.notify();
                        });
                    })
                };
                render_community_form_subpage(
                    self.community_name_input.clone(),
                    self.community_desc_input.clone(),
                    self.icon_menu_anchor,
                    open_icon,
                    close_icon,
                    window,
                    cx,
                )
                .into_any_element()
            }
            ChatListSubPage::StarredMessages => render_starred_subpage(
                starred_items,
                starred_loading,
                self.starred_scroll.clone(),
                cx,
            )
            .into_any_element(),
            ChatListSubPage::NewList => {
                render_new_list_subpage(self.new_list_input.clone(), cx).into_any_element()
            }
            ChatListSubPage::AppLock => render_app_lock_subpage(
                app_lock_enabled,
                set_password_open,
                self.app_lock_pw_input.clone(),
                self.app_lock_confirm_input.clone(),
                self.app_lock_scroll.clone(),
                cx,
            )
            .into_any_element(),
        };

        let direction = if sub_forward {
            SlideDirection::Left
        } else {
            SlideDirection::Right
        };

        let ctx_overlay = self.context_menu.clone().and_then(|state| {
            let chat = stores::chats(cx).read(cx).chat_by_jid(&state.jid)?;
            let jid = state.jid.clone();
            let e = this.clone();
            let close_cb: Rc<dyn Fn(&mut Window, &mut gpui::App)> = {
                let e = e.clone();
                Rc::new(move |_, cx| {
                    e.update(cx, |v, cx| {
                        v.context_menu = None;
                        cx.notify();
                    });
                })
            };

            let cb = ContextCallbacks {
                on_close: close_cb.clone(),
                on_toggle_submenu: {
                    let e = e.clone();
                    Rc::new(move |kind: ContextSubmenu, _, cx| {
                        e.update(cx, |v, cx| {
                            let sub_seq = v.next_seq();
                            if let Some(ref mut cm) = v.context_menu {
                                if cm.submenu == Some(kind) {
                                    cm.submenu = None;
                                } else {
                                    cm.submenu = Some(kind);
                                    cm.submenu_seq = sub_seq;
                                }
                            }
                            cx.notify();
                        });
                    })
                },
                on_hover_submenu: {
                    let e = e.clone();
                    Rc::new(move |target: Option<ContextSubmenu>, _, cx| {
                        e.update(cx, |v, cx| {
                            let mut changed = false;
                            let sub_seq = v.next_seq();
                            if let Some(ref mut cm) = v.context_menu
                                && cm.submenu != target
                            {
                                cm.submenu = target;
                                cm.submenu_seq = sub_seq;
                                changed = true;
                            }
                            if changed {
                                cx.notify();
                            }
                        });
                    })
                },
                on_archive: {
                    let jid = jid.clone();
                    let close = close_cb.clone();
                    Rc::new(move |archive, w, cx| {
                        crate::hooks::archive_chat(jid.clone(), archive, cx);
                        close(w, cx);
                    })
                },
                on_mute: {
                    let jid = jid.clone();
                    let close = close_cb.clone();
                    Rc::new(move |dur, w, cx| {
                        crate::hooks::mute_chat(jid.clone(), dur, cx);
                        close(w, cx);
                    })
                },
                on_pin: {
                    let jid = jid.clone();
                    let close = close_cb.clone();
                    Rc::new(move |pin, w, cx| {
                        crate::hooks::pin_chat(jid.clone(), pin, cx);
                        close(w, cx);
                    })
                },
                on_unread: {
                    let jid = jid.clone();
                    let close = close_cb.clone();
                    Rc::new(move |unread, w, cx| {
                        crate::hooks::set_chat_unread(jid.clone(), unread, cx);
                        close(w, cx);
                    })
                },
                on_favorite: {
                    let jid = jid.clone();
                    let close = close_cb.clone();
                    Rc::new(move |is_fav, w, cx| {
                        crate::hooks::toggle_favorite(jid.clone(), is_fav, cx);
                        close(w, cx);
                    })
                },
                on_toggle_label: {
                    let jid = jid.clone();
                    let close = close_cb.clone();
                    Rc::new(move |label_id, member, w, cx| {
                        crate::hooks::set_chat_list_member(label_id, jid.clone(), member, cx);
                        close(w, cx);
                    })
                },
                on_new_list: {
                    let close = close_cb.clone();
                    Rc::new(move |w, cx| {
                        close(w, cx);
                        stores::chats(cx).update(cx, |c, cx| {
                            c.push_sub_page(ChatListSubPage::NewList, cx);
                        });
                    })
                },
                on_clear: {
                    let jid = jid.clone();
                    let close = close_cb.clone();
                    Rc::new(move |w, cx| {
                        crate::hooks::clear_chat(jid.clone(), cx);
                        close(w, cx);
                    })
                },
                on_delete_or_exit: {
                    let jid = jid.clone();
                    let close = close_cb;
                    Rc::new(move |is_group, w, cx| {
                        if is_group {
                            crate::hooks::leave_group(jid.clone(), cx);
                        } else {
                            crate::hooks::delete_chat(jid.clone(), cx);
                        }
                        close(w, cx);
                    })
                },
            };

            Some(render_context_menu(chat, &state, &labels, cb, window, cx))
        });

        div()
            .id("chat-list-column")
            .relative()
            .when(is_narrow, |el| el.flex_1().min_w(Pixels::ZERO))
            .when(!is_narrow, |el| el.w(sidebar_width).flex_shrink_0())
            .h_full()
            .bg(surface_bg)
            .overflow_hidden()
            .child(
                Motion::slide(
                    SharedString::from(format!("chat-list-sub-{sub_seq}")),
                    direction,
                    content,
                )
                .full_size()
                .active(sub_active),
            )
            .when_some(ctx_overlay, |el, overlay| el.child(overlay))
    }
}

#[cfg(test)]
mod phone_tests {
    use super::*;

    #[gpui::test]
    fn back_from_the_dialer_restores_the_lookup_number(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let list = cx.new(ChatListColumn::new);
        for (page, number) in [
            (ChatListSubPage::PhoneNumber, "10000000001"),
            (ChatListSubPage::DialNumber, "10000000002"),
        ] {
            cx.update(|cx| stores::chats(cx).update(cx, |s, cx| s.push_sub_page(page, cx)));
            list.update(cx, |v, cx| {
                v.phone_field(page)
                    .update(cx, |input, cx| input.set_value(number, cx))
            });
        }
        cx.update(|cx| stores::chats(cx).update(cx, |s, cx| s.pop_sub_page(cx)));
        list.read_with(cx, |v, cx| {
            assert_eq!(
                v.phone_field(ChatListSubPage::PhoneNumber).read(cx).value(),
                "10000000001"
            )
        });
    }

    #[gpui::test]
    fn back_from_new_contact_restores_the_same_phone_form(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let list = cx.new(ChatListColumn::new);
        cx.update(|cx| {
            stores::chats(cx).update(cx, |s, cx| {
                s.push_sub_page(ChatListSubPage::PhoneNumber, cx)
            })
        });
        list.update(cx, |v, cx| {
            v.phone_input
                .update(cx, |input, cx| input.set_value("10000000001", cx))
        });
        cx.update(|cx| {
            stores::chats(cx).update(cx, |s, cx| s.push_sub_page(ChatListSubPage::NewContact, cx))
        });
        cx.update(|cx| stores::chats(cx).update(cx, |s, cx| s.pop_sub_page(cx)));
        list.read_with(cx, |v, cx| {
            assert_eq!(v.phone_input.read(cx).value(), "10000000001")
        });
    }

    #[gpui::test]
    fn a_new_dial_pad_does_not_inherit_chat_input(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let list = cx.new(ChatListColumn::new);
        cx.update(|cx| {
            stores::chats(cx).update(cx, |s, cx| {
                s.push_sub_page(ChatListSubPage::PhoneNumber, cx)
            })
        });
        list.update(cx, |v, cx| {
            v.phone_input
                .update(cx, |i, cx| i.set_value("10000000001", cx))
        });
        cx.update(|cx| {
            stores::chats(cx).update(cx, |s, cx| {
                s.pop_sub_page(cx);
                s.push_sub_page(ChatListSubPage::DialNumber, cx);
            })
        });
        list.read_with(cx, |v, cx| assert_eq!(v.dial_input.read(cx).value(), ""));
    }
}
