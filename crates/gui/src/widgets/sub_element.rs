//! Tier 3 (`SubElement`): Logical groupings (`Stack`, `Row`, `ActionBar`, `StepList`, `Disclosure`).

use gpui::{
    App, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _,
};

use super::hierarchy::{
    Align, Children, ContentElement, Relevancy, Rhythm, SubElement, SurfaceDepth, relevancy_ink,
    rhythm_gap, surface_bg,
};
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};

/// Vertical composition of nested [`SubElement`]s (e.g., `Stack` + `ActionBar` + `Disclosure`)
/// that can be animated or swapped together as one cohesive Tier-3 block inside a [`Card`](super::Card).
#[derive(IntoElement)]
pub struct SubGroup {
    rhythm: Rhythm,
    children: Children,
}

impl SubGroup {
    pub fn new() -> Self {
        Self {
            rhythm: Rhythm::Relaxed,
            children: Vec::new(),
        }
    }

    pub fn rhythm(mut self, rhythm: Rhythm) -> Self {
        self.rhythm = rhythm;
        self
    }

    pub fn child(mut self, child: impl SubElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }
}

impl Default for SubGroup {
    fn default() -> Self {
        Self::new()
    }
}

impl SubElement for SubGroup {}

impl RenderOnce for SubGroup {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let gap = rhythm_gap(self.rhythm, cx.product().metrics);
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(gap)
            .children(self.children)
    }
}

/// Vertical group of [`ContentElement`]s with consistent rhythm.
#[derive(IntoElement)]
pub struct Stack {
    rhythm: Rhythm,
    align: Align,
    children: Children,
}

impl Stack {
    pub fn new() -> Self {
        Self {
            rhythm: Rhythm::Normal,
            align: Align::Stretch,
            children: Vec::new(),
        }
    }

    pub fn rhythm(mut self, rhythm: Rhythm) -> Self {
        self.rhythm = rhythm;
        self
    }

    pub fn align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }

    pub fn child(mut self, child: impl ContentElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }

    #[allow(dead_code)]
    pub fn children(mut self, children: impl IntoIterator<Item = impl ContentElement>) -> Self {
        self.children
            .extend(children.into_iter().map(IntoElement::into_any_element));
        self
    }

    #[allow(dead_code)]
    pub fn when_some<T>(self, option: Option<T>, f: impl FnOnce(Self, T) -> Self) -> Self {
        match option {
            Some(value) => f(self, value),
            None => self,
        }
    }
}

impl Default for Stack {
    fn default() -> Self {
        Self::new()
    }
}

impl SubElement for Stack {}

impl RenderOnce for Stack {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let gap = rhythm_gap(self.rhythm, cx.product().metrics);
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(gap)
            .map(|el| match self.align {
                Align::Start => el.items_start(),
                Align::Center => el.items_center(),
                Align::End => el.items_end(),
                Align::Stretch => el,
            })
            .children(self.children)
    }
}

/// Horizontal group of [`ContentElement`]s.
#[derive(IntoElement)]
pub struct Row {
    rhythm: Rhythm,
    align: Align,
    justify_between: bool,
    wrap: bool,
    children: Children,
}

impl Row {
    pub fn new() -> Self {
        Self {
            rhythm: Rhythm::Normal,
            align: Align::Center,
            justify_between: false,
            wrap: false,
            children: Vec::new(),
        }
    }

    pub fn rhythm(mut self, rhythm: Rhythm) -> Self {
        self.rhythm = rhythm;
        self
    }

    #[allow(dead_code)]
    pub fn align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }

    pub fn justify_between(mut self) -> Self {
        self.justify_between = true;
        self
    }

    #[allow(dead_code)]
    pub fn wrap(mut self) -> Self {
        self.wrap = true;
        self
    }

    pub fn child(mut self, child: impl ContentElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }
}

impl Default for Row {
    fn default() -> Self {
        Self::new()
    }
}

impl SubElement for Row {}

impl RenderOnce for Row {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let gap = rhythm_gap(self.rhythm, cx.product().metrics);
        div()
            .w_full()
            .flex()
            .flex_row()
            .gap(gap)
            .when(self.wrap, |el| el.flex_wrap())
            .when(self.justify_between, |el| el.justify_between())
            .map(|el| match self.align {
                Align::Start => el.items_start(),
                Align::Center => el.items_center(),
                Align::End => el.items_end(),
                Align::Stretch => el.items_stretch(),
            })
            .children(self.children)
    }
}

/// Standardized button cluster inside a [`Card`](super::Card) or [`Region`](super::Region).
#[derive(IntoElement)]
pub struct ActionBar {
    rhythm: Rhythm,
    centered: bool,
    children: Children,
}

impl ActionBar {
    pub fn new() -> Self {
        Self {
            rhythm: Rhythm::Relaxed,
            centered: false,
            children: Vec::new(),
        }
    }

    pub fn centered(mut self) -> Self {
        self.centered = true;
        self
    }

    pub fn child(mut self, child: impl ContentElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }

    pub fn when_some<T>(self, option: Option<T>, f: impl FnOnce(Self, T) -> Self) -> Self {
        match option {
            Some(value) => f(self, value),
            None => self,
        }
    }
}

impl Default for ActionBar {
    fn default() -> Self {
        Self::new()
    }
}

impl SubElement for ActionBar {}

impl RenderOnce for ActionBar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let gap = rhythm_gap(self.rhythm, cx.product().metrics);
        div()
            .w_full()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(gap)
            .when(self.centered, |el| el.justify_center())
            .children(self.children)
    }
}

/// Vertical ordered list of step / pillar items.
#[derive(IntoElement)]
pub struct StepList {
    rhythm: Rhythm,
    children: Children,
}

impl StepList {
    pub fn new() -> Self {
        Self {
            rhythm: Rhythm::Relaxed,
            children: Vec::new(),
        }
    }

    pub fn rhythm(mut self, rhythm: Rhythm) -> Self {
        self.rhythm = rhythm;
        self
    }

    #[allow(dead_code)]
    pub fn item(mut self, item: impl ContentElement) -> Self {
        self.children.push(item.into_any_element());
        self
    }

    pub fn items(mut self, items: impl IntoIterator<Item = impl ContentElement>) -> Self {
        self.children
            .extend(items.into_iter().map(IntoElement::into_any_element));
        self
    }
}

impl Default for StepList {
    fn default() -> Self {
        Self::new()
    }
}

impl SubElement for StepList {}

impl RenderOnce for StepList {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let gap = rhythm_gap(self.rhythm, cx.product().metrics);
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(gap)
            .children(self.children)
    }
}

type ClickFn = Box<dyn Fn(&mut Window, &mut App) + 'static>;

/// Collapsible disclosure sub-element for secondary/technical details.
#[derive(IntoElement)]
pub struct Disclosure {
    id: SharedString,
    label: SharedString,
    open: bool,
    body: String,
    on_toggle: Option<ClickFn>,
}

impl Disclosure {
    pub fn new(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        open: bool,
        body: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            open,
            body: body.into(),
            on_toggle: None,
        }
    }

    pub fn on_toggle(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_toggle = Some(Box::new(handler));
        self
    }
}

impl SubElement for Disclosure {}

impl RenderOnce for Disclosure {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let label_ink = relevancy_ink(Relevancy::Muted, cx);
        let hover_ink = theme.foreground;
        let inset_bg = surface_bg(SurfaceDepth::Inset, cx);
        let border = theme.border_subtle;
        let radius = theme.radius_md;
        let mono_font = theme.mono_font_family.clone();

        div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(metrics.space_md())
            .child(
                div()
                    .id(self.id)
                    .px(metrics.space_md())
                    .py(metrics.space_xs())
                    .rounded(theme.radius_sm)
                    .cursor_pointer()
                    .text_size(metrics.text_meta())
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(label_ink)
                    .hover(move |s| s.text_color(hover_ink))
                    .when_some(self.on_toggle, |el, handler| {
                        el.on_click(move |_, window, cx| handler(window, cx))
                    })
                    .child(self.label),
            )
            .when(self.open, |el| {
                el.child(
                    div()
                        .w_full()
                        .p(metrics.space_lg())
                        .rounded(radius)
                        .bg(inset_bg)
                        .border_1()
                        .border_color(border)
                        .font_family(mono_font)
                        .text_size(metrics.text_meta())
                        .text_color(theme.secondary_foreground)
                        .child(self.body),
                )
            })
    }
}
