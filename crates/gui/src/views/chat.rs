//! The connected view: sidebar, conversation, and whatever floats over them.

use gpui::{
    AnyElement, App, Context, Entity, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, prelude::FluentBuilder as _,
    uniform_list,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{ActiveTheme as _, Disableable as _};
use gpui_component::{Icon, IconName};
use gpui_component::{checkbox::Checkbox, input::Input};

use crate::app::{Destination, MessageListCache, OfflineRecovery, WhatsAppApp};
use crate::components::{
    ChatListProps, EmptyState, InputAreaView, PluginContext, ProductIcon, StatusListProps,
    StatusSelection, StatusViewProps, ViewerProps, parts, plugin_ui, render_call_card,
    render_chat_header, render_chat_list, render_conversation_search, render_media_viewer,
    render_message_list, render_nav_rail, render_status_list, render_status_view,
};
use crate::responsive::ResponsiveLayout;
use crate::theme::Metrics;

use oxidezap_core::{CallState, Chat};

pub fn render_connected_view(
    app: &mut WhatsAppApp,
    calls: &CallState,
    window: &mut Window,
    cx: &mut Context<WhatsAppApp>,
) -> impl IntoElement + use<> {
    app.ensure_file_drop(cx);
    app.ensure_input_area(window, cx);
    app.ensure_chat_search_input(window, cx);
    // Before anything reads a plugin's tree: a field the plugin added this
    // frame needs somewhere to hold what is typed into it, and only the
    // render pass knows which widgets are on screen.
    app.sync_plugin_fields(window, cx);

    let layout = app.responsive_layout(window, cx);
    let entity = cx.entity().clone();
    // Built here, where the app is still reachable: a header component takes
    // neither the app nor a `Context`, and drawing a plugin's widget needs
    // both. Owned elements, so nothing below is borrowing the app.
    let plugin_ctx = PluginContext {
        entity: entity.clone(),
        metrics: *layout.metrics(),
    };
    let plugin_actions = plugin_ui::slot(
        app.plugins(cx),
        oxidezap_core::PluginSlot::ChatHeader,
        app,
        &plugin_ctx,
        cx,
    );
    let plugin_composer = plugin_ui::composer(app, &plugin_ctx, cx);
    let selected_jid = app.selected_destination_jid();
    app.sync_selection_chat(selected_jid.as_deref(), cx);
    // Cloned rather than borrowed: building the timeline's rows below needs
    // the app mutably, and these are handles — a clone is a refcount.
    let chat_list_scroll = app.chat_list_scroll().clone();
    let chat_list_focus = app.chat_list_focus().clone();
    let chat_search_input = app.chat_search_input(cx).cloned();

    let message_list = app.message_list().clone();
    let input_area = app.input_area();
    // The composer draws itself into the slot the layout gave it, and only
    // this side knows what that is: left to its own defaults it used the
    // desktop height and icon size on a phone.
    if let Some(input) = &input_area {
        input.update(cx, |view, cx| {
            view.set_layout(layout.input_area_height(), layout.min_touch_target(), cx);
        });
    }
    // What this frame draws as the conversation, which is what decides
    // whether an arriving message has been seen. On a phone the chat list and
    // the conversation are the same slot, Status replaces both, and the
    // fullscreen viewer covers whatever is underneath it — a picture at the
    // size of the window is a mode, so the timeline behind it is no more
    // visible than a chat on another screen.
    let visible = (app.destination().has_conversations()
        && layout.show_chat_area()
        && !app.paste_preview_showing()
        && app.forward_pick().is_none()
        && app.media_viewer(cx).is_none())
    .then(|| selected_jid.clone())
    .flatten();
    app.note_visible_conversation(visible, window, cx);
    // Against what this frame is about to draw, and before anything reads the
    // chat list: a chat a complete load said was gone is kept only while it is
    // on screen, and this is where looking away is noticed.
    app.prune_departed_chats(cx);

    let viewer_focus = app.viewer_focus(cx).clone();
    let media = app.media_cache();

    let chat_list_cache = app.get_chat_list_cache(cx);
    let list_selected_jid = app.chat_list_selection_jid(&chat_list_cache);
    let list_props = ChatListProps {
        cache: chat_list_cache,
        destination: app.destination(),
        loading: app.chat_list_loading(cx),
        selected_jid: list_selected_jid,
        filter: app.chat_filter(),
        unread_count: app.unread_chat_count(),
        is_searching: app.is_searching(cx),
        search_input: chat_search_input.as_ref(),
        account: app.account_summary(),
        media: media.clone(),
    };
    // A filter that matches none of the chats this window holds is not the
    // same as one that matches nothing: the rest of the list has not been
    // asked for yet, and the row that would answer a search — or the only
    // unread chat — can be on a page nobody has fetched. An empty list is at
    // its end by definition, so it asks like any other list that is; the
    // paging state is what stops it asking twice, and `Done` is what ends it.
    if app.destination().has_conversations() && (app.chat_list_is_empty(cx) || app.is_searching(cx))
    {
        app.want_more_chats(cx);
    }

    // The conversation is named rather than held, so nothing here borrows
    // `app` across the calls below that need it mutably. It used to be cloned
    // for exactly that, which meant copying every message in the conversation
    // once per frame for readers that only look at the timeline cache.
    let open_chat = selected_jid.clone().filter(|jid| app.has_chat(jid));
    let typing = open_chat.as_ref().and_then(|jid| app.typing_in(jid));
    let availability = open_chat
        .as_ref()
        .and_then(|jid| app.availability_of(jid))
        .cloned();
    let message_cache = open_chat
        .as_ref()
        .map(|jid| app.get_message_list_cache(jid, typing.clone(), layout, cx));
    // A call in a chat other than the one on screen is what the return banner
    // is for; a call in *this* chat is already obvious from the card.
    // Body observes state changes separately from video-frame notifications.
    // Reading the Calls entity here would make GPUI Fast invalidate the body
    // for every picture even when this banner has not changed.
    let banner = calls
        .active()
        .filter(|call| open_chat.as_deref().is_none_or(|jid| jid != call.peer_jid))
        .map(|call| (call.peer_name.clone(), call.elapsed_label()));
    // Rendered as an element here rather than passed down as state: the
    // search belongs to the conversation pane, and only this level has both
    // the app and the entity to drive it from.
    let search_bar = app.conversation_search(cx).map(|search| {
        render_conversation_search(
            search,
            app.conversation_search_input(cx),
            entity.clone(),
            *layout.metrics(),
            cx,
        )
        .into_any_element()
    });
    // The picture, when one is open. Above the conversation and below the
    // call card: a photo can wait, an incoming call cannot.
    let viewer = app.media_viewer(cx).and_then(|viewer| {
        let message = app.media_viewer_message(cx)?.clone();
        let media = message.media.as_ref()?;
        let image = (!media.data.is_empty() && !media.data_is_preview)
            .then(|| app.get_decoded_image(&message.id, media, cx))
            .flatten();
        let frame = app.video_current_frame(&message.id);
        let author = if message.is_from_me {
            SharedString::from(crate::tr!(You))
        } else {
            SharedString::from(app.author_label(open_chat.as_deref(), &message))
        };
        let is_loading = app.awaiting_cached_media(&viewer.jid, &message);
        Some(
            render_media_viewer(
                viewer,
                ViewerProps {
                    message,
                    image,
                    frame,
                    is_loading,
                    author,
                },
                entity.clone(),
                &viewer_focus,
                *layout.metrics(),
                cx,
            )
            .into_any_element(),
        )
    });
    // Status, when that is where the window is. Resolved here for the same
    // reason the viewer is: the picture is the app's to decode, and this is
    // the level that still has it.
    let destination = app.destination();
    // Before the feed is read, because the reader is anchored to an update
    // and a rebuild can have moved it. Only where the reader is on screen:
    // the pane keeps its author while the window is elsewhere, and deriving
    // the feed for a frame that does not draw it is work for nothing. See
    // `reconcile_status_pane`.
    if destination == Destination::Status {
        app.ensure_status_page(cx);
        app.reconcile_status_pane(cx);
    }
    let status_feed = (destination == Destination::Status).then(|| app.status_feed());
    let status_view = status_feed.as_ref().and_then(|feed| {
        if app.status_post().is_some() {
            return None;
        }
        let selected = app.status_pane().author()?;
        let author = feed.author(selected)?;
        let at = app.status_pane().index_in(author.count());
        let message = feed.updates_of(author).nth(at)?.clone();
        // `and_then`, not `map`: a video update's bytes are its own MP4 once
        // it has been fetched, and there is no still in them to decode. The
        // frame below is what such an update draws.
        let image = message
            .media
            .as_ref()
            .filter(|media| !media.data.is_empty())
            .and_then(|media| app.get_decoded_image(&message.id, media, cx));
        let frame = app.video_current_frame(&message.id);
        // A video says it is loading in its *player*, not in the download
        // table: `start_video_download` records progress there and nowhere
        // else, so asking only the table left a video status reading "cannot
        // be shown here" for the whole download.
        let is_loading_update = image.is_none()
            && frame.is_none()
            && (app.is_downloading(&message.id)
                || app
                    .video_player_state(&message.id)
                    .is_some_and(|state| state.is_loading()));
        let reply_input = app.status_reply_input(&author.jid, &author.name, &message, window, cx);
        let video_progress = message
            .media
            .as_ref()
            .filter(|media| media.media_type == oxidezap_core::MediaType::Video)
            .map(|_| app.video_progress(&message.id));
        Some(StatusViewProps {
            playback_revision: app.status_pane().playback_revision(),
            video_progress,
            reply_input,
            can_reply: app.can_send(),
            author_jid: author.jid.clone(),
            author_name: author.name.clone().into(),
            message,
            image,
            frame,
            index: at,
            count: author.count(),
            is_loading: is_loading_update,
        })
    });
    app.note_media_surface(cx);
    let status_list = status_feed.map(|feed| StatusListProps {
        feed,
        can_load_more: app.status_can_load_more(cx),
        selected: StatusSelection::of(app.status_pane().author()),
        scroll: app.status_list_scroll().clone(),
    });
    let unseen_status = app.status_unseen();
    let unread_chats = app.unread_chat_count();
    // Read-only: the user stopped waiting for a connection. The composer is
    // replaced rather than disabled in place, because the interesting part is
    // the way out, not the field.
    let offline_recovery = app.offline_recovery();
    let is_offline = offline_recovery.is_some();
    // "(You)" on the conversation with your own number, as on its list row.
    let is_own_number = open_chat
        .as_deref()
        .is_some_and(|jid| app.is_own_number(jid));
    let can_send = app.can_send();

    // Which surfaces this frame gives the keyboard somewhere to land. Only
    // the view drawing them can say: the composer outlives the conversation
    // that made it, the offline strip takes its place, and on a phone the
    // list and the conversation are one slot. See `sync_overlay_focus`.
    app.note_keyboard_surfaces(crate::app::KeyboardSurfaces {
        chat_list: destination.has_conversations() && layout.show_sidebar(),
        composer: destination.has_conversations()
            && layout.show_chat_area()
            && open_chat.is_some()
            && !is_offline
            && selected_jid
                .as_deref()
                .and_then(|jid| app.selection_in(jid))
                .is_none(),
        viewer: viewer.is_some(),
        paste_preview: false,
        forward_picker: app.forward_pick().is_some(),
        forward_selection: layout.show_chat_area()
            && selected_jid
                .as_deref()
                .and_then(|jid| app.selection_in(jid))
                .is_some(),
        message_edit: false,
        message_delete: false,
        // The card floats above this view rather than inside it, so the root
        // is what knows whether one was drawn. See `WhatsAppApp::render`.
        call_card: false,
    });

    let rail = render_nav_rail(
        destination,
        [
            unread_chats,
            unseen_status,
            app.unread_destination_count(Destination::Channels),
            app.unread_destination_count(Destination::Communities),
        ],
        entity.clone(),
        layout,
        cx,
    );

    let forward_pick = app
        .forward_pick()
        .is_some()
        .then(|| render_forward_pick(app, entity.clone(), *layout.metrics(), cx));
    // Borrowed last, once nothing else needs `app` mutably: the header and
    // the empty state are the only readers of the chat itself, and everything
    // the timeline draws has already been gathered.
    let selected_chat = open_chat.as_deref().and_then(|jid| app.chat_named(jid));
    // Who is in it, where it is a group and the daemon has said. Asked for
    // when the conversation was opened; until the answer lands the header
    // draws the name alone, as it did before there was anything to draw.
    let members = open_chat.as_deref().and_then(|jid| app.group_members(jid));
    // The two panes, whichever destination they belong to.
    let panes = div()
        .flex()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .bg(cx.theme().sidebar)
        .when(layout.show_sidebar(), |el| match status_list {
            Some(props) => el.child(render_status_list(props, entity.clone(), layout, cx)),
            None => el.child(render_chat_list(
                list_props,
                &chat_list_scroll,
                &chat_list_focus,
                entity.clone(),
                layout,
                cx,
            )),
        })
        .when(layout.show_chat_area(), |el| {
            if let Some(forward_pick) = forward_pick {
                el.child(forward_pick)
            } else if destination == Destination::Status {
                if app.status_post().is_some() {
                    el.child(render_status_post(
                        app,
                        entity.clone(),
                        *layout.metrics(),
                        cx,
                    ))
                } else {
                    el.child(render_status_view(status_view, entity.clone(), layout, cx))
                }
            } else {
                el.child(render_chat_area(
                    ChatAreaProps {
                        selected_chat,
                        message_cache,
                        banner,
                        typing: typing.as_ref(),
                        availability: availability.as_ref(),
                        members,
                        search_bar,
                        input_area,
                        can_send,
                        offline_recovery,
                        is_own_number,
                        plugin_actions,
                        plugin_composer,
                        selection_bar: selected_jid
                            .as_deref()
                            .and_then(|jid| app.selection_in(jid))
                            .map(|selected| {
                                render_selection_bar(
                                    selected.len(),
                                    entity.clone(),
                                    app.forward_selection_focus(),
                                    *layout.metrics(),
                                    cx,
                                )
                            }),
                        media: media.clone(),
                    },
                    &message_list,
                    entity.clone(),
                    layout,
                    cx,
                ))
            }
        });

    // A strip down the side where there is width for one, a bar across the
    // foot where there is not — and on a phone only while the list is on
    // screen, because a conversation there is the whole window.
    let shell = if layout.is_mobile() {
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(panes)
            .when(layout.show_sidebar(), |el| el.child(rail))
    } else {
        div().flex().size_full().child(rail).child(panes)
    };

    div().relative().size_full().child(shell).children(viewer)
}

/// The floating call card, for whichever screen the window is on.
///
/// Drawn by the root rather than by the conversation view, because a call is
/// not a thing about conversations: one arriving while Settings is open used
/// to ring at the far end with no card, no Accept and no Decline anywhere in
/// the window. It floats and takes no input of its own, so the screen
/// underneath stays usable for the whole call.
fn render_status_post(
    app: &WhatsAppApp,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let post = app.status_post().expect("status composer is open");
    let editable = app.can_send() && !post.pending;
    let search = post.search.read(cx).value();
    let selected = app
        .status_recipients("")
        .filter(|(jid, _)| post.recipients.contains(*jid));
    let matches = app
        .status_recipients(&search)
        .filter(|(jid, _)| !post.recipients.contains(*jid))
        .take(50);
    let recipients = selected
        .chain(matches)
        .map(|(jid, name)| {
            let entity = entity.clone();
            let jid = jid.to_owned();
            Checkbox::new(SharedString::from(format!("status-recipient-{jid}")))
                .label(name.to_owned())
                .checked(post.recipients.contains(&jid))
                .disabled(!editable)
                .on_click(move |selected, _, cx| {
                    entity.update(cx, |app, cx| app.set_status_recipient(&jid, *selected, cx));
                })
        })
        .collect::<Vec<_>>();
    let no_matches = recipients.is_empty();
    let cancel = entity.clone();

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .bg(cx.theme().background)
        .p(metrics.space_xl())
        .gap(metrics.space_lg())
        .child(
            div()
                .text_size(metrics.text_title())
                .child(crate::tr!(AddStatus)),
        )
        .child(render_status_media(post, entity.clone(), editable, metrics))
        .child(Input::new(&post.text).w_full().disabled(!editable))
        .child(
            div()
                .text_color(cx.theme().muted_foreground)
                .child(crate::tr!(ChooseStatusAudience)),
        )
        .child(Input::new(&post.search).w_full().disabled(!editable))
        .child(
            div()
                .id("status-audience")
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .gap(metrics.space_sm())
                .overflow_y_scroll()
                .when(no_matches, |el| {
                    el.child(crate::tr!(NoStatusRecipientsFound))
                })
                .children(recipients),
        )
        .child(
            div()
                .flex()
                .justify_end()
                .gap(metrics.space_md())
                .child(
                    Button::new("status-post-cancel")
                        .ghost()
                        .label(crate::tr!(Cancel))
                        .disabled(post.pending)
                        .on_click(move |_, _, cx| {
                            cancel.update(cx, |app, cx| app.cancel_status_post(cx));
                        }),
                )
                .child(
                    Button::new("status-post-confirm")
                        .primary()
                        .label(if post.pending {
                            crate::tr!(StatusPosting)
                        } else {
                            crate::tr!(PostStatus)
                        })
                        .disabled(
                            !editable
                                || (post.media.is_none()
                                    && post.text.read(cx).value().trim().is_empty()),
                        )
                        .on_click(move |_, _, cx| {
                            entity.update(cx, |app, cx| app.publish_status(cx));
                        }),
                ),
        )
}

/// The photo or video chosen for a status, or the button that chooses one.
fn render_status_media(
    post: &crate::app::StatusPost,
    entity: Entity<WhatsAppApp>,
    editable: bool,
    metrics: Metrics,
) -> impl IntoElement + use<> {
    let remove = entity.clone();
    let Some(media) = &post.media else {
        return Button::new("status-media-add")
            .ghost()
            .label(crate::tr!(AddPhotoOrVideo))
            .disabled(!editable)
            .on_click(move |_, _, cx| {
                entity.update(cx, |app, cx| app.choose_status_media(cx));
            })
            .into_any_element();
    };
    div()
        .flex()
        .items_center()
        .gap(metrics.space_md())
        .children(media.preview.clone().map(|image| {
            use gpui::StyledImage as _;
            gpui::img(image)
                .h(metrics.icon_button() * 3.0)
                .object_fit(gpui::ObjectFit::Contain)
        }))
        .child(div().flex_1().min_w_0().child(media.file.file_name.clone()))
        .child(
            Button::new("status-media-remove")
                .ghost()
                .label(crate::tr!(RemoveStatusMedia))
                .disabled(!editable)
                .on_click(move |_, _, cx| {
                    remove.update(cx, |app, cx| app.clear_status_media(cx));
                }),
        )
        .into_any_element()
}

/// Replaces the composer while messages are ticked: how many, Forward, Cancel.
fn render_selection_bar(
    count: usize,
    entity: Entity<WhatsAppApp>,
    focus: &gpui::FocusHandle,
    metrics: Metrics,
    cx: &App,
) -> AnyElement {
    let cancel = entity.clone();
    div()
        .track_focus(focus)
        .flex()
        .items_center()
        .gap(metrics.space_md())
        .px(metrics.space_xl())
        .py(metrics.space_md())
        .border_t_1()
        .border_color(cx.theme().border)
        .child(
            Button::new("selection-cancel")
                .ghost()
                .label(crate::tr!(Cancel))
                .on_click(move |_, _, cx| {
                    cancel.update(cx, |app, cx| app.cancel_selection(cx));
                }),
        )
        .child(div().flex_1().child(crate::tr!(
            selected_count,
            count,
            oxidezap_ipc::MAX_FORWARD_MESSAGES
        )))
        .child(
            Button::new("selection-forward")
                .primary()
                .label(crate::tr!(Forward))
                .disabled(count == 0)
                .on_click(move |_, window, cx| {
                    entity.update(cx, |app, cx| app.forward_selected(window, cx));
                }),
        )
        .into_any_element()
}

/// Where a forward goes: a search box and the chats that match.
fn render_forward_pick(
    app: &mut WhatsAppApp,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &mut Context<WhatsAppApp>,
) -> impl IntoElement + use<> {
    let pick = app.forward_pick().expect("the forward picker is open");
    let query = pick.search.read(cx).value();
    let targets = app.forward_targets(&query);
    let search = pick.search.clone();
    let scroll = pick.scroll.clone();
    let pending = pick.pending;
    let retry_target = pick.retry_target.clone();
    let cancel = entity.clone();
    let row_height = metrics.touch_target();
    let targets_list = uniform_list(
        "forward-targets",
        targets.len(),
        cx.processor(move |_, range: std::ops::Range<usize>, _, _| {
            range
                .map(|ix| {
                    let (jid, name) = targets[ix].clone();
                    let entity = entity.clone();
                    let target = jid.clone();
                    Button::new(SharedString::from(format!("forward-to-{jid}")))
                        .ghost()
                        .label(name)
                        .disabled(
                            pending
                                || retry_target
                                    .as_deref()
                                    .is_some_and(|retry_target| retry_target != jid),
                        )
                        .h(row_height)
                        .on_click(move |_, _, cx| {
                            entity.update(cx, |app, cx| app.forward_to(&target, cx));
                        })
                })
                .collect::<Vec<_>>()
        }),
    );

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .bg(cx.theme().background)
        .p(metrics.space_xl())
        .gap(metrics.space_lg())
        .child(
            div()
                .text_size(metrics.text_title())
                .child(crate::tr!(ForwardTo)),
        )
        .child(Input::new(&search).w_full().disabled(pending))
        .child(targets_list.flex_1().min_h_0().track_scroll(&scroll))
        .child(
            div().flex().justify_end().child(
                Button::new("forward-cancel")
                    .ghost()
                    .label(crate::tr!(Cancel))
                    .disabled(pending)
                    .on_click(move |_, _, cx| {
                        cancel.update(cx, |app, cx| app.cancel_forward(cx));
                    }),
            ),
        )
}

pub fn render_call_overlay(
    app: &mut WhatsAppApp,
    window: &mut Window,
    cx: &mut Context<WhatsAppApp>,
) -> Option<AnyElement> {
    // The card lives below the title bar, so that is the room it is sized and
    // dragged within.
    let layout = app
        .responsive_layout(window, cx)
        .with_viewport(crate::components::size_below_title_bar(window));
    let call_focus = app.call_focus().clone();
    render_call_card(
        app.call_state(cx),
        app.call_card(cx),
        cx.entity().clone(),
        &call_focus,
        layout,
        app,
        cx,
    )
}

/// Everything the conversation pane draws, gathered by the caller so this
/// stays a function of one frame's state.
struct ChatAreaProps<'a> {
    selected_chat: Option<&'a Chat>,
    message_cache: Option<MessageListCache>,
    banner: Option<(String, String)>,
    typing: Option<&'a oxidezap_core::TypingSummary>,
    availability: Option<&'a oxidezap_core::Availability>,
    /// Who is in the open conversation, when it is a group the daemon has
    /// answered for.
    members: Option<&'a oxidezap_core::GroupRoster>,
    search_bar: Option<gpui::AnyElement>,
    input_area: Option<Entity<InputAreaView>>,
    /// Whether anything can be sent from here at all.
    can_send: bool,
    offline_recovery: Option<OfflineRecovery>,
    /// Whether the open conversation is with this account's own number.
    is_own_number: bool,
    /// What plugins want in the conversation's header, already rendered.
    ///
    /// Built here rather than inside the header, because drawing a widget
    /// needs the app and the header component takes neither it nor a
    /// `Context`. Empty when no plugin drew there, which is the ordinary
    /// case.
    plugin_actions: Vec<gpui::AnyElement>,
    plugin_composer: Option<AnyElement>,
    /// The bar that replaces the composer while messages are being selected.
    selection_bar: Option<AnyElement>,
    media: Option<std::sync::Arc<dyn crate::session::MediaCache>>,
}

fn render_chat_area(
    props: ChatAreaProps<'_>,
    message_list: &gpui::ListState,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    cx: &App,
) -> impl IntoElement + use<> {
    let ChatAreaProps {
        selected_chat,
        message_cache,
        banner,
        typing,
        availability,
        members,
        search_bar,
        input_area,
        can_send,
        offline_recovery,
        is_own_number,
        plugin_actions,
        plugin_composer,
        selection_bar,
        media,
    } = props;
    let metrics = *layout.metrics();
    let base = if layout.is_mobile() {
        div().w_full()
    } else {
        div().flex_1().min_w_0()
    };

    base.flex()
        .flex_col()
        .h_full()
        .bg(cx.theme().background)
        .map(|el| match selected_chat {
            // Centred by the same container the startup screens use, which
            // is also the one that does not clip what it centres: an empty
            // state is short, but not shorter than a pane on a handheld.
            None => el.child(
                super::centered_view("empty-conversation", metrics.space_xxxl())
                    .surface(cx.theme().background)
                    .child(
                        EmptyState::new(crate::tr!(PickAConversation))
                            .icon(ProductIcon::MessageSquare)
                            .description(crate::tr!(
                                ChooseAChatOnTheLeftOrSearchForOneByNameOrMessage
                            ))
                            .shortcut(
                                if cfg!(target_os = "macos") {
                                    "⌘K"
                                } else {
                                    "Ctrl K"
                                },
                                crate::tr!(Search),
                            )
                            .shortcut("↑ ↓", crate::tr!(MoveBetweenChats)),
                    ),
            ),
            Some(chat) => {
                let is_group = chat.is_group;
                el.child(render_chat_header(
                    chat,
                    typing,
                    availability,
                    members,
                    is_own_number,
                    can_send,
                    entity.clone(),
                    plugin_actions,
                    layout,
                    media,
                    cx,
                ))
                .children(search_bar)
                .children(banner.map(|(name, elapsed)| {
                    render_return_banner(name, elapsed, entity.clone(), metrics, cx)
                }))
                .children(message_cache.map(|cache| {
                    render_message_list(
                        cache,
                        message_list,
                        entity.clone(),
                        SharedString::from(chat.jid.clone()),
                        is_group,
                        is_own_number,
                        layout,
                        cx,
                    )
                }))
                .map(|el| {
                    if let Some(bar) = selection_bar {
                        el.child(bar)
                    } else if let Some(recovery) = offline_recovery {
                        el.child(render_offline_strip(entity.clone(), recovery, metrics, cx))
                    } else {
                        el.children(plugin_composer).children(input_area)
                    }
                })
                .on_drop({
                    let entity = entity.clone();
                    move |paths: &gpui::ExternalPaths, _window, cx| {
                        entity.update(cx, |app, cx| {
                            app.drop_paths(paths.paths().to_vec(), cx);
                        });
                    }
                })
            }
        })
}

/// What replaces the composer while the app is read-only.
///
/// Not a disabled field: a greyed-out composer says "you cannot type here"
/// and stops. What the reader needs is why, and the way back.
pub(crate) fn render_offline_strip(
    entity: Entity<WhatsAppApp>,
    recovery: OfflineRecovery,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let terminal = matches!(recovery, OfflineRecovery::PairAgain);
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(metrics.space_lg())
        .px(metrics.space_xl())
        .py(metrics.space_lg())
        .bg(cx.theme().secondary)
        .border_t_1()
        .border_color(cx.theme().border)
        .child(
            Icon::new(ProductIcon::WifiOff)
                .size(metrics.icon_small())
                .text_color(cx.theme().muted_foreground),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(metrics.text_small())
                .text_color(cx.theme().muted_foreground)
                .child(if terminal {
                    crate::tr!(LoggedOutOnlyMessagesAndMediaStoredLocallyAreAvailable)
                } else {
                    crate::tr!(OfflineYourMessagesStayReadableReconnectToSend)
                }),
        )
        .child(
            Button::new("reconnect")
                .label(if terminal {
                    crate::tr!(SessionOptions)
                } else {
                    crate::tr!(Reconnect)
                })
                .ghost()
                .cursor_pointer()
                .on_click(move |_, _window, cx| {
                    entity.update(cx, |app, cx| app.retry_whatsapp_connection(cx));
                }),
        )
}

/// "On call · 04:12 · Return to call", under the header of some other chat.
///
/// This is what makes the floating card safe to wander away from: the call is
/// still findable from wherever the user ends up.
fn render_return_banner(
    name: String,
    elapsed: String,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    div()
        .flex()
        .items_center()
        .gap(metrics.space_lg())
        .px(metrics.space_xl())
        .py(metrics.space_md())
        .bg(cx.theme().primary.opacity(0.12))
        .border_b_1()
        .border_color(cx.theme().primary.opacity(0.35))
        .child(
            Icon::new(ProductIcon::Phone)
                .size(metrics.icon_small())
                .text_color(cx.theme().primary),
        )
        .child(
            parts::one_line()
                .flex_1()
                .min_w_0()
                .text_size(metrics.text_small())
                .text_color(cx.theme().foreground)
                .child(crate::tr!(on_call_with, name)),
        )
        .child(
            div()
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(metrics.text_meta())
                .text_color(cx.theme().primary)
                .child(elapsed),
        )
        .child(
            Button::new("return-to-call")
                .label(crate::tr!(ReturnToCall))
                .icon(Icon::new(IconName::ArrowRight))
                .ghost()
                .cursor_pointer()
                .on_click(move |_, _window, cx| {
                    entity.update(cx, |app, cx| app.return_to_call(cx));
                }),
        )
}
