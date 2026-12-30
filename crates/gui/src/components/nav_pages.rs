//! Account profile and media modal.

use gpui::{
    App, ClipboardItem, ImageSource, InteractiveElement as _, IntoElement, ObjectFit,
    ParentElement as _, Pixels, StatefulInteractiveElement as _, Styled as _, StyledImage as _,
    div, img, prelude::FluentBuilder as _, svg,
};

use crate::stores;
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::{Divider, Heading, IconButton, IconName, Modal, Relevancy, Text, TextScale};

fn account_phone(jid: &str) -> Option<String> {
    let user = jid.strip_suffix("@s.whatsapp.net")?.split(':').next()?;
    (!user.is_empty() && user.bytes().all(|b| b.is_ascii_digit()))
        .then(|| stores::chats::format_pn_jid(jid))
}

pub fn render_profile(photo: Option<ImageSource>, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let session = stores::session(cx);
    let account = session.read(cx).account();
    let name = account
        .and_then(|a| a.name.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let phone = account
        .and_then(|a| a.jid.as_deref())
        .and_then(account_phone);
    let missing = if account.is_some() {
        crate::tr!(Unavailable)
    } else {
        crate::tr!(Loading)
    };
    let field =
        |id: &'static str, icon: IconName, label: &'static str, value: Option<&str>| {
            let copy = value.map(str::to_owned);
            div()
                .debug_selector(move || id.to_owned())
                .w_full()
                .min_w(Pixels::ZERO)
                .flex()
                .items_center()
                .py(metrics.space_lg())
                .gap(metrics.space_lg())
                .child(
                    svg()
                        .path(icon.path())
                        .size(metrics.space_xl())
                        .flex_shrink_0()
                        .text_color(theme.muted_foreground),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(Pixels::ZERO)
                        .flex()
                        .flex_col()
                        .gap(metrics.space_xs())
                        .child(
                            Text::new(label)
                                .scale(TextScale::Meta)
                                .relevancy(Relevancy::Muted),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(metrics.text_body())
                                .text_color(theme.foreground)
                                .child(value.unwrap_or(missing).to_owned()),
                        ),
                )
                .when_some(copy, |row, text| {
                    row.child(IconButton::new(id, IconName::Copy).circular().on_click(
                        move |_, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                        },
                    ))
                })
        };
    div()
        .id("page-profile")
        .size_full()
        .min_w(Pixels::ZERO)
        .min_h(Pixels::ZERO)
        .bg(theme.surface)
        .flex()
        .flex_col()
        .child(
            div()
                .px(metrics.space_xl())
                .py(metrics.space_lg())
                .child(Heading::title(crate::tr!(Profile))),
        )
        .child(Divider::new())
        .child(
            div()
                .id("profile-scroll")
                .flex_1()
                .min_h(Pixels::ZERO)
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .items_center()
                .p(metrics.space_xl())
                .child(
                    div()
                        .w_full()
                        .max_w(metrics.reading_width())
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .justify_center()
                                .py(metrics.space_xxl())
                                .child(
                                    div()
                                        .size(metrics.avatar_call() * 2.)
                                        .rounded_full()
                                        .overflow_hidden()
                                        .bg(theme.inset)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(match photo {
                                            Some(src) => img(src)
                                                .size_full()
                                                .object_fit(ObjectFit::Cover)
                                                .into_any_element(),
                                            None => svg()
                                                .path(IconName::User.path())
                                                .size(metrics.avatar_call())
                                                .text_color(theme.muted_foreground)
                                                .into_any_element(),
                                        }),
                                ),
                        )
                        .child(field(
                            "profile-name",
                            IconName::User,
                            crate::tr!(Name),
                            name,
                        ))
                        .child(Divider::new())
                        .child(field(
                            "profile-phone",
                            IconName::Phone,
                            crate::tr!(PhoneNumber),
                            phone.as_deref(),
                        )),
                ),
        )
}

#[test]
fn profile_hides_device_suffixes_and_linked_ids() {
    assert_eq!(
        account_phone("15550100123:9@s.whatsapp.net"),
        account_phone("15550100123@s.whatsapp.net")
    );
    assert!(account_phone("15550100123@s.whatsapp.net").is_some());
    assert!(account_phone("123@lid").is_none());
    assert!(account_phone("name@s.whatsapp.net").is_none());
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
