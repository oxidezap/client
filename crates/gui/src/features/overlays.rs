//! Overlays, modals, forward picker, selection bar, and offline strip.

use gpui::{
    AnyElement, App, Entity, FocusHandle, ImageSource, InteractiveElement as _, IntoElement,
    ObjectFit, ParentElement as _, Pixels, SharedString, StatefulInteractiveElement as _,
    Styled as _, StyledImage as _, div, img, uniform_list,
};
use gpui_component::ActiveTheme as _;
use gpui_component::FocusTrapElement as _;
use gpui_component::Icon;
use gpui_component::input::{Input, InputState};
use oxidezap_core::OutgoingMedia;

use crate::state::{DeleteConfirmation, OfflineRecovery, PreviewFile, WhatsAppApp};
use crate::theme::{ActiveProductTheme as _, Metrics};
use crate::ui::{
    ActionButton, BannerStrip, Card, OverlayLayer, ProductIcon, RadiusRole, SpacingScale,
    SurfaceRole, TransitionKind, animate_layer, parts,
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
    metrics: Metrics,
    cx: &mut gpui::Context<WhatsAppApp>,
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
                    ActionButton::new(SharedString::from(format!("forward-to-{jid}")))
                        .ghost()
                        .label(name)
                        .disabled(
                            pending
                                || retry_target
                                    .as_deref()
                                    .is_some_and(|retry_target| retry_target != jid),
                        )
                        .size(row_height)
                        .on_click(move |_, _, cx| {
                            entity.update(cx, |app, cx| app.forward_to(&target, cx));
                        })
                })
                .collect::<Vec<_>>()
        }),
    );

    let panel = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(Pixels::ZERO)
        .min_h(Pixels::ZERO)
        .bg(cx.theme().sidebar)
        .p(metrics.space_xl())
        .gap(metrics.space_lg())
        .child(
            div()
                .text_size(metrics.text_title())
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(cx.theme().foreground)
                .child(crate::tr!(ForwardTo)),
        )
        .child(Input::new(&search).w_full().disabled(pending))
        .child(
            targets_list
                .flex_1()
                .min_h(Pixels::ZERO)
                .track_scroll(&scroll),
        )
        .child(
            div().flex().justify_end().child(
                ActionButton::new("forward-cancel")
                    .ghost()
                    .label(crate::tr!(Cancel))
                    .disabled(pending)
                    .on_click(move |_, _, cx| {
                        cancel.update(cx, |app, cx| app.cancel_forward(cx));
                    }),
            ),
        );

    animate_layer(
        "forward-picker-anim",
        TransitionKind::Overlay,
        metrics,
        panel,
    )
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
