//! Channels workspace column and right detail pane showing live `@newsletter` chats,
//! `Find channels to follow` recommendations, categorized `Find channels` directory
//! with `Region` country filter modal, and `Create channel` modal.

use std::collections::BTreeMap;

use gpui::{
    App, AppContext as _, ClipboardItem, Context, Entity, FontWeight, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, Pixels, Point, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window, anchored,
    deferred, div, point, prelude::FluentBuilder as _, svg,
};
use oxidezap_core::{ChannelRole, Chat};

use crate::components::chat_view::channel_info::format_followers_compact;
use crate::data::WHATSAPP_COUNTRIES;
use crate::stores;
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::{
    Avatar, Button, CustomScrollbar, Heading, IconButton, IconName, InputEvent, Relevancy, Text,
    TextInput, TextInputState, TextScale, secondary_press,
};

#[derive(Debug, Clone, PartialEq, Eq)]
enum ChannelsSubPage {
    Main,
    FindChannels { expanded_section: Option<String> },
    NewChannel,
}

pub struct ChannelsPage {
    search_input: Entity<TextInputState>,
    search_query: String,
    find_search_input: Entity<TextInputState>,
    region_search_input: Entity<TextInputState>,
    create_name_input: Entity<TextInputState>,
    create_desc_input: Entity<TextInputState>,
    sub_page: ChannelsSubPage,
    region_modal_open: bool,
    selected_region: Option<(&'static str, &'static str)>,
    create_modal_open: bool,
    plus_menu_open: bool,
    new_channel_photo_menu: bool,
    new_channel_photo_preview: Option<gpui::ImageSource>,
    toast_text: Option<String>,
    discovered: Vec<Chat>,
    discover_loading: bool,
    discover_requested: bool,
    row_menu: Option<(String, Point<Pixels>)>,
    scroll: ScrollHandle,
    find_scroll: ScrollHandle,
    region_scroll: ScrollHandle,
}

impl ChannelsPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let search_input = cx.new(|cx| TextInputState::new(crate::tr!(Search), cx));
        cx.subscribe(&search_input, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change(q) = event {
                this.search_query = q.clone();
                cx.notify();
            }
        })
        .detach();

        let find_search_input = cx.new(|cx| TextInputState::new(crate::tr!(Search), cx));
        cx.subscribe(&find_search_input, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Submit(_) = event {
                this.fetch_directory(cx);
            } else if matches!(event, InputEvent::Change(_)) {
                cx.notify();
            }
        })
        .detach();

        let region_search_input = cx.new(|cx| TextInputState::new(crate::tr!(Search), cx));
        cx.subscribe(&region_search_input, |_, _, _, cx| cx.notify())
            .detach();

        let create_name_input =
            cx.new(|cx| TextInputState::new(crate::tr!(ChannelNamePlaceholder), cx).max_len(100));
        let create_desc_input =
            cx.new(|cx| TextInputState::new(crate::tr!(ChannelDescPlaceholder), cx).max_len(500));
        cx.subscribe(&create_name_input, |_, _, _, cx| cx.notify())
            .detach();
        cx.subscribe(&create_desc_input, |_, _, _, cx| cx.notify())
            .detach();

        let chats = stores::chats(cx);
        let ui = stores::ui(cx);
        cx.observe(&chats, |_, _, cx| cx.notify()).detach();
        cx.observe(&ui, |_, _, cx| cx.notify()).detach();

        Self {
            search_input,
            search_query: String::new(),
            find_search_input,
            region_search_input,
            create_name_input,
            create_desc_input,
            sub_page: ChannelsSubPage::Main,
            region_modal_open: false,
            selected_region: None,
            create_modal_open: false,
            plus_menu_open: false,
            new_channel_photo_menu: false,
            new_channel_photo_preview: None,
            toast_text: None,
            discovered: Vec::new(),
            discover_loading: false,
            discover_requested: false,
            row_menu: None,
            scroll: ScrollHandle::new(),
            find_scroll: ScrollHandle::new(),
            region_scroll: ScrollHandle::new(),
        }
    }

    /// Open the Create Channel sub-page (also invoked from the right overview pane).
    pub fn open_create_modal(&mut self, cx: &mut Context<Self>) {
        log::info!("[channels] opening new channel sub-page");
        self.row_menu = None;
        self.plus_menu_open = false;
        self.new_channel_photo_menu = false;
        self.create_modal_open = false;
        self.sub_page = ChannelsSubPage::NewChannel;
        cx.notify();
    }

    /// Open the Explore / Find channels directory (also invoked from the right overview pane).
    pub fn open_explore(&mut self, cx: &mut Context<Self>) {
        log::info!("[channels] opening explore channels directory");
        self.row_menu = None;
        self.sub_page = ChannelsSubPage::FindChannels {
            expanded_section: None,
        };
        self.fetch_directory(cx);
    }

    /// Handle Escape key inside Channels modals, row menu, and `Find channels` sub-page.
    pub fn handle_escape(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.row_menu.take().is_some() {
            cx.notify();
            return true;
        }
        if self.region_modal_open {
            self.region_modal_open = false;
            cx.notify();
            return true;
        }
        if self.plus_menu_open {
            self.plus_menu_open = false;
            cx.notify();
            return true;
        }
        if self.new_channel_photo_menu {
            self.new_channel_photo_menu = false;
            cx.notify();
            return true;
        }
        if self.create_modal_open {
            self.create_modal_open = false;
            cx.notify();
            return true;
        }
        if matches!(
            self.sub_page,
            ChannelsSubPage::FindChannels { .. } | ChannelsSubPage::NewChannel
        ) {
            self.sub_page = ChannelsSubPage::Main;
            cx.notify();
            return true;
        }
        false
    }

    fn fetch_directory(&mut self, cx: &mut Context<Self>) {
        if self.discover_loading {
            return;
        }
        self.discover_loading = true;
        self.discover_requested = true;
        let query = {
            let q = self.find_search_input.read(cx).value().trim();
            (!q.is_empty()).then(|| q.to_string())
        };
        let country = self.selected_region.map(|(iso, _)| iso.to_string());
        log::info!(
            "[channels] fetch_directory query={:?} region={:?}",
            query,
            country
        );
        let this = cx.entity();
        crate::hooks::discover_channels(
            query,
            None,
            country,
            25,
            move |channels, cx| {
                this.update(cx, |page, cx| {
                    log::info!("[channels] directory updated: {} items", channels.len());
                    page.discovered = channels;
                    page.discover_loading = false;
                    cx.notify();
                });
            },
            cx,
        );
        cx.notify();
    }

    fn follow_channel(&mut self, ch: Chat, cx: &mut Context<Self>) {
        let jid = ch.jid.clone();
        let followers = ch.channel_info.as_ref().map_or(0, |i| i.subscriber_count);
        log::info!("[channels] follow_channel jid={jid} followers={followers}");
        stores::chats(cx).update(cx, |c, cx| c.upsert_preview_channel(ch, cx));
        if let Some(d) = self.discovered.iter_mut().find(|x| x.jid == jid)
            && let Some(info) = d.channel_info.as_mut()
        {
            info.following = true;
        }
        crate::hooks::join_channel(jid, cx);
        cx.notify();
    }

    fn render_discovery_row(
        &self,
        ch: Chat,
        id_prefix: &str,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());
        let hover_bg = theme.list_hover;
        let jid = ch.jid.clone();
        let name = if ch.name.trim().is_empty() {
            "Channel".to_string()
        } else {
            ch.name.clone()
        };
        let verified = ch.channel_info.as_ref().is_some_and(|i| i.verified);
        let followers = ch.channel_info.as_ref().map_or(0, |i| i.subscriber_count);
        let is_following = stores::chats(cx)
            .read(cx)
            .chat_by_jid(&jid)
            .and_then(|c| c.channel_info.as_ref().map(|i| i.following))
            .unwrap_or_else(|| ch.channel_info.as_ref().is_some_and(|i| i.following));
        let avatar_key = ch
            .avatar_cache_key
            .clone()
            .or_else(|| stores::chats(cx).read(cx).avatar_key_for_sender(&jid));
        let photo = crate::hooks::resolve_avatar_image(avatar_key.as_deref(), cx);
        let avatar = if photo.is_some() {
            Avatar::user_placeholder().photo(photo)
        } else {
            Avatar::from_name(&name)
        };
        let ch_for_preview = ch.clone();
        let ch_for_follow = ch;

        div()
            .id(SharedString::from(format!("{id_prefix}-{jid}")))
            .w_full()
            .flex_shrink_0()
            .px(metrics.chat_row_padding_x())
            .py(metrics.space_sm())
            .rounded(theme.radius_md)
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_click(move |_, _, cx| {
                crate::hooks::preview_channel(ch_for_preview.clone(), cx);
            })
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
                                    .gap(metrics.space_xxs())
                                    .min_w(Pixels::ZERO)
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
                                    .when(verified, |el| {
                                        el.child(
                                            svg()
                                                .path(IconName::VerifiedBadge.path())
                                                .size(icon_sm)
                                                .flex_shrink_0()
                                                .text_color(theme.ring),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(metrics.text_small())
                                    .text_color(theme.muted_foreground)
                                    .child(format_followers_compact(followers)),
                            ),
                    ),
            )
            .child(
                div()
                    .id(SharedString::from(format!("{id_prefix}-follow-{jid}")))
                    .flex_shrink_0()
                    .px(metrics.space_md())
                    .py(metrics.space_xs())
                    .rounded_full()
                    .bg(if is_following {
                        theme.elevated
                    } else {
                        theme.primary.opacity(0.16)
                    })
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.85))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if is_following {
                            crate::hooks::leave_channel(jid.clone(), cx);
                        } else {
                            this.follow_channel(ch_for_follow.clone(), cx);
                        }
                    }))
                    .text_size(metrics.text_small())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if is_following {
                        theme.muted_foreground
                    } else {
                        theme.primary
                    })
                    .child(if is_following {
                        crate::tr!(Following)
                    } else {
                        crate::tr!(FollowLabel)
                    }),
            )
            .into_any_element()
    }

    fn render_region_modal(&self, window: &Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let viewport = window.viewport_size();
        let q = self.region_search_input.read(cx).value().to_lowercase();
        let selected_iso = self.selected_region.map(|(iso, _)| iso);

        let countries: Vec<(&'static str, &'static str)> = WHATSAPP_COUNTRIES
            .iter()
            .filter(|c| q.is_empty() || c.name.to_lowercase().contains(&q))
            .map(|c| (c.iso, c.name))
            .collect();

        deferred(
            anchored()
                .position(point(Pixels::ZERO, Pixels::ZERO))
                .child(
                    div()
                        .id("ch-region-backdrop")
                        .w(viewport.width)
                        .h(viewport.height)
                        .bg(theme.background.opacity(0.62))
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.region_modal_open = false;
                                cx.notify();
                            }),
                        )
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .id("ch-region-modal")
                                .w(metrics.modal_min_width() * 0.68)
                                .h(Pixels::from(f32::from(viewport.height) * 0.72))
                                .p(metrics.space_lg())
                                .rounded(theme.radius_lg)
                                .bg(theme.elevated)
                                .border_1()
                                .border_color(theme.border)
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .flex()
                                .flex_col()
                                .gap(metrics.space_md())
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(metrics.space_sm())
                                        .child({
                                            let this = cx.entity();
                                            IconButton::new("ch-region-close", IconName::X)
                                                .circular()
                                                .on_click(move |_, cx| {
                                                    this.update(cx, |page, cx| {
                                                        page.region_modal_open = false;
                                                        cx.notify();
                                                    });
                                                })
                                        })
                                        .child(
                                            div()
                                                .text_size(metrics.text_heading())
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.foreground)
                                                .child(crate::tr!(RegionLabel)),
                                        ),
                                )
                                .child(
                                    TextInput::new(
                                        "ch-region-search",
                                        self.region_search_input.clone(),
                                    )
                                    .pill()
                                    .leading_icon(IconName::Search),
                                )
                                .child(
                                    div()
                                        .relative()
                                        .flex_1()
                                        .min_h(Pixels::ZERO)
                                        .child(
                                            div()
                                                .id("ch-region-scroll")
                                                .size_full()
                                                .overflow_y_scroll()
                                                .track_scroll(&self.region_scroll)
                                                .flex()
                                                .flex_col()
                                                .gap(metrics.space_xxs())
                                                .when(q.is_empty(), |el| {
                                                    let is_all = selected_iso.is_none();
                                                    el.child(
                                                        div()
                                                            .id("ch-region-all")
                                                            .w_full()
                                                            .px(metrics.space_md())
                                                            .py(metrics.space_sm())
                                                            .rounded(theme.radius_md)
                                                            .cursor_pointer()
                                                            .hover(|s| s.bg(theme.list_hover))
                                                            .on_click(cx.listener(
                                                                |this, _, _, cx| {
                                                                    this.selected_region = None;
                                                                    this.region_modal_open = false;
                                                                    this.fetch_directory(cx);
                                                                },
                                                            ))
                                                            .flex()
                                                            .items_center()
                                                            .gap(metrics.space_md())
                                                            .child(region_radio(is_all, cx))
                                                            .child(
                                                                div()
                                                                    .text_size(metrics.text_body())
                                                                    .text_color(theme.foreground)
                                                                    .child(crate::tr!(AllRegions)),
                                                            ),
                                                    )
                                                })
                                                .children(countries.into_iter().map(
                                                    |(iso, name)| {
                                                        let is_sel = selected_iso == Some(iso);
                                                        div()
                                                            .id(SharedString::from(format!(
                                                                "ch-region-{iso}"
                                                            )))
                                                            .w_full()
                                                            .px(metrics.space_md())
                                                            .py(metrics.space_sm())
                                                            .rounded(theme.radius_md)
                                                            .cursor_pointer()
                                                            .hover(|s| s.bg(theme.list_hover))
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.selected_region =
                                                                        Some((iso, name));
                                                                    this.region_modal_open = false;
                                                                    this.fetch_directory(cx);
                                                                },
                                                            ))
                                                            .flex()
                                                            .items_center()
                                                            .gap(metrics.space_md())
                                                            .child(region_radio(is_sel, cx))
                                                            .child(
                                                                div()
                                                                    .text_size(metrics.text_body())
                                                                    .text_color(theme.foreground)
                                                                    .child(name),
                                                            )
                                                    },
                                                )),
                                        )
                                        .child(CustomScrollbar::vertical(
                                            "ch-region-scrollbar",
                                            self.region_scroll.clone(),
                                        )),
                                ),
                        ),
                ),
        )
        .with_priority(36)
        .into_any_element()
    }

    fn render_create_modal(&self, window: &Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let viewport = window.viewport_size();
        let can_create = !self.create_name_input.read(cx).value().trim().is_empty();

        deferred(
            anchored()
                .position(point(Pixels::ZERO, Pixels::ZERO))
                .child(
                    div()
                        .id("ch-create-backdrop")
                        .w(viewport.width)
                        .h(viewport.height)
                        .bg(theme.background.opacity(0.62))
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.create_modal_open = false;
                                cx.notify();
                            }),
                        )
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .id("ch-create-modal")
                                .w(metrics.modal_min_width() * 0.7)
                                .p(metrics.space_xl())
                                .rounded(theme.radius_lg)
                                .bg(theme.elevated)
                                .border_1()
                                .border_color(theme.border)
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .flex()
                                .flex_col()
                                .gap(metrics.space_md())
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(metrics.space_sm())
                                        .child({
                                            let this = cx.entity();
                                            IconButton::new("ch-create-close", IconName::X)
                                                .circular()
                                                .on_click(move |_, cx| {
                                                    this.update(cx, |page, cx| {
                                                        page.create_modal_open = false;
                                                        cx.notify();
                                                    });
                                                })
                                        })
                                        .child(
                                            div()
                                                .text_size(metrics.text_heading())
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.foreground)
                                                .child(crate::tr!(CreateChannel)),
                                        ),
                                )
                                .child(TextInput::new(
                                    "ch-create-name",
                                    self.create_name_input.clone(),
                                ))
                                .child(TextInput::new(
                                    "ch-create-desc",
                                    self.create_desc_input.clone(),
                                ))
                                .child(
                                    div()
                                        .flex()
                                        .justify_end()
                                        .gap(metrics.space_sm())
                                        .child({
                                            let this = cx.entity();
                                            Button::new("ch-create-cancel", crate::tr!(CancelLabel))
                                                .ghost()
                                                .on_click(move |_, cx| {
                                                    this.update(cx, |page, cx| {
                                                        page.create_modal_open = false;
                                                        cx.notify();
                                                    });
                                                })
                                        })
                                        .child({
                                            let this = cx.entity();
                                            Button::new(
                                                "ch-create-submit",
                                                crate::tr!(CreateChannelAction),
                                            )
                                            .primary()
                                            .when(
                                                can_create,
                                                |b| {
                                                    b.on_click(move |_, cx| {
                                                        this.update(cx, |page, cx| {
                                                            let name = page
                                                                .create_name_input
                                                                .read(cx)
                                                                .value()
                                                                .trim()
                                                                .to_string();
                                                            let desc = {
                                                                let d = page
                                                                    .create_desc_input
                                                                    .read(cx)
                                                                    .value()
                                                                    .trim()
                                                                    .to_string();
                                                                (!d.is_empty()).then_some(d)
                                                            };
                                                            page.create_modal_open = false;
                                                            page.create_name_input
                                                                .update(cx, |i, cx| i.clear(cx));
                                                            page.create_desc_input
                                                                .update(cx, |i, cx| i.clear(cx));
                                                            crate::hooks::create_channel(
                                                                name,
                                                                desc,
                                                                |_, _| {},
                                                                cx,
                                                            );
                                                            cx.notify();
                                                        });
                                                    })
                                                },
                                            )
                                        }),
                                ),
                        ),
                ),
        )
        .with_priority(36)
        .into_any_element()
    }
}

fn region_radio(selected: bool, cx: &App) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    div()
        .size(metrics.checkbox_size())
        .rounded_full()
        .border_2()
        .border_color(if selected {
            theme.primary
        } else {
            theme.muted_foreground
        })
        .flex()
        .items_center()
        .justify_center()
        .when(selected, |el| {
            el.child(
                div()
                    .size(metrics.radio_dot())
                    .rounded_full()
                    .bg(theme.primary),
            )
        })
        .into_any_element()
}

impl Render for ChannelsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = crate::hooks::perf_monitor::ElementRenderGuard::begin(
            crate::hooks::perf_monitor::ElementKind::ChannelsPage,
        );
        if !self.discover_requested && stores::session(cx).read(cx).client_arc().is_some() {
            self.fetch_directory(cx);
        }

        let region_overlay = self
            .region_modal_open
            .then(|| self.render_region_modal(window, cx));
        let create_overlay = self
            .create_modal_open
            .then(|| self.render_create_modal(window, cx));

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
        let now = oxidezap_core::time::now_utc();

        let row_menu_overlay = self.row_menu.clone().and_then(|(menu_jid, anchor)| {
            let theme = cx.theme();
            let chat = stores::chats(cx).read(cx).chat_by_jid(&menu_jid)?;
            let is_admin = chat
                .channel_info
                .as_ref()
                .is_some_and(|i| matches!(i.role, ChannelRole::Owner | ChannelRole::Admin));
            let is_pinned = chat.pinned_at.is_some();
            let is_muted = crate::utils::mute_active(chat.muted_until, now);
            let is_unread = chat.unread_count > 0 || chat.manually_unread;
            let invite_link = chat
                .channel_info
                .as_ref()
                .and_then(|i| i.invite_code.as_deref())
                .filter(|s| !s.trim().is_empty())
                .map(|code| format!("https://whatsapp.com/channel/{code}"));
            let viewport = window.viewport_size();
            let menu_w = metrics.status_menu_width();
            let j_info = menu_jid.clone();
            let j_pin = menu_jid.clone();
            let j_mute = menu_jid.clone();
            let j_read = menu_jid.clone();
            let j_del = menu_jid.clone();
            let j_leave = menu_jid.clone();
            let this_c = cx.entity();
            let panel = deferred(
                anchored()
                    .position(anchor)
                    .snap_to_window_with_margin(metrics.space_md())
                    .child(
                        div()
                            .id("ch-row-menu-panel")
                            .w(menu_w)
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
                            .child(ch_row_menu_item(
                                "ch-rm-info",
                                IconName::Info,
                                crate::tr!(ChannelInfo),
                                None,
                                false,
                                cx,
                                move |_, cx| {
                                    log::info!("[channels] menu: Channel info jid={j_info}");
                                    this_c.update(cx, |p, cx| {
                                        p.row_menu = None;
                                        cx.notify();
                                    });
                                    stores::chats(cx).update(cx, |c, cx| {
                                        c.request_open_channel_info(j_info.clone(), cx);
                                    });
                                },
                            ))
                            .child(ch_row_menu_item(
                                "ch-rm-pin",
                                IconName::Pin,
                                if is_pinned {
                                    "Unpin channel"
                                } else {
                                    "Pin channel"
                                },
                                None,
                                false,
                                cx,
                                {
                                    let tc = cx.entity();
                                    move |_, cx| {
                                        log::info!(
                                            "[channels] menu: pin={} jid={j_pin}",
                                            !is_pinned
                                        );
                                        tc.update(cx, |p, cx| {
                                            p.row_menu = None;
                                            cx.notify();
                                        });
                                        crate::hooks::pin_chat(j_pin.clone(), !is_pinned, cx);
                                    }
                                },
                            ))
                            .child(ch_row_menu_item(
                                "ch-rm-mute",
                                IconName::BellOff,
                                if is_muted {
                                    "Unmute notifications"
                                } else {
                                    "Mute notifications"
                                },
                                is_muted.then_some("Muted always"),
                                false,
                                cx,
                                {
                                    let tc = cx.entity();
                                    move |_, cx| {
                                        log::info!(
                                            "[channels] menu: mute={} jid={j_mute}",
                                            !is_muted
                                        );
                                        tc.update(cx, |p, cx| {
                                            p.row_menu = None;
                                            cx.notify();
                                        });
                                        crate::hooks::set_channel_mute(
                                            j_mute.clone(),
                                            !is_muted,
                                            cx,
                                        );
                                    }
                                },
                            ))
                            .child(ch_row_menu_item(
                                "ch-rm-read",
                                IconName::MailUnread,
                                if is_unread {
                                    "Mark as read"
                                } else {
                                    "Mark as unread"
                                },
                                None,
                                false,
                                cx,
                                {
                                    let tc = cx.entity();
                                    move |_, cx| {
                                        log::info!(
                                            "[channels] menu: unread={} jid={j_read}",
                                            !is_unread
                                        );
                                        tc.update(cx, |p, cx| {
                                            p.row_menu = None;
                                            cx.notify();
                                        });
                                        crate::hooks::set_chat_unread(
                                            j_read.clone(),
                                            !is_unread,
                                            cx,
                                        );
                                    }
                                },
                            ))
                            .when_some(invite_link, |el, link| {
                                let tc = cx.entity();
                                el.child(ch_row_menu_item(
                                    "ch-rm-copy",
                                    IconName::Link,
                                    crate::tr!(CopyLink),
                                    None,
                                    false,
                                    cx,
                                    move |_, cx| {
                                        log::info!("[channels] menu: copy link");
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            link.clone(),
                                        ));
                                        tc.update(cx, |p, cx| {
                                            p.row_menu = None;
                                            cx.notify();
                                        });
                                    },
                                ))
                            })
                            .child(div().w_full().h(metrics.hairline()).bg(theme.border_subtle))
                            .child(if is_admin {
                                let tc = cx.entity();
                                ch_row_menu_item(
                                    "ch-rm-delete",
                                    IconName::Trash,
                                    crate::tr!(DeleteChannel),
                                    None,
                                    true,
                                    cx,
                                    move |_, cx| {
                                        log::info!("[channels] menu: delete jid={j_del}");
                                        tc.update(cx, |p, cx| {
                                            p.row_menu = None;
                                            cx.notify();
                                        });
                                        crate::hooks::delete_channel(j_del.clone(), cx);
                                    },
                                )
                            } else {
                                let tc = cx.entity();
                                ch_row_menu_item(
                                    "ch-rm-unfollow",
                                    IconName::Unfollow,
                                    crate::tr!(Unfollow),
                                    None,
                                    false,
                                    cx,
                                    move |_, cx| {
                                        log::info!("[channels] menu: unfollow jid={j_leave}");
                                        tc.update(cx, |p, cx| {
                                            p.row_menu = None;
                                            cx.notify();
                                        });
                                        crate::hooks::leave_channel(j_leave.clone(), cx);
                                    },
                                )
                            }),
                    ),
            )
            .with_priority(30);
            let tc_bg = cx.entity();
            Some(
                div()
                    .child(
                        deferred(
                            anchored()
                                .position(point(Pixels::ZERO, Pixels::ZERO))
                                .child(
                                    div()
                                        .id("ch-row-menu-backdrop")
                                        .w(viewport.width)
                                        .h(viewport.height)
                                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                            tc_bg.update(cx, |p, cx| {
                                                p.row_menu = None;
                                                cx.notify();
                                            });
                                        }),
                                ),
                        )
                        .with_priority(28),
                    )
                    .child(panel),
            )
        });

        if self.sub_page == ChannelsSubPage::NewChannel {
            let theme = cx.theme();
            let hover_bg = theme.list_hover;
            let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());
            let can_create = !self.create_name_input.read(cx).value().trim().is_empty();
            let photo_preview = self.new_channel_photo_preview.clone();
            let photo_menu_open = self.new_channel_photo_menu;
            let e_back = cx.entity();
            let e_photo = cx.entity();
            let e_upload = cx.entity();
            let e_dismiss = cx.entity();
            let e_create = cx.entity();

            return div()
                .id("channels-new-subpage")
                .relative()
                .when(is_narrow, |el| el.flex_1().min_w(Pixels::ZERO))
                .when(!is_narrow, |el| el.w(sidebar_width).flex_shrink_0())
                .h_full()
                .bg(theme.surface)
                .overflow_hidden()
                .flex()
                .flex_col()
                .min_h(Pixels::ZERO)
                .child(
                    div()
                        .w_full()
                        .h(metrics.header_height())
                        .flex_shrink_0()
                        .px(metrics.space_md())
                        .flex()
                        .items_center()
                        .gap(metrics.space_sm())
                        .child(
                            IconButton::new("new-ch-back", IconName::ArrowLeft)
                                .circular()
                                .on_click(move |_, cx| {
                                    e_back.update(cx, |p, cx| {
                                        p.new_channel_photo_menu = false;
                                        p.sub_page = ChannelsSubPage::Main;
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(
                            div()
                                .text_size(metrics.text_strong())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("New channel"),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h(Pixels::ZERO)
                        .px(metrics.space_lg())
                        .py(metrics.space_xl())
                        .flex()
                        .flex_col()
                        .gap(metrics.space_xl())
                        .child(
                            div()
                                .relative()
                                .w_full()
                                .flex()
                                .flex_col()
                                .items_center()
                                .child(
                                    div()
                                        .id("new-ch-photo-btn")
                                        .size(metrics.avatar_call() + metrics.space_xxl())
                                        .rounded_full()
                                        .bg(theme.elevated)
                                        .overflow_hidden()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover_bg))
                                        .on_click(move |_, _, cx| {
                                            e_photo.update(cx, |p, cx| {
                                                p.new_channel_photo_menu =
                                                    !p.new_channel_photo_menu;
                                                cx.notify();
                                            });
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(if let Some(src) = photo_preview {
                                            gpui::img(src)
                                                .size_full()
                                                .object_fit(gpui::ObjectFit::Cover)
                                                .into_any_element()
                                        } else {
                                            svg()
                                                .path(IconName::Camera.path())
                                                .size(metrics.avatar_header())
                                                .text_color(theme.muted_foreground)
                                                .into_any_element()
                                        }),
                                )
                                .when(photo_menu_open, |el| {
                                    el.child(
                                        div()
                                            .id("new-ch-photo-menu")
                                            .mt(metrics.space_xs())
                                            .min_w(metrics.gallery_col_date())
                                            .p(metrics.space_xs())
                                            .rounded(theme.radius_lg)
                                            .bg(theme.elevated)
                                            .border_1()
                                            .border_color(theme.border)
                                            .flex()
                                            .flex_col()
                                            .gap(metrics.space_xxs())
                                            .child(
                                                div()
                                                    .id("new-ch-upload-photo")
                                                    .px(metrics.space_md())
                                                    .py(metrics.space_sm())
                                                    .rounded(theme.radius_sm)
                                                    .cursor_pointer()
                                                    .hover(move |s| s.bg(hover_bg))
                                                    .on_click(move |_, _, cx| {
                                                        let fut =
                                                            crate::platform::picker::choose_category(
                                                                cx,
                                                                crate::platform::picker::AttachmentCategory::PhotosVideos,
                                                            );
                                                        let target = e_upload.clone();
                                                        target.update(cx, |p, cx| {
                                                            p.new_channel_photo_menu = false;
                                                            cx.notify();
                                                        });
                                                        cx.spawn(async move |cx| {
                                                            if let Ok(chosen) = fut.await
                                                                && let Some(file) =
                                                                    chosen.files.into_iter().next()
                                                                && let Some(src) =
                                                                    crate::utils::decode_photo_buffer(
                                                                        &file.bytes,
                                                                    )
                                                            {
                                                                cx.update(|cx| {
                                                                    target.update(cx, |p, cx| {
                                                                        p.new_channel_photo_preview =
                                                                            Some(src);
                                                                        cx.notify();
                                                                    });
                                                                });
                                                            }
                                                        })
                                                        .detach();
                                                    })
                                                    .flex()
                                                    .items_center()
                                                    .gap(metrics.space_md())
                                                    .child(
                                                        svg()
                                                            .path(IconName::Folder.path())
                                                            .size(icon_sm)
                                                            .text_color(theme.foreground),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(metrics.text_secondary())
                                                            .text_color(theme.foreground)
                                                            .child("Upload photo"),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .id("new-ch-emoji-photo")
                                                    .px(metrics.space_md())
                                                    .py(metrics.space_sm())
                                                    .rounded(theme.radius_sm)
                                                    .cursor_pointer()
                                                    .hover(move |s| s.bg(hover_bg))
                                                    .on_click(move |_, _, cx| {
                                                        e_dismiss.update(cx, |p, cx| {
                                                            p.new_channel_photo_menu = false;
                                                            cx.notify();
                                                        });
                                                    })
                                                    .flex()
                                                    .items_center()
                                                    .gap(metrics.space_md())
                                                    .child(
                                                        svg()
                                                            .path(IconName::Smile.path())
                                                            .size(icon_sm)
                                                            .text_color(theme.foreground),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(metrics.text_secondary())
                                                            .text_color(theme.foreground)
                                                            .child("Emoji & sticker"),
                                                    ),
                                            ),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .w_full()
                                .border_b_2()
                                .border_color(theme.primary)
                                .pb(metrics.space_xs())
                                .child(TextInput::new(
                                    "new-ch-name",
                                    self.create_name_input.clone(),
                                )),
                        )
                        .child(
                            div()
                                .w_full()
                                .p(metrics.space_md())
                                .rounded(theme.radius_md)
                                .bg(theme.elevated)
                                .flex()
                                .flex_col()
                                .gap(metrics.space_xs())
                                .child(
                                    div()
                                        .text_size(metrics.text_micro())
                                        .text_color(theme.muted_foreground)
                                        .child("Channel description"),
                                )
                                .child(TextInput::new(
                                    "new-ch-desc",
                                    self.create_desc_input.clone(),
                                )),
                        )
                        .child(
                            div()
                                .pt(metrics.space_lg())
                                .w_full()
                                .flex()
                                .justify_center()
                                .child(
                                    Button::new("new-ch-submit", crate::tr!(CreateChannel))
                                        .disabled(!can_create)
                                        .on_click(move |_, cx| {
                                            e_create.update(cx, |page, cx| {
                                                let name = page
                                                    .create_name_input
                                                    .read(cx)
                                                    .value()
                                                    .trim()
                                                    .to_string();
                                                if name.is_empty() {
                                                    return;
                                                }
                                                let desc_raw = page
                                                    .create_desc_input
                                                    .read(cx)
                                                    .value()
                                                    .trim()
                                                    .to_string();
                                                let desc = (!desc_raw.is_empty()).then_some(desc_raw);
                                                page.create_name_input
                                                    .update(cx, |i, cx| i.clear(cx));
                                                page.create_desc_input
                                                    .update(cx, |i, cx| i.clear(cx));
                                                page.new_channel_photo_preview = None;
                                                page.sub_page = ChannelsSubPage::Main;
                                                page.toast_text =
                                                    Some("Channel created".to_string());
                                                let toast_entity = cx.entity();
                                                crate::hooks::create_channel(
                                                    name,
                                                    desc,
                                                    move |_, _| {},
                                                    cx,
                                                );
                                                cx.spawn(async move |_this, cx| {
                                                    crate::platform::sleep(
                                                        std::time::Duration::from_secs(3),
                                                    )
                                                    .await;
                                                    cx.update(|cx| {
                                                        toast_entity.update(cx, |p, cx| {
                                                            p.toast_text = None;
                                                            cx.notify();
                                                        });
                                                    });
                                                })
                                                .detach();
                                                cx.notify();
                                            });
                                        }),
                                ),
                        ),
                )
                .into_any_element();
        }

        if let ChannelsSubPage::FindChannels {
            ref expanded_section,
        } = self.sub_page
        {
            let expanded = expanded_section.clone();
            let q = self.find_search_input.read(cx).value().to_lowercase();
            let mut groups: BTreeMap<String, Vec<Chat>> = BTreeMap::new();
            for ch in &self.discovered {
                if !q.is_empty() && !ch.name.to_lowercase().contains(&q) {
                    continue;
                }
                let cat = ch
                    .channel_info
                    .as_ref()
                    .and_then(|i| i.category.clone())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "Explore channels".to_string());
                groups.entry(cat).or_default().push(ch.clone());
            }

            let sections: Vec<gpui::AnyElement> = groups
                .into_iter()
                .map(|(cat, list)| {
                    let is_exp = expanded.as_deref() == Some(cat.as_str());
                    let shown: Vec<Chat> = if is_exp {
                        list
                    } else {
                        list.into_iter().take(4).collect()
                    };
                    let cat_toggle = cat.clone();
                    let row_els: Vec<gpui::AnyElement> = shown
                        .into_iter()
                        .map(|ch| self.render_discovery_row(ch, "find-ch", cx))
                        .collect();
                    let theme = cx.theme();
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(metrics.space_xxs())
                        .child(
                            div()
                                .w_full()
                                .px(metrics.chat_row_padding_x())
                                .pt(metrics.space_md())
                                .pb(metrics.space_xs())
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(metrics.text_small())
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child(cat.clone()),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!("ch-see-all-{cat}")))
                                        .cursor_pointer()
                                        .text_size(metrics.text_small())
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.primary)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.sub_page = ChannelsSubPage::FindChannels {
                                                expanded_section: if is_exp {
                                                    None
                                                } else {
                                                    Some(cat_toggle.clone())
                                                },
                                            };
                                            cx.notify();
                                        }))
                                        .child(if is_exp {
                                            "Show less"
                                        } else {
                                            crate::tr!(SeeAll)
                                        }),
                                ),
                        )
                        .children(row_els)
                        .into_any_element()
                })
                .collect();

            let theme = cx.theme();
            return div()
                .id("channels-column")
                .when(is_narrow, |el| el.flex_1().min_w(Pixels::ZERO))
                .when(!is_narrow, |el| el.w(sidebar_width).flex_shrink_0())
                .h_full()
                .bg(theme.surface)
                .overflow_hidden()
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
                        .flex_col()
                        .gap(metrics.space_md())
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(metrics.space_sm())
                                        .child({
                                            let this = cx.entity();
                                            IconButton::new("find-ch-back", IconName::ArrowLeft)
                                                .circular()
                                                .on_click(move |_, cx| {
                                                    this.update(cx, |page, cx| {
                                                        page.sub_page = ChannelsSubPage::Main;
                                                        cx.notify();
                                                    });
                                                })
                                        })
                                        .child(Heading::title(crate::tr!(FindChannels))),
                                )
                                .child({
                                    let this = cx.entity();
                                    IconButton::new("find-ch-region", IconName::FilterLines)
                                        .circular()
                                        .on_click(move |_, cx| {
                                            this.update(cx, |page, cx| {
                                                page.region_modal_open = true;
                                                cx.notify();
                                            });
                                        })
                                }),
                        )
                        .child(
                            TextInput::new("find-ch-search-input", self.find_search_input.clone())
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
                                .id("find-ch-scroll")
                                .size_full()
                                .overflow_y_scroll()
                                .track_scroll(&self.find_scroll)
                                .px(metrics.space_sm())
                                .pb(metrics.space_lg())
                                .flex()
                                .flex_col()
                                .children(sections),
                        )
                        .child(CustomScrollbar::vertical(
                            "find-ch-scrollbar",
                            self.find_scroll.clone(),
                        )),
                )
                .when_some(region_overlay, |el, ov| el.child(ov))
                .when_some(create_overlay, |el, ov| el.child(ov))
                .into_any_element();
        }

        let channels = stores::chats(cx).read(cx).channels(&self.search_query);
        let recommendations: Vec<Chat> = self
            .discovered
            .iter()
            .filter(|ch| {
                !stores::chats(cx)
                    .read(cx)
                    .chat_by_jid(&ch.jid)
                    .is_some_and(|existing| {
                        existing.channel_info.as_ref().is_some_and(|i| i.following)
                    })
            })
            .take(5)
            .cloned()
            .collect();
        let rec_rows: Vec<gpui::AnyElement> = recommendations
            .into_iter()
            .map(|ch| self.render_discovery_row(ch, "rec-ch", cx))
            .collect();
        let theme = cx.theme();
        let hover_bg = theme.list_hover;

        div()
            .id("channels-column")
            .when(is_narrow, |el| el.flex_1().min_w(Pixels::ZERO))
            .when(!is_narrow, |el| el.w(sidebar_width).flex_shrink_0())
            .h_full()
            .bg(theme.surface)
            .overflow_hidden()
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
                    .flex_col()
                    .gap(metrics.space_md())
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(Heading::title(crate::tr!(Channels)))
                            .child({
                                let this = cx.entity();
                                let plus_open = self.plus_menu_open;
                                let e_create = cx.entity();
                                let e_find = cx.entity();
                                let hover_bg = theme.list_hover;
                                let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());
                                div()
                                    .relative()
                                    .child(
                                        IconButton::new("channels-add", IconName::CirclePlus)
                                            .circular()
                                            .on_click(move |_, cx| {
                                                this.update(cx, |page, cx| {
                                                    page.plus_menu_open = !page.plus_menu_open;
                                                    cx.notify();
                                                });
                                            }),
                                    )
                                    .when(plus_open, |el| {
                                        el.child(
                                            deferred(
                                                anchored()
                                                    .position(point(
                                                        sidebar_width - metrics.space_lg(),
                                                        metrics.header_height(),
                                                    ))
                                                    .snap_to_window_with_margin(metrics.space_md())
                                                    .child(
                                                        div()
                                                            .id("channels-plus-popover")
                                                            .min_w(metrics.gallery_col_date())
                                                            .p(metrics.space_xs())
                                                            .rounded(theme.radius_lg)
                                                            .bg(theme.elevated)
                                                            .border_1()
                                                            .border_color(theme.border)
                                                            .occlude()
                                                            .on_mouse_down(
                                                                MouseButton::Left,
                                                                |_, _, cx| cx.stop_propagation(),
                                                            )
                                                            .flex()
                                                            .flex_col()
                                                            .gap(metrics.space_xxs())
                                                            .child(
                                                                div()
                                                                    .id("ch-plus-create")
                                                                    .px(metrics.space_md())
                                                                    .py(metrics.space_sm())
                                                                    .rounded(theme.radius_sm)
                                                                    .cursor_pointer()
                                                                    .hover(move |s| s.bg(hover_bg))
                                                                    .on_click(move |_, _, cx| {
                                                                        e_create.update(
                                                                            cx,
                                                                            |p, cx| {
                                                                                p.plus_menu_open =
                                                                                    false;
                                                                                p.sub_page = ChannelsSubPage::NewChannel;
                                                                                cx.notify();
                                                                            },
                                                                        );
                                                                    })
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap(metrics.space_md())
                                                                    .child(
                                                                        svg()
                                                                            .path(
                                                                                IconName::Channels
                                                                                    .path(),
                                                                            )
                                                                            .size(icon_sm)
                                                                            .text_color(
                                                                                theme.foreground,
                                                                            ),
                                                                    )
                                                                    .child(
                                                                        div()
                                                                            .text_size(
                                                                                metrics
                                                                                    .text_secondary(),
                                                                            )
                                                                            .font_weight(
                                                                                FontWeight::MEDIUM,
                                                                            )
                                                                            .text_color(
                                                                                theme.foreground,
                                                                            )
                                                                            .child(crate::tr!(
                                                                                CreateChannel
                                                                            )),
                                                                    ),
                                                            )
                                                            .child(
                                                                div()
                                                                    .id("ch-plus-find")
                                                                    .px(metrics.space_md())
                                                                    .py(metrics.space_sm())
                                                                    .rounded(theme.radius_sm)
                                                                    .cursor_pointer()
                                                                    .hover(move |s| s.bg(hover_bg))
                                                                    .on_click(move |_, _, cx| {
                                                                        e_find.update(
                                                                            cx,
                                                                            |p, cx| {
                                                                                p.plus_menu_open =
                                                                                    false;
                                                                                p.open_explore(cx);
                                                                            },
                                                                        );
                                                                    })
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap(metrics.space_md())
                                                                    .child(
                                                                        svg()
                                                                            .path(
                                                                                IconName::Search
                                                                                    .path(),
                                                                            )
                                                                            .size(icon_sm)
                                                                            .text_color(
                                                                                theme.foreground,
                                                                            ),
                                                                    )
                                                                    .child(
                                                                        div()
                                                                            .text_size(
                                                                                metrics
                                                                                    .text_secondary(),
                                                                            )
                                                                            .font_weight(
                                                                                FontWeight::MEDIUM,
                                                                            )
                                                                            .text_color(
                                                                                theme.foreground,
                                                                            )
                                                                            .child(crate::tr!(
                                                                                FindChannels
                                                                            )),
                                                                    ),
                                                            ),
                                                    ),
                                            )
                                            .with_priority(30),
                                        )
                                    })
                            }),
                    )
                    .child(
                        TextInput::new("channels-search-input", self.search_input.clone())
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
                            .id("channels-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .px(metrics.space_sm())
                            .pb(metrics.space_lg())
                            .flex()
                            .flex_col()
                            .gap(metrics.chat_row_gap())
                            .when(channels.is_empty() && rec_rows.is_empty(), |el| {
                                el.child(
                                    div()
                                        .py(metrics.space_xxl())
                                        .px(metrics.space_lg())
                                        .flex()
                                        .justify_center()
                                        .child(
                                            Text::new(crate::tr!(NoChannelsYet))
                                                .scale(TextScale::Body)
                                                .relevancy(Relevancy::Muted),
                                        ),
                                )
                            })
                            .children(channels.into_iter().map(|ch| {
                                let jid = ch.jid.clone();
                                let name = if ch.name.trim().is_empty() {
                                    "Channel".to_string()
                                } else {
                                    ch.name.clone()
                                };
                                let preview = ch
                                    .last_message
                                    .as_deref()
                                    .map(|m| {
                                        crate::components::chat_list::single_line_preview(m, 56)
                                    })
                                    .unwrap_or_default();
                                let ts = ch
                                    .last_message_time
                                    .map(|t| crate::components::chat_list::format_timestamp(t, now))
                                    .unwrap_or_default();
                                let unread = ch.unread_count;
                                let avatar_key = ch.avatar_cache_key.clone().or_else(|| {
                                    stores::chats(cx).read(cx).avatar_key_for_sender(&jid)
                                });
                                let photo =
                                    crate::hooks::resolve_avatar_image(avatar_key.as_deref(), cx);
                                let avatar = if photo.is_some() {
                                    Avatar::user_placeholder().photo(photo)
                                } else {
                                    Avatar::from_name(&name)
                                };
                                let jid_rclick = jid.clone();
                                let page_rclick = cx.entity();
                                let jid_chev = jid.clone();
                                let jid_open = jid.clone();
                                let group_name = SharedString::from(format!("ch-row-g-{jid}"));

                                div()
                                    .id(SharedString::from(format!("channel-row-{jid}")))
                                    .relative()
                                    .group(group_name.clone())
                                    .w_full()
                                    .flex_shrink_0()
                                    .h(metrics.chat_row_height())
                                    .px(metrics.chat_row_padding_x())
                                    .rounded(theme.radius_md)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_click(move |_, _, cx| {
                                        log::info!("[channels] channel row clicked jid={jid_open}");
                                        crate::hooks::select_chat(Some(jid_open.clone()), cx);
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
                                            .gap(metrics.space_xs())
                                            .child(
                                                div()
                                                    .w_full()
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
                                                            .text_size(metrics.text_strong())
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(theme.foreground)
                                                            .child(name),
                                                    )
                                                    .when(!ts.is_empty(), |el| {
                                                        el.child(
                                                            div()
                                                                .flex_shrink_0()
                                                                .text_size(metrics.text_meta())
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
                                                    .w_full()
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
                                                            .text_size(metrics.text_secondary())
                                                            .text_color(theme.muted_foreground)
                                                            .child(preview),
                                                    )
                                                    .when(unread > 0, |el| {
                                                        el.child(
                                                            div()
                                                                .min_w(metrics.checkbox_size())
                                                                .h(metrics.checkbox_size())
                                                                .px(metrics.space_xs())
                                                                .rounded_full()
                                                                .bg(theme.primary)
                                                                .flex_shrink_0()
                                                                .flex()
                                                                .items_center()
                                                                .justify_center()
                                                                .text_size(metrics.text_micro())
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_color(
                                                                    theme.primary_foreground,
                                                                )
                                                                .child(if unread > 99 {
                                                                    "99+".to_string()
                                                                } else {
                                                                    unread.to_string()
                                                                }),
                                                        )
                                                    })
                                                    .child(
                                                        div()
                                                            .id(SharedString::from(format!(
                                                                "ch-row-chev-{jid_chev}"
                                                            )))
                                                            .flex_shrink_0()
                                                            .size(metrics.icon_small())
                                                            .opacity(0.0)
                                                            .group_hover(group_name, |s| {
                                                                s.opacity(1.0)
                                                            })
                                                            .cursor_pointer()
                                                            .on_mouse_down(
                                                                MouseButton::Left,
                                                                cx.listener(
                                                                    move |this,
                                                                          ev: &gpui::MouseDownEvent,
                                                                          _,
                                                                          cx| {
                                                                        cx.stop_propagation();
                                                                        this.row_menu = Some((
                                                                            jid_chev.clone(),
                                                                            ev.position,
                                                                        ));
                                                                        cx.notify();
                                                                    },
                                                                ),
                                                            )
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .child(
                                                                svg()
                                                                    .path(
                                                                        IconName::ChevronDown
                                                                            .path(),
                                                                    )
                                                                    .size(metrics.icon_small())
                                                                    .text_color(
                                                                        theme.muted_foreground,
                                                                    ),
                                                            ),
                                                    ),
                                            ),
                                    )
                                    .child(secondary_press(move |position, _, cx| {
                                        log::info!(
                                            "[channels] row context menu opened jid={jid_rclick}"
                                        );
                                        let jid = jid_rclick.clone();
                                        page_rclick.update(cx, |this, cx| {
                                            this.row_menu = Some((jid, position));
                                            cx.notify();
                                        });
                                    }))
                            }))
                            .when(!rec_rows.is_empty(), |el| {
                                el.child(
                                    div()
                                        .px(metrics.chat_row_padding_x())
                                        .pt(metrics.space_lg())
                                        .pb(metrics.space_xs())
                                        .text_size(metrics.text_small())
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.muted_foreground)
                                        .child(crate::tr!(FindChannelsToFollow)),
                                )
                                .children(rec_rows)
                            })
                            .child(
                                div()
                                    .w_full()
                                    .pt(metrics.space_md())
                                    .px(metrics.space_xs())
                                    .flex()
                                    .flex_col()
                                    .gap(metrics.space_sm())
                                    .child(
                                        div()
                                            .id("channels-discover-more")
                                            .w_full()
                                            .py(metrics.space_sm())
                                            .rounded_full()
                                            .border_1()
                                            .border_color(theme.border)
                                            .cursor_pointer()
                                            .hover(|s| s.bg(theme.list_hover))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.sub_page = ChannelsSubPage::FindChannels {
                                                    expanded_section: None,
                                                };
                                                this.fetch_directory(cx);
                                            }))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .gap(metrics.space_sm())
                                            .child(
                                                svg()
                                                    .path(IconName::Grid.path())
                                                    .size(metrics.icon_small())
                                                    .text_color(theme.primary),
                                            )
                                            .child(
                                                div()
                                                    .text_size(metrics.text_body())
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme.primary)
                                                    .child(crate::tr!(DiscoverMore)),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id("channels-create-pill")
                                            .w_full()
                                            .py(metrics.space_sm())
                                            .rounded_full()
                                            .border_1()
                                            .border_color(theme.border)
                                            .cursor_pointer()
                                            .hover(|s| s.bg(theme.list_hover))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.sub_page = ChannelsSubPage::NewChannel;
                                                cx.notify();
                                            }))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .gap(metrics.space_sm())
                                            .child(
                                                svg()
                                                    .path(IconName::Plus.path())
                                                    .size(metrics.icon_small())
                                                    .text_color(theme.primary),
                                            )
                                            .child(
                                                div()
                                                    .text_size(metrics.text_body())
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme.primary)
                                                    .child(crate::tr!(CreateChannel)),
                                            ),
                                    ),
                            ),
                    )
                    .child(CustomScrollbar::vertical(
                        "channels-scrollbar",
                        self.scroll.clone(),
                    )),
            )
            .when_some(region_overlay, |el, ov| el.child(ov))
            .when_some(create_overlay, |el, ov| el.child(ov))
            .when_some(row_menu_overlay, |el, ov| el.child(ov))
            .when_some(self.toast_text.clone(), |el, text| {
                let theme = cx.theme();
                let metrics = cx.product().metrics;
                el.child(
                    div()
                        .id("channels-toast")
                        .absolute()
                        .bottom(metrics.space_lg())
                        .left(metrics.space_lg())
                        .px(metrics.space_md())
                        .py(metrics.space_sm())
                        .rounded(theme.radius_md)
                        .bg(theme.foreground)
                        .flex()
                        .items_center()
                        .gap(metrics.space_sm())
                        .child(
                            svg()
                                .path(IconName::Check.path())
                                .size(Pixels::from(f32::from(metrics.icon_small()).round()))
                                .text_color(theme.background),
                        )
                        .child(
                            div()
                                .text_size(metrics.text_small())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.background)
                                .child(text),
                        ),
                )
            })
            .into_any_element()
    }
}

fn ch_row_menu_item(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    subtitle: Option<&'static str>,
    danger: bool,
    cx: &App,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let fg = if danger {
        theme.danger
    } else {
        theme.foreground
    };
    let hover_bg = theme.list_hover;
    div()
        .id(id)
        .w_full()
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
            svg()
                .path(icon.path())
                .size(metrics.icon_small())
                .flex_shrink_0()
                .text_color(if danger { fg } else { theme.muted_foreground }),
        )
        .child(
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(metrics.text_secondary())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(fg)
                        .child(label),
                )
                .when_some(subtitle, |el, sub| {
                    el.child(
                        div()
                            .text_size(metrics.text_micro())
                            .text_color(theme.muted_foreground)
                            .child(sub),
                    )
                }),
        )
        .into_any_element()
}

fn channel_action(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    div()
        .id(id)
        .cursor_pointer()
        .on_click(move |_, w, cx| on_click(w, cx))
        .flex()
        .flex_col()
        .items_center()
        .gap(metrics.space_sm())
        .child(
            div()
                .size(metrics.media_control())
                .rounded_full()
                .bg(theme.elevated)
                .hover(|s| s.bg(theme.list_hover))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .path(icon.path())
                        .size(metrics.icon_media())
                        .text_color(theme.foreground),
                ),
        )
        .child(
            Text::new(label)
                .scale(TextScale::Meta)
                .medium()
                .relevancy(Relevancy::Secondary),
        )
        .into_any_element()
}

/// Right-hand Channels overview pane (`Discover channels` + `Create channel` / `Explore channels`).
pub fn render_channels_detail(
    channels_page: Entity<ChannelsPage>,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let cp_create = channels_page.clone();
    let cp_explore = channels_page;

    div()
        .id("channels-detail-pane")
        .flex_1()
        .h_full()
        .bg(theme.surface)
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(metrics.space_lg())
        .p(metrics.space_xxl())
        .child(
            svg()
                .path(IconName::NavChannels.path())
                .size(metrics.avatar_call())
                .text_color(theme.muted_foreground.opacity(0.45)),
        )
        .child(Heading::display(crate::tr!(DiscoverChannels)).centered())
        .child(
            div().max_w(metrics.notice_width()).child(
                Text::new(crate::tr!(DiscoverChannelsDesc))
                    .scale(TextScale::Body)
                    .relevancy(Relevancy::Muted)
                    .centered(),
            ),
        )
        .child(
            div()
                .pt(metrics.space_md())
                .flex()
                .items_center()
                .gap(metrics.space_xxl())
                .child(channel_action(
                    "channels-action-create",
                    IconName::Plus,
                    crate::tr!(CreateChannel),
                    move |_, cx| {
                        cp_create.update(cx, |page, cx| page.open_create_modal(cx));
                    },
                    cx,
                ))
                .child(channel_action(
                    "channels-action-explore",
                    IconName::Grid,
                    crate::tr!(ExploreChannels),
                    move |_, cx| {
                        cp_explore.update(cx, |page, cx| page.open_explore(cx));
                    },
                    cx,
                )),
        )
}
