//! Connected workspace shell: `SplitShell`, `NavRailLayer`, `OfflineBanner`, and `TransitionTracker` transitions.

use gpui::{
    AnyElement, App, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Pixels, SharedString, StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window,
    div, prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use gpui_component::checkbox::Checkbox;
use gpui_component::input::Input;
use gpui_component::{Disableable as _, Icon, IconName};
use oxidezap_core::{CallState, Chat};

use super::chat_header::render_chat_header;
use super::chat_list::{ChatListProps, render_chat_list};
use super::composer::InputAreaView;
use super::conversation_search::render_search_messages_page;
use super::overlays::{render_forward_pick, render_offline_strip, render_selection_bar};
use super::plugin_ui::{self, PluginContext};
use super::status::{
    StatusListProps, StatusSelection, StatusViewProps, render_status_list, render_status_view,
};
use super::timeline::render_message_list;
use super::viewer::{ViewerProps, render_media_viewer};
use crate::state::{
    Destination, KeyboardSurfaces, MessageListCache, OfflineRecovery, StatusPost, WhatsAppApp,
};
use crate::theme::{ActiveProductTheme as _, Metrics};
use crate::ui::{
    ActionButton, BannerStrip, CenteredStage, EmptyState, NavRailItem, NavRailLayer, ProductIcon,
    ResponsiveLayout, SpacingScale, SplitShell, SurfaceRole, TransitionKind, parts,
};

/// Whether an info or conversation-search page takes the
/// stage instead of the timeline. Mirrors the `stage_el`
/// branches in `render_connected_view` condition for
/// condition, including the fall-throughs: group info
/// without its chat, channel info on a non-channel, and
/// search without a selected chat all leave the timeline
/// drawn.
fn info_or_search_page_showing(app: &WhatsAppApp, selected_jid: Option<&str>, cx: &App) -> bool {
    let selected_chat = selected_jid.filter(|jid| app.has_chat(jid));
    app.contact_info().is_some()
        || app
            .group_info()
            .is_some_and(|info| app.chat_named(&info.jid).is_some())
        || (app.is_channel_info_open()
            && selected_chat.is_some_and(|jid| jid.ends_with("@newsletter")))
        || (app.conversation_search(cx).is_some() && selected_chat.is_some())
}

pub fn render_connected_view(
    app: &mut WhatsAppApp,
    calls: &CallState,
    window: &mut Window,
    cx: &mut Context<WhatsAppApp>,
) -> impl IntoElement + use<> {
    app.ensure_file_drop(cx);
    app.ensure_input_area(window, cx);
    app.ensure_chat_search_input(window, cx);
    app.sync_plugin_fields(window, cx);

    let layout = app.responsive_layout(window, cx);
    let metrics = *layout.metrics();
    let entity = cx.entity().clone();
    let plugin_ctx = PluginContext {
        entity: entity.clone(),
        metrics,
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

    let chat_list_scroll = app.chat_list_scroll().clone();
    let chat_list_focus = app.chat_list_focus().clone();
    let chat_search_input = app.chat_search_input(cx).cloned();
    let message_list = app.message_list().clone();
    let input_area = app.input_area_view();

    if let Some(input_view) = input_area
        .as_ref()
        .and_then(|view| view.clone().downcast::<InputAreaView>().ok())
    {
        input_view.update(cx, |view, cx| {
            view.set_layout(layout.input_area_height(), layout.min_touch_target(), cx);
        });
    }

    // Visibility is whether the conversation stage itself
    // is drawn: an info or search page replaces it below,
    // and a message arriving behind one was never seen, so
    // it must neither be marked read nor lose its
    // notification.
    let visible = (app.destination().has_conversations()
        && layout.show_chat_area()
        && !app.paste_preview_showing()
        && app.forward_pick().is_none()
        && !app.is_media_hub_open()
        && app.media_viewer(cx).is_none()
        && !info_or_search_page_showing(app, selected_jid.as_deref(), cx))
    .then(|| selected_jid.clone())
    .flatten();
    app.note_visible_conversation(visible, window, cx);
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

    if app.destination().has_conversations() && (app.chat_list_is_empty(cx) || app.is_searching(cx))
    {
        app.want_more_chats(cx);
    }

    let open_chat = selected_jid.clone().filter(|jid| app.has_chat(jid));
    let typing = open_chat.as_ref().and_then(|jid| app.typing_in(jid));
    let availability = open_chat
        .as_ref()
        .and_then(|jid| app.availability_of(jid))
        .cloned();
    let message_cache = open_chat
        .as_ref()
        .map(|jid| app.get_message_list_cache(jid, typing.clone(), layout, cx));

    let banner = calls
        .active()
        .filter(|call| open_chat.as_deref().is_none_or(|jid| jid != call.peer_jid))
        .map(|call| (call.peer_name.clone(), call.elapsed_label()));

    let search_bar: Option<AnyElement> = None;

    let viewer = app.media_viewer(cx).and_then(|viewer| {
        let message = app.media_viewer_message(cx)?;
        let media = message.media.as_ref()?;
        // Preview bytes stand in while the full photo downloads;
        // hiding them would blank a picture the drawer just showed.
        let image = (!media.data.is_empty())
            .then(|| app.get_decoded_image(&message.id, media, cx))
            .flatten();
        let frame = app.video_current_frame(&viewer.jid, &message.id);
        let author = if message.is_from_me {
            SharedString::from(crate::tr!(You))
        } else {
            SharedString::from(app.author_label(Some(viewer.jid.as_str()), &message))
        };
        let is_loading = app.awaiting_cached_media(&viewer.jid, &message)
            || app.is_downloading(&message.id)
            || app
                .video_player_state(&viewer.jid, &message.id)
                .is_some_and(|state| state.is_loading());
        Some(
            render_media_viewer(
                viewer,
                ViewerProps {
                    in_selected_chat: app.can_begin_message_delete()
                        && app.can_send()
                        && selected_jid.as_deref() == Some(viewer.jid.as_str()),
                    message,
                    image,
                    frame,
                    is_loading,
                    author,
                },
                entity.clone(),
                &viewer_focus,
                layout.viewport(),
                metrics,
                cx,
            )
            .into_any_element(),
        )
    });

    let destination = app.destination();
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
        let image = message
            .media
            .as_ref()
            .filter(|media| !media.data.is_empty())
            .and_then(|media| app.get_decoded_image(&message.id, media, cx));
        let frame = app.video_current_frame(oxidezap_core::STATUS_BROADCAST_JID, &message.id);
        let is_loading_update = image.is_none()
            && frame.is_none()
            && (app.is_downloading(&message.id)
                || app.shown_status_awaits_cache()
                || app
                    .video_player_state(oxidezap_core::STATUS_BROADCAST_JID, &message.id)
                    .is_some_and(|state| state.is_loading()));
        let reply_input = app.status_reply_input(&author.jid, &author.name, &message, window, cx);
        let video_progress = message
            .media
            .as_ref()
            .filter(|media| media.media_type == oxidezap_core::MediaType::Video)
            .map(|_| app.video_progress(oxidezap_core::STATUS_BROADCAST_JID, &message.id));
        let author_avatar_key = if author.jid.is_empty() {
            app.self_avatar_key().map(str::to_owned)
        } else {
            app.chat_named(&author.jid)
                .and_then(|c| c.avatar_cache_key.clone())
        };
        let is_channel = author.jid.ends_with("@newsletter");
        Some(StatusViewProps {
            playback_revision: app.status_pane().playback_revision(),
            video_progress,
            reply_input,
            can_reply: app.can_send(),
            author_jid: author.jid.clone(),
            author_name: author.name.clone().into(),
            author_avatar_key,
            is_channel,
            message,
            image,
            frame,
            index: at,
            count: author.count(),
            is_loading: is_loading_update,
        })
    });
    app.note_media_surface(cx);
    let status_list = status_feed.map(|feed| {
        let mut author_avatars = std::collections::HashMap::new();
        for author in feed.authors() {
            if let Some(key) = app
                .chat_named(&author.jid)
                .and_then(|c| c.avatar_cache_key.as_ref())
            {
                author_avatars.insert(author.jid.clone(), key.clone());
            }
        }
        StatusListProps {
            feed,
            author_avatars,
            self_avatar_key: app.self_avatar_key().map(str::to_owned),
            selected: StatusSelection::of(app.status_pane().author()),
            scroll: app.status_list_scroll().clone(),
            privacy_open: app.status_privacy_open(),
            privacy: app.status_privacy().cloned(),
        }
    });
    let unseen_status = app.status_unseen();
    let unread_chats = app.unread_chat_count();
    let unread_channels = app.unread_destination_count(Destination::Channels);
    let unread_communities = app.unread_destination_count(Destination::Communities);
    let has_archived = app.has_archived_chats();
    let unread_archived = if has_archived {
        app.unread_destination_count(Destination::Archived)
    } else {
        0
    };
    let account_name = list_props
        .account
        .as_ref()
        .map(|a| a.name.clone())
        .unwrap_or_else(|| "Profile".to_string());
    let _ = account_name;
    let self_avatar_source = app
        .self_avatar_key()
        .or_else(|| {
            app.all_chats()
                .iter()
                .find(|c| app.is_own_number(&c.jid))
                .and_then(|c| c.avatar_cache_key.as_deref())
        })
        .and_then(crate::session::get_avatar_image);
    let offline_recovery = app.offline_recovery();
    let is_offline = offline_recovery.is_some();
    let is_own_number = open_chat
        .as_deref()
        .is_some_and(|jid| app.is_own_number(jid));
    let can_send = app.can_send();

    app.note_keyboard_surfaces(KeyboardSurfaces {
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
        call_card: false,
    });

    let (dest_seq, dest_dir) = app.destination_transition();
    let (panel_seq, panel_dir) = app.panel_transition();
    let (chat_seq, _chat_dir) = app.chat_transition();

    let mut rail = NavRailLayer::new(layout).items(Destination::ALL.into_iter().map(|dest| {
        let badge = match dest {
            Destination::Chats => unread_chats,
            Destination::Calls => 0,
            Destination::Status => unseen_status,
            Destination::Channels => unread_channels,
            Destination::Communities => unread_communities,
            Destination::Archived => unread_archived,
            Destination::Media => 0,
        };
        let icon = match dest {
            Destination::Chats => Icon::new(ProductIcon::NavChats),
            Destination::Calls => Icon::new(ProductIcon::NavCalls),
            Destination::Status => Icon::new(ProductIcon::NavStatus),
            Destination::Channels => Icon::new(ProductIcon::NavChannels),
            Destination::Communities => Icon::new(ProductIcon::NavCommunities),
            Destination::Archived => Icon::new(ProductIcon::NavArchived),
            Destination::Media => Icon::new(ProductIcon::NavMedia),
        };
        let entity = entity.clone();
        NavRailItem::new(dest.id(), dest.label(), icon)
            .selected(dest == destination)
            .badge(badge)
            .on_click(move |window, cx| {
                entity.update(cx, |app, cx| app.set_destination(dest, window, cx));
            })
    }));

    if has_archived {
        let entity = entity.clone();
        rail = rail.secondary_item(
            NavRailItem::new(
                Destination::Archived.id(),
                Destination::Archived.label(),
                Icon::new(ProductIcon::NavArchived),
            )
            .selected(destination == Destination::Archived)
            .badge(unread_archived)
            .on_click(move |window, cx| {
                entity.update(cx, |app, cx| {
                    app.set_destination(Destination::Archived, window, cx)
                });
            }),
        );
    }

    // Bottom section of the left nav: Media (Media Hub modal) + Profile avatar.
    let media_entity = entity.clone();
    let media_selected = app.is_media_hub_open();
    let profile_entity = entity.clone();
    let rail = rail
        .footer(
            div()
                .id("nav-media-wrap")
                .tooltip(|window, cx| {
                    crate::ui::parts::smart_tooltip(Destination::Media.label(), window, cx)
                })
                .child({
                    let glyph = (metrics.icon() * 1.18).min(metrics.icon_button() * 0.58);
                    div()
                        .id("nav-media")
                        .size(metrics.icon_button())
                        .rounded_full()
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(media_selected, |el| {
                            el.bg(crate::ui::parts::primary_soft(cx))
                        })
                        .hover(|s| s.bg(cx.theme().list_hover))
                        .on_click(move |_, window, cx| {
                            media_entity.update(cx, |app, cx| app.open_media_hub(window, cx));
                        })
                        .child(Icon::new(ProductIcon::NavMedia).size(glyph).text_color(
                            if media_selected {
                                cx.theme().primary
                            } else {
                                parts::subtle(cx)
                            },
                        ))
                }),
        )
        .footer({
            let profile_size = metrics.icon_button() * 0.96;
            let profile_el = match self_avatar_source {
                Some(source) => div()
                    .size(profile_size)
                    .rounded_full()
                    .overflow_hidden()
                    .border_1()
                    .border_color(parts::border_subtle(cx))
                    .child(
                        gpui::img(source)
                            .size_full()
                            .rounded_full()
                            .object_fit(gpui::ObjectFit::Cover),
                    )
                    .into_any_element(),
                None => div()
                    .size(profile_size)
                    .rounded_full()
                    .bg(cx.theme().secondary)
                    .border_1()
                    .border_color(parts::border_subtle(cx))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(IconName::User)
                            .size(metrics.icon())
                            .text_color(parts::subtle(cx)),
                    )
                    .into_any_element(),
            };
            div()
                .id("nav-profile")
                .cursor_pointer()
                .rounded_full()
                .hover(|s| s.opacity(0.88))
                .tooltip(move |window, cx| crate::ui::parts::smart_tooltip("Profile", window, cx))
                .on_click(move |_, window, cx| {
                    profile_entity.update(cx, |app, cx| app.open_settings(window, cx));
                })
                .child(profile_el)
        });

    let sidebar_el = if destination == Destination::Communities {
        crate::features::communities::render_communities_sidebar(
            app,
            selected_jid.as_deref(),
            entity.clone(),
            layout,
            cx,
        )
        .into_any_element()
    } else if destination == Destination::Calls {
        render_calls_sidebar(entity.clone(), layout, metrics, cx).into_any_element()
    } else {
        match status_list {
            Some(props) => render_status_list(props, entity.clone(), layout, cx).into_any_element(),
            None => render_chat_list(
                app,
                list_props,
                &chat_list_scroll,
                &chat_list_focus,
                entity.clone(),
                layout,
                cx,
            )
            .into_any_element(),
        }
    };

    let media_hub = app.is_media_hub_open().then(|| {
        crate::features::media_gallery::render_media_hub_modal(app, entity.clone(), layout, cx)
            .into_any_element()
    });
    let sticker_pack_info = app.sticker_pack_info().map(|modal| {
        crate::features::overlays::render_sticker_pack_info_modal(
            modal,
            entity.clone(),
            layout.viewport(),
            metrics,
            cx,
        )
        .into_any_element()
    });
    let forward_pick = app.forward_pick().is_some().then(|| {
        render_forward_pick(app, entity.clone(), layout.viewport(), metrics, cx).into_any_element()
    });
    let status_privacy_picker_modal = app.status_privacy_picker_mode().is_some().then(|| {
        crate::features::status::render_status_privacy_picker_modal(
            app,
            entity.clone(),
            layout.viewport(),
            metrics,
            cx,
        )
        .into_any_element()
    });
    let cc_emoji_modal = app.is_create_channel_emoji_modal_open().then(|| {
        crate::features::chat_list::render_create_channel_emoji_modal(
            app,
            entity.clone(),
            metrics,
            cx,
        )
        .into_any_element()
    });
    let new_list_modal = app.is_new_list_modal_open().then(|| {
        render_new_list_modal(app, entity.clone(), layout.viewport(), metrics, cx)
            .into_any_element()
    });
    let starred_modal = app.starred_view().map(|view| {
        render_starred_modal(view, entity.clone(), layout.viewport(), metrics, cx)
            .into_any_element()
    });
    let leave_group_modal = app.leave_group_confirmation().map(|confirmation| {
        render_leave_group_modal(confirmation, entity.clone(), layout.viewport(), metrics, cx)
            .into_any_element()
    });
    let selected_chat = open_chat.as_deref().and_then(|jid| app.chat_named(jid));
    let members = open_chat.as_deref().and_then(|jid| app.group_members(jid));
    let manage_members_modal = app.group_info().filter(|g| g.members_modal_open).map(|gi| {
        let group_name = selected_chat.map(|c| c.name.as_str()).unwrap_or("Group");
        crate::features::group_info::render_manage_members_modal(
            gi,
            group_name,
            app.group_members(&gi.jid),
            app,
            entity.clone(),
            layout,
            cx,
        )
        .into_any_element()
    });

    let stage_el = if destination == Destination::Calls {
        render_calls_empty_stage(entity.clone(), metrics, cx).into_any_element()
    } else if destination == Destination::Status {
        if app.status_post().is_some() {
            render_status_post(app, entity.clone(), metrics, cx).into_any_element()
        } else {
            render_status_view(status_view, entity.clone(), layout, cx).into_any_element()
        }
    } else if let Some(contact_info) = app.contact_info() {
        crate::features::contact_info::render_contact_info(
            contact_info,
            app.chat_named(&contact_info.jid),
            app.sender_avatar_key_for(&contact_info.jid),
            app,
            entity.clone(),
            layout,
            cx,
        )
        .into_any_element()
    } else if let Some(group_info) = app.group_info()
        && let Some(chat) = app.chat_named(&group_info.jid)
    {
        crate::features::group_info::render_group_info(
            group_info,
            chat,
            app.group_members(&group_info.jid),
            app,
            entity.clone(),
            layout,
            cx,
        )
        .into_any_element()
    } else if app.is_channel_info_open()
        && let Some(chat) = selected_chat
        && chat.jid.ends_with("@newsletter")
    {
        crate::features::channel_info::render_channel_info(
            chat,
            app.is_channel_info_desc_expanded(),
            app.is_following_channel(&chat.jid),
            entity.clone(),
            layout,
            cx,
        )
        .into_any_element()
    } else if let Some(search) = app.conversation_search(cx)
        && let Some(chat) = selected_chat
    {
        render_search_messages_page(
            chat,
            search,
            app.conversation_search_input(cx),
            entity.clone(),
            layout,
            cx,
        )
        .into_any_element()
    } else if destination == Destination::Communities && selected_chat.is_none() {
        crate::features::communities::render_communities_empty_stage(metrics, cx).into_any_element()
    } else if destination == Destination::Channels && selected_chat.is_none() {
        CenteredStage::new(metrics)
            .id("discover-channels-empty")
            .surface(SurfaceRole::Background)
            .padding(SpacingScale::Xxxl)
            .gap(SpacingScale::Xl)
            .child(
                EmptyState::new("Discover channels")
                    .icon(ProductIcon::Channels)
                    .description(
                        "Entertainment, sports, news, lifestyle, people and more. Follow the channels that interest you",
                    ),
            )
            .into_any_element()
    } else {
        render_chat_area(
            ChatAreaProps {
                selected_chat,
                message_cache,
                banner,
                typing: typing.as_ref(),
                availability: availability.as_ref(),
                members,
                status_ring: selected_chat.map_or((0, 0), |chat| {
                    app.status_feed().author(&chat.jid).map_or(
                        (chat.status_count as usize, chat.status_count as usize),
                        |author| (author.count(), author.unseen),
                    )
                }),
                is_loading_messages: selected_chat
                    .is_some_and(|chat| app.is_loading_channel_messages(&chat.jid)),
                follow_pending: selected_chat
                    .is_some_and(|chat| app.is_following_channel(&chat.jid)),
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
                            metrics,
                            cx,
                        )
                    }),
                media,
            },
            &message_list,
            entity.clone(),
            layout,
            cx,
        )
        .into_any_element()
    };

    let shell_anim_id = SharedString::from(format!("shell-page-{dest_seq}-{panel_seq}"));
    let stage_anim_id = SharedString::from(format!("shell-detail-{chat_seq}"));

    let shell = SplitShell::new(layout)
        .sidebar_border(true)
        .transition(
            shell_anim_id,
            TransitionKind::Page {
                direction: if layout.is_mobile() {
                    panel_dir
                } else {
                    dest_dir
                },
            },
        )
        .stage_transition(
            stage_anim_id,
            TransitionKind::Detail {
                from_trailing: true,
            },
        )
        .rail(rail)
        .sidebar(if layout.is_mobile() {
            sidebar_el
        } else {
            let resize_entity = entity.clone();
            let current_sidebar_w = layout.sidebar_width();
            let resizing = app.is_resizing_sidebar();
            let handle_color = cx.theme().primary;
            div()
                .relative()
                .h_full()
                .flex_shrink_0()
                .child(sidebar_el)
                .child(
                    div()
                        .id("sidebar-resize-handle")
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right(-metrics.bar())
                        .w(metrics.dot())
                        .cursor_col_resize()
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_mouse_down(gpui::MouseButton::Left, move |ev, _window, cx| {
                            cx.stop_propagation();
                            resize_entity.update(cx, |app, cx| {
                                app.begin_sidebar_resize(ev.position.x, current_sidebar_w, cx);
                            });
                        })
                        .child(
                            div()
                                .w(metrics.bar_thin())
                                .h_full()
                                .when(resizing, |el| el.bg(handle_color))
                                .when(!resizing, |el| {
                                    el.hover(move |s| s.bg(handle_color.opacity(0.65)))
                                }),
                        ),
                )
                .into_any_element()
        })
        .stage(stage_el);

    let (min_sb, max_sb) = layout.sidebar_width_bounds();
    let move_entity = entity.clone();
    let up_entity = entity;
    div()
        .relative()
        .size_full()
        .on_mouse_move(move |ev, _window, cx| {
            if move_entity.read(cx).is_resizing_sidebar() {
                move_entity.update(cx, |app, cx| {
                    app.update_sidebar_resize(ev.position.x, min_sb, max_sb, cx);
                });
            }
        })
        .on_mouse_up(gpui::MouseButton::Left, move |_, _window, cx| {
            if up_entity.read(cx).is_resizing_sidebar() {
                up_entity.update(cx, |app, cx| {
                    app.end_sidebar_resize(cx);
                });
            }
        })
        .child(shell)
        .children(media_hub)
        .children(sticker_pack_info)
        .children(cc_emoji_modal)
        .children(new_list_modal)
        .children(manage_members_modal)
        .children(starred_modal)
        .children(leave_group_modal)
        .children(viewer)
        .children(forward_pick)
        .children(status_privacy_picker_modal)
}

fn render_new_list_modal(
    app: &WhatsAppApp,
    entity: Entity<WhatsAppApp>,
    viewport: gpui::Size<Pixels>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let Some(input) = app.new_list_input().cloned() else {
        return div().into_any_element();
    };
    let busy = app.is_new_list_busy();
    let can_submit = !busy && !input.read(cx).value().trim().is_empty();
    let close_entity = entity.clone();
    let cancel_entity = entity.clone();
    let submit_entity = entity;

    let card_w = (viewport.width - metrics.space_xxxl() * 2.0)
        .min(metrics.modal_min_width() * 1.1)
        .max(metrics.modal_min_width() * 0.85);

    crate::ui::ModalDialog::new("new-list-modal", metrics)
        .width(card_w)
        .on_dismiss(move |_, _, cx| {
            close_entity.update(cx, |app, cx| app.close_new_list_modal(cx));
        })
        .header(
            div()
                .px(metrics.space_xl())
                .py(metrics.space_lg())
                .border_b_1()
                .border_color(parts::border_subtle(cx))
                .text_size(metrics.text_strong())
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(cx.theme().foreground)
                .child("New list"),
        )
        .child(
            div()
                .px(metrics.space_xl())
                .py(metrics.space_lg())
                .flex()
                .flex_col()
                .gap(metrics.space_md())
                .child(
                    div()
                        .text_size(metrics.text_small())
                        .text_color(cx.theme().muted_foreground)
                        .child("Create a custom list to organise your chats."),
                )
                .child(Input::new(&input).w_full().disabled(busy)),
        )
        .footer(
            div()
                .px(metrics.space_xl())
                .py(metrics.space_md())
                .border_t_1()
                .border_color(parts::border_subtle(cx))
                .flex()
                .items_center()
                .justify_end()
                .gap(metrics.space_sm())
                .child(
                    crate::ui::ActionButton::new("new-list-cancel")
                        .ghost()
                        .label("Cancel")
                        .on_click(move |_, _window, cx| {
                            cancel_entity.update(cx, |app, cx| app.close_new_list_modal(cx));
                        }),
                )
                .child(
                    crate::ui::ActionButton::new("new-list-create")
                        .primary()
                        .label(if busy { "Creating…" } else { "Create" })
                        .disabled(!can_submit)
                        .on_click(move |_, _window, cx| {
                            submit_entity.update(cx, |app, cx| app.submit_new_list(cx));
                        }),
                ),
        )
        .into_any_element()
}

/// Under the starred rows: the next older page's button, or its
/// loading / refused state, mirroring the shared-media gallery.
/// Nothing once the daemon said the list ends.
fn starred_footer(
    view: &crate::state::StarredView,
    entity: &Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> Option<AnyElement> {
    let theme = cx.theme();
    if view.loading_older {
        return Some(
            div()
                .w_full()
                .py(metrics.space_lg())
                .flex()
                .justify_center()
                .text_size(metrics.text_small())
                .text_color(parts::subtle(cx))
                .child("Loading older starred messages…")
                .into_any_element(),
        );
    }
    if let Some(error) = &view.older_error {
        let retry_entity = entity.clone();
        return Some(
            div()
                .w_full()
                .py(metrics.space_lg())
                .flex()
                .flex_col()
                .items_center()
                .gap(metrics.space_sm())
                .child(
                    div()
                        .text_size(metrics.text_small())
                        .text_color(theme.danger)
                        .child(format!("Could not load older starred messages: {error}")),
                )
                .child(
                    div()
                        .id("starred-retry-older")
                        .px(metrics.space_lg())
                        .py(metrics.space_xs())
                        .rounded_full()
                        .cursor_pointer()
                        .text_size(metrics.text_small())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .hover(|style| style.bg(theme.list_hover))
                        .on_click(move |_, _, cx| {
                            retry_entity.update(cx, |app, cx| app.retry_starred_messages(cx));
                        })
                        .child("Retry"),
                )
                .into_any_element(),
        );
    }
    if view.next.is_some() {
        let more_entity = entity.clone();
        return Some(
            div()
                .w_full()
                .py(metrics.space_lg())
                .flex()
                .justify_center()
                .child(
                    div()
                        .id("starred-load-older")
                        .px(metrics.space_lg())
                        .py(metrics.space_xs())
                        .rounded_full()
                        .cursor_pointer()
                        .text_size(metrics.text_small())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .hover(|style| style.bg(theme.list_hover))
                        .on_click(move |_, _, cx| {
                            more_entity.update(cx, |app, cx| app.load_more_starred_messages(cx));
                        })
                        .child("Load older starred messages"),
                )
                .into_any_element(),
        );
    }
    None
}

fn render_starred_modal(
    view: &crate::state::StarredView,
    entity: Entity<WhatsAppApp>,
    viewport: gpui::Size<Pixels>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let close_entity = entity.clone();
    let card_w = (viewport.width - metrics.space_xxxl() * 2.0)
        .min(metrics.modal_max_width())
        .max(metrics.modal_min_width());
    let card_h = (viewport.height - metrics.space_xxxl() * 2.0)
        .min(metrics.modal_max_height())
        .max(metrics.modal_min_height());

    let body: AnyElement = if let Some(error) = &view.error {
        let retry_entity = entity.clone();
        div()
            .px(metrics.space_xl())
            .py(metrics.space_lg())
            .flex()
            .flex_col()
            .items_start()
            .gap(metrics.space_sm())
            .child(
                div()
                    .text_size(metrics.text_small())
                    .text_color(theme.danger)
                    .child(error.clone()),
            )
            .child(
                div()
                    .id("starred-retry")
                    .px(metrics.space_lg())
                    .py(metrics.space_xs())
                    .rounded_full()
                    .cursor_pointer()
                    .text_size(metrics.text_small())
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .hover(|style| style.bg(theme.list_hover))
                    .on_click(move |_, _, cx| {
                        retry_entity.update(cx, |app, cx| app.retry_starred_messages(cx));
                    })
                    .child("Retry"),
            )
            .into_any_element()
    } else if let Some(messages) = &view.messages {
        // Held rows can all be unstarred away while older pages
        // remain: the list is only empty when nothing is held and
        // the daemon said there is no next page.
        if messages.is_empty()
            && view.next.is_none()
            && !view.loading_older
            && view.older_error.is_none()
        {
            div()
                .px(metrics.space_xl())
                .py(metrics.space_lg())
                .text_size(metrics.text_small())
                .text_color(parts::subtle(cx))
                .child("No starred messages in this chat.")
                .into_any_element()
        } else {
            let chat_jid = view.chat_jid.clone();
            crate::ui::ScrollPane::new("starred-messages-scroll", metrics)
                .surface(SurfaceRole::Elevated)
                .padding(SpacingScale::Zero)
                .gap(SpacingScale::Zero)
                .children(messages.iter().map(|starred| {
                    let message = &starred.message;
                    let preview = if message.content.trim().is_empty() {
                        "Media".to_string()
                    } else {
                        message.content.clone()
                    };
                    let sender = if message.is_from_me {
                        "You".to_string()
                    } else {
                        message
                            .sender_name
                            .clone()
                            .unwrap_or_else(|| view.chat_name.clone())
                    };
                    let row_entity = entity.clone();
                    let row_jid = chat_jid.clone();
                    let row_msg = message.id.clone();
                    div()
                        .id(SharedString::from(format!("starred-{}", message.id)))
                        .w_full()
                        .px(metrics.space_xl())
                        .py(metrics.space_md())
                        .border_b_1()
                        .border_color(parts::border_subtle(cx))
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.list_hover))
                        .flex()
                        .flex_col()
                        .gap(metrics.space_xxs())
                        .on_click(move |_, window, cx| {
                            row_entity.update(cx, |app, cx| {
                                app.close_starred_messages(cx);
                                app.select_chat(
                                    row_jid.clone(),
                                    crate::state::ChatOpen::ToPreview,
                                    window,
                                    cx,
                                );
                                app.jump_to_message(&row_msg, cx);
                            });
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(metrics.space_md())
                                .child(
                                    div()
                                        .text_size(metrics.text_small())
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(theme.foreground)
                                        .child(sender),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(metrics.text_micro())
                                        .text_color(parts::subtle(cx))
                                        .child(crate::utils::format_list_time(&message.timestamp)),
                                ),
                        )
                        .child(
                            div()
                                .text_size(metrics.text_body())
                                .text_color(parts::subtle(cx))
                                .child(preview),
                        )
                }))
                .when_some(
                    starred_footer(view, &entity, metrics, cx),
                    |pane, footer| pane.child(footer),
                )
                .into_any_element()
        }
    } else {
        div()
            .px(metrics.space_xl())
            .py(metrics.space_lg())
            .text_size(metrics.text_small())
            .text_color(parts::subtle(cx))
            .child("Loading starred messages…")
            .into_any_element()
    };

    crate::ui::ModalDialog::new("starred-messages-modal", metrics)
        .width(card_w)
        .height(card_h)
        .on_dismiss(move |_, _, cx| {
            close_entity.update(cx, |app, cx| {
                app.close_starred_messages(cx);
            });
        })
        .header(
            div()
                .w_full()
                .px(metrics.space_xl())
                .py(metrics.space_lg())
                .border_b_1()
                .border_color(parts::border_subtle(cx))
                .flex()
                .flex_col()
                .gap(metrics.space_xxs())
                .child(
                    div()
                        .text_size(metrics.text_title())
                        .font_weight(gpui::FontWeight::NORMAL)
                        .text_color(theme.foreground)
                        .child("Starred messages"),
                )
                .child(
                    div()
                        .text_size(metrics.text_small())
                        .text_color(parts::subtle(cx))
                        .child(view.chat_name.clone()),
                ),
        )
        .child(body)
}

fn render_leave_group_modal(
    confirmation: &crate::state::LeaveGroupConfirmation,
    entity: Entity<WhatsAppApp>,
    viewport: gpui::Size<Pixels>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let busy = confirmation.busy;
    let name = confirmation.chat_name.clone();
    let (title, body, confirm_label, busy_label) = match confirmation.kind {
        crate::state::ChatConfirmationKind::LeaveGroup => (
            format!("Exit \"{name}\"?"),
            "You will no longer receive messages from this group.",
            "Exit group",
            "Exiting…",
        ),
        crate::state::ChatConfirmationKind::ClearChat => (
            format!("Clear \"{name}\"?"),
            "All messages in this chat will be cleared on your linked devices. Starred messages are kept.",
            "Clear chat",
            "Clearing…",
        ),
        crate::state::ChatConfirmationKind::DeleteChat => (
            format!("Delete \"{name}\"?"),
            "This chat will be deleted on your linked devices.",
            "Delete chat",
            "Deleting…",
        ),
        crate::state::ChatConfirmationKind::UnfollowChannel => (
            format!("Unfollow \"{name}\"?"),
            "You will no longer receive updates from this channel.",
            "Unfollow",
            "Unfollowing…",
        ),
    };
    let close_entity = entity.clone();
    let cancel_entity = entity.clone();
    let card_w = (viewport.width - metrics.space_xxxl() * 2.0)
        .min(metrics.modal_min_width() * 1.1)
        .max(metrics.modal_min_width() * 0.85);

    crate::ui::ModalDialog::new("leave-group-modal", metrics)
        .width(card_w)
        .on_dismiss(move |_, _, cx| {
            close_entity.update(cx, |app, cx| {
                app.cancel_leave_group(cx);
            });
        })
        .header(
            div()
                .px(metrics.space_xl())
                .py(metrics.space_lg())
                .border_b_1()
                .border_color(parts::border_subtle(cx))
                .text_size(metrics.text_strong())
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(title),
        )
        .child(
            div()
                .px(metrics.space_xl())
                .py(metrics.space_lg())
                .text_size(metrics.text_small())
                .text_color(theme.muted_foreground)
                .child(body),
        )
        .footer(
            div()
                .px(metrics.space_xl())
                .py(metrics.space_md())
                .border_t_1()
                .border_color(parts::border_subtle(cx))
                .flex()
                .items_center()
                .justify_end()
                .gap(metrics.space_sm())
                .child(
                    ActionButton::new("leave-group-cancel")
                        .ghost()
                        .label("Cancel")
                        .disabled(busy)
                        .on_click(move |_, _window, cx| {
                            cancel_entity.update(cx, |app, cx| {
                                app.cancel_leave_group(cx);
                            });
                        }),
                )
                .child(
                    ActionButton::new("leave-group-confirm")
                        .primary()
                        .label(if busy { busy_label } else { confirm_label })
                        .disabled(busy)
                        .on_click(move |_, _window, cx| {
                            entity.update(cx, |app, cx| app.confirm_leave_group(cx));
                        }),
                ),
        )
}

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
        .min_w(Pixels::ZERO)
        .min_h(Pixels::ZERO)
        .bg(cx.theme().background)
        .p(metrics.space_xl())
        .gap(metrics.space_lg())
        .child(
            div()
                .text_size(metrics.text_title())
                .font_weight(gpui::FontWeight::SEMIBOLD)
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
                .min_h(Pixels::ZERO)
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
                    ActionButton::new("status-post-cancel")
                        .ghost()
                        .label(crate::tr!(Cancel))
                        .disabled(post.pending)
                        .on_click(move |_, _, cx| {
                            cancel.update(cx, |app, cx| app.cancel_status_post(cx));
                        }),
                )
                .child(
                    ActionButton::new("status-post-confirm")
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

fn render_status_media(
    post: &StatusPost,
    entity: Entity<WhatsAppApp>,
    editable: bool,
    metrics: Metrics,
) -> impl IntoElement + use<> {
    let remove = entity.clone();
    let Some(media) = &post.media else {
        return ActionButton::new("status-media-add")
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
        .child(
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .child(media.file.file_name.clone()),
        )
        .child(
            ActionButton::new("status-media-remove")
                .ghost()
                .label(crate::tr!(RemoveStatusMedia))
                .disabled(!editable)
                .on_click(move |_, _, cx| {
                    remove.update(cx, |app, cx| app.clear_status_media(cx));
                }),
        )
        .into_any_element()
}

struct ChatAreaProps<'a> {
    selected_chat: Option<&'a Chat>,
    message_cache: Option<MessageListCache>,
    banner: Option<(String, String)>,
    typing: Option<&'a oxidezap_core::TypingSummary>,
    availability: Option<&'a oxidezap_core::Availability>,
    members: Option<&'a oxidezap_core::GroupRoster>,
    status_ring: (usize, usize),
    is_loading_messages: bool,
    follow_pending: bool,
    search_bar: Option<AnyElement>,
    input_area: Option<gpui::AnyView>,
    can_send: bool,
    offline_recovery: Option<OfflineRecovery>,
    is_own_number: bool,
    plugin_actions: Vec<AnyElement>,
    plugin_composer: Option<AnyElement>,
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
        status_ring,
        is_loading_messages,
        follow_pending,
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
        div().flex_1().min_w(Pixels::ZERO)
    };

    base.flex()
        .flex_col()
        .h_full()
        .bg(cx.theme().background)
        .map(|el| match selected_chat {
            None => el.child(
                CenteredStage::new(metrics)
                    .id("empty-conversation")
                    .surface(SurfaceRole::Background)
                    .padding(SpacingScale::Xxxl)
                    .gap(SpacingScale::Xxxl)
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
                    status_ring,
                    is_own_number,
                    can_send,
                    follow_pending,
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
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h(Pixels::ZERO)
                        .flex()
                        .flex_col()
                        .children(message_cache.map(|cache| {
                            let is_read_only_channel = chat.jid.ends_with("@newsletter")
                                && !matches!(
                                    chat.channel_info.as_ref().map(|info| info.role),
                                    Some(
                                        oxidezap_core::ChannelRole::Owner
                                            | oxidezap_core::ChannelRole::Admin
                                    )
                                );
                            let owned_channel_name = (chat.jid.ends_with("@newsletter")
                                && chat.channel_info.as_ref().is_some_and(|info| {
                                    info.role == oxidezap_core::ChannelRole::Owner
                                }))
                            .then(|| chat.name.clone());
                            render_message_list(
                                cache,
                                message_list,
                                entity.clone(),
                                SharedString::from(chat.jid.clone()),
                                is_group,
                                is_own_number,
                                !is_read_only_channel,
                                owned_channel_name,
                                is_loading_messages,
                                layout,
                                cx,
                            )
                        }))
                        .map(|el| {
                            let is_read_only_channel = chat.jid.ends_with("@newsletter")
                                && !matches!(
                                    chat.channel_info.as_ref().map(|info| info.role),
                                    Some(
                                        oxidezap_core::ChannelRole::Owner
                                            | oxidezap_core::ChannelRole::Admin
                                    )
                                );
                            if let Some(bar) = selection_bar {
                                el.child(bar)
                            } else if let Some(recovery) = offline_recovery {
                                el.child(render_offline_strip(
                                    entity.clone(),
                                    recovery,
                                    metrics,
                                    cx,
                                ))
                            } else if is_read_only_channel {
                                el
                            } else {
                                el.child(
                                    div()
                                        .absolute()
                                        .bottom_0()
                                        .left_0()
                                        .right_0()
                                        .flex()
                                        .flex_col()
                                        .children(plugin_composer)
                                        .children(input_area),
                                )
                            }
                        }),
                )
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

fn render_return_banner(
    name: String,
    elapsed: String,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    div()
        .w_full()
        .flex_shrink_0()
        .border_b_1()
        .border_color(parts::border_subtle(cx))
        .child(
            BannerStrip::new(metrics)
                .tone(SurfaceRole::Secondary)
                .bordered(false)
                .leading(
                    Icon::new(ProductIcon::Phone)
                        .size(metrics.icon_small())
                        .text_color(cx.theme().primary),
                )
                .child(
                    parts::one_line()
                        .flex_1()
                        .min_w(Pixels::ZERO)
                        .text_size(metrics.text_small())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(cx.theme().foreground)
                        .child(crate::tr!(on_call_with, name)),
                )
                .child(
                    div()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_size(metrics.text_meta())
                        .line_height(metrics.line_height_meta())
                        .text_color(cx.theme().primary)
                        .child(elapsed),
                )
                .trailing(
                    ActionButton::new("return-to-call")
                        .ghost()
                        .small(true)
                        .icon(IconName::ArrowRight)
                        .label(crate::tr!(ReturnToCall))
                        .on_click(move |_, _window, cx| {
                            entity.update(cx, |app, cx| app.return_to_call(cx));
                        }),
                ),
        )
}

fn render_calls_sidebar(
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let new_call_entity = entity.clone();
    let fav_entity = entity;

    let mut panel = crate::ui::Panel::new(metrics).surface(SurfaceRole::Sidebar);
    if !layout.is_mobile() {
        panel = panel.width(layout.sidebar_width()).border_right(true);
    }

    panel.child(
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.sidebar)
            // Title + green call-plus button (no bottom border)
            .child(
                div()
                    .h(metrics.sidebar_header_height())
                    .w_full()
                    .px(metrics.space_xl())
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(metrics.text_title())
                            .font_weight(gpui::FontWeight::NORMAL)
                            .text_color(theme.foreground)
                            .child("Calls"),
                    )
                    .child(
                        div()
                            .id("calls-new-btn")
                            .size(metrics.icon_button())
                            .rounded_full()
                            .bg(theme.primary)
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.9))
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_click(move |_, window, cx| {
                                new_call_entity.update(cx, |app, cx| {
                                    app.open_new_chat(window, cx);
                                });
                            })
                            .child(
                                Icon::new(ProductIcon::Phone)
                                    .size(metrics.icon_small())
                                    .text_color(theme.primary_foreground),
                            ),
                    ),
            )
            // Pill search input
            .child(
                div().px(metrics.space_lg()).pb(metrics.space_md()).child(
                    div()
                        .w_full()
                        .h(metrics.search_field_height())
                        .px(metrics.space_md())
                        .rounded_full()
                        .bg(cx.product().input())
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
                                .text_size(metrics.text_small())
                                .text_color(parts::subtle(cx))
                                .child("Search name, number or @user..."),
                        ),
                ),
            )
            // Scrollable Favourites & Recent
            .child(
                crate::ui::ScrollPane::new("calls-sidebar-scroll", metrics)
                    .surface(SurfaceRole::Sidebar)
                    .padding(SpacingScale::Zero)
                    .gap(SpacingScale::Zero)
                    .child(
                        div()
                            .w_full()
                            .px(metrics.space_xl())
                            .pt(metrics.space_sm())
                            .pb(metrics.space_xl())
                            .flex()
                            .flex_col()
                            .gap(metrics.space_md())
                            .child(
                                div()
                                    .text_size(metrics.text_body())
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child("Favourites"),
                            )
                            .child(
                                div()
                                    .id("calls-add-favourite")
                                    .w_full()
                                    .py(metrics.space_xs())
                                    .rounded(metrics.radius_md())
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.list_hover))
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_md())
                                    .on_click(move |_, window, cx| {
                                        fav_entity.update(cx, |app, cx| {
                                            app.set_destination(Destination::Chats, window, cx);
                                        });
                                    })
                                    .child(
                                        div()
                                            .size(layout.avatar_size() * 0.88)
                                            .rounded_full()
                                            .bg(theme.primary)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .flex_shrink_0()
                                            .child(
                                                Icon::new(ProductIcon::UserPlus)
                                                    .size(metrics.icon_small())
                                                    .text_color(theme.primary_foreground),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(metrics.text_body())
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .child("Add favourite"),
                                    ),
                            )
                            .child(
                                div()
                                    .pt(metrics.space_md())
                                    .text_size(metrics.text_body())
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child("Recent"),
                            )
                            .child(
                                div()
                                    .py(metrics.space_md())
                                    .text_size(metrics.text_small())
                                    .text_color(parts::subtle(cx))
                                    .child("Your recent voice and video calls will appear here."),
                            )
                            .child(
                                div()
                                    .pt(metrics.space_md())
                                    .border_t_1()
                                    .border_color(parts::border_subtle(cx))
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_xs())
                                    .text_size(metrics.text_micro())
                                    .text_color(parts::subtle(cx))
                                    .child(
                                        Icon::new(ProductIcon::Lock)
                                            .size(metrics.text_micro())
                                            .text_color(parts::subtle(cx)),
                                    )
                                    .child("Your personal calls are ")
                                    .child(
                                        div()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.primary)
                                            .child("end-to-end encrypted"),
                                    ),
                            ),
                    ),
            ),
    )
}

fn render_calls_empty_stage(
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let start_entity = entity.clone();
    let link_entity = entity.clone();
    let dial_entity = entity.clone();
    let sched_entity = entity;
    let action_circle = metrics.icon_button() * 1.4;
    let soft_circle = cx.product().input();

    let call_action = |id: &'static str,
                       icon: Icon,
                       label: &'static str,
                       primary: bool,
                       on_click: crate::ui::ClickHandler| {
        let bg = if primary { theme.primary } else { soft_circle };
        let fg = if primary {
            theme.primary_foreground
        } else {
            theme.foreground
        };
        let hover_bg = if primary {
            theme.primary_hover
        } else {
            theme.list_hover
        };
        div()
            .id(SharedString::from(id))
            .cursor_pointer()
            .flex()
            .flex_col()
            .items_center()
            .gap(metrics.space_sm())
            .on_click(move |_, window, cx| on_click(window, cx))
            .child(
                div()
                    .size(action_circle)
                    .rounded_full()
                    .bg(bg)
                    .hover(move |s| s.bg(hover_bg))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon.size(metrics.icon()).text_color(fg)),
            )
            .child(
                div()
                    .text_size(metrics.text_small())
                    .text_color(theme.foreground)
                    .child(label),
            )
    };

    div()
        .id("calls-empty-stage")
        .flex_1()
        .min_w(Pixels::ZERO)
        .h_full()
        .bg(theme.background)
        .flex()
        .flex_col()
        .items_center()
        .justify_between()
        .py(metrics.space_xxl())
        .px(metrics.space_xxxl())
        .child(div().h(metrics.space_lg()))
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(metrics.space_xxl())
                .child(
                    div()
                        .w(metrics.icon_button() * 12.5)
                        .max_w_full()
                        .px(metrics.space_xxl())
                        .py(metrics.space_xxl())
                        .rounded(metrics.radius_lg() * 1.4)
                        .bg(theme.popover)
                        .shadow_sm()
                        .flex()
                        .flex_col()
                        .items_center()
                        .text_center()
                        .gap(metrics.space_md())
                        .child(
                            div()
                                .w(metrics.icon_button() * 3.4)
                                .h(metrics.icon_button() * 2.1)
                                .rounded(metrics.radius_lg())
                                .bg(parts::primary_soft(cx))
                                .border_1()
                                .border_color(theme.border)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(ProductIcon::Phone)
                                        .size(metrics.icon() * 1.8)
                                        .text_color(theme.primary),
                                ),
                        )
                        .child(
                            div()
                                .pt(metrics.space_xs())
                                .text_size(metrics.text_heading() * 1.15)
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("Voice and video calling"),
                        )
                        .child(
                            div()
                                .text_size(metrics.text_body())
                                .text_color(parts::subtle(cx))
                                .child(
                                    "Share your screen, react with emoji and more, with up to 32 people.",
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_start()
                        .justify_center()
                        .gap(metrics.space_xl())
                        .child(call_action(
                            "calls-stage-start",
                            Icon::new(ProductIcon::Video),
                            "Start call",
                            true,
                            Box::new(move |window, cx| {
                                start_entity.update(cx, |app, cx| {
                                    app.open_new_chat(window, cx);
                                });
                            }),
                        ))
                        .child(call_action(
                            "calls-stage-link",
                            Icon::new(IconName::ExternalLink),
                            "New call link",
                            false,
                            Box::new(move |_window, _cx| {
                                let _ = &link_entity;
                            }),
                        ))
                        .child(call_action(
                            "calls-stage-dial",
                            Icon::new(ProductIcon::Grid),
                            "Call a number",
                            false,
                            Box::new(move |window, cx| {
                                dial_entity.update(cx, |app, cx| {
                                    app.open_new_chat(window, cx);
                                });
                            }),
                        ))
                        .child(call_action(
                            "calls-stage-schedule",
                            Icon::new(IconName::Calendar),
                            "Schedule call",
                            false,
                            Box::new(move |_window, _cx| {
                                let _ = &sched_entity;
                            }),
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(metrics.space_xs())
                .text_size(metrics.text_small())
                .text_color(parts::subtle(cx))
                .child(
                    Icon::new(ProductIcon::Lock)
                        .size(metrics.icon_small())
                        .text_color(parts::subtle(cx)),
                )
                .child("Your personal calls are end-to-end encrypted"),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext as _, TestAppContext};

    /// Info pages replace the timeline on the stage, so the
    /// conversation behind one is not visible; a page whose
    /// stage branch falls through leaves it drawn.
    #[gpui::test]
    fn an_info_page_hides_the_conversation_behind_it(cx: &mut TestAppContext) {
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(WhatsAppApp::new)
        });
        app.update(cx, |app, cx: &mut Context<WhatsAppApp>| {
            let jid = "5511999@s.whatsapp.net";
            assert!(!info_or_search_page_showing(app, Some(jid), cx));
            app.open_contact_info(jid.to_string(), "Ana".to_string(), cx);
            assert!(info_or_search_page_showing(app, Some(jid), cx));
            app.close_contact_info(cx);
            assert!(!info_or_search_page_showing(app, Some(jid), cx));
            // Group info without its chat loaded falls
            // through to the timeline in the stage.
            app.open_group_info("123@g.us".to_string(), cx);
            assert!(!info_or_search_page_showing(app, Some(jid), cx));
            app.close_group_info(cx);
            // Channel info on a non-channel selection too.
            app.open_channel_info(cx);
            assert!(!info_or_search_page_showing(app, Some(jid), cx));
            assert!(!info_or_search_page_showing(app, None, cx));
        });
    }
}
