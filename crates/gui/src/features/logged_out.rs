//! Server-ended session view composed via `CenteredStage`.

use gpui::{App, Entity, IntoElement, ParentElement as _, Styled as _, div};
use gpui_component::ActiveTheme as _;
use gpui_component::{Icon, IconName};

use crate::state::WhatsAppApp;
use crate::theme::ActiveProductTheme as _;
use crate::ui::{ActionButton, Card, CenteredStage, RadiusRole, SpacingScale, SurfaceRole, parts};

pub fn render_logged_out_view(
    message: &str,
    entity: Entity<WhatsAppApp>,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = cx.product().metrics;
    let pair_entity = entity.clone();

    CenteredStage::new(metrics)
        .id("logged-out-screen")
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
                            Icon::new(IconName::CircleX),
                            metrics.avatar_call(),
                            metrics.icon(),
                            cx.theme().danger,
                            cx,
                        ))
                        .child(
                            parts::screen_message(
                                crate::tr!(SessionEnded),
                                message.to_string(),
                                cx,
                            )
                            .child(
                                div()
                                    .text_size(metrics.text_small())
                                    .text_color(parts::subtle(cx))
                                    .child(crate::tr!(OfflineHistoryGuidance)),
                            ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(metrics.space_lg())
                                .child(
                                    ActionButton::new("logged-out-offline")
                                        .primary()
                                        .label(crate::tr!(ReadLocalHistoryOffline))
                                        .on_click(move |_, _, cx| {
                                            entity.update(cx, |this, cx| this.work_offline(cx));
                                        }),
                                )
                                .child(
                                    ActionButton::new("logged-out-pair-again")
                                        .outline()
                                        .label(crate::tr!(PairAgain))
                                        .on_click(move |_, window, cx| {
                                            pair_entity.update(cx, |this, cx| {
                                                this.pair_again_retaining_history(window, cx)
                                            });
                                        }),
                                ),
                        ),
                ),
        )
}
