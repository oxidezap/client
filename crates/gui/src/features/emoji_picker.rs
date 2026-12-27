//! Searchable Unicode emoji picker with skin-tone selection.

use emojis::{Emoji, SkinTone};
use gpui::{
    Entity, EventEmitter, Focusable as _, UniformListScrollHandle, div, prelude::*, uniform_list,
};
use gpui_component::{
    ActiveTheme as _, Selectable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
};

use crate::theme::ActiveProductTheme as _;
use crate::ui::parts;

const COLUMNS: usize = 10;
const VISIBLE_ROWS: f32 = 7.;
const TONES: [SkinTone; 6] = [
    SkinTone::Default,
    SkinTone::Light,
    SkinTone::MediumLight,
    SkinTone::Medium,
    SkinTone::MediumDark,
    SkinTone::Dark,
];

pub(super) struct EmojiPicked(pub &'static str);

pub(super) struct EmojiPicker {
    columns: usize,
    rows: f32,
    cell: Option<gpui::Pixels>,
    search: Entity<InputState>,
    matches: Vec<&'static Emoji>,
    tone: SkinTone,
    scroll: UniformListScrollHandle,
    language: crate::i18n::Language,
}

impl EventEmitter<EmojiPicked> for EmojiPicker {}

fn search(query: &str, tone: SkinTone) -> Vec<&'static Emoji> {
    let query = query.trim().trim_matches(':').to_lowercase();
    emojis::iter()
        .filter(|emoji| emoji.emoji_version() <= crate::emoji::VERSION)
        .filter(|emoji| {
            query.is_empty()
                || emoji.as_str() == query
                || emoji
                    .with_skin_tone(tone)
                    .is_some_and(|e| e.as_str() == query)
                || query.split_whitespace().all(|word| {
                    emoji.name().to_lowercase().contains(word)
                        || emoji.shortcodes().any(|code| code.contains(word))
                })
        })
        .map(|emoji| emoji.with_skin_tone(tone).unwrap_or(emoji))
        .collect()
}

impl EmojiPicker {
    pub fn new(window: &mut gpui::Window, cx: &mut gpui::Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(crate::tr!(SearchEmoji)));
        cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => this.filter(cx),
            InputEvent::PressEnter { .. } => {
                if let Some(emoji) = this.matches.first() {
                    cx.emit(EmojiPicked(emoji.as_str()));
                }
            }
            _ => {}
        })
        .detach();
        Self {
            columns: COLUMNS,
            rows: VISIBLE_ROWS,
            cell: None,
            search: input,
            matches: search("", SkinTone::Default),
            tone: SkinTone::Default,
            scroll: UniformListScrollHandle::new(),
            language: crate::i18n::Language::current(),
        }
    }

    pub fn fit(&mut self, columns: usize, rows: f32, cell: gpui::Pixels) -> bool {
        let (columns, rows) = (columns.max(1), rows.max(3.0));
        let changed = self.columns != columns || self.rows != rows || self.cell != Some(cell);
        self.columns = columns;
        self.rows = rows;
        self.cell = Some(cell);
        changed
    }

    pub fn focus_handle(&self, cx: &gpui::App) -> gpui::FocusHandle {
        self.search.read(cx).focus_handle(cx)
    }

    fn filter(&mut self, cx: &mut gpui::Context<Self>) {
        self.matches = search(&self.search.read(cx).text().to_string(), self.tone);
        self.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
        cx.notify();
    }
}

impl gpui::Render for EmojiPicker {
    fn render(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl IntoElement {
        let language = crate::i18n::Language::current();
        if self.language != language {
            self.language = language;
            self.search.update(cx, |input, cx| {
                input.set_placeholder(crate::tr!(SearchEmoji), window, cx)
            });
        }
        let metrics = cx.product().metrics;
        let small = metrics.icon_button();
        let cell = self.cell.unwrap_or(small);
        let entity = cx.entity();
        let search_focused = self.search.read(cx).focus_handle(cx).is_focused(window);
        div()
            .flex()
            .flex_col()
            .gap(metrics.space_sm())
            .w(cell * self.columns as f32)
            .text_color(cx.theme().popover_foreground)
            .child(
                div()
                    .text_size(metrics.text_small())
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(cx.theme().muted_foreground)
                    .child(crate::tr!(ChooseEmoji)),
            )
            .child(
                div()
                    .h(metrics.search_field_height())
                    .w_full()
                    .px(metrics.space_md())
                    .rounded_full()
                    .bg(cx.product().input())
                    .border_1()
                    .border_color(if search_focused {
                        cx.theme().primary
                    } else {
                        parts::border_subtle(cx)
                    })
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w(gpui::Pixels::ZERO)
                            .child(Input::new(&self.search).appearance(false).cleanable(true)),
                    ),
            )
            .child(
                div()
                    .text_size(metrics.text_small())
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(parts::subtle(cx))
                    .child(crate::tr!(EmojiSkinTone)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(metrics.space_xs())
                    .pb(metrics.space_xs())
                    .border_b_1()
                    .border_color(parts::border_subtle(cx))
                    .children(TONES.into_iter().enumerate().map(|(ix, tone)| {
                        let emoji = emojis::get("👋").unwrap().with_skin_tone(tone).unwrap();
                        Button::new(("emoji-tone", ix))
                            .ghost()
                            .p_0()
                            .w(small)
                            .h(small)
                            .selected(self.tone == tone)
                            .child(crate::emoji::picture(
                                emoji.as_str(),
                                small * 0.7,
                                window,
                                cx,
                            ))
                            .accessibility_label(emoji.name())
                            .tooltip(emoji.name())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.tone = tone;
                                this.filter(cx);
                            }))
                    })),
            )
            .when(self.matches.is_empty(), |panel| {
                panel.child(
                    div()
                        .py(metrics.space_md())
                        .text_size(metrics.text_secondary())
                        .text_color(cx.theme().muted_foreground)
                        .child(crate::tr!(NoEmojiFound)),
                )
            })
            .child(
                uniform_list(
                    "emoji-grid",
                    self.matches.len().div_ceil(self.columns),
                    cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                        range
                            .map(|row| {
                                div().flex().h(cell).children(
                                    this.matches
                                        .iter()
                                        .skip(row * this.columns)
                                        .take(this.columns)
                                        .map(|emoji| {
                                            let emoji = *emoji;
                                            let entity = entity.clone();
                                            Button::new(gpui::SharedString::from(emoji.as_str()))
                                                .ghost()
                                                .p_0()
                                                .w(cell)
                                                .h(cell)
                                                .child(crate::emoji::picture(
                                                    emoji.as_str(),
                                                    cell * 0.7,
                                                    window,
                                                    cx,
                                                ))
                                                .accessibility_label(emoji.name())
                                                .tooltip(emoji.name())
                                                .on_click(move |_, _, cx| {
                                                    entity.update(cx, |_, cx| {
                                                        cx.emit(EmojiPicked(emoji.as_str()))
                                                    });
                                                })
                                        }),
                                )
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .h(cell * self.rows)
                .track_scroll(&self.scroll),
            )
    }
}
