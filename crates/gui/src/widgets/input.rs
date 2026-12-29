//! Pure GPUI reusable text input (`TextInputState` + `TextInput`).

use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Pixels, RenderOnce,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, svg,
};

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
            placeholder: placeholder.into(),
            digits_only: false,
            max_len: None,
        }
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
        let iter = text
            .chars()
            .filter(|c| !c.is_control() && (!self.digits_only || c.is_ascii_digit()));
        if let Some(max) = self.max_len {
            iter.take(max).collect()
        } else {
            iter.collect()
        }
    }

    fn insert_text(&mut self, raw: &str, cx: &mut Context<Self>) {
        let clean: String = raw
            .chars()
            .filter(|c| !c.is_control() && (!self.digits_only || c.is_ascii_digit()))
            .collect();
        if clean.is_empty() {
            return;
        }
        let current_chars = self.value.chars().count();
        let allowed = self
            .max_len
            .map(|max| max.saturating_sub(current_chars))
            .unwrap_or(usize::MAX);
        if allowed == 0 {
            return;
        }
        let to_insert: String = clean.chars().take(allowed).collect();
        if to_insert.is_empty() {
            return;
        }
        self.value.insert_str(self.cursor, &to_insert);
        self.cursor += to_insert.len();
        cx.emit(InputEvent::Change(self.value.clone()));
        cx.notify();
    }

    fn prev_char_boundary(&self, index: usize) -> usize {
        self.value[..index]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next_char_boundary(&self, index: usize) -> usize {
        if index >= self.value.len() {
            return self.value.len();
        }
        self.value[index..]
            .chars()
            .next()
            .map_or(self.value.len(), |c| index + c.len_utf8())
    }

    pub fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
                "a" | "A" => {
                    self.cursor = self.value.len();
                    cx.notify();
                    return;
                }
                "backspace" => {
                    self.value.clear();
                    self.cursor = 0;
                    cx.emit(InputEvent::Change(String::new()));
                    cx.notify();
                    return;
                }
                _ => return,
            }
        }

        match key {
            "backspace" => {
                if self.cursor > 0 {
                    let prev = self.prev_char_boundary(self.cursor);
                    self.value.drain(prev..self.cursor);
                    self.cursor = prev;
                    cx.emit(InputEvent::Change(self.value.clone()));
                    cx.notify();
                }
            }
            "delete" => {
                if self.cursor < self.value.len() {
                    let next = self.next_char_boundary(self.cursor);
                    self.value.drain(self.cursor..next);
                    cx.emit(InputEvent::Change(self.value.clone()));
                    cx.notify();
                }
            }
            "left" => {
                if self.cursor > 0 {
                    self.cursor = self.prev_char_boundary(self.cursor);
                    cx.notify();
                }
            }
            "right" => {
                if self.cursor < self.value.len() {
                    self.cursor = self.next_char_boundary(self.cursor);
                    cx.notify();
                }
            }
            "home" => {
                self.cursor = 0;
                cx.notify();
            }
            "end" => {
                self.cursor = self.value.len();
                cx.notify();
            }
            "enter" => {
                cx.emit(InputEvent::Submit(self.value.clone()));
            }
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

        let (focus_handle, value, cursor, placeholder) = {
            let s = self.state.read(cx);
            (
                s.focus_handle.clone(),
                s.value.clone(),
                s.cursor.min(s.value.len()),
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

        let (before, after) = if self.masked {
            let before_count = value[..cursor].chars().count();
            let after_count = value[cursor..].chars().count();
            ("•".repeat(before_count), "•".repeat(after_count))
        } else {
            (value[..cursor].to_owned(), value[cursor..].to_owned())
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
            div()
                .flex()
                .items_center()
                .when(self.centered, |el| el.justify_center())
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(text_sz)
                .when_some(self.font_weight_override, |el, w| el.font_weight(w))
                .text_color(fg)
                .when(!before.is_empty(), |el| el.child(before))
                .when(is_focused, |el| {
                    el.child(
                        div()
                            .w(metrics.hairline() * 2.0)
                            .h(text_sz)
                            .bg(caret_color)
                            .flex_shrink_0(),
                    )
                })
                .when(!after.is_empty(), |el| el.child(after))
                .when(value.is_empty() && is_focused, |el| {
                    el.child(
                        div()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_color(muted)
                            .child(placeholder),
                    )
                })
                .into_any_element()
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
                    .on_key_down(move |event, window, cx| {
                        key_state.update(cx, |s, cx| s.handle_key_down(event, window, cx));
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
