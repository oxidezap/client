//! Overlays, modals, forward picker, selection bar, and offline strip.

use gpui::{
    AnyElement, App, Entity, FocusHandle, ImageSource, InteractiveElement as _, IntoElement,
    ObjectFit, ParentElement as _, Pixels, SharedString, StatefulInteractiveElement as _,
    Styled as _, StyledImage as _, div, img,
};
use gpui_component::ActiveTheme as _;
use gpui_component::Disableable as _;
use gpui_component::FocusTrapElement as _;
use gpui_component::Icon;
use gpui_component::IconName;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputState};
use oxidezap_core::OutgoingMedia;

use crate::state::{DeleteConfirmation, OfflineRecovery, PreviewFile, WhatsAppApp};
use crate::theme::{ActiveProductTheme as _, Metrics};
use crate::ui::{
    ActionButton, AvatarNode, BannerStrip, Card, OverlayLayer, ProductIcon, RadiusRole, ScrollPane,
    SpacingScale, SurfaceRole, TransitionKind, animate_layer, parts,
};

/// What the send-confirmation modal draws, borrowed for the frame.
pub struct PastePreviewProps<'a> {
    pub files: &'a [PreviewFile],
    pub caption: Option<&'a Entity<InputState>>,
    pub list_scroll: &'a gpui::ScrollHandle,
    pub app: Entity<WhatsAppApp>,
    pub can_send: bool,
    pub focus_handle: &'a FocusHandle,
    pub metrics: Metrics,
}

pub fn render_paste_preview(props: PastePreviewProps<'_>, cx: &App) -> impl IntoElement + use<> {
    let PastePreviewProps {
        files,
        caption,
        list_scroll,
        app,
        can_send,
        focus_handle,
        metrics,
    } = props;

    OverlayLayer::fullscreen(metrics)
        .id("paste-preview-layer")
        .scrim(false)
        .transition("paste-preview-anim", TransitionKind::Overlay)
        .child(
            div()
                .id("paste-preview")
                .debug_selector(|| "paste-preview".into())
                .track_focus(focus_handle)
                .size_full()
                .flex()
                .flex_col()
                .gap(metrics.space_xl())
                .p(metrics.space_xxl())
                .bg(parts::scrim(cx).opacity(0.92))
                .on_scroll(|_, _window, cx| cx.stop_propagation())
                .on_mouse_down(gpui::MouseButton::Left, |_, _window, cx| {
                    cx.stop_propagation();
                })
                .on_mouse_up(gpui::MouseButton::Left, |_, _window, cx| {
                    cx.stop_propagation();
                })
                .on_click(|_, _window, cx| cx.stop_propagation())
                .occlude()
                .child(
                    div()
                        .text_size(metrics.text_title())
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(parts::on_scrim(cx))
                        .child(title_for(files)),
                )
                .child(render_files(files, list_scroll, metrics, cx))
                .child(
                    Card::new(metrics)
                        .surface(SurfaceRole::Elevated)
                        .padding(SpacingScale::Lg)
                        .gap(SpacingScale::Md)
                        .radius(RadiusRole::Lg)
                        .bordered(true)
                        .elevated(true)
                        .children(caption.map(|caption| {
                            div()
                                .id("paste-preview-caption")
                                .debug_selector(|| "paste-preview-caption".into())
                                .child(Input::new(caption).w_full())
                        }))
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(metrics.space_lg())
                                .child(
                                    div()
                                        .id("paste-preview-cancel")
                                        .debug_selector(|| "paste-preview-cancel".into())
                                        .child(
                                            ActionButton::new("paste-preview-cancel-button")
                                                .secondary()
                                                .label(crate::tr!(Cancel))
                                                .on_click({
                                                    let app = app.clone();
                                                    move |_event, _window, cx| {
                                                        app.update(cx, |app, cx| {
                                                            app.cancel_paste_preview(cx);
                                                        });
                                                    }
                                                }),
                                        ),
                                )
                                .child(
                                    div()
                                        .id("paste-preview-send")
                                        .debug_selector(|| "paste-preview-send".into())
                                        .child(
                                            ActionButton::new("paste-preview-send-button")
                                                .primary()
                                                .label(crate::tr!(Send))
                                                .disabled(!can_send)
                                                .on_click(move |_event, _window, cx| {
                                                    app.update(cx, |app, cx| {
                                                        app.confirm_paste_preview(cx)
                                                    });
                                                }),
                                        ),
                                ),
                        ),
                )
                .focus_trap("paste-preview-trap", focus_handle),
        )
}

fn title_for(files: &[PreviewFile]) -> String {
    if files.len() > 1 {
        return crate::tr!(send_files, files.len());
    }
    match files.first().map(PreviewFile::kind) {
        Some(OutgoingMedia::Image) => crate::tr!(SendThisImage),
        Some(OutgoingMedia::Video) => crate::tr!(SendThisVideo),
        _ => crate::tr!(SendThisFile),
    }
    .to_string()
}

fn render_files(
    files: &[PreviewFile],
    list_scroll: &gpui::ScrollHandle,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    if let [only] = files
        && let Some(image) = only.image.clone()
    {
        return div()
            .id("paste-preview-image")
            .debug_selector(|| "paste-preview-image".into())
            .flex_1()
            .min_h(Pixels::ZERO)
            .flex()
            .items_center()
            .justify_center()
            .child(
                img(ImageSource::Image(image))
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            )
            .into_any_element();
    }

    div()
        .id("paste-preview-files")
        .debug_selector(|| "paste-preview-files".into())
        .flex_1()
        .min_h(Pixels::ZERO)
        .flex()
        .flex_col()
        .gap(metrics.space_md())
        .overflow_y_scroll()
        .track_scroll(list_scroll)
        .children(files.iter().map(|file| render_file_row(file, metrics, cx)))
        .into_any_element()
}

fn render_file_row(file: &PreviewFile, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    let icon = match file.kind() {
        OutgoingMedia::Image => ProductIcon::Image,
        OutgoingMedia::Video => ProductIcon::Video,
        OutgoingMedia::Document => ProductIcon::FileText,
    };
    Card::new(metrics)
        .surface(SurfaceRole::Elevated)
        .padding(SpacingScale::Lg)
        .gap(SpacingScale::Zero)
        .radius(RadiusRole::Lg)
        .bordered(true)
        .child(
            div()
                .flex()
                .items_center()
                .gap(metrics.space_lg())
                .child(
                    Icon::new(icon)
                        .size(metrics.icon_media())
                        .text_color(cx.theme().primary),
                )
                .child(
                    parts::detail_stack()
                        .gap(metrics.space_xxs())
                        .child(
                            parts::one_line()
                                .text_size(metrics.text_body())
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(cx.theme().popover_foreground)
                                .child(file.file.file_name.clone()),
                        )
                        .child(
                            div()
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_size(metrics.text_meta())
                                .text_color(cx.theme().muted_foreground)
                                .child(crate::utils::format_size(file.file.bytes.len() as u64)),
                        ),
                ),
        )
}

/// Deletion confirmation modal rendered via `OverlayLayer` + `Card`.
pub fn render_message_delete(
    confirmation: &DeleteConfirmation,
    app: Entity<WhatsAppApp>,
    focus: &FocusHandle,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = cx.product().metrics;
    let scope = if confirmation.for_everyone {
        crate::tr!(DeleteForEveryone)
    } else {
        crate::tr!(DeleteForMe)
    };
    let chat_name = &confirmation.chat_name;
    let preview = &confirmation.message_preview;
    let message_time = &confirmation.message_time;
    let cancel = app.clone();

    OverlayLayer::fullscreen(metrics)
        .id("message-delete-layer")
        .scrim(false)
        .transition("message-delete-anim", TransitionKind::Overlay)
        .child(
            div()
                .id("message-delete-modal")
                .debug_selector(|| "message-delete-modal".into())
                .track_focus(focus)
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p(metrics.space_xxl())
                .bg(parts::scrim(cx).opacity(0.92))
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div().w_full().max_w(metrics.bubble_max_width()).child(
                        Card::new(metrics)
                            .surface(SurfaceRole::Elevated)
                            .padding(SpacingScale::Xxl)
                            .gap(SpacingScale::Lg)
                            .radius(RadiusRole::Lg)
                            .bordered(true)
                            .elevated(true)
                            .child(
                                div()
                                    .id("message-delete-scope")
                                    .debug_selector(|| "message-delete-scope".into())
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_size(metrics.text_heading())
                                    .text_color(cx.theme().popover_foreground)
                                    .child(scope),
                            )
                            .child(
                                Card::new(metrics)
                                    .surface(SurfaceRole::Secondary)
                                    .padding(SpacingScale::Lg)
                                    .gap(SpacingScale::Xs)
                                    .radius(RadiusRole::Md)
                                    .bordered(true)
                                    .child(
                                        div()
                                            .id("message-delete-chat")
                                            .debug_selector(|| "message-delete-chat".into())
                                            .text_size(metrics.text_small())
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(cx.theme().muted_foreground)
                                            .child(crate::tr!(conversation, chat_name)),
                                    )
                                    .child(
                                        div()
                                            .id("message-delete-preview")
                                            .debug_selector(|| "message-delete-preview".into())
                                            .text_size(metrics.text_secondary())
                                            .text_color(cx.theme().foreground)
                                            .child(crate::tr!(message_preview, preview)),
                                    )
                                    .child(
                                        div()
                                            .id("message-delete-time")
                                            .debug_selector(|| "message-delete-time".into())
                                            .font_family(cx.theme().mono_font_family.clone())
                                            .text_size(metrics.text_meta())
                                            .text_color(parts::subtle(cx))
                                            .child(crate::tr!(message_time, message_time)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(metrics.text_small())
                                    .text_color(cx.theme().muted_foreground)
                                    .child(crate::tr!(ConfirmDeletionOfThisMessage)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .gap(metrics.space_md())
                                    .child(
                                        div()
                                            .id("message-delete-cancel")
                                            .debug_selector(|| "message-delete-cancel".into())
                                            .child(
                                                ActionButton::new("message-delete-cancel-button")
                                                    .secondary()
                                                    .label(crate::tr!(Cancel))
                                                    .on_click(move |_, _, cx| {
                                                        cancel.update(cx, |app, cx| {
                                                            app.cancel_message_delete(cx);
                                                        });
                                                    }),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id("message-delete-confirm")
                                            .debug_selector(|| "message-delete-confirm".into())
                                            .child(
                                                ActionButton::new("message-delete-confirm-button")
                                                    .danger()
                                                    .label(scope)
                                                    .on_click(move |_, _, cx| {
                                                        app.update(cx, |app, cx| {
                                                            app.confirm_message_delete(cx)
                                                        });
                                                    }),
                                            ),
                                    ),
                            ),
                    ),
                )
                .focus_trap("message-delete-trap", focus),
        )
}

/// Replaces the composer while messages are ticked: count, Forward, Cancel.
pub fn render_selection_bar(
    count: usize,
    entity: Entity<WhatsAppApp>,
    focus: &FocusHandle,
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
        .bg(cx.theme().sidebar)
        .border_t_1()
        .border_color(parts::border_subtle(cx))
        .child(
            ActionButton::new("selection-cancel")
                .ghost()
                .label(crate::tr!(Cancel))
                .on_click(move |_, _, cx| {
                    cancel.update(cx, |app, cx| app.cancel_selection(cx));
                }),
        )
        .child(
            div()
                .flex_1()
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(metrics.text_small())
                .text_color(cx.theme().muted_foreground)
                .child(crate::tr!(
                    selected_count,
                    count,
                    oxidezap_ipc::MAX_FORWARD_MESSAGES
                )),
        )
        .child(
            ActionButton::new("selection-forward")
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
pub fn render_forward_pick(
    app: &mut WhatsAppApp,
    entity: Entity<WhatsAppApp>,
    viewport: gpui::Size<Pixels>,
    metrics: Metrics,
    cx: &mut gpui::Context<WhatsAppApp>,
) -> impl IntoElement + use<> {
    use gpui::prelude::FluentBuilder as _;
    let pick = app.forward_pick().expect("the forward picker is open");
    let title = if pick.source.ends_with("@newsletter") {
        "Forward update to"
    } else {
        "Forward message to"
    };
    let query = pick.search.read(cx).value();
    let targets = app.forward_targets(&query);
    let search = pick.search.clone();
    let selected = pick.selected_targets.clone();
    let selected_count = selected.len();
    let pending = pick.pending;
    let cancel_entity = entity.clone();
    let backdrop_entity = entity.clone();
    let send_entity = entity.clone();
    let theme = cx.theme();
    let modal_w = Pixels::from((f32::from(viewport.width) * 0.90).clamp(360.0, 440.0));
    let modal_h = Pixels::from((f32::from(viewport.height) * 0.80).clamp(400.0, 620.0));
    let row_h = metrics.chat_row_height() * 0.86;
    let primary_fg = theme.primary_foreground;
    let border_col = theme.border;
    let primary_col = theme.primary;

    let rows = targets.into_iter().map(|target| {
        let is_selected = selected.contains(&target.jid);
        let row_entity = entity.clone();
        let row_jid = target.jid.clone();
        let avatar_source = target
            .avatar_key
            .as_deref()
            .and_then(crate::session::get_avatar_image);
        let has_sub = !target.subtitle.is_empty();
        let ground = theme.popover;

        div()
            .id(SharedString::from(format!("fwd-row-{}", target.jid)))
            .mx(metrics.space_md())
            .px(metrics.space_md())
            .py(metrics.space_sm())
            .min_h(row_h)
            .rounded(metrics.radius_md())
            .cursor_pointer()
            .when(is_selected, |el| el.bg(parts::primary_soft(cx)))
            .hover(|s| s.bg(theme.list_hover))
            .flex()
            .items_center()
            .gap(metrics.space_md())
            .on_click(move |_, _, cx| {
                row_entity.update(cx, |app, cx| app.toggle_forward_target(&row_jid, cx));
            })
            .child(
                div()
                    .size(gpui::px(18.0))
                    .flex_shrink_0()
                    .rounded(gpui::px(4.0))
                    .border_2()
                    .border_color(if is_selected { primary_col } else { border_col })
                    .when(is_selected, |el| el.bg(primary_col))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(is_selected, |el| {
                        el.child(
                            Icon::new(IconName::Check)
                                .size(gpui::px(12.0))
                                .text_color(primary_fg),
                        )
                    }),
            )
            .child(
                AvatarNode::new(
                    target.jid.clone(),
                    &target.name,
                    metrics.avatar_row() * 0.88,
                )
                .group(target.is_group)
                .image(avatar_source)
                .on(ground),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .flex()
                    .flex_col()
                    .gap(metrics.space_xxs())
                    .child(
                        parts::one_line()
                            .text_size(metrics.text_body())
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(target.name),
                    )
                    .when(has_sub, |el| {
                        el.child(
                            parts::one_line()
                                .text_size(metrics.text_meta())
                                .text_color(parts::subtle(cx))
                                .child(target.subtitle),
                        )
                    }),
            )
    });

    let modal_card = div()
        .id("forward-modal-card")
        .w(modal_w)
        .h(modal_h)
        .max_w_full()
        .max_h_full()
        .rounded(metrics.radius_lg())
        .bg(theme.popover)
        .border_1()
        .border_color(parts::border_subtle(cx))
        .shadow_lg()
        .overflow_hidden()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
        .flex()
        .flex_col()
        .child(
            div()
                .flex_shrink_0()
                .h(metrics.header_height())
                .px(metrics.space_xl())
                .flex()
                .items_center()
                .gap(metrics.space_md())
                .child(
                    parts::icon_button(
                        "forward-close-btn",
                        Icon::new(IconName::Close),
                        crate::tr!(Cancel),
                        metrics.icon_button(),
                    )
                    .rounded_full()
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        cancel_entity.update(cx, |app, cx| app.cancel_forward(cx));
                    }),
                )
                .child(
                    div()
                        .text_size(metrics.text_title())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(title),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .px(metrics.space_xl())
                .pb(metrics.space_md())
                .child(
                    div()
                        .h(metrics.search_field_height())
                        .w_full()
                        .px(metrics.space_md())
                        .rounded_full()
                        .bg(cx.product().input())
                        .border_1()
                        .border_color(theme.border)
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
                                .child(Input::new(&search).appearance(false).cleanable(true)),
                        ),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .px(metrics.space_xl())
                .pb(metrics.space_xs())
                .text_size(metrics.text_meta())
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(parts::subtle(cx))
                .child("Recent chats"),
        )
        .child(
            div()
                .flex_1()
                .min_h(Pixels::ZERO)
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .child(
                    ScrollPane::new("forward-targets-scroll", metrics)
                        .surface(SurfaceRole::Background)
                        .padding(SpacingScale::Zero)
                        .gap(SpacingScale::Zero)
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .flex_col()
                                .gap(metrics.space_xxs())
                                .pb(metrics.space_md())
                                .children(rows),
                        ),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .w_full()
                .px(metrics.space_xl())
                .py(metrics.space_md())
                .border_t_1()
                .border_color(parts::border_subtle(cx))
                .bg(theme.sidebar)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(metrics.text_small())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(if selected_count > 0 {
                            theme.foreground
                        } else {
                            parts::subtle(cx)
                        })
                        .child(if selected_count > 0 {
                            format!("{selected_count} selected")
                        } else {
                            "Select chats".to_string()
                        }),
                )
                .child(
                    Button::new("forward-send-btn")
                        .primary()
                        .rounded_full()
                        .disabled(selected_count == 0 || pending)
                        .label(if pending { "Sending..." } else { "Forward" })
                        .on_click(move |_, _, cx| {
                            send_entity.update(cx, |app, cx| {
                                app.confirm_forward_selected(cx);
                            });
                        }),
                ),
        );

    div()
        .id("forward-modal-backdrop")
        .occlude()
        .absolute()
        .inset_0()
        .bg(parts::scrim(cx).opacity(0.45))
        .flex()
        .items_center()
        .justify_center()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            backdrop_entity.update(cx, |app, cx| app.cancel_forward(cx));
        })
        .child(animate_layer(
            "forward-picker-anim",
            TransitionKind::Overlay,
            metrics,
            modal_card,
        ))
}

/// WhatsApp Desktop–style Sticker pack info modal.
pub fn render_sticker_pack_info_modal(
    modal: &crate::state::StickerPackInfoModal,
    entity: Entity<WhatsAppApp>,
    viewport: gpui::Size<Pixels>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    use gpui::prelude::FluentBuilder as _;
    let theme = cx.theme();
    let modal_w = Pixels::from((f32::from(viewport.width) * 0.60).clamp(380.0, 560.0));
    let modal_h = Pixels::from((f32::from(viewport.height) * 0.68).clamp(360.0, 520.0));
    let close_entity = entity.clone();
    let backdrop_entity = entity.clone();
    let share_entity = entity;
    let share_jid = modal.chat_jid.clone();
    let share_msg_id = modal.message_id.clone();
    let subtitle = if modal.pack.publisher.trim().is_empty() {
        format!("{} stickers", modal.pack.sticker_count)
    } else {
        format!(
            "Created by {} · {} stickers",
            modal.pack.publisher, modal.pack.sticker_count
        )
    };
    let tiles_count = (modal.pack.sticker_count as usize).clamp(1, 12);
    let cover = modal.cover.clone();

    let card = div()
        .id("sticker-pack-info-card")
        .w(modal_w)
        .h(modal_h)
        .max_w_full()
        .max_h_full()
        .rounded(metrics.radius_lg())
        .bg(theme.popover)
        .border_1()
        .border_color(parts::border_subtle(cx))
        .shadow_lg()
        .overflow_hidden()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
        .flex()
        .flex_col()
        .child(
            div()
                .flex_shrink_0()
                .h(metrics.header_height())
                .px(metrics.space_xl())
                .flex()
                .items_center()
                .gap(metrics.space_md())
                .child(
                    div()
                        .id("sticker-pack-back")
                        .size(metrics.icon_button())
                        .rounded_full()
                        .border_1()
                        .border_color(theme.primary)
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .hover(|s| s.bg(theme.list_hover))
                        .on_click(move |_, _, cx| {
                            close_entity.update(cx, |app, cx| app.close_sticker_pack_info(cx));
                        })
                        .child(
                            Icon::new(IconName::ArrowLeft)
                                .size(metrics.icon_small())
                                .text_color(theme.foreground),
                        ),
                )
                .child(
                    div()
                        .text_size(metrics.text_title())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("Sticker pack info"),
                ),
        )
        .child(
            ScrollPane::new("sticker-pack-info-scroll", metrics)
                .surface(SurfaceRole::Background)
                .padding(SpacingScale::Zero)
                .gap(SpacingScale::Zero)
                .child(
                    div()
                        .w_full()
                        .px(metrics.space_xl())
                        .py(metrics.space_md())
                        .flex()
                        .flex_col()
                        .gap(metrics.space_md())
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(gpui::px(2.0))
                                .child(
                                    div()
                                        .text_size(metrics.text_title())
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child(modal.pack.name.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(metrics.text_small())
                                        .text_color(parts::subtle(cx))
                                        .child(subtitle),
                                ),
                        )
                        .when_some(modal.pack.description.clone(), |el, desc| {
                            el.child(
                                div()
                                    .text_size(metrics.text_small())
                                    .text_color(theme.muted_foreground)
                                    .child(desc),
                            )
                        })
                        .child(div().flex().flex_wrap().gap(metrics.space_md()).children(
                            (0..tiles_count).map(|ix| {
                                div()
                                    .size(gpui::px(84.0))
                                    .rounded(metrics.radius_md())
                                    .bg(theme.secondary)
                                    .overflow_hidden()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(if ix == 0 && cover.is_some() {
                                        img(cover.as_ref().unwrap().source(false))
                                            .size_full()
                                            .object_fit(ObjectFit::Cover)
                                            .into_any_element()
                                    } else {
                                        Icon::new(ProductIcon::Sticker)
                                            .size(metrics.icon() * 1.6)
                                            .text_color(parts::subtle(cx))
                                            .into_any_element()
                                    })
                            }),
                        )),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .py(metrics.space_lg())
                .border_t_1()
                .border_color(parts::border_subtle(cx))
                .flex()
                .justify_center()
                .child(
                    div()
                        .id("sticker-pack-share-btn")
                        .px(metrics.space_xl())
                        .py(metrics.space_sm())
                        .rounded_full()
                        .bg(parts::primary_soft(cx))
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.list_hover))
                        .flex()
                        .items_center()
                        .gap(metrics.space_sm())
                        .on_click(move |_, window, cx| {
                            share_entity.update(cx, |app, cx| {
                                app.close_sticker_pack_info(cx);
                                app.begin_forward_from(
                                    share_jid.clone(),
                                    vec![share_msg_id.clone()],
                                    window,
                                    cx,
                                );
                            });
                        })
                        .child(
                            Icon::new(ProductIcon::Forward)
                                .size(metrics.icon_small())
                                .text_color(theme.foreground),
                        )
                        .child(
                            div()
                                .text_size(metrics.text_small())
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("Share this pack"),
                        ),
                ),
        );

    div()
        .id("sticker-pack-info-backdrop")
        .occlude()
        .absolute()
        .inset_0()
        .bg(parts::scrim(cx).opacity(0.45))
        .flex()
        .items_center()
        .justify_center()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            backdrop_entity.update(cx, |app, cx| app.close_sticker_pack_info(cx));
        })
        .child(animate_layer(
            "sticker-pack-info-anim",
            TransitionKind::Overlay,
            metrics,
            card,
        ))
}

/// Read-only offline strip replacing the composer or pinned beneath the shell.
pub fn render_offline_strip(
    entity: Entity<WhatsAppApp>,
    recovery: OfflineRecovery,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let terminal = matches!(recovery, OfflineRecovery::PairAgain);

    BannerStrip::new(metrics)
        .tone(SurfaceRole::Secondary)
        .bordered(true)
        .leading(
            Icon::new(ProductIcon::WifiOff)
                .size(metrics.icon_small())
                .text_color(cx.theme().muted_foreground),
        )
        .child(
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .text_size(metrics.text_small())
                .text_color(cx.theme().muted_foreground)
                .child(if terminal {
                    crate::tr!(LoggedOutOnlyMessagesAndMediaStoredLocallyAreAvailable)
                } else {
                    crate::tr!(OfflineYourMessagesStayReadableReconnectToSend)
                }),
        )
        .trailing(
            ActionButton::new("reconnect")
                .ghost()
                .label(if terminal {
                    crate::tr!(SessionOptions)
                } else {
                    crate::tr!(Reconnect)
                })
                .on_click(move |_, _window, cx| {
                    entity.update(cx, |app, cx| app.retry_whatsapp_connection(cx));
                }),
        )
}
