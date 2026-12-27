//! One contact's status updates played back in the stage pane.

use std::sync::Arc;

use gpui::StyledImage as _;
use gpui::{
    Animation, AnimationExt as _, App, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, SharedString, StatefulInteractiveElement as _, Styled as _, div,
    img,
};
use gpui_component::ActiveTheme as _;
use gpui_component::IconName;
use gpui_component::input::{Input, InputState};
use oxidezap_core::ChatMessage;

use crate::features::viewer::CAPTION_LINES;
use crate::retained_image::RetainedImage;
use crate::state::WhatsAppApp;
use crate::theme::Metrics;
use crate::ui::{
    ActionButton, AvatarNode, EmptyState, MediaFrame, ProductIcon, RadiusRole, ResponsiveLayout,
    SurfaceRole, parts,
};
use crate::utils::format_status_time;

pub struct StatusViewProps {
    pub playback_revision: u64,
    pub video_progress: Option<f32>,
    pub reply_input: Option<Entity<InputState>>,
    pub can_reply: bool,
    pub author_jid: String,
    pub author_name: SharedString,
    pub message: ChatMessage,
    pub image: Option<RetainedImage>,
    pub frame: Option<Arc<gpui::RenderImage>>,
    pub index: usize,
    pub count: usize,
    pub is_loading: bool,
}

pub fn render_status_view(
    props: Option<StatusViewProps>,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = *layout.metrics();
    let base = if layout.is_mobile() {
        div().w_full()
    } else {
        div().flex_1().min_w(Pixels::ZERO)
    };

    let base = base.flex().flex_col().h_full().overflow_hidden();

    let Some(props) = props else {
        return base
            .bg(cx.theme().background)
            .justify_center()
            .items_center()
            .p(metrics.space_xxxl())
            .child(
                EmptyState::new(crate::tr!(Status))
                    .icon(ProductIcon::CircleDashed)
                    .description(crate::tr!(PickSomeoneOnTheLeftToSeeWhatTheyPosted)),
            );
    };

    let can_prev = props.index > 0;
    let can_next = props.index + 1 < props.count;
    let prev_entity = entity.clone();
    let next_entity = entity.clone();
    let close_entity = entity.clone();

    base.bg(parts::scrim(cx))
        .child(render_segments(&props, metrics, cx))
        .child(render_header(
            &props,
            close_entity,
            layout.avatar_size(),
            metrics,
            cx,
        ))
        .child(
            div()
                .flex_1()
                .min_h(Pixels::ZERO)
                .flex()
                .items_center()
                .justify_between()
                .gap(metrics.space_lg())
                .px(metrics.space_xl())
                .py(metrics.space_xxl())
                .child(step_button(
                    "status-prev",
                    IconName::ChevronLeft,
                    crate::tr!(PreviousUpdate),
                    can_prev,
                    metrics,
                    cx,
                    move |cx| {
                        prev_entity.update(cx, |app, cx| app.step_status(false, cx));
                    },
                ))
                .child(render_update(&props, metrics, cx))
                .child(step_button(
                    "status-next",
                    IconName::ChevronRight,
                    crate::tr!(NextUpdate),
                    can_next,
                    metrics,
                    cx,
                    move |cx| {
                        next_entity.update(cx, |app, cx| app.step_status(true, cx));
                    },
                )),
        )
        .children(props.reply_input.map(|input| {
            div()
                .flex()
                .items_center()
                .gap(metrics.space_lg())
                .px(metrics.space_xl())
                .py(metrics.space_lg())
                .bg(cx.theme().popover)
                .border_t_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .flex_1()
                        .min_w(Pixels::ZERO)
                        .child(Input::new(&input).w_full().disabled(!props.can_reply)),
                )
                .child(
                    ActionButton::new("send-status-reply")
                        .primary()
                        .label(crate::tr!(Send))
                        .disabled(!props.can_reply)
                        .on_click(move |_, window, cx| {
                            entity.update(cx, |app, cx| app.send_status_reply(&input, window, cx));
                        }),
                )
        }))
}

fn render_segments(
    props: &StatusViewProps,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let remaining = parts::on_scrim(cx).opacity(0.28);
    let watched = cx.theme().primary;

    div()
        .flex_shrink_0()
        .flex()
        .gap(metrics.space_xs())
        .px(metrics.space_xl())
        .py(metrics.space_md())
        .bg(cx.theme().popover)
        .children((0..props.count).map(|at| {
            let bar = div()
                .flex_1()
                .h(metrics.selection_bar_width())
                .rounded_full()
                .overflow_hidden()
                .bg(if at < props.index { watched } else { remaining });
            if at != props.index {
                return bar;
            }
            let fill = div().h_full().bg(watched);
            if let Some(progress) = props.video_progress {
                bar.child(fill.w(gpui::relative(progress)))
            } else {
                bar.child(fill.with_animation(
                    SharedString::from(format!("status-progress-{}", props.playback_revision)),
                    Animation::new(std::time::Duration::from_secs(5)),
                    |fill, progress| fill.w(gpui::relative(progress)),
                ))
            }
        }))
}

fn render_header(
    props: &StatusViewProps,
    close_entity: Entity<WhatsAppApp>,
    avatar: Pixels,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let when = format_status_time(&props.message.timestamp);
    let counter = format!("{} / {}", props.index + 1, props.count);

    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(metrics.space_lg())
        .px(metrics.space_xl())
        .py(metrics.space_md())
        .bg(cx.theme().popover)
        .text_color(cx.theme().popover_foreground)
        .border_b_1()
        .border_color(parts::border_subtle(cx))
        .child(
            AvatarNode::new(
                props.author_jid.clone(),
                &props.author_name,
                avatar - metrics.space_sm(),
            )
            .on(cx.theme().popover),
        )
        .child(
            parts::detail_stack()
                .gap(metrics.space_xxs())
                .child(
                    parts::one_line()
                        .text_size(metrics.text_body())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(cx.theme().popover_foreground)
                        .child(props.author_name.clone()),
                )
                .child(
                    div()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_size(metrics.text_meta())
                        .text_color(parts::subtle(cx))
                        .child(when),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .px(metrics.space_md())
                .py(metrics.space_xxs())
                .rounded_full()
                .bg(cx.theme().secondary)
                .border_1()
                .border_color(parts::border_subtle(cx))
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(metrics.text_meta())
                .text_color(cx.theme().muted_foreground)
                .child(counter),
        )
        .child(
            ActionButton::new("status-close")
                .ghost()
                .icon(IconName::Close)
                .tooltip(crate::tr!(Close))
                .on_click(move |_, _window, cx| {
                    close_entity.update(cx, |app, cx| app.close_status(cx));
                }),
        )
}

fn render_update(props: &StatusViewProps, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    let caption = props
        .message
        .media
        .as_ref()
        .and_then(|media| media.caption.clone())
        .filter(|caption| !caption.is_empty())
        .or_else(|| Some(props.message.content.clone()).filter(|text| !text.is_empty()));

    div()
        .flex_1()
        .min_w(Pixels::ZERO)
        .h_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(metrics.space_lg())
        .child(match (props.frame.clone(), props.image.clone()) {
            (Some(frame), _) => MediaFrame::new(
                SharedString::from(format!("status-video-{}", props.message.id)),
                metrics,
            )
            .surface(SurfaceRole::Scrim)
            .radius(RadiusRole::Lg)
            .already_settled(true)
            .child(
                img(crate::video::video_image(frame))
                    .max_w_full()
                    .max_h_full()
                    .object_fit(gpui::ObjectFit::Contain)
                    .rounded(metrics.radius_lg()),
            )
            .into_any_element(),
            (None, Some(image)) => MediaFrame::new(
                SharedString::from(format!("status-img-{}", props.message.id)),
                metrics,
            )
            .surface(SurfaceRole::Scrim)
            .radius(RadiusRole::Lg)
            .already_settled(true)
            .child(
                img(image.source(false))
                    .max_w_full()
                    .max_h_full()
                    .object_fit(gpui::ObjectFit::Contain)
                    .rounded(metrics.radius_lg()),
            )
            .into_any_element(),
            (None, None) => div()
                .id("status-text")
                .max_w(metrics.reading_width())
                .max_h(metrics.text_heading() * CAPTION_LINES)
                .overflow_y_scroll()
                .px(metrics.space_xxl())
                .py(metrics.space_xxxl())
                .rounded(metrics.radius_lg())
                .bg(cx.theme().popover)
                .border_1()
                .border_color(cx.theme().border)
                .text_size(metrics.text_heading())
                .text_color(cx.theme().popover_foreground)
                .child(caption.clone().unwrap_or_else(|| {
                    if props.is_loading {
                        crate::tr!(LoadingThisUpdate).to_string()
                    } else {
                        crate::tr!(ThisUpdateCannotBeShownHere).to_string()
                    }
                }))
                .into_any_element(),
        })
        .children(
            (props.image.is_some() || props.frame.is_some())
                .then_some(caption)
                .flatten()
                .map(|caption| {
                    div()
                        .id("status-caption")
                        .max_w(metrics.reading_width())
                        .flex_shrink_0()
                        .max_h(metrics.text_secondary() * CAPTION_LINES)
                        .overflow_y_scroll()
                        .text_size(metrics.text_secondary())
                        .text_color(parts::on_scrim(cx))
                        .child(caption)
                }),
        )
}

fn step_button<F: Fn(&mut App) + 'static>(
    id: &'static str,
    icon: IconName,
    tooltip: &'static str,
    enabled: bool,
    metrics: Metrics,
    cx: &App,
    on_click: F,
) -> impl IntoElement + use<F> {
    div()
        .rounded_full()
        .bg(cx.theme().popover)
        .border_1()
        .border_color(cx.theme().border)
        .shadow_lg()
        .p(metrics.space_xxs())
        .child(
            ActionButton::new(id)
                .ghost()
                .icon(icon)
                .tooltip(tooltip)
                .disabled(!enabled)
                .on_click(move |_, _window, cx| on_click(cx)),
        )
}
