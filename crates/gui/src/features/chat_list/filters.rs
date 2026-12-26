//! The All / Unread / Groups / Archived filter row via `ui::FilterBar`.

use gpui::{App, Entity, IntoElement, ParentElement as _, SharedString};

use crate::state::{ChatFilter, WhatsAppApp};
use crate::theme::Metrics;
use crate::ui::{FilterBar, SpacingScale, filter_chip};

pub fn render_filters(
    active: ChatFilter,
    unread_count: usize,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    FilterBar::new(metrics)
        .gap(SpacingScale::Sm)
        .children(ChatFilter::ALL.into_iter().map(|filter| {
            let count = (filter == ChatFilter::Unread).then_some(unread_count);
            let entity = entity.clone();
            filter_chip(
                SharedString::from(format!("filter-{}", filter.id())),
                filter.label(),
                count,
                filter == active,
                metrics,
                move |_, _window, cx| {
                    entity.update(cx, |app, cx| app.set_chat_filter(filter, cx));
                },
                cx,
            )
        }))
}
