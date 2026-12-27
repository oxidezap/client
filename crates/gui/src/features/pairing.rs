//! Linking a phone: QR code, pair code, steps, and expiry bars via `CenteredStage`.

use std::sync::Arc;

use gpui::{
    App, Entity, Image, ImageFormat, ImageSource, IntoElement, ParentElement as _, Styled as _,
    div, img,
};
use gpui_component::ActiveTheme as _;
use oxidezap_core::{CachedQrCode, Issued, Lifetime};

use crate::state::WhatsAppApp;
use crate::theme::{ActiveProductTheme as _, Metrics};
use crate::ui::{
    ActionButton, BadgePill, Card, CenteredStage, RadiusRole, SpacingScale, SurfaceRole, parts,
};

pub fn render_pairing_view(
    qr_code: Option<&Issued<CachedQrCode>>,
    pair_code: Option<Issued<String>>,
    retained: Option<Entity<WhatsAppApp>>,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = cx.product().metrics;

    CenteredStage::new(metrics)
        .id("pairing-screen")
        .surface(SurfaceRole::Sidebar)
        .padding(SpacingScale::Xxl)
        .gap(SpacingScale::Xxl)
        .children(retained.map(|entity| {
            ActionButton::new("pairing-retained-history")
                .secondary()
                .label(crate::tr!(BackToRetainedHistory))
                .on_click(move |_, window, cx| {
                    entity.update(cx, |app, cx| app.open_retained_history(window, cx));
                })
        }))
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(metrics.space_md())
                .child(
                    div()
                        .text_size(metrics.text_title())
                        .font_weight(gpui::FontWeight::NORMAL)
                        .text_color(cx.theme().foreground)
                        .child(crate::tr!(LinkYourPhone)),
                )
                .child(
                    div()
                        .text_size(metrics.text_secondary())
                        .text_color(cx.theme().muted_foreground)
                        .child(crate::tr!(ThisDeviceStaysLinkedUntilYouUnlinkIt)),
                ),
        )
        .child(render_steps(metrics, cx))
        .child(
            Card::new(metrics)
                .surface(SurfaceRole::Elevated)
                .padding(SpacingScale::Xl)
                .gap(SpacingScale::Md)
                .radius(RadiusRole::Lg)
                .bordered(true)
                .elevated(true)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(metrics.space_md())
                        .child(render_qr(qr_code.map(|qr| &qr.value), metrics, cx))
                        .child(render_expiry(
                            qr_code.map(|qr| qr.life),
                            crate::tr!(CodeRefreshesIn),
                            metrics,
                            cx,
                        )),
                ),
        )
        .children(pair_code.map(|code| {
            Card::new(metrics)
                .surface(SurfaceRole::Elevated)
                .padding(SpacingScale::Xl)
                .gap(SpacingScale::Md)
                .radius(RadiusRole::Lg)
                .bordered(true)
                .elevated(true)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(metrics.space_md())
                        .child(render_pair_code(code.value, metrics, cx))
                        .child(render_expiry(
                            Some(code.life),
                            crate::tr!(CodeExpiresIn),
                            metrics,
                            cx,
                        )),
                )
        }))
}

fn render_steps(metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    let steps: [&str; 3] = [
        crate::tr!(OpenWhatsappOnYourPhone),
        crate::tr!(GoToSettingsLinkedDevices),
        crate::tr!(TapLinkADeviceAndScanThisCode),
    ];

    div()
        .flex()
        .flex_col()
        .gap(metrics.space_md())
        .children(steps.into_iter().enumerate().map(move |(ix, step)| {
            div()
                .flex()
                .items_center()
                .gap(metrics.space_lg())
                .child(
                    BadgePill::new((ix + 1).to_string(), metrics)
                        .tone(SurfaceRole::Secondary)
                        .mono(true)
                        .bordered(true),
                )
                .child(
                    div()
                        .text_size(metrics.text_secondary())
                        .text_color(cx.theme().muted_foreground)
                        .child(step),
                )
        }))
}

fn render_qr(
    qr_code: Option<&CachedQrCode>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let size = metrics.qr_size();

    div()
        .size(size)
        .p(metrics.space_lg())
        // QR quiet zone requires explicit white/black contrast regardless of theme.
        .bg(gpui::white())
        .border_1()
        .border_color(parts::border_subtle(cx))
        .rounded(metrics.radius_lg())
        .flex()
        .justify_center()
        .items_center()
        .child(match qr_code {
            Some(cached) => {
                let image = Image::from_bytes(ImageFormat::Png, cached.png_bytes.as_ref().clone());
                img(ImageSource::Image(Arc::new(image)))
                    .size_full()
                    .into_any_element()
            }
            None => div()
                .text_color(gpui::black())
                .text_size(metrics.text_small())
                .child(crate::tr!(WaitingForACode))
                .into_any_element(),
        })
}

fn render_pair_code(code: String, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    let subtle = parts::subtle(cx);

    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(metrics.space_md())
        .child(
            div()
                .text_size(metrics.text_small())
                .text_color(subtle)
                .child(crate::tr!(OrEnterThisCodeOnYourPhone)),
        )
        .child(div().flex().gap(metrics.space_md()).children(
            code.chars().filter(|c| !c.is_whitespace()).map(|ch| {
                div()
                    .px(metrics.space_lg())
                    .py(metrics.space_md())
                    .rounded(metrics.radius_md())
                    .bg(cx.theme().secondary)
                    .border_1()
                    .border_color(parts::border_subtle(cx))
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(metrics.text_heading())
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(cx.theme().foreground)
                    .child(ch.to_string())
            }),
        ))
}

fn render_expiry(
    life: Option<Lifetime>,
    verb: &'static str,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let (left, remaining) = life
        .map(|life| life.left_at(oxidezap_core::time::now_utc()))
        .unwrap_or((0, 0.0));
    let subtle = parts::subtle(cx);
    let colour = if remaining < 0.25 {
        cx.theme().warning
    } else {
        cx.theme().primary
    };

    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(metrics.space_md())
        .w(metrics.qr_size())
        .child(
            div()
                .w_full()
                .h(metrics.space_xs())
                .rounded_full()
                .bg(cx.theme().secondary)
                .child(
                    div()
                        .h_full()
                        .w(gpui::relative(remaining))
                        .rounded_full()
                        .bg(colour),
                ),
        )
        .child(
            div()
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(metrics.text_micro())
                .text_color(subtle)
                .child(if left > 0 {
                    format!("{verb} {left}s")
                } else {
                    crate::tr!(Refreshing).to_string()
                }),
        )
}
