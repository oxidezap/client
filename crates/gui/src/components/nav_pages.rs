//! Clean full-page shells for every navigation destination and the Media modal.
//!
//! Every page header renders clean title text only — no leading icon, no subtitle.

use gpui::{
    App, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Styled as _, div,
};

use crate::stores::{self, NavPage};
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::{Divider, Heading, Modal, Relevancy, Text, TextScale};

/// Render the full destination page corresponding to `page` beside the fixed `NavRail`.
pub fn render_full_page(page: NavPage, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;

    let (id, title) = match page {
        NavPage::Chats => ("page-chats", crate::tr!(Chats)),
        NavPage::Calls => ("page-calls", crate::tr!(Calls)),
        NavPage::Status => ("page-status", crate::tr!(Status)),
        NavPage::Channels => ("page-channels", crate::tr!(Channels)),
        NavPage::Communities => ("page-communities", crate::tr!(Communities)),
        NavPage::Archived => ("page-archived", crate::tr!(Archived)),
        NavPage::Profile => ("page-profile", crate::tr!(Profile)),
    };

    div()
        .id(id)
        .size_full()
        .bg(theme.surface)
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .child(
            div()
                .w_full()
                .px(metrics.space_xl())
                .py(metrics.space_lg())
                .flex()
                .items_center()
                .child(Heading::title(title)),
        )
        .child(Divider::new())
        .child(div().flex_1().min_h(Pixels::ZERO).w_full())
}

/// Render the Media destination as a centered deferred modal overlay above the active page.
pub fn render_media_modal(_cx: &App) -> impl IntoElement + use<> {
    Modal::new("media-modal", crate::tr!(Media))
        .subtitle(crate::tr!(MediaModalSubtitle))
        .on_close(|_, cx| {
            stores::nav(cx).update(cx, |n, cx| n.close_media_modal(cx));
        })
        .body(
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(
                    Text::new(crate::tr!(MediaModalSubtitle))
                        .scale(TextScale::Body)
                        .relevancy(Relevancy::Muted)
                        .centered(),
                ),
        )
}
