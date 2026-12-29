//! Pure GPUI reusable text input (`TextInputState` + `TextInput`).

use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Pixels, RenderOnce,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, svg,
};
use unicode_segmentation::UnicodeSegmentation as _;

use super::content::IconName;
use super::hierarchy::{ContentElement, SurfaceDepth, surface_bg};
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};

/// Visual container style for [`TextInput`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum InputStyle {
    #[default]
    Box,
    Pill,
    Underline,
    Plain,
}

/// Events emitted by [`TextInputState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEvent {
    Change(String),
    Submit(String),
}

/// Stateful controller for a pure-GPUI [`TextInput`].
pub struct TextInputState {
    focus_handle: FocusHandle,
    value: String,
    cursor: usize,
    anchor: usize,
    preferred_column: Option<usize>,
    multiline: bool,
    placeholder: SharedString,
    digits_only: bool,
    max_len: Option<usize>,
}

impl TextInputState {
    pub fn new(placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            value: String::new(),
            cursor: 0,
            anchor: 0,
            preferred_column: None,
            multiline: false,
            placeholder: placeholder.into(),
            digits_only: false,
            max_len: None,
        }
    }

    pub fn multiline(mut self) -> Self {
        self.multiline = true;
        self
    }

    pub fn digits_only(mut self) -> Self {
        self.digits_only = true;
        self
    }

    pub fn max_len(mut self, max_len: usize) -> Self {
        self.max_len = Some(max_len);
        self
    }

    pub fn value(&self) -> &str {
        &self.value
    }

    pub fn placeholder(&self) -> &SharedString {
        &self.placeholder
    }

    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let next = placeholder.into();
        if self.placeholder == next {
            return;
        }
        self.placeholder = next;
        cx.notify();
    }

    #[allow(dead_code)]
    pub fn set_value(&mut self, value: impl Into<String>, cx: &mut Context<Self>) {
        let filtered = self.filter_text(&value.into());
        self.value = filtered;
        self.cursor = self.value.len();
        self.anchor = self.cursor;
        self.preferred_column = None;
        cx.emit(InputEvent::Change(self.value.clone()));
        cx.notify();
    }

    #[allow(dead_code)]
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        if self.value.is_empty() {
            return;
        }
        self.value.clear();
        self.cursor = 0;
        self.anchor = 0;
        self.preferred_column = None;
        cx.emit(InputEvent::Change(String::new()));
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle.focus(window, cx);
    }

    pub fn is_focused(&self, window: &Window) -> bool {
        self.focus_handle.is_focused(window)
    }

    fn filter_text(&self, text: &str) -> String {
        let iter = text.chars().filter(|c| {
            (!c.is_control() || (self.multiline && *c == '\n'))
                && (!self.digits_only || c.is_ascii_digit())
        });
        if let Some(max) = self.max_len {
            iter.take(max).collect()
        } else {
            iter.collect()
        }
    }

    fn selection(&self) -> std::ops::Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    fn move_cursor(&mut self, to: usize, extend: bool, cx: &mut Context<Self>) {
        self.preferred_column = None;
        self.cursor = to;
        if !extend {
            self.anchor = to;
        }
        cx.notify();
    }

    fn line_bounds(&self, at: usize) -> std::ops::Range<usize> {
        let start = self.value[..at].rfind('\n').map_or(0, |i| i + 1);
        let end = self.value[at..]
            .find('\n')
            .map_or(self.value.len(), |i| at + i);
        start..end
    }

    fn move_vertical(&mut self, up: bool, extend: bool, cx: &mut Context<Self>) {
        let line = self.line_bounds(self.cursor);
        let column = self
            .preferred_column
            .unwrap_or_else(|| self.value[line.start..self.cursor].graphemes(true).count());
        let target = if up {
            line.start.checked_sub(1)
        } else {
            (line.end < self.value.len()).then_some(line.end + 1)
        };
        let Some(at) = target else {
            self.move_cursor(if up { 0 } else { self.value.len() }, extend, cx);
            return;
        };
        let next = self.line_bounds(at);
        let to = self.value[next.clone()]
            .grapheme_indices(true)
            .nth(column)
            .map_or(next.end, |(i, _)| next.start + i);
        self.move_cursor(to, extend, cx);
        self.preferred_column = Some(column);
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        self.anchor = 0;
        self.preferred_column = None;
        self.move_cursor(self.value.len(), true, cx);
    }

    fn replace_selection(&mut self, text: &str, cx: &mut Context<Self>) {
        let range = self.selection();
        let end = range.start + text.len();
        self.value.replace_range(range, text);
        // Insertion can join the following combining marks or emoji into a cluster.
        let end = if end == self.value.len() {
            end
        } else {
            self.value
                .grapheme_indices(true)
                .map(|(i, _)| i)
                .find(|&i| i >= end)
                .unwrap_or(self.value.len())
        };
        self.move_cursor(end, false, cx);
        cx.emit(InputEvent::Change(self.value.clone()));
    }

    fn insert_text(&mut self, raw: &str, cx: &mut Context<Self>) {
        let mut clean = self.filter_text(raw);
        if let Some(max) = self.max_len {
            let remaining =
                self.value.chars().count() - self.value[self.selection()].chars().count();
            if let Some((at, _)) = clean.char_indices().nth(max.saturating_sub(remaining)) {
                clean.truncate(at);
            }
        }
        if !clean.is_empty() {
            self.replace_selection(&clean, cx);
        }
    }

    fn prev_char_boundary(&self, index: usize) -> usize {
        self.value[..index]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next_char_boundary(&self, index: usize) -> usize {
        if index >= self.value.len() {
            return self.value.len();
        }
        self.value[index..]
            .graphemes(true)
            .next()
            .map_or(self.value.len(), |cluster| index + cluster.len())
    }

    pub fn handle_key_down(&mut self, event: &KeyDownEvent, masked: bool, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let mods = &event.keystroke.modifiers;
        let cmd = mods.platform || mods.control;

        if cmd {
            match key {
                "v" | "V" => {
                    if let Some(item) = cx.read_from_clipboard()
                        && let Some(text) = item.text()
                    {
                        self.insert_text(&text, cx);
                    }
                    return;
                }
                "home" => self.move_cursor(0, mods.shift, cx),
                "end" => self.move_cursor(self.value.len(), mods.shift, cx),
                "a" | "A" => self.select_all(cx),
                "c" | "C" | "x" | "X" if !masked && !self.selection().is_empty() => {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                        self.value[self.selection()].to_owned(),
                    ));
                    if key.eq_ignore_ascii_case("x") {
                        self.replace_selection("", cx);
                    }
                }
                "backspace" if !self.selection().is_empty() => self.replace_selection("", cx),
                "backspace" => self.clear(cx),
                _ => {}
            }
            return;
        }

        match key {
            "backspace" | "delete" => {
                if self.selection().is_empty() {
                    self.anchor = if key == "backspace" {
                        self.prev_char_boundary(self.cursor)
                    } else {
                        self.next_char_boundary(self.cursor)
                    };
                }
                if !self.selection().is_empty() {
                    self.replace_selection("", cx);
                }
            }
            "up" | "down" if self.multiline => self.move_vertical(key == "up", mods.shift, cx),
            "left" | "right" | "home" | "end" => {
                let range = self.selection();
                let collapse = !mods.shift && !range.is_empty();
                let to = match key {
                    "home" => self.line_bounds(self.cursor).start,
                    "end" => self.line_bounds(self.cursor).end,
                    "left" if collapse => range.start,
                    "right" if collapse => range.end,
                    "left" => self.prev_char_boundary(self.cursor),
                    _ => self.next_char_boundary(self.cursor),
                };
                self.move_cursor(to, mods.shift, cx);
            }
            "enter" if self.multiline && mods.shift => self.insert_text("\n", cx),
            "enter" if !mods.alt && !mods.shift => cx.emit(InputEvent::Submit(self.value.clone())),
            "enter" => {}
            _ => {
                if let Some(ch) = event.keystroke.key_char.as_deref() {
                    self.insert_text(ch, cx);
                } else if key.len() == 1 {
                    self.insert_text(key, cx);
                }
            }
        }
    }
}

impl Focusable for TextInputState {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<InputEvent> for TextInputState {}

/// Reusable Tier-4 pure-GPUI text input element.
#[derive(IntoElement)]
pub struct TextInput {
    id: SharedString,
    state: Entity<TextInputState>,
    prefix: Option<SharedString>,
    style: InputStyle,
    leading_icon: Option<IconName>,
    trailing_icon: Option<IconName>,
    ink_override: Option<gpui::Hsla>,
    text_size_override: Option<Pixels>,
    font_weight_override: Option<FontWeight>,
    centered: bool,
    masked: bool,
    disabled: bool,
}

impl TextInput {
    pub fn new(id: impl Into<SharedString>, state: Entity<TextInputState>) -> Self {
        Self {
            id: id.into(),
            state,
            prefix: None,
            style: InputStyle::Box,
            leading_icon: None,
            trailing_icon: None,
            ink_override: None,
            text_size_override: None,
            font_weight_override: None,
            centered: false,
            masked: false,
            disabled: false,
        }
    }

    /// Override text/placeholder/caret ink (e.g. crisp white inside dark theater overlays).
    pub fn ink(mut self, ink: gpui::Hsla) -> Self {
        self.ink_override = Some(ink);
        self
    }

    /// Override input text and caret size (e.g. display text in Text Status Composer).
    pub fn text_size(mut self, size: Pixels) -> Self {
        self.text_size_override = Some(size);
        self
    }

    /// Override input font weight.
    pub fn font_weight(mut self, weight: FontWeight) -> Self {
        self.font_weight_override = Some(weight);
        self
    }

    /// Horizontally center the text, placeholder, and caret inside the input.
    pub fn centered(mut self) -> Self {
        self.centered = true;
        self
    }

    pub fn pill(mut self) -> Self {
        self.style = InputStyle::Pill;
        self
    }

    pub fn underline(mut self) -> Self {
        self.style = InputStyle::Underline;
        self
    }

    /// Borderless inline input with zero focus line or box (ideal inside a pill composer).
    pub fn borderless(mut self) -> Self {
        self.style = InputStyle::Plain;
        self
    }

    pub fn leading_icon(mut self, icon: IconName) -> Self {
        self.leading_icon = Some(icon);
        self
    }

    pub fn trailing_icon(mut self, icon: IconName) -> Self {
        self.trailing_icon = Some(icon);
        self
    }

    pub fn prefix(mut self, prefix: impl Into<SharedString>) -> Self {
        self.prefix = Some(prefix.into());
        self
    }

    /// Render bullet glyphs (`•`) instead of raw characters for password fields.
    pub fn masked(mut self) -> Self {
        self.masked = true;
        self
    }

    #[allow(dead_code)]
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl ContentElement for TextInput {}

impl RenderOnce for TextInput {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;

        let (focus_handle, value, selection, cursor, placeholder) = {
            let s = self.state.read(cx);
            (
                s.focus_handle.clone(),
                s.value.clone(),
                s.selection(),
                s.cursor,
                s.placeholder.clone(),
            )
        };
        let is_focused = focus_handle.is_focused(window);
        let border_color = if is_focused {
            theme.ring
        } else {
            theme.border_subtle
        };
        let click_state = self.state.clone();
        let key_state = self.state;
        let bg = surface_bg(SurfaceDepth::Base, cx);
        let border_hover = theme.border_hover;

        let display = |part: &str| {
            if self.masked {
                "•".repeat(part.chars().count())
            } else {
                part.to_owned()
            }
        };
        let caret_color = self.ink_override.unwrap_or(theme.primary);
        let fg = self.ink_override.unwrap_or(theme.foreground);
        let muted = self
            .ink_override
            .map(|c| c.opacity(0.68))
            .unwrap_or(theme.muted_foreground);
        let mono_family = theme.mono_font_family.clone();

        let text_sz = self
            .text_size_override
            .unwrap_or_else(|| metrics.text_body());
        let text_body = if value.is_empty() && !is_focused {
            div()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_size(text_sz)
                .when_some(self.font_weight_override, |el, w| el.font_weight(w))
                .when(self.centered, |el| el.text_center())
                .text_color(muted)
                .child(placeholder)
                .into_any_element()
        } else {
            let active_line = value[..cursor].bytes().filter(|b| *b == b'\n').count();
            let mut offset = 0;
            let mut lines = div()
                .flex()
                .flex_col()
                .overflow_hidden()
                .text_size(text_sz)
                .when_some(self.font_weight_override, |el, w| el.font_weight(w))
                .text_color(fg);
            for (index, line) in value.split('\n').enumerate() {
                let start = offset;
                offset += line.len() + 1;
                if index < active_line.saturating_sub(4) {
                    continue;
                }
                if index >= active_line.saturating_sub(4) + 5 {
                    break;
                }
                let from = selection.start.saturating_sub(start).min(line.len());
                let to = selection.end.saturating_sub(start).min(line.len());
                let row = div()
                    .flex()
                    .items_center()
                    .min_h(text_sz)
                    .when(self.centered, |el| el.justify_center())
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .when(from > 0, |el| el.child(display(&line[..from])))
                    .when(from < to, |el| {
                        el.child(
                            div()
                                .bg(caret_color.opacity(0.32))
                                .child(display(&line[from..to])),
                        )
                    })
                    .when(
                        is_focused && selection.is_empty() && index == active_line,
                        |el| {
                            el.child(
                                div()
                                    .w(metrics.hairline() * 2.0)
                                    .h(text_sz)
                                    .bg(caret_color)
                                    .flex_shrink_0(),
                            )
                        },
                    )
                    .when(to < line.len(), |el| el.child(display(&line[to..])))
                    .when(value.is_empty(), |el| {
                        el.child(
                            div()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_color(muted)
                                .child(placeholder.clone()),
                        )
                    });
                lines = lines.child(row);
            }
            lines.into_any_element()
        };

        let icon_size = Pixels::from(f32::from(metrics.icon_small()).round());
        let container_bg = match self.style {
            InputStyle::Box => bg,
            InputStyle::Pill => theme.inset,
            InputStyle::Underline | InputStyle::Plain => bg.opacity(0.0),
        };

        div()
            .id(self.id)
            .w_full()
            .flex()
            .items_center()
            .gap(metrics.space_sm())
            .when(self.style == InputStyle::Box, |el| {
                el.px(metrics.space_lg())
                    .py(metrics.space_sm())
                    .rounded(theme.radius_md)
                    .bg(if is_focused {
                        theme.elevated
                    } else {
                        container_bg
                    })
                    .when(!is_focused, |el| el.border_1().border_color(border_color))
            })
            .when(self.style == InputStyle::Pill, |el| {
                el.h(metrics.search_field_height())
                    .px(metrics.space_lg())
                    .rounded_full()
                    .bg(if is_focused {
                        theme.elevated
                    } else {
                        container_bg
                    })
                    .when(!is_focused, |el| el.border_1().border_color(border_color))
            })
            .when(self.style == InputStyle::Underline, |el| {
                el.px(Pixels::ZERO)
                    .py(metrics.space_sm())
                    .border_b_1()
                    .border_color(border_color)
            })
            .when(self.style == InputStyle::Plain, |el| {
                el.px(Pixels::ZERO).py(metrics.space_xxs())
            })
            .when(
                !is_focused && !self.disabled && self.style != InputStyle::Plain,
                |el| el.hover(move |s| s.border_color(border_hover)),
            )
            .when(self.disabled, |el| el.opacity(0.5))
            .when(!self.disabled, |el| {
                el.cursor_text()
                    .track_focus(&focus_handle)
                    .on_click(move |_, window, cx| {
                        let handle = click_state.read(cx).focus_handle.clone();
                        handle.focus(window, cx);
                    })
                    .on_key_down(move |event, _, cx| {
                        key_state.update(cx, |s, cx| s.handle_key_down(event, self.masked, cx));
                    })
            })
            .when_some(self.leading_icon, |el, ic| {
                el.child(
                    svg()
                        .path(ic.path())
                        .size(icon_size)
                        .flex_shrink_0()
                        .text_color(if is_focused { fg } else { muted }),
                )
            })
            .when_some(self.prefix, |el, prefix| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .pr(metrics.space_md())
                        .border_r_1()
                        .border_color(theme.border_subtle)
                        .font_family(mono_family)
                        .text_size(metrics.text_secondary())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.secondary_foreground)
                        .child(prefix),
                )
            })
            .child(div().flex_1().min_w(Pixels::ZERO).child(text_body))
            .when_some(self.trailing_icon, |el, ic| {
                el.child(
                    svg()
                        .path(ic.path())
                        .size(icon_size)
                        .flex_shrink_0()
                        .text_color(muted),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AppContext as _;

    #[gpui::test]
    fn horizontal_editing_and_vertical_motion_share_grapheme_boundaries(
        cx: &mut gpui::TestAppContext,
    ) {
        let input = cx.new(|cx| TextInputState::new("", cx).multiline());
        input.update(cx, |s, cx| {
            s.set_value("e\u{301}👨‍👩‍👧\nabc", cx);
            let after = s.next_char_boundary(0);
            assert_eq!(after, "e\u{301}".len());
            assert_eq!(s.prev_char_boundary(after), 0);
            let end = s.value.find('\n').unwrap();
            assert_eq!(s.next_char_boundary(after), end);
            assert_eq!(s.prev_char_boundary(end), after);
            s.move_cursor(after, false, cx);
            s.move_vertical(false, false, cx);
            assert_eq!(s.cursor, end + 2);
            s.move_vertical(true, false, cx);
            assert_eq!(s.cursor, after);
        });
    }

    #[gpui::test]
    fn vertical_motion_preserves_grapheme_column_and_anchor(cx: &mut gpui::TestAppContext) {
        let input = cx.new(|cx| TextInputState::new("", cx).multiline());
        input.update(cx, |s, cx| {
            s.set_value("a🙂z\n\ne\u{301}xy\nlast", cx);
            s.move_cursor(5, false, cx);
            s.move_vertical(false, true, cx);
            s.move_vertical(false, true, cx);
            assert_eq!(&s.value[s.selection()], "z\n\ne\u{301}x");
            s.move_vertical(true, false, cx);
            assert!(s.selection().is_empty());
            s.move_vertical(true, false, cx);
            assert_eq!(s.cursor, 5);
            s.move_vertical(true, false, cx);
            assert_eq!(s.cursor, 0);
        });
    }

    #[gpui::test]
    fn selecting_and_replacing_unicode_respects_length_and_line_mode(
        cx: &mut gpui::TestAppContext,
    ) {
        let input = cx.new(|cx| TextInputState::new("", cx).multiline().max_len(5));
        input.update(cx, |s, cx| {
            s.set_value("a🙂bcd", cx);
            s.move_cursor(1, false, cx);
            s.move_cursor(5, true, cx);
            assert_eq!(&s.value[s.selection()], "🙂");
            s.insert_text("é", cx);
            assert_eq!(s.value(), "aébcd");
            s.select_all(cx);
            s.insert_text("a\r\nb", cx);
            assert_eq!(s.value(), "a\nb");
            s.insert_text("\n", cx);
            assert_eq!(s.value(), "a\nb\n");
            s.select_all(cx);
            s.replace_selection("", cx);
            assert!(s.value().is_empty());
        });
        let form = cx.new(|cx| TextInputState::new("", cx));
        form.update(cx, |s, cx| {
            s.insert_text("a\nb", cx);
            assert_eq!(s.value(), "ab");
        });
    }

    #[gpui::test]
    fn text_input_state_filters_digits_and_enforces_max_len(cx: &mut gpui::TestAppContext) {
        let input = cx.new(|cx| TextInputState::new("Phone", cx).digits_only().max_len(6));
        input.update(cx, |s, cx| {
            s.set_value("+1 (234) 567-890", cx);
        });
        input.read_with(cx, |s, _| assert_eq!(s.value(), "123456"));

        input.update(cx, |s, cx| {
            s.clear(cx);
        });
        input.read_with(cx, |s, _| assert_eq!(s.value(), ""));
    }
}
