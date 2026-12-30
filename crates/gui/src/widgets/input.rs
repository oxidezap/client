//! Pure GPUI reusable text input (`TextInputState` + `TextInput`).

use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
};

use gpui::{
    App, Autocapitalize, Bounds, Context, ElementInputHandler, Entity, EntityInputHandler,
    EventEmitter, FocusHandle, Focusable, FontWeight, InteractiveElement as _, IntoElement,
    KeyDownEvent, ParentElement as _, Pixels, Point, RenderOnce, SharedString,
    StatefulInteractiveElement as _, Styled as _, TextInputAction, TextInputConfiguration,
    UTF16Selection, Window, canvas, div, prelude::FluentBuilder as _, svg,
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

/// What a field is for, as far as the platform keyboard is concerned.
///
/// This is the one place a field declares how much text assistance it
/// wants: autocorrect rewriting a search query or a password is a bug,
/// while a message composer without suggestions is a worse keyboard than
/// every other chat app's. The kind also picks the confirm key's face
/// (`Send` on the composer, `Search` in a search field). It cannot pick
/// a keyboard *layout* — GPUI's configuration has no input-mode field —
/// so a phone field still gets the text keyboard, with assistance off
/// and digits filtered on the way in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum InputKind {
    /// A name, a description, a caption: assisted, sentence-cased.
    #[default]
    Text,
    /// The message composer: assisted, and the confirm key sends.
    Message,
    /// A search query: never rewritten by autocorrect.
    Search,
    /// A phone number: digits only, no assistance.
    Phone,
    /// A password: no assistance, and the platform is only ever shown
    /// bullets for the text it asks about.
    Password,
    /// A username: autocapitalising or rewriting it corrupts the value.
    Username,
}

impl InputKind {
    fn configuration(self) -> TextInputConfiguration {
        match self {
            InputKind::Text => TextInputConfiguration {
                autocorrect: true,
                autocapitalize: Autocapitalize::Sentences,
                suggestions: true,
                input_action: TextInputAction::Done,
            },
            InputKind::Message => TextInputConfiguration {
                autocorrect: true,
                autocapitalize: Autocapitalize::Sentences,
                suggestions: true,
                input_action: TextInputAction::Send,
            },
            InputKind::Search => TextInputConfiguration {
                autocorrect: false,
                autocapitalize: Autocapitalize::None,
                suggestions: false,
                input_action: TextInputAction::Search,
            },
            InputKind::Phone | InputKind::Password | InputKind::Username => {
                TextInputConfiguration {
                    autocorrect: false,
                    autocapitalize: Autocapitalize::None,
                    suggestions: false,
                    input_action: TextInputAction::Done,
                }
            }
        }
    }
}

#[derive(Default)]
struct Multiline {
    scroll: gpui::ScrollHandle,
    rows: RefCell<Vec<Range<usize>>>,
    reveal: Cell<bool>,
    viewport: Cell<gpui::Size<Pixels>>,
}

impl Multiline {
    fn edited(&self) {
        self.rows.borrow_mut().clear();
        self.reveal.set(true);
    }

    fn row(&self, cursor: usize) -> usize {
        self.rows
            .borrow()
            .partition_point(|row| row.start <= cursor)
            .saturating_sub(1)
    }

    fn update_rows(&self, layout: &gpui::TextLayout) -> bool {
        let mut rows = self.rows.borrow_mut();
        let old_count = rows.len();
        rows.clear();
        let mut base = 0;
        for paragraph in layout.line_layouts() {
            let mut start = base;
            for b in paragraph.wrap_boundaries() {
                let end = base + paragraph.runs()[b.run_ix].glyphs[b.glyph_ix].index;
                if end > start {
                    rows.push(start..end);
                    start = end;
                }
            }
            rows.push(start..base + paragraph.len());
            base += paragraph.len() + 1;
        }
        old_count != rows.len()
    }

    fn render(
        self: Rc<Self>,
        value: String,
        (selection, marked, cursor): (Range<usize>, Option<Range<usize>>, usize),
        focused: bool,
        caret: gpui::Hsla,
        cx: &App,
    ) -> impl IntoElement + use<> {
        use gpui::{Bounds, HighlightStyle, UnderlineStyle, canvas, fill, point, size};
        let metrics = cx.product().metrics;
        let line_height = metrics.line_height_body().ceil();
        let stroke = metrics.hairline() * 2.;
        let show_cursor = focused && selection.is_empty();
        let clusters = crate::emoji::ranges(&value);
        // Selection and composition can overlap; styled text wants sorted,
        // disjoint spans, so cut at every boundary and style each piece by
        // what covers it. Marked (composing) text is underlined, the way
        // every IME shows text it has not committed yet.
        let mut cuts = vec![0, value.len(), selection.start, selection.end];
        if let Some(marked) = &marked {
            cuts.extend([marked.start, marked.end]);
        }
        cuts.sort_unstable();
        cuts.dedup();
        let highlights = cuts
            .windows(2)
            .filter_map(|cut| {
                let range = cut[0]..cut[1];
                let selected = !selection.is_empty()
                    && range.start >= selection.start
                    && range.end <= selection.end;
                let composing = marked
                    .as_ref()
                    .is_some_and(|m| range.start >= m.start && range.end <= m.end);
                (selected || composing).then_some((
                    range,
                    HighlightStyle {
                        background_color: selected.then(|| caret.opacity(0.32)),
                        underline: composing.then_some(UnderlineStyle {
                            thickness: stroke,
                            color: Some(caret),
                            wavy: false,
                        }),
                        ..Default::default()
                    },
                ))
            })
            .collect();
        let text =
            crate::emoji::styled(value.into(), highlights, &clusters, metrics.text_body(), cx);
        let layout = text.layout().clone();
        // GPUI can composite a scroller without prepainting its children.
        // Keep the caret with the text so both reuse the same frame.
        div()
            .id("draft-scroll")
            .relative()
            .track_scroll(&self.scroll)
            .overflow_hidden()
            .overflow_y_scroll()
            .w_full()
            .max_h(line_height * 5.)
            .pr(stroke)
            .line_height(line_height)
            .whitespace_normal()
            .child(text)
            .child(
                canvas(
                    move |_, window, _| {
                        let bounds = self.scroll.bounds();
                        let reflowed = self.update_rows(&layout);
                        let mut pos = layout.position_for_index(cursor)?;
                        // GPUI places a shared wrap boundary at the previous line's end.
                        // Arrow keys and the caret both treat it as the new line's start.
                        let row = self.row(cursor);
                        if self.rows.borrow().get(row)?.start == cursor {
                            pos = layout.bounds().origin + point(Pixels::ZERO, line_height * row);
                        }
                        let resized = self.viewport.replace(bounds.size) != bounds.size;
                        if self.reveal.replace(false) || resized || reflowed {
                            let offset = self.scroll.offset().y;
                            let delta = (bounds.bottom() - line_height - pos.y).min(Pixels::ZERO)
                                + (bounds.top() - pos.y).max(Pixels::ZERO);
                            let new_y =
                                (offset + delta).clamp(-self.scroll.max_offset().y, Pixels::ZERO);
                            if new_y != offset {
                                self.scroll.set_offset(point(Pixels::ZERO, new_y));
                                window.request_animation_frame();
                            }
                        }
                        pos.x = pos.x.min(bounds.right() - stroke).max(bounds.left());
                        show_cursor.then(|| Bounds::new(pos, size(stroke, line_height)))
                    },
                    move |_, cursor, window, _| {
                        if let Some(cursor) = cursor {
                            window.paint_quad(fill(cursor, caret));
                        }
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
    }
}

/// Stateful controller for a pure-GPUI [`TextInput`].
pub struct TextInputState {
    focus_handle: FocusHandle,
    value: String,
    cursor: usize,
    anchor: usize,
    /// The IME composition range, in bytes, while the platform is still
    /// composing. The text is already in `value` — composition edits it
    /// in place — and this range is what the next composition update or
    /// commit replaces, and what renders underlined.
    marked: Option<Range<usize>>,
    kind: InputKind,
    /// Kind declared by the element currently rendering this state.
    /// Reassigned every render (including to `None`), so a state reused
    /// by a different field never keeps the previous field's kind.
    element_kind: Option<InputKind>,
    preferred_column: Option<usize>,
    multiline: Option<Rc<Multiline>>,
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
            marked: None,
            kind: InputKind::default(),
            element_kind: None,
            preferred_column: None,
            multiline: None,
            placeholder: placeholder.into(),
            digits_only: false,
            max_len: None,
        }
    }

    pub fn multiline(mut self) -> Self {
        self.multiline = Some(Default::default());
        if self.kind == InputKind::Text {
            self.kind = InputKind::Message;
        }
        self
    }

    pub fn digits_only(mut self) -> Self {
        self.digits_only = true;
        if self.kind == InputKind::Text {
            self.kind = InputKind::Phone;
        }
        self
    }

    /// Declare what the field is for; see [`InputKind`]. The element's
    /// own [`TextInput::kind`] (and `masked()`, which means
    /// [`InputKind::Password`]) wins over this when both are given,
    /// because the element is what is on screen.
    pub fn kind(mut self, kind: InputKind) -> Self {
        self.kind = kind;
        self
    }

    fn effective_kind(&self) -> InputKind {
        self.element_kind.unwrap_or(self.kind)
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
        self.marked = None;
        if let Some(editor) = &self.multiline {
            editor.edited();
        }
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
        self.marked = None;
        if let Some(editor) = &self.multiline {
            editor.edited();
        }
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
            (!c.is_control() || (self.multiline.is_some() && *c == '\n'))
                && (!self.digits_only || c.is_ascii_digit())
        });
        if let Some(max) = self.max_len {
            iter.take(max).collect()
        } else {
            iter.collect()
        }
    }

    fn selection(&self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    fn move_cursor(&mut self, to: usize, extend: bool, cx: &mut Context<Self>) {
        // Leaving the composition range ends the composition; the text
        // stays, as committed. Without this a later commit would
        // replace the marked range at the new caret's expense.
        if self
            .marked
            .as_ref()
            .is_some_and(|marked| to < marked.start || to > marked.end)
        {
            self.marked = None;
        }
        self.preferred_column = None;
        self.cursor = to;
        if let Some(editor) = &self.multiline {
            editor.reveal.set(true);
        }
        if !extend {
            self.anchor = to;
        }
        cx.notify();
    }

    fn line_bounds(&self, at: usize) -> Range<usize> {
        let start = self.value[..at].rfind('\n').map_or(0, |i| i + 1);
        let end = self.value[at..]
            .find('\n')
            .map_or(self.value.len(), |i| at + i);
        start..end
    }

    fn move_vertical(&mut self, up: bool, extend: bool, cx: &mut Context<Self>) {
        let (line, next, soft_end) = if let Some(editor) = &self.multiline
            && !editor.rows.borrow().is_empty()
        {
            let ix = editor.row(self.cursor);
            let rows = editor.rows.borrow();
            let target = if up { ix.checked_sub(1) } else { Some(ix + 1) };
            let next = target.and_then(|i| rows.get(i).cloned());
            let soft_end = target.is_some_and(|i| {
                rows.get(i + 1)
                    .is_some_and(|following| rows[i].end == following.start)
            });
            (rows[ix].clone(), next, soft_end)
        } else {
            let line = self.line_bounds(self.cursor);
            let target = if up {
                line.start.checked_sub(1)
            } else {
                (line.end < self.value.len()).then_some(line.end + 1)
            };
            (line, target.map(|at| self.line_bounds(at)), false)
        };
        let Some(next) = next else {
            self.move_cursor(if up { 0 } else { self.value.len() }, extend, cx);
            return;
        };
        let column = self
            .preferred_column
            .unwrap_or_else(|| self.value[line.start..self.cursor].graphemes(true).count());
        let to = self.value[next.clone()]
            .grapheme_indices(true)
            .nth(column)
            .map_or_else(
                || {
                    if soft_end {
                        self.prev_char_boundary(next.end)
                    } else {
                        next.end
                    }
                },
                |(i, _)| next.start + i,
            );
        self.move_cursor(to, extend, cx);
        self.preferred_column = Some(column);
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        self.marked = None;
        self.anchor = 0;
        self.preferred_column = None;
        self.move_cursor(self.value.len(), true, cx);
    }

    /// Replace a byte range with already-filtered text, leaving the caret
    /// after it. Returns the range the text landed in. Composition state
    /// is the caller's to settle: this is the one edit every path shares,
    /// so marked text cannot be left pointing at shifted bytes by a path
    /// that forgot.
    fn replace_range(
        &mut self,
        range: Range<usize>,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Range<usize> {
        let start = range.start;
        let end = start + text.len();
        self.value.replace_range(range, text);
        if let Some(editor) = &self.multiline {
            editor.edited();
        }
        // Insertion can join the following combining marks or emoji into a cluster.
        let caret = if end == self.value.len() {
            end
        } else {
            self.value
                .grapheme_indices(true)
                .map(|(i, _)| i)
                .find(|&i| i >= end)
                .unwrap_or(self.value.len())
        };
        self.move_cursor(caret, false, cx);
        cx.emit(InputEvent::Change(self.value.clone()));
        start..end
    }

    fn replace_selection(&mut self, text: &str, cx: &mut Context<Self>) {
        // A direct edit ends any composition: the marked range it was
        // tracking no longer describes the text around the caret.
        self.marked = None;
        let range = self.selection();
        self.replace_range(range, text, cx);
    }

    /// The text an edit may actually insert over `range`: filtered for
    /// the field, and truncated so the result stays within `max_len`
    /// counting what the range already holds as free.
    fn filtered_insert(&self, range: &Range<usize>, raw: &str) -> String {
        let mut clean = self.filter_text(raw);
        if let Some(max) = self.max_len {
            let remaining = self.value.chars().count() - self.value[range.clone()].chars().count();
            if let Some((at, _)) = clean.char_indices().nth(max.saturating_sub(remaining)) {
                clean.truncate(at);
            }
        }
        clean
    }

    fn insert_text(&mut self, raw: &str, cx: &mut Context<Self>) {
        let clean = self.filtered_insert(&self.selection(), raw);
        if !clean.is_empty() {
            self.replace_selection(&clean, cx);
        }
    }

    /// Byte offset to UTF-16 code units, the platform's currency.
    fn utf16_offset(&self, byte: usize) -> usize {
        self.value[..byte.min(self.value.len())]
            .chars()
            .map(char::len_utf16)
            .sum()
    }

    fn utf16_range(&self, range: &Range<usize>) -> Range<usize> {
        self.utf16_offset(range.start)..self.utf16_offset(range.end)
    }

    /// UTF-16 code units to a byte offset. An offset landing inside a
    /// surrogate pair floors to that character's start; the platform is
    /// told the adjusted range wherever it asks, so nothing is silently
    /// widened.
    fn byte_offset(&self, utf16: usize) -> usize {
        let mut units = 0;
        for (byte, ch) in self.value.char_indices() {
            if units + ch.len_utf16() > utf16 {
                return byte;
            }
            units += ch.len_utf16();
        }
        self.value.len()
    }

    fn byte_range(&self, range: &Range<usize>) -> Range<usize> {
        let start = self.byte_offset(range.start);
        start..self.byte_offset(range.end).max(start)
    }

    /// One platform text edit, in UTF-16: replace `range` (or the marked
    /// range, or the selection, in that order — the contract every IME
    /// speaks) with `text`, optionally leaving the result marked as
    /// still composing.
    ///
    /// This is the whole of IME support in one place: composition
    /// updates, commits, autocorrect rewrites, suggestion picks and
    /// software-keyboard deletions all arrive as this call with
    /// different ranges. `new_selected` is relative to the marked text,
    /// as `setMarkedText` defines it.
    fn replace_range_utf16(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        mark: bool,
        new_selected: Option<Range<usize>>,
        cx: &mut Context<Self>,
    ) {
        let target = match range {
            Some(range) => self.byte_range(&range),
            None => self.marked.clone().unwrap_or_else(|| self.selection()),
        };
        let clean = self.filtered_insert(&target, text);
        // Nonempty input that filters to nothing (a letter pasted into
        // a digits field) is rejected, not a deletion of the selection.
        // Empty input still replaces: that is how software keyboards
        // delete.
        if !text.is_empty() && clean.is_empty() {
            return;
        }
        let landed = self.replace_range(target, &clean, cx);
        if mark && !landed.is_empty() {
            self.marked = Some(landed.clone());
            if let Some(selected) = new_selected {
                // Relative to the marked text, in UTF-16; clamp into it
                // rather than trusting the platform's arithmetic.
                let marked_text = &self.value[landed.clone()];
                let within = |units: usize| {
                    let mut seen = 0;
                    for (byte, ch) in marked_text.char_indices() {
                        if seen + ch.len_utf16() > units {
                            return landed.start + byte;
                        }
                        seen += ch.len_utf16();
                    }
                    landed.end
                };
                self.anchor = within(selected.start);
                self.cursor = within(selected.end).max(self.anchor);
                cx.notify();
            }
        } else {
            self.marked = None;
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

    /// Handle a keystroke; answers whether the field consumed it.
    ///
    /// Consumed is load-bearing, not bookkeeping. Printable text is
    /// deliberately not consumed or inserted here: the registered
    /// input handler (`replace_text_in_range`) is the single insert
    /// path, because Windows queues WM_CHAR before WM_KEYDOWN dispatch
    /// (consuming the keydown cannot retract it) while other backends
    /// offer a propagated keystroke to the handler after dispatch.
    /// Editing/navigation keys this returns true for stop propagation,
    /// so app shortcuts and paste (which the web backend delivers as
    /// its own event, cancelled by a stopped keydown) keep working.
    pub fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        masked: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = event.keystroke.key.as_str();
        let mods = &event.keystroke.modifiers;
        let cmd = mods.platform || mods.control;

        // While composing, the IME owns editing keys: it is already
        // rewriting the marked range through the input handler, and a
        // keydown edit underneath it would desynchronise the two.
        if self.marked.is_some() && !cmd {
            // A printable keystroke while composing is the composition
            // committing (Linux dead keys deliver the composed character
            // as key_char): leave it unconsumed so the backend offers it
            // to the handler, which replaces the marked range with it.
            if event.keystroke.key_char.is_some() {
                return false;
            }
            if matches!(key, "backspace" | "delete" | "enter") {
                return true;
            }
        }

        if cmd {
            return match key {
                // Not consumed: on the web, paste arrives as a DOM paste
                // event through the input handler, and stopping this
                // keydown would cancel it. The clipboard read here is
                // the native path, where no such event exists.
                "v" | "V" => {
                    if let Some(item) = cx.read_from_clipboard()
                        && let Some(text) = item.text()
                    {
                        self.insert_text(&text, cx);
                    }
                    false
                }
                "home" => {
                    self.move_cursor(0, mods.shift, cx);
                    true
                }
                "end" => {
                    self.move_cursor(self.value.len(), mods.shift, cx);
                    true
                }
                "a" | "A" => {
                    self.select_all(cx);
                    true
                }
                "c" | "C" | "x" | "X" if !masked && !self.selection().is_empty() => {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                        self.value[self.selection()].to_owned(),
                    ));
                    if key.eq_ignore_ascii_case("x") {
                        self.replace_selection("", cx);
                    }
                    true
                }
                "backspace" if !self.selection().is_empty() => {
                    self.replace_selection("", cx);
                    true
                }
                "backspace" => {
                    self.clear(cx);
                    true
                }
                _ => false,
            };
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
                true
            }
            "up" | "down" if self.multiline.is_some() => {
                self.move_vertical(key == "up", mods.shift, cx);
                true
            }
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
                true
            }
            "enter" if self.multiline.is_some() && mods.shift => {
                self.insert_text("\n", cx);
                true
            }
            "enter" if !mods.alt && !mods.shift => {
                cx.emit(InputEvent::Submit(self.value.clone()));
                true
            }
            "enter" => false,
            // Printable text is not inserted here: the registered
            // input handler is the single insert path on every
            // backend. Windows queues WM_CHAR before WM_KEYDOWN is
            // dispatched, so inserting here too would double every
            // character there; elsewhere the propagated keydown is
            // what offers the character to the handler.
            _ => false,
        }
    }
}

impl Focusable for TextInputState {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<InputEvent> for TextInputState {}

/// The platform's view of the field: IME composition, software-keyboard
/// edits, autocorrect and suggestions, all in UTF-16.
///
/// Registering this is what makes a field a text field to the platform
/// at all. Without it there is no composition, no autocorrect context,
/// and — on a phone — no keyboard: the backend only summons one for a
/// focused input handler. The element registers it in paint, while
/// focused; see `TextInput::render`.
impl EntityInputHandler for TextInputState {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let bytes = self.byte_range(&range);
        *adjusted_range = Some(self.utf16_range(&bytes));
        // A password field never hands the platform its text: the web
        // backend mirrors what it is given into a DOM element, and a
        // suggestion strip has no business reading a password. Bullets
        // one per UTF-16 unit keep every offset the platform computes
        // aligned with the real text.
        if self.effective_kind() == InputKind::Password {
            let units: usize = self.value[bytes].chars().map(char::len_utf16).sum();
            return Some("•".repeat(units));
        }
        Some(self.value[bytes].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.utf16_range(&self.selection()),
            reversed: self.cursor < self.anchor,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked.as_ref().map(|marked| self.utf16_range(marked))
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.marked.take().is_some() {
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace_range_utf16(range, text, false, None, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace_range_utf16(range, new_text, true, new_selected_range, cx);
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // The field's own bounds: exact caret geometry lives in the
        // text layout, which single-line fields do not retain, and the
        // candidate window only needs to land beside the field.
        Some(element_bounds)
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.utf16_offset(self.cursor))
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bytes = self.byte_range(&range_utf16);
        if self
            .marked
            .as_ref()
            .is_some_and(|marked| bytes.start < marked.start || bytes.end > marked.end)
        {
            self.marked = None;
        }
        self.anchor = bytes.start;
        self.cursor = bytes.end;
        self.preferred_column = None;
        if let Some(editor) = &self.multiline {
            editor.reveal.set(true);
        }
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.utf16_offset(self.value.len()))
    }

    fn text_input_configuration(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> TextInputConfiguration {
        self.effective_kind().configuration()
    }

    fn text_input_editable_range(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        // The whole field, and nothing beyond it: a mirrored IME buffer
        // may rewrite a word, never reach outside the field.
        Some(0..self.utf16_offset(self.value.len()))
    }
}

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
    kind: Option<InputKind>,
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
            kind: None,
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
    /// Also declares the field a password to the platform keyboard: no
    /// autocorrect, no suggestions, and only bullets are ever mirrored
    /// to it. See [`InputKind::Password`].
    pub fn masked(mut self) -> Self {
        self.masked = true;
        self.kind = Some(InputKind::Password);
        self
    }

    /// Declare what the field is for; see [`InputKind`]. Wins over the
    /// state's own kind, because the element is what is on screen.
    pub fn kind(mut self, kind: InputKind) -> Self {
        self.kind = Some(kind);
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
        // The element's kind wins over the state's: it is what is on
        // screen, and `masked()` declares Password through it. A field
        // wearing a search or phone icon is that kind of field whether
        // or not the caller remembered to say so. Settled here,
        // silently, so the configuration the platform is forwarded in
        // paint already matches the field being painted.
        // Masked wins over an explicit kind: display and platform
        // configuration must agree that this is a password.
        let declared_kind = if self.masked {
            Some(InputKind::Password)
        } else {
            self.kind.or(match self.leading_icon {
                Some(IconName::Search) => Some(InputKind::Search),
                Some(IconName::Phone) => Some(InputKind::Phone),
                Some(IconName::AtSign) => Some(InputKind::Username),
                _ => None,
            })
        };
        if self.state.read(cx).element_kind != declared_kind {
            self.state.update(cx, |s, _| s.element_kind = declared_kind);
        }
        let theme = cx.theme();
        let metrics = cx.product().metrics;

        let (focus_handle, value, selection, marked, cursor, placeholder, editor) = {
            let s = self.state.read(cx);
            (
                s.focus_handle.clone(),
                s.value.clone(),
                s.selection(),
                s.marked.clone(),
                s.cursor,
                s.placeholder.clone(),
                s.multiline.clone(),
            )
        };
        let is_focused = focus_handle.is_focused(window);
        let border_color = if is_focused {
            theme.ring
        } else {
            theme.border_subtle
        };
        let click_state = self.state.clone();
        let ime_state = self.state.clone();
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
        let text_body = if let Some(editor) = editor.filter(|_| !self.masked && !value.is_empty()) {
            div()
                .w_full()
                .text_size(text_sz)
                .text_color(fg)
                .when_some(self.font_weight_override, |el, w| el.font_weight(w))
                .child(editor.render(
                    value,
                    (selection, marked, cursor),
                    is_focused,
                    caret_color,
                    cx,
                ))
                .into_any_element()
        } else if value.is_empty() && !is_focused {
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
            // Cut the line at every boundary that changes its styling —
            // selection, composition, caret — and draw each piece by
            // what covers it. Marked text is underlined, as in the
            // multiline editor.
            let line = value.as_str();
            let mut cuts = vec![0, line.len(), selection.start, selection.end, cursor];
            if let Some(marked) = &marked {
                cuts.extend([marked.start, marked.end]);
            }
            cuts.sort_unstable();
            cuts.dedup();
            let mut pieces: Vec<gpui::AnyElement> = Vec::new();
            for cut in cuts.windows(2) {
                let range = cut[0]..cut[1];
                if is_focused && selection.is_empty() && range.start == cursor {
                    pieces.push(
                        div()
                            .w(metrics.hairline() * 2.0)
                            .h(text_sz)
                            .bg(caret_color)
                            .flex_shrink_0()
                            .into_any_element(),
                    );
                }
                if range.is_empty() {
                    continue;
                }
                let selected = !selection.is_empty()
                    && range.start >= selection.start
                    && range.end <= selection.end;
                let composing = marked
                    .as_ref()
                    .is_some_and(|m| range.start >= m.start && range.end <= m.end);
                pieces.push(
                    div()
                        .when(selected, |el| el.bg(caret_color.opacity(0.32)))
                        .when(composing, |el| el.border_b_1().border_color(caret_color))
                        .child(display(&line[range]))
                        .into_any_element(),
                );
            }
            if is_focused && selection.is_empty() && cursor == line.len() {
                pieces.push(
                    div()
                        .w(metrics.hairline() * 2.0)
                        .h(text_sz)
                        .bg(caret_color)
                        .flex_shrink_0()
                        .into_any_element(),
                );
            }
            div()
                .text_size(text_sz)
                .text_color(fg)
                .when_some(self.font_weight_override, |el, w| el.font_weight(w))
                .flex()
                .items_center()
                .min_h(text_sz)
                .when(self.centered, |el| el.justify_center())
                .overflow_hidden()
                .whitespace_nowrap()
                .children(pieces)
                .when(value.is_empty(), |el| {
                    el.child(
                        div()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(muted)
                            .child(placeholder.clone()),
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
            .relative()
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
                        // A tap is the gesture a dismissed software
                        // keyboard waits for: focus alone does not
                        // reopen it, by design, or repainting would
                        // undo every dismissal.
                        window.request_virtual_keyboard();
                    })
                    .on_key_down(move |event, _, cx| {
                        let consumed =
                            key_state.update(cx, |s, cx| s.handle_key_down(event, self.masked, cx));
                        if consumed {
                            cx.stop_propagation();
                        }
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
            // Registering the input handler in paint, while focused, is
            // what makes this a text field to the platform: composition,
            // autocorrect and the software keyboard all hang off it.
            // Unfocused fields register nothing, so the platform's
            // configuration and keyboard belong to whoever has focus.
            .when(is_focused && !self.disabled, |el| {
                let focus_handle = focus_handle.clone();
                el.child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, cx| {
                            window.handle_input(
                                &focus_handle,
                                ElementInputHandler::new(bounds, ime_state),
                                cx,
                            );
                        },
                    )
                    .absolute()
                    .inset_0()
                    .size_full(),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AppContext as _;

    #[test]
    fn composer_reflows_after_paste_resize_and_deletion() {
        use gpui::{
            PlatformInput, Render, ScrollDelta, ScrollEvent, TouchPhase, canvas, point, px, size,
        };
        use std::sync::Arc;

        struct Fixture {
            input: Entity<TextInputState>,
            width: Pixels,
            height: Rc<Cell<Pixels>>,
        }
        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let height = self.height.clone();
                div()
                    .size_full()
                    .bg(cx.theme().elevated)
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .w(self.width)
                            .relative()
                            .child(TextInput::new("draft", self.input.clone()).borderless())
                            .child(
                                canvas(
                                    move |bounds, _, _| height.set(bounds.size.height),
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .inset_0()
                                .size_full(),
                            ),
                    )
            }
        }
        let mut cx = gpui::HeadlessAppContext::new(Arc::new(
            gpui_wgpu::CosmicTextSystem::new_without_system_fonts("IBM Plex Sans"),
        ));
        cx.update(|cx| {
            crate::platform::fonts(cx);
            crate::theme::init(cx);
        });
        let input = cx.new(|cx| TextInputState::new("", cx).multiline());
        let height = Rc::new(Cell::new(Pixels::ZERO));
        let window = cx
            .open_window(size(px(800.), px(500.)), |window, cx| {
                window.set_view_retention(true);
                window.set_scroll_layers(true);
                input.read(cx).focus_handle.clone().focus(window, cx);
                cx.new(|_| Fixture {
                    input: input.clone(),
                    width: px(160.),
                    height: height.clone(),
                })
            })
            .unwrap();
        let editor = cx.update(|cx| input.read(cx).multiline.clone().unwrap());
        let measure = |cx: &mut gpui::HeadlessAppContext, width, text: &str| {
            input.update(cx, |s, cx| {
                if s.value() != text {
                    s.select_all(cx);
                    s.insert_text(text, cx);
                }
            });
            window
                .update(cx, |fixture, w, cx| {
                    fixture.width = px(width);
                    w.refresh();
                    cx.notify();
                })
                .unwrap();
            cx.update_window(window.into(), |_, w, cx| w.draw(cx).clear(cx))
                .unwrap();
            height.get()
        };
        let single = measure(&mut cx, 160., "hi");
        let two = measure(&mut cx, 160., "hi\n");
        assert!(two > single, "{single:?}, {two:?}");
        let word = "W".repeat(36);
        let wrapped = measure(&mut cx, 160., &word);
        assert!(
            wrapped >= two,
            "long token must wrap: {wrapped:?} vs {two:?}"
        );
        assert_eq!(measure(&mut cx, 780., &word), single);
        let pasted = "word ".repeat(200);
        let capped = measure(&mut cx, 160., &pasted);
        assert!(editor.scroll.max_offset().y > Pixels::ZERO);
        assert_eq!(editor.scroll.offset().y, -editor.scroll.max_offset().y);
        cx.update_window(window.into(), |_, w, cx| {
            w.draw(cx).clear(cx);
            w.reset_layout_stats();
        })
        .unwrap();
        for _ in 0..12 {
            cx.update_window(window.into(), |_, w, cx| {
                let before = editor.scroll.offset().y;
                w.dispatch_event(
                    PlatformInput::Scroll(ScrollEvent {
                        position: editor.scroll.bounds().center(),
                        delta: ScrollDelta::Pixels(point(Pixels::ZERO, px(6.))),
                        touch_phase: TouchPhase::Moved,
                        ..Default::default()
                    }),
                    cx,
                );
                w.draw(cx).clear(cx);
                assert!(editor.scroll.offset().y > before);
            })
            .unwrap();
        }
        cx.update_window(window.into(), |_, w, _| {
            let stats = w.layout_stats();
            assert!(
                stats.layer_frames_composited > stats.layer_frames_repainted,
                "{stats:?}"
            );
        })
        .unwrap();
        input.update(&mut cx, |s, cx| s.insert_text("\nnext", cx));
        cx.update_window(window.into(), |_, w, cx| w.draw(cx).clear(cx))
            .unwrap();
        assert_eq!(editor.scroll.offset().y, -editor.scroll.max_offset().y);
        assert_eq!(editor.rows.borrow().last().unwrap().end, pasted.len() + 5);
        measure(&mut cx, 160., &pasted);
        input.update(&mut cx, |s, cx| s.move_cursor(0, false, cx));
        measure(&mut cx, 160., &pasted);
        assert_eq!(editor.scroll.offset().y, Pixels::ZERO);
        input.update(&mut cx, |s, cx| s.move_cursor(s.value.len(), false, cx));
        measure(&mut cx, 160., &pasted);
        assert_eq!(editor.scroll.offset().y, -editor.scroll.max_offset().y);
        editor
            .scroll
            .set_offset(gpui::point(Pixels::ZERO, Pixels::ZERO));
        assert_eq!(measure(&mut cx, 160., &pasted), capped);
        assert_eq!(editor.scroll.offset().y, Pixels::ZERO);
        input.update(&mut cx, |s, cx| {
            s.move_cursor(0, false, cx);
            s.move_vertical(false, true, cx);
            assert_eq!(s.cursor, editor.rows.borrow()[1].start);
            assert_eq!(s.anchor, 0);
            s.move_vertical(true, false, cx);
            assert_eq!(s.cursor, 0);
            s.move_cursor(s.value.len(), false, cx);
        });
        measure(&mut cx, 160., &pasted);
        assert_eq!(editor.scroll.offset().y, -editor.scroll.max_offset().y);
        assert_eq!(capped, measure(&mut cx, 160., "a\nb\nc\nd\ne"));
        input.update(&mut cx, |s, cx| {
            s.move_cursor(1, false, cx);
            s.move_cursor(s.value.len(), true, cx);
            s.replace_selection("", cx);
        });
        assert_eq!(measure(&mut cx, 160., "a"), single);
        assert_eq!(editor.scroll.offset().y, Pixels::ZERO);
    }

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

    #[gpui::test]
    fn composition_marks_then_commits_without_duplicating(cx: &mut gpui::TestAppContext) {
        let input = cx.new(|cx| TextInputState::new("", cx).multiline());
        input.update(cx, |s, cx| {
            s.insert_text("hi ", cx);
            // Composition updates rewrite the marked range in place.
            s.replace_range_utf16(None, "に", true, None, cx);
            assert_eq!(s.value(), "hi に");
            assert_eq!(s.marked, Some(3..6));
            s.replace_range_utf16(None, "にほ", true, Some(1..1), cx);
            assert_eq!(s.value(), "hi にほ");
            assert_eq!(s.marked, Some(3..9));
            assert_eq!(s.cursor, 6, "new selection is relative to the marked text");
            // The commit replaces the marked range, not the selection:
            // inserting at the caret here would duplicate the word.
            s.replace_range_utf16(None, "日本", false, None, cx);
            assert_eq!(s.value(), "hi 日本");
            assert_eq!(s.marked, None);
            assert_eq!(s.cursor, s.value.len());
            // Unmarking keeps the composed text as committed.
            s.replace_range_utf16(None, "x", true, None, cx);
            s.marked = None;
            assert_eq!(s.value(), "hi 日本x");
            // A cancelled composition deletes its marked range.
            s.replace_range_utf16(None, "y", true, None, cx);
            s.replace_range_utf16(None, "", false, None, cx);
            assert_eq!(s.value(), "hi 日本x");
        });
    }

    #[gpui::test]
    fn platform_ranges_are_utf16_and_snap_to_characters(cx: &mut gpui::TestAppContext) {
        let input = cx.new(|cx| TextInputState::new("", cx));
        input.update(cx, |s, cx| {
            // 🙂 is 4 bytes, 2 UTF-16 units; é below is one of each.
            s.set_value("a🙂bé", cx);
            assert_eq!(s.utf16_offset(s.value.len()), 5);
            assert_eq!(s.byte_offset(2), 1, "inside a surrogate pair floors");
            assert_eq!(s.byte_offset(3), 5);
            assert_eq!(s.byte_range(&(1..3)), 1..5);
            // An autocorrect rewrite of the emoji, addressed in UTF-16.
            s.replace_range_utf16(Some(1..3), "ok", false, None, cx);
            assert_eq!(s.value(), "aokbé");
            // A software-keyboard deletion arrives as an empty replace
            // of the range before the caret.
            s.move_cursor(3, false, cx);
            s.replace_range_utf16(Some(2..3), "", false, None, cx);
            assert_eq!(s.value(), "aobé");
        });
    }

    #[gpui::test]
    fn platform_edits_respect_field_filtering_and_length(cx: &mut gpui::TestAppContext) {
        let input = cx.new(|cx| TextInputState::new("", cx).digits_only().max_len(4));
        input.update(cx, |s, cx| {
            s.replace_range_utf16(None, "+55 (11) 9", false, None, cx);
            assert_eq!(s.value(), "5511");
            assert_eq!(s.kind, InputKind::Phone);
        });
        let form = cx.new(|cx| TextInputState::new("", cx));
        form.update(cx, |s, cx| {
            s.replace_range_utf16(None, "a\nb", false, None, cx);
            assert_eq!(s.value(), "ab", "single-line fields strip newlines");
        });
    }

    #[test]
    fn field_kinds_map_to_keyboard_configuration() {
        let message = InputKind::Message.configuration();
        assert!(message.autocorrect && message.suggestions);
        assert_eq!(message.autocapitalize, Autocapitalize::Sentences);
        assert_eq!(message.input_action, TextInputAction::Send);
        for kind in [
            InputKind::Search,
            InputKind::Phone,
            InputKind::Password,
            InputKind::Username,
        ] {
            let config = kind.configuration();
            assert!(!config.autocorrect && !config.suggestions, "{kind:?}");
            assert_eq!(config.autocapitalize, Autocapitalize::None);
        }
        assert_eq!(
            InputKind::Search.configuration().input_action,
            TextInputAction::Search
        );
    }

    #[gpui::test]
    fn printable_keydown_is_left_to_the_input_handler(cx: &mut gpui::TestAppContext) {
        use gpui::{Keystroke, Modifiers};
        let key = |key: &str, key_char: Option<&str>| KeyDownEvent {
            keystroke: Keystroke {
                modifiers: Modifiers::default(),
                key: key.into(),
                key_char: key_char.map(Into::into),
            },
            is_held: false,
            prefer_character_input: false,
        };
        let input = cx.new(|cx| TextInputState::new("", cx));
        input.update(cx, |s, cx| {
            // Printable keys are neither inserted nor consumed here:
            // the platform handler inserts them (Windows queues WM_CHAR
            // before keydown dispatch, so inserting here would double).
            assert!(!s.handle_key_down(&key("a", Some("a")), false, cx));
            assert_eq!(s.value(), "");
            s.replace_range_utf16(None, "a", false, None, cx);
            assert!(s.handle_key_down(&key("backspace", None), false, cx));
            assert_eq!(s.value(), "");
            // Keys the field does not own propagate to the app.
            assert!(!s.handle_key_down(&key("tab", None), false, cx));
            assert!(!s.handle_key_down(&key("escape", None), false, cx));
            // While composing, editing keys belong to the IME: consumed,
            // but the marked text is not edited underneath it.
            s.replace_range_utf16(None, "に", true, None, cx);
            assert!(s.handle_key_down(&key("backspace", None), false, cx));
            assert!(s.handle_key_down(&key("enter", None), false, cx));
            assert_eq!(s.value(), "に");
            assert!(s.marked.is_some());
            // A composed character commits through the handler, which
            // replaces the marked range instead of appending to it.
            assert!(!s.handle_key_down(&key("é", Some("é")), false, cx));
            s.replace_range_utf16(None, "é", false, None, cx);
            assert_eq!(s.value(), "é");
            assert!(s.marked.is_none());
        });
    }

    #[gpui::test]
    fn a_focused_field_registers_and_answers_the_platform(cx: &mut gpui::TestAppContext) {
        use gpui::{Render, size};
        struct Fixture {
            input: Entity<TextInputState>,
        }
        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .child(TextInput::new("field", self.input.clone()))
            }
        }
        cx.update(|cx| {
            crate::platform::fonts(cx);
            crate::theme::init(cx);
        });
        let input = cx.new(|cx| TextInputState::new("", cx).multiline());
        let window = cx.open_window(size(gpui::px(400.), gpui::px(200.)), |_, _| Fixture {
            input: input.clone(),
        });
        // Focus and paint: paint is where the input handler registers,
        // and a registration outside paint trips GPUI's debug assert.
        window
            .update(cx, |_, w, cx| {
                input.read(cx).focus_handle.clone().focus(w, cx);
            })
            .unwrap();
        cx.update_window(window.into(), |_, w, cx| w.draw(cx).clear(cx))
            .unwrap();
        // Typing lands once, through the input handler alone.
        cx.simulate_input(window.into(), "ab");
        input.read_with(cx, |s, _| assert_eq!(s.value(), "ab"));
        // The handler answers in UTF-16, with the composer's configuration.
        window
            .update(cx, |_, w, cx| {
                input.update(cx, |s, cx| {
                    assert_eq!(
                        s.text_input_configuration(w, cx),
                        InputKind::Message.configuration()
                    );
                    assert_eq!(s.text_length_utf16(w, cx), Some(2));
                    let mut adjusted = None;
                    assert_eq!(
                        s.text_for_range(0..2, &mut adjusted, w, cx).as_deref(),
                        Some("ab")
                    );
                    assert_eq!(adjusted, Some(0..2));
                    let selected = s.selected_text_range(false, w, cx).unwrap();
                    assert_eq!(selected.range, 2..2);
                    assert!(!selected.reversed);
                    assert_eq!(s.marked_text_range(w, cx), None);
                    s.replace_and_mark_text_in_range(None, "に", None, w, cx);
                    assert_eq!(s.marked_text_range(w, cx), Some(2..3));
                    s.unmark_text(w, cx);
                    assert_eq!(s.marked_text_range(w, cx), None);
                    assert_eq!(s.value(), "abに");
                });
            })
            .unwrap();
    }
}
