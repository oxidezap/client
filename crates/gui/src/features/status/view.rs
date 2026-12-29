//! WhatsApp Desktop–style status viewer: dark backdrop, floating arrows/close,
//! and centered tall portrait card with top segmented bars, real avatar header,
//! full-bleed emerald text or media canvas, and bottom views/reshare or reply bar.

use std::sync::Arc;

use gpui::StyledImage as _;
use gpui::{
    Animation, AnimationExt as _, App, Entity, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, SharedString, StatefulInteractiveElement as _, Styled as _, div,
    img, prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{Input, InputState};
use gpui_component::{Icon, IconName};
use oxidezap_core::ChatMessage;

use crate::features::viewer::CAPTION_LINES;
use crate::retained_image::RetainedImage;
use crate::state::WhatsAppApp;
use crate::theme::{ActiveProductTheme as _, Metrics};
use crate::ui::{
    ActionButton, AvatarNode, MediaFrame, ProductIcon, RadiusRole, ResponsiveLayout, SurfaceRole,
    parts,
};
use crate::utils::format_status_time;

pub struct StatusViewProps {
    pub playback_revision: u64,
    pub video_progress: Option<f32>,
    pub reply_input: Option<Entity<InputState>>,
    pub can_reply: bool,
    pub author_jid: String,
    pub author_name: SharedString,
    pub author_avatar_key: Option<String>,
    pub is_channel: bool,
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

    let base = base.relative().flex().flex_col().h_full().overflow_hidden();

    let Some(props) = props else {
        let text_entity = entity.clone();
        let media_entity = entity;
        let theme = cx.theme();
        let icon_btn_size = metrics.icon_button() * 1.38;
        let surface = cx.product().input();

        return base
            .bg(theme.background)
            .justify_center()
            .items_center()
            .p(metrics.space_xxxl())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .text_center()
                    .max_w(metrics.call_card_width_wide())
                    .gap(metrics.space_lg())
                    .child(
                        Icon::new(ProductIcon::CircleDashed)
                            .size(metrics.icon_button() * 1.9)
                            .text_color(parts::faint(cx)),
                    )
                    .child(
                        div()
                            .text_size(metrics.text_heading() * 1.3)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child("Share statuses"),
                    )
                    .child(
                        div()
                            .text_size(metrics.text_body())
                            .text_color(parts::subtle(cx))
                            .child("Share photos, videos and text that disappear after 24 hours."),
                    )
                    .child(
                        div()
                            .pt(metrics.space_md())
                            .flex()
                            .items_start()
                            .justify_center()
                            .gap(metrics.space_xxl())
                            .child(
                                div()
                                    .id("status-empty-text")
                                    .cursor_pointer()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap(metrics.space_sm())
                                    .on_click(move |_, window, cx| {
                                        text_entity.update(cx, |app, cx| {
                                            app.begin_status_post(window, cx);
                                        });
                                    })
                                    .child(
                                        div()
                                            .size(icon_btn_size)
                                            .rounded_full()
                                            .bg(surface)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .hover(|s| s.bg(theme.list_hover))
                                            .child(
                                                Icon::new(ProductIcon::Edit)
                                                    .size(metrics.icon())
                                                    .text_color(theme.foreground),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(metrics.text_small())
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .child("Text status"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("status-empty-media")
                                    .cursor_pointer()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap(metrics.space_sm())
                                    .on_click(move |_, window, cx| {
                                        media_entity.update(cx, |app, cx| {
                                            app.begin_status_post(window, cx);
                                            app.choose_status_media(cx);
                                        });
                                    })
                                    .child(
                                        div()
                                            .size(icon_btn_size)
                                            .rounded_full()
                                            .bg(surface)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .hover(|s| s.bg(theme.list_hover))
                                            .child(
                                                Icon::new(ProductIcon::Image)
                                                    .size(metrics.icon())
                                                    .text_color(theme.foreground),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(metrics.text_small())
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .child("Photo and video"),
                                    ),
                            ),
                    ),
            );
    };

    let can_prev = props.index > 0;
    let can_next = props.index + 1 < props.count;
    let prev_entity = entity.clone();
    let next_entity = entity.clone();
    let close_entity = entity.clone();
    let viewport = layout.viewport();
    let card_h_f = (f32::from(viewport.height) * 0.90).clamp(420.0, 780.0);
    let card_w_f = (card_h_f * 0.56).clamp(320.0, 460.0);
    let card_w = Pixels::from(card_w_f);
    let card_h = Pixels::from(card_h_f);
    let scrim = parts::scrim(cx);
    let on_scrim = parts::on_scrim(cx);

    let has_media = props.image.is_some() || props.frame.is_some();
    let card_bg = if has_media { scrim } else { cx.theme().primary };

    let card_inner = div()
        .relative()
        .w(card_w)
        .h(card_h)
        .max_w_full()
        .max_h_full()
        .rounded(metrics.radius_lg() * 1.15)
        .overflow_hidden()
        .shadow_lg()
        .bg(card_bg)
        .flex()
        .flex_col()
        .child(render_card_content(&props, metrics, cx))
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .pt(metrics.space_md())
                .px(metrics.space_md())
                .pb(metrics.space_xl())
                .bg(scrim.opacity(if has_media { 0.36 } else { 0.14 }))
                .flex()
                .flex_col()
                .gap(metrics.space_sm())
                .child(render_segments(&props, cx))
                .child(render_card_header(
                    &props,
                    layout.avatar_size(),
                    metrics,
                    cx,
                )),
        )
        .child(render_card_footer(&props, entity, metrics, cx));

    base.bg(scrim.opacity(0.90))
        .items_center()
        .justify_center()
        .child(
            div()
                .id("status-close-float")
                .absolute()
                .top(metrics.space_lg())
                .right(metrics.space_lg())
                .size(metrics.icon_button())
                .rounded_full()
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .hover(|s| s.bg(on_scrim.opacity(0.14)))
                .on_click(move |_, _, cx| {
                    close_entity.update(cx, |app, cx| app.close_status(cx));
                })
                .child(
                    Icon::new(IconName::Close)
                        .size(metrics.icon() * 1.1)
                        .text_color(on_scrim),
                ),
        )
        .child(
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_between()
                .px(metrics.space_xl())
                .py(metrics.space_lg())
                .gap(metrics.space_lg())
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
                .child(card_inner)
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
}

fn render_segments(props: &StatusViewProps, cx: &App) -> impl IntoElement + use<> {
    let metrics = cx.product().metrics;
    let on_scrim = parts::on_scrim(cx);
    let remaining = on_scrim.opacity(0.32);

    div()
        .w_full()
        .flex()
        .gap(metrics.space_xs())
        .children((0..props.count).map(|at| {
            let bar = div()
                .flex_1()
                .h(metrics.bar())
                .rounded_full()
                .overflow_hidden()
                .bg(if at < props.index {
                    on_scrim
                } else {
                    remaining
                });
            if at != props.index {
                return bar;
            }
            let fill = div().h_full().bg(on_scrim);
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

fn render_card_header(
    props: &StatusViewProps,
    avatar: Pixels,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let on_scrim = parts::on_scrim(cx);
    let when = format_status_time(&props.message.timestamp);
    let subtitle = if props.is_channel {
        format!("{when} · Channel status")
    } else {
        when
    };
    let avatar_src = props
        .author_avatar_key
        .as_deref()
        .and_then(crate::session::get_avatar_image);
    let display_name: SharedString = if props.author_jid.is_empty() {
        "My status".into()
    } else {
        props.author_name.clone()
    };

    div()
        .w_full()
        .flex()
        .items_center()
        .gap(metrics.space_md())
        .child(
            AvatarNode::new(
                props.author_jid.clone(),
                &display_name,
                avatar - metrics.space_sm(),
            )
            .image(avatar_src)
            .on(parts::scrim(cx)),
        )
        .child(
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .flex()
                .flex_col()
                .gap(metrics.hairline())
                .child(
                    parts::one_line()
                        .text_size(metrics.text_body())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(on_scrim)
                        .child(display_name),
                )
                .child(
                    parts::one_line()
                        .text_size(metrics.text_meta())
                        .text_color(on_scrim.opacity(0.85))
                        .child(subtitle),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .px(metrics.space_sm())
                .py(metrics.space_xxs())
                .rounded_full()
                .bg(parts::scrim(cx).opacity(0.32))
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(metrics.text_micro())
                .text_color(on_scrim)
                .child(format!("{} / {}", props.index + 1, props.count)),
        )
}

fn render_card_content(
    props: &StatusViewProps,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let on_scrim = parts::on_scrim(cx);
    let caption = props
        .message
        .media
        .as_ref()
        .and_then(|media| media.caption.clone())
        .filter(|caption| !caption.is_empty())
        .or_else(|| Some(props.message.content.clone()).filter(|text| !text.is_empty()));

    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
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
                    .size_full()
                    .object_fit(gpui::ObjectFit::Contain),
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
                    .size_full()
                    .object_fit(gpui::ObjectFit::Contain),
            )
            .into_any_element(),
            (None, None) => div()
                .id("status-text")
                .w_full()
                .px(metrics.space_xxl())
                .py(metrics.space_xxxl())
                .flex()
                .items_center()
                .justify_center()
                .text_center()
                .text_size(metrics.text_display())
                .line_height(metrics.line_height_display())
                .font_weight(FontWeight::MEDIUM)
                .text_color(on_scrim)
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
                        .absolute()
                        .bottom(metrics.avatar_call())
                        .left(metrics.space_lg())
                        .right(metrics.space_lg())
                        .max_h(metrics.text_secondary() * CAPTION_LINES)
                        .overflow_y_scroll()
                        .px(metrics.space_md())
                        .py(metrics.space_xs())
                        .rounded(metrics.radius_md())
                        .bg(parts::scrim(cx).opacity(0.5))
                        .text_center()
                        .text_size(metrics.text_secondary())
                        .text_color(on_scrim)
                        .child(caption)
                }),
        )
}

fn render_card_footer(
    props: &StatusViewProps,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let on_scrim = parts::on_scrim(cx);
    let scrim = parts::scrim(cx);

    if props.is_channel || props.message.is_from_me {
        let views = props.message.views_count.unwrap_or(0);
        let fwd_entity = entity;
        let fwd_jid = if props.is_channel {
            props.author_jid.clone()
        } else {
            oxidezap_core::STATUS_BROADCAST_JID.to_string()
        };
        let fwd_id = props.message.id.clone();

        return div()
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .px(metrics.space_lg())
            .pb(metrics.space_md())
            .pt(metrics.space_xl())
            .flex()
            .items_center()
            .justify_between()
            .child(div().size(metrics.icon_button()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(metrics.space_xs())
                    .text_size(metrics.text_small())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(on_scrim)
                    .child(
                        Icon::new(IconName::Eye)
                            .size(metrics.icon_small())
                            .text_color(on_scrim),
                    )
                    .child(views.to_string()),
            )
            .child(
                div()
                    .id("status-reshare-btn")
                    .size(metrics.icon_button())
                    .rounded_full()
                    .bg(scrim.opacity(0.32))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(scrim.opacity(0.5)))
                    .on_click(move |_, window, cx| {
                        fwd_entity.update(cx, |app, cx| {
                            app.begin_forward_from(
                                fwd_jid.clone(),
                                vec![fwd_id.clone()],
                                window,
                                cx,
                            );
                        });
                    })
                    .child(
                        Icon::new(ProductIcon::Forward)
                            .size(metrics.icon_small())
                            .text_color(on_scrim),
                    ),
            )
            .into_any_element();
    }

    if let Some(input) = props.reply_input.clone() {
        return div()
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .px(metrics.space_md())
            .pb(metrics.space_md())
            .pt(metrics.space_lg())
            .bg(scrim.opacity(0.35))
            .flex()
            .items_center()
            .gap(metrics.space_sm())
            .child(
                div()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .px(metrics.space_md())
                    .py(metrics.space_xs())
                    .rounded_full()
                    .bg(cx.theme().popover)
                    .child(
                        Input::new(&input)
                            .appearance(false)
                            .disabled(!props.can_reply),
                    ),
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
            .into_any_element();
    }

    div().into_any_element()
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
    let on_scrim = parts::on_scrim(cx);
    div()
        .id(id)
        .size(metrics.icon_button())
        .rounded_full()
        .bg(parts::scrim(cx).opacity(0.5))
        .border_1()
        .border_color(on_scrim.opacity(0.16))
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(|s| s.bg(parts::scrim(cx).opacity(0.75)))
                .on_click(move |_, _, cx| on_click(cx))
        })
        .when(!enabled, |el| el.opacity(0.32))
        .tooltip(move |window, cx| parts::smart_tooltip(tooltip, window, cx))
        .flex()
        .items_center()
        .justify_center()
        .child(Icon::new(icon).size(metrics.icon()).text_color(on_scrim))
}
