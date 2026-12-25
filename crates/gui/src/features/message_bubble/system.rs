//! System rows: call records, group changes, and the encryption notice.

use gpui::{
    App, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, SharedString,
    Styled as _, div, prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use gpui_component::Icon;
use oxidezap_core::{CallRecord, SystemNotice};

use crate::state::WhatsAppApp;
use crate::theme::Metrics;
use crate::ui::{ActionButton, Card, ProductIcon, RadiusRole, SpacingScale, SurfaceRole, parts};

pub fn render_call_record(
    record: CallRecord,
    peer_jid: String,
    message_id: String,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let is_missed = record.is_missed();
    let accent = if is_missed {
        cx.theme().danger
    } else {
        cx.theme().muted_foreground
    };

    div()
        .id(SharedString::from(format!("call-{message_id}")))
        .flex()
        .items_center()
        .gap(metrics.space_lg())
        .px(metrics.space_lg())
        .py(metrics.space_md())
        .rounded(metrics.radius_lg())
        .bg(cx.theme().popover)
        .border_1()
        .border_color(parts::border_subtle(cx))
        .child(
            Icon::new(if record.is_video {
                ProductIcon::Video
            } else {
                ProductIcon::Phone
            })
            .size(metrics.icon_small())
            .flex_shrink_0()
            .text_color(accent),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(metrics.text_secondary())
                        .text_color(cx.theme().foreground)
                        .child(crate::i18n::Language::current().call_title(&record)),
                )
                .child(
                    div()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_size(metrics.text_micro())
                        .text_color(accent)
                        .child(crate::i18n::Language::current().call_detail(&record)),
                ),
        )
        .when(is_missed, |el| {
            el.child(
                ActionButton::new(SharedString::from(format!("call-back-{message_id}")))
                    .ghost()
                    .small(true)
                    .icon(ProductIcon::Phone)
                    .tooltip(crate::tr!(CallBack))
                    .on_click(move |_, _window, cx| {
                        entity.update(cx, |app, cx| app.start_call(peer_jid.clone(), false, cx));
                    }),
            )
        })
}

pub fn render_notice(text: String, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    div()
        .px(metrics.space_lg())
        .py(metrics.space_sm())
        .rounded_full()
        .bg(cx.theme().popover)
        .border_1()
        .border_color(parts::border_subtle(cx))
        .text_size(metrics.text_small())
        .text_color(cx.theme().muted_foreground)
        .text_center()
        .max_w(metrics.call_card_width_wide())
        .child(text)
}

pub fn render_encryption_notice(metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    div()
        .max_w(metrics.call_card_width_wide())
        .rounded(metrics.radius_lg())
        .border_1()
        .border_color(parts::border_subtle(cx))
        .overflow_hidden()
        .child(
            Card::new(metrics)
                .surface(SurfaceRole::Elevated)
                .padding(SpacingScale::Md)
                .radius(RadiusRole::Lg)
                .bordered(false)
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(metrics.space_md())
                        .child(
                            Icon::new(ProductIcon::Lock)
                                .size(metrics.icon_small())
                                .flex_shrink_0()
                                .text_color(cx.theme().success),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(Pixels::ZERO)
                                .text_size(metrics.text_small())
                                .text_color(cx.theme().muted_foreground)
                                .child(crate::tr!(
                                    MessagesAreEndToEndEncryptedNobodyOutsideThisChatCanReadThem
                                )),
                        ),
                ),
        )
}

pub fn render_system_row(
    notice: &SystemNotice,
    peer_jid: String,
    message_id: String,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> gpui::AnyElement {
    match notice {
        SystemNotice::Call(record) => {
            render_call_record(*record, peer_jid, message_id, entity, metrics, cx)
                .into_any_element()
        }
        SystemNotice::GroupMembership(event) => render_notice(
            crate::i18n::Language::current().membership(event),
            metrics,
            cx,
        )
        .into_any_element(),
        SystemNotice::GroupChanged(text) => {
            render_notice(text.clone(), metrics, cx).into_any_element()
        }
    }
}
