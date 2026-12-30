//! WhatsApp-style floating Emoji / GIF / Sticker picker popover anchored above the composer.

use std::rc::Rc;

use gpui::{
    App, Entity, FontWeight, InteractiveElement as _, IntoElement, MouseButton, ObjectFit,
    ParentElement as _, Pixels, ScrollHandle, SharedString, Size, StatefulInteractiveElement as _,
    Styled as _, StyledImage as _, Window, div, img, prelude::FluentBuilder as _, svg,
};
use oxidezap_core::PickerSticker;

use crate::stores::stickers::LibraryState;
use crate::stores::{self, LayoutMode};
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::{IconName, TextInput, TextInputState};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PickerTab {
    #[default]
    Emoji,
    Gif,
    Stickers,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EmojiCategory {
    #[default]
    Smileys,
    Nature,
    Food,
    Activity,
    Travel,
    Objects,
    Symbols,
    Flags,
}

impl EmojiCategory {
    pub const ALL: [Self; 8] = [
        Self::Smileys,
        Self::Nature,
        Self::Food,
        Self::Activity,
        Self::Travel,
        Self::Objects,
        Self::Symbols,
        Self::Flags,
    ];

    pub const fn icon(self) -> IconName {
        match self {
            Self::Smileys => IconName::Smile,
            Self::Nature => IconName::Sun,
            Self::Food => IconName::Heart,
            Self::Activity => IconName::Film,
            Self::Travel => IconName::Globe,
            Self::Objects => IconName::Lightbulb,
            Self::Symbols => IconName::AtSign,
            Self::Flags => IconName::Pin,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Smileys => "Smileys & People",
            Self::Nature => "Animals & Nature",
            Self::Food => "Food & Drink",
            Self::Activity => "Activities",
            Self::Travel => "Travel & Places",
            Self::Objects => "Objects",
            Self::Symbols => "Symbols",
            Self::Flags => "Flags",
        }
    }

    pub const fn group(self) -> emojis::Group {
        match self {
            Self::Smileys => emojis::Group::SmileysAndEmotion,
            Self::Nature => emojis::Group::AnimalsAndNature,
            Self::Food => emojis::Group::FoodAndDrink,
            Self::Activity => emojis::Group::Activities,
            Self::Travel => emojis::Group::TravelAndPlaces,
            Self::Objects => emojis::Group::Objects,
            Self::Symbols => emojis::Group::Symbols,
            Self::Flags => emojis::Group::Flags,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StickerTab {
    Recent,
    Saved,
    #[default]
    Favorites,
}

pub struct PickerCallbacks {
    pub reacting: bool,
    pub on_send_pack_sticker: super::sticker_pack_modal::PackAction,
    pub on_select_tab: Rc<dyn Fn(PickerTab, &mut Window, &mut App)>,
    pub on_select_emoji_cat: Rc<dyn Fn(EmojiCategory, &mut Window, &mut App)>,
    pub on_insert_emoji: Rc<dyn Fn(String, &mut Window, &mut App)>,
    pub on_select_sticker_tab: Rc<dyn Fn(StickerTab, &mut Window, &mut App)>,
    pub on_send_sticker: Rc<dyn Fn(PickerSticker, &mut Window, &mut App)>,
    pub on_new_sticker: Rc<dyn Fn(&mut Window, &mut App)>,
}

#[allow(clippy::too_many_arguments)]
pub fn render_picker_popover(
    tab: PickerTab,
    emoji_cat: EmojiCategory,
    sticker_tab: StickerTab,
    search_input: Entity<TextInputState>,
    scroll: &ScrollHandle,
    cb: PickerCallbacks,
    viewport: Size<Pixels>,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());
    let icon_md = Pixels::from(f32::from(metrics.space_xl()).round());
    // The designed panel is wider than a phone; clamp both axes to the
    // viewport so the grid reflows instead of running off the edge.
    let panel_w = LayoutMode::clamp_extent(
        metrics.sidebar_width() + metrics.space_xxxl() * 4.0,
        viewport.width,
        metrics,
    );
    let panel_h = LayoutMode::clamp_extent(
        metrics.call_card_width_wide() * 1.15,
        viewport.height,
        metrics,
    );
    let query = search_input.read(cx).value().trim().to_lowercase();

    let body: gpui::AnyElement = match tab {
        PickerTab::Emoji => {
            let cat_bar =
                div()
                    .w_full()
                    .px(metrics.space_sm())
                    .pt(metrics.space_xs())
                    .flex()
                    .items_center()
                    .justify_between()
                    .children(EmojiCategory::ALL.into_iter().map(|cat| {
                        let active = cat == emoji_cat;
                        let on_cat = cb.on_select_emoji_cat.clone();
                        div()
                            .id(SharedString::from(format!("pk-cat-{}", cat.label())))
                            .flex_1()
                            .py(metrics.space_xs())
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.list_hover))
                            .on_click(move |_, w, cx| on_cat(cat, w, cx))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(metrics.space_xxs())
                            .border_b_2()
                            .border_color(if active {
                                theme.primary
                            } else {
                                theme.elevated
                            })
                            .child(svg().path(cat.icon().path()).size(icon_sm).text_color(
                                if active {
                                    theme.foreground
                                } else {
                                    theme.muted_foreground
                                },
                            ))
                    }));

            let emoji_list: Vec<String> = if query.is_empty() {
                emoji_cat
                    .group()
                    .emojis()
                    .take(160)
                    .map(|e| e.as_str().to_string())
                    .collect()
            } else {
                emojis::iter()
                    .filter(|e| {
                        e.name().to_lowercase().contains(&query)
                            || e.shortcode()
                                .is_some_and(|s| s.to_lowercase().contains(&query))
                    })
                    .take(120)
                    .map(|e| e.as_str().to_string())
                    .collect()
            };

            let heading = if query.is_empty() {
                emoji_cat.label().to_string()
            } else {
                format!("Results for \"{query}\"")
            };

            let on_insert = cb.on_insert_emoji.clone();
            let grid = div()
                .w_full()
                .flex()
                .flex_wrap()
                .gap(metrics.space_xxs())
                .children(emoji_list.into_iter().enumerate().map(|(ix, em)| {
                    let insert = on_insert.clone();
                    let em_send = em.clone();
                    div()
                        .id(SharedString::from(format!("pk-em-{ix}")))
                        .size(metrics.icon_button())
                        .rounded(theme.radius_sm)
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.list_hover))
                        .on_click(move |_, w, cx| insert(em_send.clone(), w, cx))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(crate::emoji::render_inline_text(em, metrics.icon_media()))
                }));

            div()
                .flex_1()
                .min_h(Pixels::ZERO)
                .w_full()
                .flex()
                .flex_col()
                .gap(metrics.space_xs())
                .child(cat_bar)
                .child(
                    div().px(metrics.space_md()).child(
                        div()
                            .w_full()
                            .px(metrics.space_md())
                            .py(metrics.space_xs())
                            .rounded_full()
                            .bg(theme.inset)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .child(
                                TextInput::new("pk-search-emoji", search_input.clone())
                                    .kind(crate::widgets::InputKind::Search)
                                    .borderless(),
                            ),
                    ),
                )
                .child(
                    div()
                        .id("pk-emoji-scroll")
                        .flex_1()
                        .min_h(Pixels::ZERO)
                        .w_full()
                        .overflow_y_scroll()
                        .track_scroll(scroll)
                        .px(metrics.space_md())
                        .pb(metrics.space_sm())
                        .flex()
                        .flex_col()
                        .gap(metrics.space_xs())
                        .child(
                            div()
                                .text_size(metrics.text_small())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.muted_foreground)
                                .child(heading),
                        )
                        .child(grid),
                )
                .into_any_element()
        }
        PickerTab::Gif => div()
            .flex_1()
            .min_h(Pixels::ZERO)
            .w_full()
            .p(metrics.space_md())
            .flex()
            .flex_col()
            .gap(metrics.space_md())
            .child(
                div()
                    .w_full()
                    .px(metrics.space_md())
                    .py(metrics.space_xs())
                    .rounded_full()
                    .bg(theme.inset)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .child(
                        TextInput::new("pk-search-gif", search_input.clone())
                            .kind(crate::widgets::InputKind::Search)
                            .borderless(),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(metrics.text_secondary())
                    .text_color(theme.muted_foreground)
                    .child("GIF search coming soon"),
            )
            .into_any_element(),
        PickerTab::Stickers => {
            let st_store = stores::stickers(cx);
            let st = st_store.read(cx);
            let items = match sticker_tab {
                StickerTab::Favorites => st.favorites(),
                StickerTab::Recent => st.recent(),
                StickerTab::Saved => &[],
            };
            let favorites = sticker_tab == StickerTab::Favorites;
            let state = st.state(favorites);
            let loading = state == LibraryState::Loading;

            let on_saved = cb.on_select_sticker_tab.clone();
            let on_recent = cb.on_select_sticker_tab.clone();
            let on_fav = cb.on_select_sticker_tab.clone();
            let on_new = cb.on_new_sticker.clone();

            let top_bar = div()
                .w_full()
                .px(metrics.space_sm())
                .pt(metrics.space_xs())
                .flex()
                .items_center()
                .gap(metrics.space_sm())
                .child(
                    div()
                        .id("pk-st-recent")
                        .px(metrics.space_md())
                        .py(metrics.space_xs())
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.list_hover))
                        .on_click(move |_, w, cx| on_recent(StickerTab::Recent, w, cx))
                        .border_b_2()
                        .border_color(if sticker_tab == StickerTab::Recent {
                            theme.primary
                        } else {
                            theme.elevated
                        })
                        .child(svg().path(IconName::Clock.path()).size(icon_sm).text_color(
                            if sticker_tab == StickerTab::Recent {
                                theme.foreground
                            } else {
                                theme.muted_foreground
                            },
                        )),
                )
                .child(
                    div()
                        .id("pk-st-favs")
                        .px(metrics.space_md())
                        .py(metrics.space_xs())
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.list_hover))
                        .on_click(move |_, w, cx| on_fav(StickerTab::Favorites, w, cx))
                        .border_b_2()
                        .border_color(if sticker_tab == StickerTab::Favorites {
                            theme.primary
                        } else {
                            theme.elevated
                        })
                        .child(svg().path(IconName::Star.path()).size(icon_sm).text_color(
                            if sticker_tab == StickerTab::Favorites {
                                theme.foreground
                            } else {
                                theme.muted_foreground
                            },
                        )),
                )
                .child(
                    div()
                        .id("pk-st-saved")
                        .cursor_pointer()
                        .text_size(metrics.text_small())
                        .py(metrics.space_xs())
                        .border_b_2()
                        .border_color(if sticker_tab == StickerTab::Saved {
                            theme.primary
                        } else {
                            theme.elevated
                        })
                        .on_click(move |_, w, cx| on_saved(StickerTab::Saved, w, cx))
                        .child(crate::tr!(SavedStickerPacks)),
                )
                .child(div().flex_1())
                .when(!cb.reacting, |bar| {
                    bar.child(
                        div()
                            .id("pk-st-new")
                            .size(metrics.icon_button())
                            .rounded_full()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.list_hover))
                            .on_click(move |_, w, cx| on_new(w, cx))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                svg()
                                    .path(IconName::CirclePlus.path())
                                    .size(icon_md)
                                    .text_color(theme.muted_foreground),
                            ),
                    )
                });

            let tile_sz = metrics.avatar_call() * 1.15;
            let on_send = cb.on_send_sticker.clone();

            let content_el: gpui::AnyElement = if sticker_tab == StickerTab::Saved {
                super::sticker_pack_modal::saved_picker(cb.on_send_pack_sticker, &query, cx)
            } else if items.is_empty() && state == LibraryState::Failed {
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        crate::widgets::Button::new("retry-stickers", crate::tr!(TryAgain))
                            .secondary()
                            .on_click(move |_, cx| {
                                crate::hooks::load_synced_stickers(favorites, cx)
                            }),
                    )
                    .into_any_element()
            } else if items.is_empty() {
                div()
                    .flex_1()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(metrics.text_secondary())
                    .text_color(theme.muted_foreground)
                    .child(match (loading, sticker_tab) {
                        (_, StickerTab::Saved) => crate::tr!(NoSavedPacks),
                        (true, StickerTab::Favorites) => crate::tr!(SyncingStickerFavorites),
                        (true, StickerTab::Recent) => crate::tr!(LoadingRecentStickers),
                        (false, StickerTab::Favorites) => crate::tr!(NoStickerFavorites),
                        (false, StickerTab::Recent) => crate::tr!(NoRecentStickers),
                    })
                    .into_any_element()
            } else {
                let id = if favorites {
                    "pk-favorite-grid"
                } else {
                    "pk-recent-grid"
                };
                let columns = (f32::from(panel_w - metrics.space_md() * 2.)
                    / f32::from(tile_sz + metrics.space_sm()))
                .floor()
                .max(1.) as usize;
                let hover = theme.list_hover;
                let muted = theme.muted_foreground;
                let radius = theme.radius_md;
                gpui::uniform_list(id, items.len().div_ceil(columns), move |range, _, cx| {
                    range
                        .map(|row| {
                            let store = stores::stickers(cx);
                            let start = row * columns;
                            let mut line = div()
                                .w_full()
                                .h(tile_sz + metrics.space_sm())
                                .flex()
                                .justify_center()
                                .gap(metrics.space_sm());
                            for ix in start..start + columns {
                                let st = store.read(cx);
                                let items = if favorites {
                                    st.favorites()
                                } else {
                                    st.recent()
                                };
                                let Some(item) = items.get(ix).cloned() else {
                                    line = line.child(div().size(tile_sz));
                                    continue;
                                };
                                let preview = st.preview(&item);
                                if preview.is_none() {
                                    crate::hooks::daemon_sync::request_sticker_preview(&item, cx);
                                }
                                let send = on_send.clone();
                                line = line.child(
                                    div()
                                        .debug_selector(move || format!("sticker-cell-{ix}"))
                                        .id(SharedString::from(format!("pk-sticker-{}", item.id)))
                                        .size(tile_sz)
                                        .p(metrics.space_xxs())
                                        .rounded(radius)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover))
                                        .on_click(move |_, w, cx| send(item.clone(), w, cx))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(if let Some(src) = preview {
                                            img(src)
                                                .id(("picker-webp", ix))
                                                .size_full()
                                                .object_fit(ObjectFit::Contain)
                                                .into_any_element()
                                        } else {
                                            svg()
                                                .path(IconName::Sticker.path())
                                                .size(icon_md)
                                                .text_color(muted)
                                                .into_any_element()
                                        }),
                                );
                            }
                            line
                        })
                        .collect()
                })
                .size_full()
                .into_any_element()
            };

            div()
                .flex_1()
                .min_h(Pixels::ZERO)
                .w_full()
                .flex()
                .flex_col()
                .gap(metrics.space_xs())
                .child(top_bar)
                .child(
                    div().px(metrics.space_md()).child(
                        div()
                            .w_full()
                            .px(metrics.space_md())
                            .py(metrics.space_xs())
                            .rounded_full()
                            .bg(theme.inset)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .child(
                                TextInput::new("pk-search-sticker", search_input.clone())
                                    .kind(crate::widgets::InputKind::Search)
                                    .borderless(),
                            ),
                    ),
                )
                .child(
                    div()
                        .id("pk-sticker-scroll")
                        .flex_1()
                        .min_h(Pixels::ZERO)
                        .w_full()
                        .p(metrics.space_md())
                        .child(content_el),
                )
                .into_any_element()
        }
    };

    let on_t_emoji = cb.on_select_tab.clone();
    let on_t_gif = cb.on_select_tab.clone();
    let on_t_sticker = cb.on_select_tab;

    let bottom_bar = div()
        .w_full()
        .py(metrics.space_xs())
        .border_t_1()
        .border_color(theme.border_subtle)
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .flex()
                .items_center()
                .rounded_full()
                .bg(theme.inset)
                .border_1()
                .border_color(theme.border_subtle)
                .p(metrics.space_xxs())
                .child(
                    div()
                        .id("pk-tab-emoji")
                        .px(metrics.space_lg())
                        .py(metrics.space_xxs())
                        .rounded_full()
                        .cursor_pointer()
                        .when(tab == PickerTab::Emoji, |el| el.bg(theme.elevated))
                        .on_click(move |_, w, cx| on_t_emoji(PickerTab::Emoji, w, cx))
                        .child(svg().path(IconName::Smile.path()).size(icon_sm).text_color(
                            if tab == PickerTab::Emoji {
                                theme.foreground
                            } else {
                                theme.muted_foreground
                            },
                        )),
                )
                .child(
                    div()
                        .id("pk-tab-gif")
                        .px(metrics.space_lg())
                        .py(metrics.space_xxs())
                        .rounded_full()
                        .cursor_pointer()
                        .when(tab == PickerTab::Gif, |el| el.bg(theme.elevated))
                        .on_click(move |_, w, cx| on_t_gif(PickerTab::Gif, w, cx))
                        .text_size(metrics.text_small())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if tab == PickerTab::Gif {
                            theme.foreground
                        } else {
                            theme.muted_foreground
                        })
                        .child("GIF"),
                )
                .child(
                    div()
                        .id("pk-tab-sticker")
                        .px(metrics.space_lg())
                        .py(metrics.space_xxs())
                        .rounded_full()
                        .cursor_pointer()
                        .when(tab == PickerTab::Stickers, |el| el.bg(theme.elevated))
                        .on_click(move |_, w, cx| on_t_sticker(PickerTab::Stickers, w, cx))
                        .child(
                            svg()
                                .path(IconName::Sticker.path())
                                .size(icon_sm)
                                .text_color(if tab == PickerTab::Stickers {
                                    theme.foreground
                                } else {
                                    theme.muted_foreground
                                }),
                        ),
                ),
        );

    div()
        .id("composer-picker-popover")
        .debug_selector(|| "composer-picker-popover".into())
        .w(panel_w)
        .h(panel_h)
        .bg(theme.elevated)
        .border_1()
        .border_color(theme.border_subtle)
        .rounded(theme.radius_lg)
        .shadow_lg()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(body)
        .child(bottom_bar)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext as _, Context, Render, px, size};
    use std::rc::Rc;

    struct Picker(Entity<TextInputState>, ScrollHandle);
    impl Render for Picker {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let callbacks = PickerCallbacks {
                reacting: false,
                on_send_pack_sticker: Rc::new(|_, _, _| {}),
                on_select_tab: Rc::new(|_, _, _| {}),
                on_select_emoji_cat: Rc::new(|_, _, _| {}),
                on_insert_emoji: Rc::new(|_, _, _| {}),
                on_select_sticker_tab: Rc::new(|_, _, _| {}),
                on_send_sticker: Rc::new(|_, _, _| {}),
                on_new_sticker: Rc::new(|_, _| {}),
            };
            div().size_full().child(render_picker_popover(
                PickerTab::Emoji,
                EmojiCategory::Smileys,
                StickerTab::Favorites,
                self.0.clone(),
                &self.1,
                callbacks,
                window.viewport_size(),
                cx,
            ))
        }
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn picker_panel_clamps_to_a_phone_viewport(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            crate::platform::fonts(cx);
            crate::theme::init(cx);
            stores::init(cx);
        });
        let input = cx.new(|cx| TextInputState::new("Search", cx));
        let scroll = ScrollHandle::new();
        let handle = cx.open_window(size(px(360.), px(640.)), |_, _| {
            Picker(input.clone(), scroll.clone())
        });
        let mut visual = gpui::VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        let panel = visual.debug_bounds("composer-picker-popover").unwrap();
        assert!(f32::from(panel.size.width) <= 360.0);
        assert!(f32::from(panel.size.height) <= 640.0);
        assert!(f32::from(panel.origin.x + panel.size.width) <= 360.0);
    }
}
