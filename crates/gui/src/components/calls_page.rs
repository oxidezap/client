//! Calls workspace column and right detail pane.

use gpui::{
    App, AppContext as _, Context, Entity, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window, div,
    prelude::FluentBuilder as _, svg,
};

use crate::stores::{self, ChatListSubPage, NavPage};
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::{
    Avatar, CustomScrollbar, Divider, Heading, IconName, InputEvent, Relevancy, Text, TextInput,
    TextInputState, TextScale,
};

pub struct CallsPage {
    search_input: Entity<TextInputState>,
    search_query: String,
    picking: bool,
    scroll: ScrollHandle,
}

impl CallsPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let search_input =
            cx.new(|cx| TextInputState::new(crate::tr!(SearchNameNumberOrUsername), cx));
        cx.subscribe(&search_input, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change(q) = event {
                this.search_query = q.clone();
                cx.notify();
            }
        })
        .detach();

        let chats = stores::chats(cx);
        let ui = stores::ui(cx);
        cx.observe(&chats, |_, _, cx| cx.notify()).detach();
        cx.observe(&ui, |_, _, cx| cx.notify()).detach();

        Self {
            search_input,
            search_query: String::new(),
            picking: false,
            scroll: ScrollHandle::new(),
        }
    }
}

impl Render for CallsPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = crate::hooks::perf_monitor::ElementRenderGuard::begin(
            crate::hooks::perf_monitor::ElementKind::CallsPage,
        );
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let viewport_w = _window.viewport_size().width;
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
        let (own_jid, own_lid) = {
            let s = stores::session(cx);
            let store = s.read(cx);
            (
                store.account().and_then(|a| a.jid.clone()),
                store.account().and_then(|a| a.lid.clone()),
            )
        };
        let q = self.search_query.trim().to_lowercase();
        let favourites = {
            let c = stores::chats(cx);
            let store = c.read(cx);
            if self.picking || !q.is_empty() {
                store.contacts_for_new_chat(own_jid.as_deref(), own_lid.as_deref(), &q)
            } else {
                store.favourite_chats()
            }
            .into_iter()
            .map(|chat| {
                let name = store.display_name_for(&chat, own_jid.as_deref(), own_lid.as_deref());
                (chat, name)
            })
            .filter(|(_, name)| q.is_empty() || name.to_lowercase().contains(&q))
            .collect::<Vec<_>>()
        };

        let icon_sm = Pixels::from(f32::from(metrics.space_xl()).round());
        let hover_bg = theme.list_hover;

        div()
            .id("calls-column")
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
                            .child(Heading::title(crate::tr!(Calls)))
                            .child(
                                div()
                                    .id("calls-new-btn")
                                    .size(metrics.avatar_header())
                                    .rounded_full()
                                    .bg(theme.primary)
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.9))
                                    .on_click(cx.listener(|v, _, w, cx| {
                                        v.picking = !v.picking;
                                        if v.picking {
                                            gpui::Focusable::focus_handle(
                                                v.search_input.read(cx),
                                                cx,
                                            )
                                            .focus(w, cx);
                                        }
                                        cx.notify();
                                    }))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        svg()
                                            .path(IconName::PhonePlus.path())
                                            .size(icon_sm)
                                            .text_color(theme.primary_foreground),
                                    ),
                            ),
                    )
                    .child(
                        TextInput::new("calls-search-input", self.search_input.clone())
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
                            .id("calls-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .px(metrics.space_sm())
                            .pb(metrics.space_md())
                            .flex()
                            .flex_col()
                            .gap(metrics.space_sm())
                            .child(
                                div().px(metrics.space_md()).pt(metrics.space_sm()).child(
                                    Text::new(if self.picking || !q.is_empty() {
                                        crate::tr!(StartCall)
                                    } else {
                                        crate::tr!(FilterFavourites)
                                    })
                                    .scale(TextScale::Body)
                                    .semibold()
                                    .relevancy(Relevancy::Primary),
                                ),
                            )
                            .children(favourites.into_iter().map(|(chat, name)| {
                                let jid = chat.jid.clone();
                                let buttons = call_buttons(&jid);
                                let photo = crate::hooks::resolve_avatar_image(
                                    chat.avatar_cache_key.as_deref(),
                                    cx,
                                );
                                let avatar = if photo.is_some() {
                                    Avatar::user_placeholder().photo(photo)
                                } else {
                                    Avatar::from_name(&name)
                                };
                                div()
                                    .id(SharedString::from(format!("calls-fav-{jid}")))
                                    .w_full()
                                    .flex_shrink_0()
                                    .px(metrics.space_md())
                                    .py(metrics.space_sm())
                                    .rounded(theme.radius_md)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_click(move |_, _, cx| {
                                        stores::nav(cx)
                                            .update(cx, |n, cx| n.open_page(NavPage::Chats, cx));
                                        crate::hooks::select_chat(Some(jid.clone()), cx);
                                    })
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
                                            .text_size(metrics.text_strong())
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .child(name),
                                    )
                                    .when(
                                        !chat.is_group && !stores::chats::is_bot_jid(&chat.jid),
                                        |el| el.child(buttons),
                                    )
                            }))
                            .child(
                                div().px(metrics.space_md()).pt(metrics.space_lg()).child(
                                    Text::new(crate::tr!(Recent))
                                        .scale(TextScale::Body)
                                        .semibold()
                                        .relevancy(Relevancy::Primary),
                                ),
                            )
                            .child(
                                div()
                                    .px(metrics.space_md())
                                    .py(metrics.space_xl())
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        Text::new(crate::tr!(NoRecentCalls))
                                            .scale(TextScale::Meta)
                                            .relevancy(Relevancy::Muted)
                                            .centered(),
                                    ),
                            ),
                    )
                    .child(CustomScrollbar::vertical(
                        "calls-scrollbar",
                        self.scroll.clone(),
                    )),
            )
            .child(Divider::new())
            .child(e2e_calls_footer(cx))
    }
}

fn e2e_calls_footer(cx: &App) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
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
            Text::new(crate::tr!(PersonalCallsEncrypted))
                .scale(TextScale::Micro)
                .relevancy(Relevancy::Muted),
        )
        .into_any_element()
}

fn quick_call_action(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    primary: bool,
    cx: &App,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let bg = if primary {
        theme.primary
    } else {
        theme.elevated
    };
    let fg = if primary {
        theme.primary_foreground
    } else {
        theme.foreground
    };
    let border = if primary {
        theme.primary
    } else {
        theme.border_subtle
    };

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
                .bg(bg)
                .border_1()
                .border_color(border)
                .hover(|s| s.opacity(0.88))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .path(icon.path())
                        .size(metrics.icon_media())
                        .text_color(fg),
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

/// Right-hand Calls overview pane (`Voice and video calling` card + 4 quick actions).
pub fn render_calls_detail(page: Entity<CallsPage>, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;

    div()
        .id("calls-detail-pane")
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
                .gap(metrics.space_xxl())
                .p(metrics.space_xxl())
                .child(
                    div()
                        .w(metrics.call_card_width_wide())
                        .px(metrics.space_xxl())
                        .py(metrics.space_xxxl())
                        .rounded(metrics.radius_xl())
                        .bg(theme.elevated)
                        .border_1()
                        .border_color(theme.border_subtle)
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(metrics.space_lg())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .size(metrics.avatar_call())
                                        .rounded(theme.radius_md)
                                        .bg(theme.primary_soft)
                                        .border_2()
                                        .border_color(theme.primary)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            svg()
                                                .path(IconName::Video.path())
                                                .size(metrics.icon_media_large())
                                                .text_color(theme.primary),
                                        ),
                                )
                                .child(
                                    div()
                                        .ml(-metrics.space_md())
                                        .size(metrics.avatar_call())
                                        .rounded(theme.radius_md)
                                        .bg(theme.surface)
                                        .border_2()
                                        .border_color(theme.border)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            svg()
                                                .path(IconName::Phone.path())
                                                .size(metrics.icon_media_large())
                                                .text_color(theme.primary),
                                        ),
                                ),
                        )
                        .child(Heading::title(crate::tr!(VoiceAndVideoCalling)).centered())
                        .child(
                            Text::new(crate::tr!(VoiceAndVideoCallingDesc))
                                .scale(TextScale::Body)
                                .relevancy(Relevancy::Muted)
                                .centered(),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_start()
                        .justify_center()
                        .gap(metrics.space_xxl())
                        .child(quick_call_action(
                            "calls-action-start",
                            IconName::VideoPlus,
                            crate::tr!(StartCall),
                            true,
                            cx,
                            move |w, cx| {
                                page.update(cx, |v, cx| {
                                    v.picking = true;
                                    gpui::Focusable::focus_handle(v.search_input.read(cx), cx)
                                        .focus(w, cx);
                                    cx.notify();
                                })
                            },
                        ))
                        .child(quick_call_action(
                            "calls-action-link",
                            IconName::Link,
                            crate::tr!(NewCallLink),
                            false,
                            cx,
                            |_, _| {},
                        ))
                        .child(quick_call_action(
                            "calls-action-dial",
                            IconName::Dialpad,
                            crate::tr!(CallANumber),
                            false,
                            cx,
                            |_, cx| {
                                stores::nav(cx).update(cx, |n, cx| n.open_page(NavPage::Chats, cx));
                                stores::chats(cx).update(cx, |c, cx| {
                                    c.push_sub_page(ChatListSubPage::PhoneNumber, cx);
                                });
                            },
                        ))
                        .child(quick_call_action(
                            "calls-action-schedule",
                            IconName::Calendar,
                            crate::tr!(ScheduleCall),
                            false,
                            cx,
                            |_, _| {},
                        )),
                ),
        )
        .child(div().pb(metrics.space_lg()).child(e2e_calls_footer(cx)))
}

pub fn call_buttons(jid: &str) -> impl IntoElement + use<> {
    let voice = jid.to_owned();
    let video = jid.to_owned();
    div()
        .flex()
        .items_center()
        .child(
            crate::widgets::IconButton::new("voice-call", IconName::Phone)
                .circular()
                .on_click(move |_, cx| {
                    cx.stop_propagation();
                    start(&voice, false, cx);
                }),
        )
        .child(
            crate::widgets::IconButton::new("video-call", IconName::Video)
                .circular()
                .on_click(move |_, cx| {
                    cx.stop_propagation();
                    start(&video, true, cx);
                }),
        )
}

pub fn start(jid: &str, video: bool, cx: &mut App) {
    let session = stores::session(cx);
    let session = session.read(cx);
    let Some(client) = session.client_arc() else {
        return;
    };
    let Some(chat) = stores::chats(cx).read(cx).chat_by_jid(jid) else {
        return;
    };
    if !matches!(session.app_state(), oxidezap_core::AppState::Connected)
        || stores::calls(cx).read(cx).calls.is_busy()
        || chat.is_group
        || stores::chats::is_bot_jid(jid)
        || !(jid.ends_with("@s.whatsapp.net") || jid.ends_with("@lid"))
        || session.matches_account_jid(jid)
        || crate::platform::calls_unavailable().is_some()
        || crate::platform::calls_belong_to_another_tab().is_some()
        || (video && crate::platform::video_decode_unavailable().is_some())
    {
        return;
    }
    let id = format!("ui-call-{}", wacore::time::now_millis());
    client.start_call(jid, video, id);
}

impl Render for stores::calls::CallsStore {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::widgets::Button;
        use oxidezap_core::Stage;
        let Some(stage) = self.calls.stage() else {
            return div().absolute().into_any_element();
        };
        let Some(client) = stores::session(cx).read(cx).client_arc() else {
            return div().absolute().into_any_element();
        };
        let id = stage.call_id().to_owned();
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let mut controls = div()
            .flex()
            .flex_wrap()
            .justify_center()
            .gap(metrics.space_sm());
        let label = match stage {
            Stage::Incoming(call) => {
                let answer = client.clone();
                let key = id.clone();
                if crate::platform::calls_belong_to_another_tab().is_none()
                    && crate::platform::calls_unavailable().is_none()
                {
                    controls = controls.child(
                        Button::new("answer", crate::tr!(Accept))
                            .primary()
                            .on_click(move |_, _| answer.accept_call(&key)),
                    );
                }
                let decline = client.clone();
                controls = controls.child(
                    Button::new("decline", crate::tr!(Decline))
                        .danger()
                        .on_click(move |_, _| decline.decline_call(&id)),
                );
                if call.is_video {
                    crate::tr!(IncomingVideoCall)
                } else {
                    crate::tr!(IncomingVoiceCall)
                }
            }
            Stage::Outgoing(_) | Stage::Active(_) => {
                if let Some(call) = stage.active() {
                    let mute = client.clone();
                    let key = id.clone();
                    let muted = call.muted;
                    controls = controls.child(
                        Button::new(
                            "toggle-mic",
                            if muted {
                                crate::tr!(Unmute)
                            } else {
                                crate::tr!(Mute)
                            },
                        )
                        .secondary()
                        .on_click(move |_, _| mute.set_call_muted(&key, !muted)),
                    );
                    let camera = client.clone();
                    let key = id.clone();
                    let video = call.video.local;
                    controls = controls.child(
                        Button::new(
                            "toggle-camera",
                            if video {
                                crate::tr!(TurnTheCameraOff)
                            } else {
                                crate::tr!(TurnTheCameraOn)
                            },
                        )
                        .secondary()
                        .on_click(move |_, _| camera.set_call_video(&key, !video)),
                    );
                }
                let end = client.clone();
                controls = controls.child(
                    Button::new("hangup", crate::tr!(EndCall))
                        .danger()
                        .on_click(move |_, _| end.cancel_call(&id)),
                );
                if stage.active().is_some() {
                    crate::tr!(OnCall)
                } else {
                    crate::tr!(Calling)
                }
            }
        };
        let mut card = div()
            .w(metrics.call_card_width_wide())
            .max_w_full()
            .p(metrics.space_lg())
            .rounded(theme.radius_md)
            .bg(theme.elevated)
            .flex()
            .flex_col()
            .items_center()
            .gap(metrics.space_md())
            .child(Heading::title(stage.peer_name().to_owned()))
            .child(Text::new(label));
        for image in [&self.remote, &self.local].into_iter().flatten() {
            card = card.child(
                gpui::img(crate::video::video_image(image.clone()))
                    .w_full()
                    .h(metrics.avatar_call() * 2.0)
                    .object_fit(gpui::ObjectFit::Contain),
            );
        }
        if let Some(waiting) = self.calls.waiting() {
            let key = waiting.call_id().to_owned();
            card = card
                .child(Text::new(waiting.caller_name().to_owned()))
                .child(
                    Button::new("decline-waiting", crate::tr!(DeclineTheWaitingCall))
                        .secondary()
                        .on_click(move |_, _| client.decline_call(&key)),
                );
        }
        gpui::deferred(
            div()
                .id("call-overlay")
                .absolute()
                .inset_0()
                .occlude()
                .bg(theme.canvas.opacity(0.82))
                .flex()
                .items_center()
                .justify_center()
                .child(card.child(controls)),
        )
        .with_priority(90)
        .into_any_element()
    }
}
