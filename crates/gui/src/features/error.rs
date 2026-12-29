//! Connection failure and refusal views composed via `CenteredStage`.

use gpui::{
    App, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use gpui_component::{Icon, IconName};
use oxidezap_core::{Fault, Recovery};

use crate::state::WhatsAppApp;
use crate::theme::{ActiveProductTheme as _, Metrics};
use crate::ui::{
    ActionButton, Card, CenteredStage, ProductIcon, RadiusRole, SpacingScale, SurfaceRole, parts,
};

pub fn render_error_view(
    fault: &Fault,
    retry_in: Option<u64>,
    show_detail: bool,
    entity: Entity<WhatsAppApp>,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = cx.product().metrics;
    let retry_entity = entity.clone();
    let detail_entity = entity;
    let detail = fault.detail.clone();
    let (headline, body) = crate::i18n::Language::current().fault_labels(fault);

    CenteredStage::new(metrics)
        .id("error-screen")
        .surface(SurfaceRole::Sidebar)
        .padding(SpacingScale::Xxl)
        .gap(SpacingScale::Xxl)
        .child(
            Card::new(metrics)
                .surface(SurfaceRole::Elevated)
                .padding(SpacingScale::Xxl)
                .gap(SpacingScale::Xl)
                .radius(RadiusRole::Lg)
                .bordered(true)
                .elevated(true)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(metrics.space_xl())
                        .child(parts::hero_icon(
                            Icon::new(ProductIcon::WifiOff),
                            metrics.avatar_call(),
                            metrics.icon(),
                            cx.theme().warning,
                            cx,
                        ))
                        .child(parts::screen_message(headline, body, cx))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(metrics.space_lg())
                                .children((fault.recovery != Recovery::Nothing).then(|| {
                                    ActionButton::new("retry")
                                        .primary()
                                        .label(match retry_in {
                                            Some(secs) if secs > 0 => crate::tr!(retry_in, secs),
                                            _ => crate::tr!(RetryNow).to_string(),
                                        })
                                        .on_click(move |_, _, cx| {
                                            retry_entity
                                                .update(cx, |this, cx| this.retry_connection(cx));
                                        })
                                }))
                                .child({
                                    let entity = detail_entity.clone();
                                    ActionButton::new("work-offline")
                                        .outline()
                                        .label(crate::tr!(WorkOffline))
                                        .on_click(move |_, _, cx| {
                                            entity.update(cx, |this, cx| this.work_offline(cx));
                                        })
                                }),
                        ),
                ),
        )
        .child(render_detail(
            detail,
            show_detail,
            detail_entity,
            metrics,
            cx,
        ))
}

/// The technical cause, folded away.
fn render_detail(
    detail: String,
    is_open: bool,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let subtle = parts::subtle(cx);

    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(metrics.space_lg())
        .max_w(metrics.call_card_width_wide())
        .child(
            div()
                .id("error-detail-toggle")
                .flex()
                .items_center()
                .gap(metrics.space_sm())
                .cursor_pointer()
                .text_size(metrics.text_small())
                .text_color(subtle)
                .child(
                    Icon::new(if is_open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .size(metrics.icon_small()),
                )
                .child(if is_open {
                    crate::tr!(HideTechnicalDetail)
                } else {
                    crate::tr!(TechnicalDetail)
                })
                .on_click(move |_, _window, cx| {
                    entity.update(cx, |app, cx| app.toggle_error_detail(cx));
                }),
        )
        .when(is_open, |el| {
            el.child(
                Card::new(metrics)
                    .surface(SurfaceRole::Elevated)
                    .padding(SpacingScale::Lg)
                    .radius(RadiusRole::Md)
                    .bordered(true)
                    .child(
                        div()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_size(metrics.text_meta())
                            .line_height(metrics.line_height_meta())
                            .text_color(cx.theme().muted_foreground)
                            .child(detail),
                    ),
            )
        })
}

/// A refusal, which is an answer rather than an outage.
pub fn render_refused_view(
    reason: &str,
    show_detail: bool,
    entity: Entity<WhatsAppApp>,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = cx.product().metrics;
    let retry_entity = entity.clone();
    let detail = reason.to_string();

    CenteredStage::new(metrics)
        .id("refused-screen")
        .surface(SurfaceRole::Sidebar)
        .padding(SpacingScale::Xxl)
        .gap(SpacingScale::Xxl)
        .child(
            Card::new(metrics)
                .surface(SurfaceRole::Elevated)
                .padding(SpacingScale::Xxl)
                .gap(SpacingScale::Xl)
                .radius(RadiusRole::Lg)
                .bordered(true)
                .elevated(true)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(metrics.space_xl())
                        .child(parts::hero_icon(
                            Icon::new(IconName::Info),
                            metrics.avatar_call(),
                            metrics.icon(),
                            cx.theme().muted_foreground,
                            cx,
                        ))
                        .child(parts::screen_message(
                            crate::tr!(ThisWindowWonTOpenTheAccount),
                            detail.clone(),
                            cx,
                        ))
                        .child(
                            ActionButton::new("retry")
                                .primary()
                                .label(crate::tr!(TryAgain))
                                .on_click(move |_, _, cx| {
                                    retry_entity.update(cx, |this, cx| this.retry_connection(cx));
                                }),
                        ),
                ),
        )
        .child(render_detail(detail, show_detail, entity, metrics, cx))
}
