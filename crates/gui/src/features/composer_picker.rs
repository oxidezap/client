//! The chat composer's emoji, sticker, and GIF popover.

use gpui::{SharedString, img};
use gpui_component::scroll::Scrollbar;
use gpui_component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _,
    button::{Button, ButtonVariants as _},
    popover::Popover,
};

use super::composer::InputAreaView;
use crate::retained_image::RetainedImage;
use crate::state::{InputAreaEvent, PickerItem, PickerRequest, PickerTab};
use crate::theme::ActiveProductTheme as _;
use crate::ui::{ProductIcon, parts, sticker};

use gpui::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, div,
    prelude::FluentBuilder as _,
};

impl InputAreaView {
    pub(crate) fn set_picker_items(
        &mut self,
        tab: PickerTab,
        items: Vec<PickerItem>,
        cx: &mut Context<Self>,
    ) {
        if self.picker_tab == tab {
            self.picker_status = None;
            self.picker_items = items;
            cx.notify();
        }
    }

    pub(crate) fn set_picker_status(
        &mut self,
        tab: PickerTab,
        status: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.picker_tab == tab {
            self.picker_status = status;
            cx.notify();
        }
    }

    pub(crate) fn has_picker_item(&self, request: &PickerRequest) -> bool {
        self.picker_items
            .iter()
            .any(|item| &item.request == request)
    }

    pub(super) fn close_picker(&mut self) {
        self.emoji_open = false;
        self.picker_items.clear();
        self.picker_status = None;
        self.picker_tab = PickerTab::Emoji;
    }

    pub(crate) fn drop_picker_item(&mut self, request: &PickerRequest, cx: &mut Context<Self>) {
        let before = self.picker_items.len();
        self.picker_items.retain(|item| &item.request != request);
        if self.picker_items.len() != before {
            cx.notify();
        }
    }

    pub(crate) fn set_picker_preview(
        &mut self,
        request: &PickerRequest,
        preview: RetainedImage,
        cx: &mut Context<Self>,
    ) {
        if let Some(item) = self
            .picker_items
            .iter_mut()
            .find(|item| &item.request == request)
        {
            item.preview = Some(preview);
            item.decode_as_sticker = true;
            cx.notify();
        }
    }

    pub(super) fn render_picker(
        &self,
        control: gpui::Pixels,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let composer = cx.entity();
        let closing = composer.clone();
        let emoji_picker = self.emoji_picker.clone();
        Popover::new("composer-emojis")
            .anchor(gpui::Anchor::BottomRight)
            .open(self.emoji_open)
            .track_focus(&self.emoji_picker.read(cx).focus_handle(cx))
            .trigger(
                parts::icon_button(
                    "emoji",
                    Icon::new(ProductIcon::Smile),
                    crate::tr!(EmojiStickersAndGifs),
                    control,
                )
                .disabled(self.edit_pending)
                .debug_selector(|| "emoji-trigger".into()),
            )
            .on_open_change(move |open: &bool, _, cx| {
                closing.update(cx, |view, cx| {
                    if *open && !view.edit_pending && !view.is_recording {
                        view.emoji_open = true;
                    } else {
                        view.close_picker();
                    }
                    cx.notify();
                });
            })
            .content(move |_, window, cx| {
                let popover = cx.entity();
                let view = composer.read(cx);
                let tab = view.picker_tab;
                let editing = view.editing;
                let items = view.picker_items.clone();
                let status = view.picker_status.clone();
                let metrics = cx.product().metrics;
                let viewport = window.viewport_size();
                let cell = metrics.icon_button();
                let width = (viewport.width * 0.4)
                    .clamp(cell * 12.0, cell * 30.0)
                    .min(viewport.width - metrics.space_xl());
                let height = (viewport.height * 0.62)
                    .max(cell * 9.0)
                    .min(viewport.height - metrics.space_xl());
                const EMOJI_ACROSS: usize = 11;
                let emoji_cell = width / EMOJI_ACROSS as f32;
                emoji_picker.update(cx, |picker, cx| {
                    if picker.fit(
                        EMOJI_ACROSS,
                        ((height - cell * 5.0) / emoji_cell).floor(),
                        emoji_cell,
                    ) {
                        cx.notify();
                    }
                });
                let scroll = window
                    .use_keyed_state(
                        SharedString::from(format!("picker-scroll-{}", tab.id())),
                        cx,
                        |_, _| gpui::ScrollHandle::new(),
                    )
                    .read(cx)
                    .clone();
                let columns = ((width / (cell * 4.0)).floor() as usize).clamp(3, 8);
                let title = match tab {
                    PickerTab::Emoji => None,
                    PickerTab::Stickers => Some(crate::tr!(RecentStickers)),
                    PickerTab::Favorites => Some(crate::tr!(StickerFavorites)),
                    PickerTab::Gifs => Some(crate::tr!(RecentGifs)),
                };
                let item_label = if tab == PickerTab::Gifs {
                    crate::tr!(Gif)
                } else {
                    crate::tr!(StickerText)
                };

                div()
                    .w(width)
                    .flex()
                    .flex_col()
                    .gap(metrics.space_sm())
                    .text_color(cx.theme().popover_foreground)
                    .child(
                        div()
                            .flex()
                            .gap(metrics.space_xs())
                            .pb(metrics.space_sm())
                            .border_b_1()
                            .border_color(parts::border_subtle(cx))
                            .children(
                                [
                                    PickerTab::Emoji,
                                    PickerTab::Stickers,
                                    PickerTab::Favorites,
                                    PickerTab::Gifs,
                                ]
                                .into_iter()
                                .map(|choice| {
                                    let composer = composer.clone();
                                    let selected = choice == tab;
                                    Button::new(choice.id())
                                        .debug_selector(move || choice.id().into())
                                        .ghost()
                                        .selected(selected)
                                        .disabled(editing && choice != PickerTab::Emoji)
                                        .rounded_full()
                                        .border_1()
                                        .when(selected, |el| {
                                            el.bg(parts::primary_soft(cx))
                                                .border_color(cx.theme().primary.opacity(0.50))
                                                .text_color(cx.theme().primary)
                                        })
                                        .when(!selected, |el| {
                                            el.bg(cx.theme().secondary)
                                                .border_color(parts::border_subtle(cx))
                                                .text_color(cx.theme().muted_foreground)
                                        })
                                        .label(choice.label())
                                        .on_click(move |_, _, cx| {
                                            composer.update(cx, |view, cx| {
                                                if view.picker_tab == choice {
                                                    return;
                                                }
                                                view.picker_tab = choice;
                                                view.picker_items.clear();
                                                view.picker_status = None;
                                                if choice != PickerTab::Emoji {
                                                    cx.emit(InputAreaEvent::LoadPickerMedia(
                                                        choice,
                                                    ));
                                                }
                                                cx.notify();
                                            });
                                        })
                                }),
                            ),
                    )
                    .children(title.map(|title| {
                        div()
                            .text_size(metrics.text_small())
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(cx.theme().muted_foreground)
                            .child(title)
                    }))
                    .child(if tab == PickerTab::Emoji {
                        emoji_picker.clone().into_any_element()
                    } else if items.is_empty() {
                        div()
                            .py(metrics.space_lg())
                            .text_size(metrics.text_secondary())
                            .text_color(cx.theme().muted_foreground)
                            .child(status.unwrap_or_else(|| {
                                match tab {
                                    PickerTab::Favorites => crate::tr!(NoStickerFavorites),
                                    PickerTab::Gifs => crate::tr!(NoRecentGifs),
                                    _ => crate::tr!(NoRecentStickers),
                                }
                                .to_owned()
                            }))
                            .into_any_element()
                    } else {
                        let edge =
                            ((width - metrics.space_lg()) / columns as f32) - metrics.space_xs();
                        let content = div()
                            .id("picker-media-grid")
                            .debug_selector(|| "picker-media-grid".into())
                            .h(height)
                            .overflow_y_scroll()
                            .track_scroll(&scroll)
                            .flex()
                            .flex_col()
                            .gap(metrics.space_xs())
                            .children(items.chunks(columns).map(|row| {
                                div()
                                    .flex()
                                    .flex_shrink_0()
                                    .gap(metrics.space_xs())
                                    .children(row.iter().map(|item| {
                                        let request = item.request.clone();
                                        let composer = composer.clone();
                                        let popover = popover.clone();
                                        let id: SharedString =
                                            format!("picker-{}", request.message_id).into();
                                        Button::new(id.clone())
                                            .debug_selector({
                                                let id = id.clone();
                                                move || id.to_string()
                                            })
                                            .ghost()
                                            .w(edge)
                                            .h(edge)
                                            .tooltip(format!("{item_label} · {}", item.description))
                                            .child(match &item.preview {
                                                Some(preview) if item.decode_as_sticker => {
                                                    sticker(id, preview.clone()).into_any_element()
                                                }
                                                Some(preview) => img(preview.source(false))
                                                    .w_full()
                                                    .h_full()
                                                    .object_fit(gpui::ObjectFit::Contain)
                                                    .into_any_element(),
                                                None => div().child(item_label).into_any_element(),
                                            })
                                            .on_click(move |_, window, cx| {
                                                popover.update(cx, |state, cx| {
                                                    state.dismiss(window, cx)
                                                });
                                                composer.update(cx, |_, cx| {
                                                    cx.emit(InputAreaEvent::SendPickerMedia(
                                                        request.clone(),
                                                    ));
                                                });
                                            })
                                    }))
                            }));
                        div()
                            .relative()
                            .child(content)
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .right_0()
                                    .bottom_0()
                                    .child(Scrollbar::vertical(&scroll)),
                            )
                            .into_any_element()
                    })
            })
    }
}
