//! Tier 4 (`Content`): Atomic and composite content elements.
//!
//! Every `Content` node implements [`ContentElement`]. Composite containers like
//! [`ContentBox`] also accept nested `impl ContentElement` children so rich
//! elements compose naturally without breaking the hierarchy.

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, App, FontWeight, Hsla, Image, ImageSource,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, RenderOnce, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Transformation, Window, div,
    img, percentage, prelude::FluentBuilder as _, relative, svg,
};

use super::hierarchy::{
    Align, Children, ContentElement, Relevancy, Rhythm, SurfaceDepth, relevancy_ink,
    relevancy_soft_bg, rhythm_gap, surface_bg,
};
use super::motion::{FAST_MS, ease_out_cubic};
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};

type ClickFn = Box<dyn Fn(&mut Window, &mut App) + 'static>;

/// Generic composable Tier-4 container accepting nested [`ContentElement`]s.
#[derive(IntoElement)]
pub struct ContentBox {
    row: bool,
    align: Align,
    rhythm: Rhythm,
    depth: Option<SurfaceDepth>,
    bordered: bool,
    padded: bool,
    expand: bool,
    children: Children,
}

impl ContentBox {
    pub fn column() -> Self {
        Self {
            row: false,
            align: Align::Start,
            rhythm: Rhythm::Tight,
            depth: None,
            bordered: false,
            padded: false,
            expand: false,
            children: Vec::new(),
        }
    }

    pub fn row() -> Self {
        Self {
            row: true,
            align: Align::Center,
            rhythm: Rhythm::Normal,
            depth: None,
            bordered: false,
            padded: false,
            expand: false,
            children: Vec::new(),
        }
    }

    pub fn align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }

    pub fn rhythm(mut self, rhythm: Rhythm) -> Self {
        self.rhythm = rhythm;
        self
    }

    #[allow(dead_code)]
    pub fn depth(mut self, depth: SurfaceDepth) -> Self {
        self.depth = Some(depth);
        self
    }

    #[allow(dead_code)]
    pub fn bordered(mut self) -> Self {
        self.bordered = true;
        self
    }

    #[allow(dead_code)]
    pub fn padded(mut self) -> Self {
        self.padded = true;
        self
    }

    pub fn expand(mut self) -> Self {
        self.expand = true;
        self
    }

    pub fn child(mut self, child: impl ContentElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }
}

impl ContentElement for ContentBox {}

impl RenderOnce for ContentBox {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let gap = rhythm_gap(self.rhythm, metrics);

        div()
            .flex()
            .when(self.row, |el| el.flex_row())
            .when(!self.row, |el| el.flex_col())
            .when(self.expand, |el| el.flex_1().min_w(Pixels::ZERO))
            .gap(gap)
            .when_some(self.depth, |el, d| {
                el.bg(surface_bg(d, cx)).rounded(theme.radius_md)
            })
            .when(self.padded, |el| el.p(metrics.space_lg()))
            .when(self.bordered, |el| {
                el.border_1().border_color(theme.border_subtle)
            })
            .map(|el| match self.align {
                Align::Start => el.items_start(),
                Align::Center => el.items_center(),
                Align::End => el.items_end(),
                Align::Stretch => el.items_stretch(),
            })
            .children(self.children)
    }
}

/// Typographic scale mapped strictly onto `Metrics`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TextScale {
    Display,
    Title,
    Subtitle,
    #[default]
    Body,
    Meta,
    Micro,
    Mono,
}

/// High-emphasis heading element.
#[derive(IntoElement)]
pub struct Heading {
    text: SharedString,
    scale: TextScale,
    relevancy: Relevancy,
    centered: bool,
}

impl Heading {
    pub fn display(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            scale: TextScale::Display,
            relevancy: Relevancy::Primary,
            centered: false,
        }
    }

    pub fn title(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            scale: TextScale::Title,
            relevancy: Relevancy::Primary,
            centered: false,
        }
    }

    pub fn subtitle(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            scale: TextScale::Subtitle,
            relevancy: Relevancy::Primary,
            centered: false,
        }
    }

    pub fn centered(mut self) -> Self {
        self.centered = true;
        self
    }

    #[allow(dead_code)]
    pub fn relevancy(mut self, relevancy: Relevancy) -> Self {
        self.relevancy = relevancy;
        self
    }
}

impl ContentElement for Heading {}

impl RenderOnce for Heading {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let metrics = cx.product().metrics;
        let (size, weight) = match self.scale {
            TextScale::Display => (metrics.text_display(), FontWeight::BOLD),
            TextScale::Title => (metrics.text_title(), FontWeight::SEMIBOLD),
            _ => (metrics.text_heading(), FontWeight::SEMIBOLD),
        };
        div()
            .text_size(size)
            .font_weight(weight)
            .text_color(relevancy_ink(self.relevancy, cx))
            .when(self.centered, |el| el.text_center())
            .child(self.text)
    }
}

/// Body, secondary, metadata, or monospace text element.
#[derive(IntoElement)]
pub struct Text {
    text: SharedString,
    scale: TextScale,
    relevancy: Relevancy,
    weight: FontWeight,
    centered: bool,
}

impl Text {
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            scale: TextScale::Body,
            relevancy: Relevancy::Secondary,
            weight: FontWeight::NORMAL,
            centered: false,
        }
    }

    pub fn scale(mut self, scale: TextScale) -> Self {
        self.scale = scale;
        self
    }

    pub fn relevancy(mut self, relevancy: Relevancy) -> Self {
        self.relevancy = relevancy;
        self
    }

    pub fn medium(mut self) -> Self {
        self.weight = FontWeight::MEDIUM;
        self
    }

    pub fn semibold(mut self) -> Self {
        self.weight = FontWeight::SEMIBOLD;
        self
    }

    pub fn centered(mut self) -> Self {
        self.centered = true;
        self
    }
}

impl ContentElement for Text {}

impl RenderOnce for Text {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let size = match self.scale {
            TextScale::Display => metrics.text_display(),
            TextScale::Title => metrics.text_title(),
            TextScale::Subtitle => metrics.text_heading(),
            TextScale::Body => metrics.text_secondary(),
            TextScale::Meta => metrics.text_small(),
            TextScale::Micro => metrics.text_meta(),
            TextScale::Mono => metrics.text_small(),
        };
        let is_mono = self.scale == TextScale::Mono;
        let mono_family = theme.mono_font_family.clone();
        let has_emoji = !crate::emoji::ranges(self.text.as_ref()).is_empty();

        let base = div()
            .text_size(size)
            .font_weight(self.weight)
            .text_color(relevancy_ink(self.relevancy, cx))
            .when(is_mono, |el| el.font_family(mono_family))
            .when(self.centered, |el| el.text_center());

        if has_emoji {
            base.child(crate::emoji::render_inline_text(
                self.text.to_string(),
                size,
            ))
            .into_any_element()
        } else {
            base.child(self.text).into_any_element()
        }
    }
}

/// Embedded SVG icon names backed directly by `assets/icons/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum IconName {
    Shield,
    Lock,
    WifiOff,
    Key,
    Clock,
    MessageSquare,
    Phone,
    Users,
    CircleDashed,
    Channels,
    CheckCheck,
    CirclePlus,
    Monitor,
    Sun,
    Moon,
    ChevronDown,
    ChevronUp,
    Check,
    QrCode,
    Smartphone,
    Globe,
    NavChats,
    NavCalls,
    NavStatus,
    NavChannels,
    NavCommunities,
    NavMedia,
    NavSettings,
    NavArchived,
    Pin,
    BellOff,
    User,
    X,
    Search,
    MoreVertical,
    MessagePlus,
    ArrowLeft,
    Dialpad,
    Heart,
    Star,
    CheckSquare,
    LogOut,
    MinusCircle,
    ListPlus,
    Plus,
    ChevronRight,
    Backspace,
    MailUnread,
    Camera,
    Folder,
    Link,
    Refresh,
    Lightbulb,
    AtSign,
    UserCheck,
    UserPlus,
    Edit,
    Image,
    Smile,
    Sticker,
    Calendar,
    PhonePlus,
    VideoPlus,
    FilterLines,
    Megaphone,
    Grid,
    Video,
    FileText,
    Film,
    PhoneOff,
    Paperclip,
    Mic,
    Reply,
    Forward,
    Info,
    Copy,
    Trash,
    Play,
    Pause,
    Volume,
    VolumeOff,
    VideoOff,
    ChevronLeft,
    Download,
    Maximize,
    MinimizeCard,
    VerifiedBadge,
    Unfollow,
    Spinner,
}

impl IconName {
    pub const fn path(self) -> &'static str {
        match self {
            Self::Shield => "icons/shield.svg",
            Self::Lock => "icons/lock.svg",
            Self::WifiOff => "icons/wifi-off.svg",
            Self::Key => "icons/key.svg",
            Self::Clock => "icons/clock.svg",
            Self::MessageSquare => "icons/message-square.svg",
            Self::Phone => "icons/phone.svg",
            Self::Users => "icons/users.svg",
            Self::CircleDashed => "icons/circle-dashed.svg",
            Self::Channels => "icons/channels.svg",
            Self::CheckCheck => "icons/check-check.svg",
            Self::CirclePlus => "icons/circle-plus.svg",
            Self::Monitor => "icons/monitor.svg",
            Self::Sun => "icons/sun.svg",
            Self::Moon => "icons/moon.svg",
            Self::ChevronDown => "icons/chevron-down.svg",
            Self::ChevronUp => "icons/chevron-up.svg",
            Self::Check => "icons/check.svg",
            Self::QrCode => "icons/qr-code.svg",
            Self::Smartphone => "icons/smartphone.svg",
            Self::Globe => "icons/globe.svg",
            Self::NavChats => "icons/nav-chats.svg",
            Self::NavCalls => "icons/nav-calls.svg",
            Self::NavStatus => "icons/nav-status.svg",
            Self::NavChannels => "icons/nav-channels.svg",
            Self::NavCommunities => "icons/nav-communities.svg",
            Self::NavSettings => "icons/nav-settings.svg",
            Self::NavMedia => "icons/nav-media.svg",
            Self::NavArchived => "icons/nav-archived.svg",
            Self::Pin => "icons/pin.svg",
            Self::BellOff => "icons/bell-off.svg",
            Self::User => "icons/user.svg",
            Self::X => "icons/x.svg",
            Self::Search => "icons/search.svg",
            Self::MoreVertical => "icons/more-vertical.svg",
            Self::MessagePlus => "icons/message-plus.svg",
            Self::ArrowLeft => "icons/arrow-left.svg",
            Self::Dialpad => "icons/dialpad.svg",
            Self::Heart => "icons/heart.svg",
            Self::Star => "icons/star.svg",
            Self::CheckSquare => "icons/check-square.svg",
            Self::LogOut => "icons/log-out.svg",
            Self::MinusCircle => "icons/minus-circle.svg",
            Self::ListPlus => "icons/list-plus.svg",
            Self::Plus => "icons/plus.svg",
            Self::ChevronRight => "icons/chevron-right.svg",
            Self::Backspace => "icons/backspace.svg",
            Self::MailUnread => "icons/mail-unread.svg",
            Self::Camera => "icons/camera.svg",
            Self::Folder => "icons/folder.svg",
            Self::Link => "icons/link.svg",
            Self::Refresh => "icons/refresh.svg",
            Self::Lightbulb => "icons/lightbulb.svg",
            Self::AtSign => "icons/at-sign.svg",
            Self::UserCheck => "icons/user-check.svg",
            Self::UserPlus => "icons/user-plus.svg",
            Self::Edit => "icons/edit.svg",
            Self::Image => "icons/image.svg",
            Self::Smile => "icons/smile.svg",
            Self::Sticker => "icons/sticker.svg",
            Self::Calendar => "icons/calendar.svg",
            Self::PhonePlus => "icons/phone-plus.svg",
            Self::VideoPlus => "icons/video-plus.svg",
            Self::FilterLines => "icons/filter-lines.svg",
            Self::Megaphone => "icons/megaphone.svg",
            Self::Grid => "icons/grid.svg",
            Self::Video => "icons/video.svg",
            Self::FileText => "icons/file-text.svg",
            Self::Film => "icons/film.svg",
            Self::PhoneOff => "icons/phone-off.svg",
            Self::Paperclip => "icons/paperclip.svg",
            Self::Mic => "icons/mic.svg",
            Self::Reply => "icons/reply.svg",
            Self::Forward => "icons/forward.svg",
            Self::Info => "icons/info.svg",
            Self::Copy => "icons/copy.svg",
            Self::Trash => "icons/trash.svg",
            Self::Play => "icons/play.svg",
            Self::Pause => "icons/pause.svg",
            Self::Volume => "icons/volume.svg",
            Self::VolumeOff => "icons/volume-x.svg",
            Self::VideoOff => "icons/video-off.svg",
            Self::ChevronLeft => "icons/chevron-left.svg",
            Self::Download => "icons/download.svg",
            Self::Maximize => "icons/maximize.svg",
            Self::MinimizeCard => "icons/minimize-card.svg",
            Self::VerifiedBadge => "icons/verified-badge.svg",
            Self::Unfollow => "icons/unfollow.svg",
            Self::Spinner => "icons/spinner.svg",
        }
    }
}

/// Smooth rotating circular arc spinner matching the Geist design language.
#[derive(IntoElement)]
pub struct Spinner {
    id: SharedString,
    size: Option<Pixels>,
    color: Option<Hsla>,
}

impl Spinner {
    pub fn new(id: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            size: None,
            color: None,
        }
    }

    pub fn size(mut self, size: Pixels) -> Self {
        self.size = Some(size);
        self
    }

    pub fn color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }
}

impl ContentElement for Spinner {}

impl RenderOnce for Spinner {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let sz = self.size.unwrap_or_else(|| metrics.nav_icon());
        let color = self.color.unwrap_or(theme.foreground);
        let id = self.id;

        svg()
            .path(IconName::Spinner.path())
            .size(sz)
            .flex_shrink_0()
            .text_color(color)
            .with_animation(
                id,
                Animation::new(Duration::from_millis(900)).repeat(),
                |el, delta| el.with_transformation(Transformation::rotate(percentage(delta))),
            )
    }
}

/// Crisp vector SVG icon snapped to exact integer logical pixels for clean edges.
#[derive(IntoElement)]
pub struct Icon {
    name: IconName,
    relevancy: Relevancy,
    large: bool,
}

impl Icon {
    pub fn new(name: IconName) -> Self {
        Self {
            name,
            relevancy: Relevancy::Primary,
            large: false,
        }
    }

    pub fn relevancy(mut self, relevancy: Relevancy) -> Self {
        self.relevancy = relevancy;
        self
    }

    pub fn large(mut self) -> Self {
        self.large = true;
        self
    }
}

impl ContentElement for Icon {}

impl RenderOnce for Icon {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let metrics = cx.product().metrics;
        let raw = if self.large {
            metrics.icon_media()
        } else {
            metrics.space_xl()
        };
        let snapped = Pixels::from(f32::from(raw).round());
        svg()
            .path(self.name.path())
            .size(snapped)
            .flex_shrink_0()
            .text_color(relevancy_ink(self.relevancy, cx))
    }
}

/// Circular semantic icon emblem for hero & recovery headers.
#[derive(IntoElement)]
pub struct IconEmblem {
    icon: IconName,
    relevancy: Relevancy,
}

impl IconEmblem {
    pub fn new(icon: IconName, relevancy: Relevancy) -> Self {
        Self { icon, relevancy }
    }
}

impl ContentElement for IconEmblem {}

impl RenderOnce for IconEmblem {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let metrics = cx.product().metrics;
        let bg = relevancy_soft_bg(self.relevancy, cx);
        div()
            .size(metrics.avatar_row())
            .flex_shrink_0()
            .rounded_full()
            .bg(bg)
            .flex()
            .items_center()
            .justify_center()
            .child(Icon::new(self.icon).relevancy(self.relevancy).large())
    }
}

/// OxideZap brand mark emblem rendered from the embedded logo PNG.
#[derive(IntoElement)]
pub struct BrandMark {
    large: bool,
}

impl BrandMark {
    pub fn new() -> Self {
        Self { large: true }
    }

    #[allow(dead_code)]
    pub fn small() -> Self {
        Self { large: false }
    }
}

impl Default for BrandMark {
    fn default() -> Self {
        Self::new()
    }
}

impl ContentElement for BrandMark {}

impl RenderOnce for BrandMark {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let metrics = cx.product().metrics;
        let size = if self.large {
            metrics.avatar_call()
        } else {
            metrics.avatar_header()
        };
        img("icons/oxidezap-logo.png")
            .size(size)
            .rounded(cx.theme().radius_lg)
    }
}

/// Interactive button variants.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ButtonVariant {
    #[default]
    Primary,
    Secondary,
    Ghost,
    #[allow(dead_code)]
    Danger,
}

/// Pure GPUI interactive button implementing [`ContentElement`].
#[derive(IntoElement)]
pub struct Button {
    id: SharedString,
    label: SharedString,
    variant: ButtonVariant,
    icon: Option<IconName>,
    full_width: bool,
    disabled: bool,
    on_click: Option<ClickFn>,
}

impl Button {
    pub fn new(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            variant: ButtonVariant::Primary,
            icon: None,
            full_width: false,
            disabled: false,
            on_click: None,
        }
    }

    pub fn primary(mut self) -> Self {
        self.variant = ButtonVariant::Primary;
        self
    }

    pub fn secondary(mut self) -> Self {
        self.variant = ButtonVariant::Secondary;
        self
    }

    pub fn ghost(mut self) -> Self {
        self.variant = ButtonVariant::Ghost;
        self
    }

    #[allow(dead_code)]
    pub fn danger(mut self) -> Self {
        self.variant = ButtonVariant::Danger;
        self
    }

    #[allow(dead_code)]
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }

    #[allow(dead_code)]
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_click(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl ContentElement for Button {}

impl RenderOnce for Button {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;

        let (bg, hover_bg, active_bg, fg, border, border_hover) = match self.variant {
            ButtonVariant::Primary => (
                theme.primary,
                theme.primary_hover,
                theme.primary_active,
                theme.primary_foreground,
                None,
                None,
            ),
            ButtonVariant::Secondary => (
                theme.surface,
                theme.list_hover,
                theme.list_active,
                theme.foreground,
                Some(theme.border_subtle),
                Some(theme.border_hover),
            ),
            ButtonVariant::Ghost => (
                theme.canvas.opacity(0.0),
                theme.list_hover,
                theme.list_active,
                theme.secondary_foreground,
                None,
                None,
            ),
            ButtonVariant::Danger => (
                theme.danger,
                theme.danger_active,
                theme.danger_active,
                theme.danger_foreground,
                None,
                None,
            ),
        };

        div()
            .id(self.id)
            .when(self.full_width, |el| el.w_full())
            .px(metrics.space_lg())
            .py(metrics.space_sm())
            .rounded(theme.radius_md)
            .bg(bg)
            .text_color(fg)
            .text_size(metrics.text_secondary())
            .font_weight(FontWeight::MEDIUM)
            .flex()
            .items_center()
            .justify_center()
            .gap(metrics.space_sm())
            .when_some(border, |el, color| el.border_1().border_color(color))
            .when(self.disabled, |el| el.opacity(0.45))
            .when(!self.disabled, |el| {
                el.cursor_pointer()
                    .hover(move |s| {
                        let s = s.bg(hover_bg);
                        match border_hover {
                            Some(b) => s.border_color(b),
                            None => s,
                        }
                    })
                    .active(move |s| s.bg(active_bg))
                    .when_some(self.on_click, |el, handler| {
                        el.on_click(move |_, window, cx| handler(window, cx))
                    })
            })
            .when_some(self.icon, |el, name| {
                el.child(
                    svg()
                        .path(name.path())
                        .size(metrics.icon_small())
                        .flex_shrink_0()
                        .text_color(fg),
                )
            })
            .child(self.label)
    }
}

/// Compact segmented option item for [`PillToggle`].
pub struct PillOption<T> {
    pub value: T,
    pub id: SharedString,
    pub label: Option<SharedString>,
    pub icon: Option<IconName>,
}

impl<T> PillOption<T> {
    #[allow(dead_code)]
    pub fn label(value: T, id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            value,
            id: id.into(),
            label: Some(label.into()),
            icon: None,
        }
    }

    pub fn icon(value: T, id: impl Into<SharedString>, icon: IconName) -> Self {
        Self {
            value,
            id: id.into(),
            label: None,
            icon: Some(icon),
        }
    }

    pub fn icon_label(
        value: T,
        id: impl Into<SharedString>,
        icon: IconName,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            value,
            id: id.into(),
            label: Some(label.into()),
            icon: Some(icon),
        }
    }
}

type SelectFn<T> = Box<dyn Fn(T, &mut Window, &mut App) + 'static>;

/// Segmented pill toggle inside an inset well with a smooth travelling active
/// indicator pill. Supports icon-only, label-only, and icon+label options.
#[derive(IntoElement)]
pub struct PillToggle<T: Copy + PartialEq + 'static> {
    options: Vec<PillOption<T>>,
    selected: T,
    full_width: bool,
    transition: Option<(u64, usize)>,
    on_select: Option<SelectFn<T>>,
}

impl<T: Copy + PartialEq + 'static> PillToggle<T> {
    pub fn new(selected: T, options: impl IntoIterator<Item = PillOption<T>>) -> Self {
        Self {
            options: options.into_iter().collect(),
            selected,
            full_width: false,
            transition: None,
            on_select: None,
        }
    }

    pub fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }

    /// Animate the active indicator travelling from `prev_index` to the
    /// currently selected slot while `active` is true.
    pub fn transition(mut self, seq: u64, prev_index: Option<usize>, active: bool) -> Self {
        if active && let Some(prev) = prev_index {
            self.transition = Some((seq, prev));
        }
        self
    }

    pub fn on_select(mut self, handler: impl Fn(T, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Box::new(handler));
        self
    }
}

impl<T: Copy + PartialEq + 'static> ContentElement for PillToggle<T> {}

impl<T: Copy + PartialEq + 'static> RenderOnce for PillToggle<T> {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let on_select = self.on_select.map(std::rc::Rc::new);
        let full_width = self.full_width;
        let count = self.options.len().max(1);
        let count_f = count as f32;
        let curr_ix = self
            .options
            .iter()
            .position(|opt| opt.value == self.selected)
            .unwrap_or(0);
        let curr_f = curr_ix as f32;

        let active_bg = theme.elevated;
        let active_border = theme.border;
        let slot_min_w = metrics.space_xxl() + metrics.space_sm();
        let icon_size = Pixels::from(f32::from(metrics.space_xl()).round());

        let base_thumb = div()
            .absolute()
            .top_0()
            .bottom_0()
            .w(relative(1.0 / count_f))
            .rounded(theme.radius_sm)
            .bg(active_bg)
            .border_1()
            .border_color(active_border);

        let thumb = match self.transition {
            Some((seq, prev_ix)) if prev_ix != curr_ix => {
                let prev_f = (prev_ix.min(count - 1)) as f32;
                base_thumb
                    .with_animation(
                        SharedString::from(format!("pill-travel-{seq}")),
                        Animation::new(Duration::from_millis(FAST_MS + 40))
                            .with_easing(ease_out_cubic),
                        move |el, delta| {
                            let pos = prev_f + (curr_f - prev_f) * delta;
                            el.left(relative(pos / count_f))
                        },
                    )
                    .into_any_element()
            }
            _ => base_thumb
                .left(relative(curr_f / count_f))
                .into_any_element(),
        };

        let inner = div()
            .relative()
            .when(full_width, |el| el.w_full())
            .flex()
            .items_center()
            .child(thumb)
            .children(self.options.into_iter().map(move |opt| {
                let active = opt.value == self.selected;
                let value = opt.value;
                let cb = on_select.clone();
                let fg = if active {
                    theme.foreground
                } else {
                    theme.muted_foreground
                };
                let hover_fg = theme.foreground;

                div()
                    .id(opt.id)
                    .relative()
                    .flex_1()
                    .when(!full_width, |el| el.min_w(slot_min_w))
                    .px(metrics.space_md())
                    .py(metrics.space_xs())
                    .rounded(theme.radius_sm)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(metrics.space_xs())
                    .text_size(metrics.text_meta())
                    .font_weight(if active {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(fg)
                    .when(!active, |el| el.hover(move |s| s.text_color(hover_fg)))
                    .when_some(cb, |el, handler| {
                        el.on_click(move |_, window, cx| handler(value, window, cx))
                    })
                    .when_some(opt.icon, |el, icon| {
                        el.child(
                            svg()
                                .path(icon.path())
                                .size(icon_size)
                                .flex_shrink_0()
                                .text_color(fg),
                        )
                    })
                    .when_some(opt.label, |el, label| el.child(label))
            }));

        div()
            .when(full_width, |el| el.w_full())
            .p(metrics.space_xxs())
            .rounded(theme.radius_md)
            .bg(surface_bg(SurfaceDepth::Inset, cx))
            .border_1()
            .border_color(theme.border_subtle)
            .child(inner)
    }
}

/// Reusable Tier-4 feature highlight item: icon badge + title + description.
#[derive(IntoElement)]
pub struct FeatureItem {
    icon: IconName,
    title: SharedString,
    description: SharedString,
}

impl FeatureItem {
    pub fn new(
        icon: IconName,
        title: impl Into<SharedString>,
        description: impl Into<SharedString>,
    ) -> Self {
        Self {
            icon,
            title: title.into(),
            description: description.into(),
        }
    }
}

impl ContentElement for FeatureItem {}

impl RenderOnce for FeatureItem {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        ContentBox::row()
            .align(Align::Start)
            .rhythm(Rhythm::Relaxed)
            .child(
                ContentBox::column()
                    .align(Align::Center)
                    .padded()
                    .depth(SurfaceDepth::Inset)
                    .bordered()
                    .child(Icon::new(self.icon).relevancy(Relevancy::Accent)),
            )
            .child(
                ContentBox::column()
                    .expand()
                    .rhythm(Rhythm::Tight)
                    .child(
                        Text::new(self.title)
                            .scale(TextScale::Body)
                            .semibold()
                            .relevancy(Relevancy::Primary),
                    )
                    .child(
                        Text::new(self.description)
                            .scale(TextScale::Meta)
                            .relevancy(Relevancy::Muted),
                    ),
            )
    }
}

/// Compact status or step badge pill.
#[derive(IntoElement)]
pub struct Badge {
    label: SharedString,
    relevancy: Relevancy,
    dot: bool,
    mono: bool,
}

impl Badge {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            relevancy: Relevancy::Secondary,
            dot: false,
            mono: false,
        }
    }

    pub fn relevancy(mut self, relevancy: Relevancy) -> Self {
        self.relevancy = relevancy;
        self
    }

    pub fn with_dot(mut self) -> Self {
        self.dot = true;
        self
    }

    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }
}

impl ContentElement for Badge {}

impl RenderOnce for Badge {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let metrics = cx.product().metrics;
        let bg = relevancy_soft_bg(self.relevancy, cx);
        let ink = relevancy_ink(self.relevancy, cx);
        let mono_family = cx.theme().mono_font_family.clone();

        div()
            .flex_shrink_0()
            .px(metrics.space_md())
            .py(metrics.space_xs())
            .rounded_full()
            .bg(bg)
            .flex()
            .items_center()
            .gap(metrics.space_sm())
            .text_size(metrics.text_meta())
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(ink)
            .when(self.mono, |el| el.font_family(mono_family))
            .when(self.dot, |el| {
                el.child(div().size(metrics.space_sm()).rounded_full().bg(ink))
            })
            .child(self.label)
    }
}

/// Determinate progress bar inside an inset track.
#[derive(IntoElement)]
pub struct ProgressBar {
    id: SharedString,
    progress: f32,
    relevancy: Relevancy,
}

impl ProgressBar {
    pub fn new(id: impl Into<SharedString>, progress: f32) -> Self {
        Self {
            id: id.into(),
            progress: progress.clamp(0.0, 1.0),
            relevancy: Relevancy::Accent,
        }
    }

    pub fn relevancy(mut self, relevancy: Relevancy) -> Self {
        self.relevancy = relevancy;
        self
    }
}

impl ContentElement for ProgressBar {}

impl RenderOnce for ProgressBar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let metrics = cx.product().metrics;
        let track = surface_bg(SurfaceDepth::Inset, cx);
        let fill = relevancy_ink(self.relevancy, cx);

        div()
            .id(self.id)
            .w_full()
            .h(metrics.space_xs())
            .rounded_full()
            .bg(track)
            .overflow_hidden()
            .child(
                div()
                    .h_full()
                    .w(relative(self.progress))
                    .rounded_full()
                    .bg(fill),
            )
    }
}

/// High-contrast quiet-zone frame for a pairing QR code PNG.
#[derive(IntoElement)]
pub struct QrFrame {
    image: Option<Arc<Image>>,
    waiting_label: SharedString,
    size_override: Option<Pixels>,
}

impl QrFrame {
    pub fn new(image: Option<Arc<Image>>, waiting_label: impl Into<SharedString>) -> Self {
        Self {
            image,
            waiting_label: waiting_label.into(),
            size_override: None,
        }
    }

    pub fn size(mut self, size: Pixels) -> Self {
        self.size_override = Some(size);
        self
    }
}

impl ContentElement for QrFrame {}

impl RenderOnce for QrFrame {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let size = self.size_override.unwrap_or_else(|| metrics.qr_size());

        div()
            .size(size)
            .p(metrics.space_lg())
            // QR quiet zone requires crisp white/black contrast regardless of active theme.
            .bg(gpui::white())
            .border_1()
            .border_color(theme.border_subtle)
            .rounded(theme.radius_lg)
            .flex()
            .items_center()
            .justify_center()
            .child(match self.image {
                Some(image) => {
                    let logo_size = Pixels::from((f32::from(size) * 0.22).round());
                    div()
                        .relative()
                        .size_full()
                        .child(img(ImageSource::Image(image)).size_full())
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .size(logo_size)
                                        .p(metrics.space_xxs())
                                        .bg(gpui::white())
                                        .border_1()
                                        .border_color(theme.border_subtle)
                                        .rounded(theme.radius_md)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            img("icons/oxidezap-logo.png")
                                                .size_full()
                                                .object_fit(gpui::ObjectFit::Contain),
                                        ),
                                ),
                        )
                        .into_any_element()
                }
                None => div()
                    .text_size(metrics.text_secondary())
                    .text_color(gpui::black())
                    .text_center()
                    .child(self.waiting_label)
                    .into_any_element(),
            })
    }
}

/// Monospace pairing code display split cleanly into two 4-character tiles.
#[derive(IntoElement)]
pub struct CodeDisplay {
    code: String,
}

impl CodeDisplay {
    pub fn new(code: impl Into<String>) -> Self {
        Self { code: code.into() }
    }
}

impl ContentElement for CodeDisplay {}

impl RenderOnce for CodeDisplay {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let mono_family = theme.mono_font_family.clone();
        let bg = surface_bg(SurfaceDepth::Inset, cx);
        let border = theme.border_subtle;
        let fg = theme.foreground;

        let clean: String = self.code.chars().filter(|c| *c != '-').collect();
        let mid = clean.len() / 2;
        let (first, second) = clean.split_at(mid);
        let tile = |part: String| {
            div()
                .px(metrics.space_lg())
                .py(metrics.space_md())
                .rounded(theme.radius_md)
                .bg(bg)
                .border_1()
                .border_color(border)
                .font_family(mono_family.clone())
                .text_size(metrics.text_heading())
                .font_weight(FontWeight::BOLD)
                .text_color(fg)
                .child(part)
        };

        div()
            .flex()
            .items_center()
            .justify_center()
            .gap(metrics.space_md())
            .child(tile(first.to_owned()))
            .child(
                div()
                    .w(metrics.space_sm())
                    .h(metrics.hairline() * 2.0)
                    .rounded_full()
                    .bg(theme.muted_foreground),
            )
            .child(tile(second.to_owned()))
    }
}

/// Subtle hairline divider rule.
#[derive(IntoElement)]
pub struct Divider;

impl Divider {
    pub fn new() -> Self {
        Self
    }
}

impl Default for Divider {
    fn default() -> Self {
        Self::new()
    }
}

impl ContentElement for Divider {}

impl RenderOnce for Divider {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .w_full()
            .h(cx.product().metrics.hairline())
            .bg(cx.theme().border_subtle)
    }
}

/// Notification indicator mode for navigation rail buttons.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NavBadge {
    /// Icon only — no notification indicator rendered.
    #[default]
    None,
    /// Definite numeric counter pill (capped at `99+`); hidden when `0`.
    Definite(u32),
    /// Indefinite dot indicator with no numeric count; hidden when `false`.
    Indefinite(bool),
}

/// Circular avatar supporting decoded photo buffers, initials, group glyphs,
/// or a default user-icon placeholder, with optional interactive button state.
#[derive(IntoElement)]
pub struct Avatar {
    id: Option<SharedString>,
    initials: Option<SharedString>,
    photo: Option<ImageSource>,
    size_small: bool,
    group: bool,
    active: bool,
    on_click: Option<ClickFn>,
}

impl Avatar {
    /// Default user-icon placeholder expecting an optional photo buffer.
    pub fn user_placeholder() -> Self {
        Self {
            id: None,
            initials: None,
            photo: None,
            size_small: false,
            group: false,
            active: false,
            on_click: None,
        }
    }

    pub fn from_name(name: &str) -> Self {
        let cleaned = name.strip_suffix("(You)").unwrap_or(name).trim();
        let mut parts = cleaned.split_whitespace().filter_map(|part| {
            let s = part.trim_start_matches(|c: char| !c.is_alphanumeric());
            (!s.is_empty()).then_some(s)
        });
        let initials = match (parts.next(), parts.next()) {
            (Some(first), Some(second)) => {
                let a = first.chars().next().unwrap_or('?');
                let b = second.chars().next().unwrap_or('?');
                format!("{a}{b}").to_uppercase()
            }
            (Some(only), None) => {
                let chars: String = only
                    .chars()
                    .filter(|c| c.is_alphanumeric())
                    .take(2)
                    .collect();
                if chars.is_empty() {
                    "?".into()
                } else {
                    chars.to_uppercase()
                }
            }
            _ => "?".into(),
        };
        Self {
            id: None,
            initials: Some(initials.into()),
            photo: None,
            size_small: false,
            group: false,
            active: false,
            on_click: None,
        }
    }

    pub fn id(mut self, id: impl Into<SharedString>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub fn photo(mut self, photo: Option<ImageSource>) -> Self {
        self.photo = photo;
        self
    }

    #[allow(dead_code)]
    pub fn photo_bytes(mut self, bytes: Option<Arc<Vec<u8>>>) -> Self {
        self.photo = bytes.and_then(|buf| crate::utils::decode_photo_buffer(&buf));
        self
    }

    pub fn small(mut self) -> Self {
        self.size_small = true;
        self
    }

    #[allow(dead_code)]
    pub fn group(mut self) -> Self {
        self.group = true;
        self
    }

    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub fn on_click(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl ContentElement for Avatar {}

impl RenderOnce for Avatar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let size = if self.size_small {
            metrics.avatar_header()
        } else {
            metrics.avatar_row()
        };
        let icon_size = Pixels::from(f32::from(metrics.space_xl()).round());

        let content = if let Some(photo) = self.photo {
            img(photo)
                .size_full()
                .object_fit(gpui::ObjectFit::Cover)
                .into_any_element()
        } else if self.group {
            svg()
                .path(IconName::Users.path())
                .size(icon_size)
                .flex_shrink_0()
                .text_color(theme.secondary_foreground)
                .into_any_element()
        } else if let Some(initials) = self.initials {
            div().child(initials).into_any_element()
        } else {
            svg()
                .path(IconName::User.path())
                .size(icon_size)
                .flex_shrink_0()
                .text_color(if self.active {
                    theme.foreground
                } else {
                    theme.secondary_foreground
                })
                .into_any_element()
        };

        let frame = div()
            .size(size)
            .flex_shrink_0()
            .rounded_full()
            .overflow_hidden()
            .bg(if self.active {
                theme.elevated
            } else {
                surface_bg(SurfaceDepth::Inset, cx)
            })
            .flex()
            .items_center()
            .justify_center()
            .text_size(metrics.text_meta())
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.secondary_foreground)
            .child(content);

        if let Some(id) = self.id {
            let interactive = frame.id(id);
            if let Some(handler) = self.on_click {
                interactive
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.9))
                    .on_click(move |_, window, cx| handler(window, cx))
                    .into_any_element()
            } else {
                interactive.into_any_element()
            }
        } else {
            frame.into_any_element()
        }
    }
}

/// Compact square/circular icon-only button for rails, headers, and modals.
#[derive(IntoElement)]
pub struct IconButton {
    id: SharedString,
    icon: IconName,
    active: bool,
    disabled: bool,
    circular: bool,
    large_icon: bool,
    badge: NavBadge,
    on_click: Option<ClickFn>,
}

impl IconButton {
    pub fn new(id: impl Into<SharedString>, icon: IconName) -> Self {
        Self {
            id: id.into(),
            icon,
            active: false,
            disabled: false,
            circular: false,
            large_icon: false,
            badge: NavBadge::None,
            on_click: None,
        }
    }

    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub fn circular(mut self) -> Self {
        self.circular = true;
        self
    }

    pub fn large_icon(mut self) -> Self {
        self.large_icon = true;
        self
    }

    #[allow(dead_code)]
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    #[allow(dead_code)]
    pub fn badge(mut self, count: u32) -> Self {
        self.badge = NavBadge::Definite(count);
        self
    }

    pub fn nav_badge(mut self, badge: NavBadge) -> Self {
        self.badge = badge;
        self
    }

    pub fn on_click(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl ContentElement for IconButton {}

impl RenderOnce for IconButton {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let icon_size = Pixels::from(
            f32::from(if self.large_icon {
                metrics.nav_icon()
            } else {
                metrics.space_xl()
            })
            .round(),
        );
        let mono_family = theme.mono_font_family.clone();
        let bg = if self.active {
            theme.elevated
        } else {
            theme.rail.opacity(0.0)
        };
        let fg = if self.active {
            theme.foreground
        } else {
            theme.muted_foreground
        };
        let hover_bg = theme.list_hover;
        let hover_fg = theme.foreground;

        let indicator = match self.badge {
            NavBadge::None => None,
            NavBadge::Definite(0) => None,
            NavBadge::Definite(count) => {
                let text = if count > 99 {
                    "99+".to_string()
                } else {
                    count.to_string()
                };
                Some(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .min_w(metrics.checkbox_size())
                        .h(metrics.checkbox_size())
                        .px(metrics.space_xs())
                        .rounded_full()
                        .bg(theme.primary)
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_family(mono_family)
                        .text_color(theme.primary_foreground)
                        .text_size(metrics.text_micro())
                        .line_height(metrics.text_micro())
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(text)
                        .into_any_element(),
                )
            }
            NavBadge::Indefinite(false) => None,
            NavBadge::Indefinite(true) => Some(
                div()
                    .absolute()
                    .top(metrics.space_xxs())
                    .right(metrics.space_xxs())
                    .size(metrics.badge_min())
                    .rounded_full()
                    .bg(theme.primary)
                    .into_any_element(),
            ),
        };

        let group_name = SharedString::from(format!("{}-group", self.id));
        let surface = div()
            .size_full()
            .when(self.circular, |el| el.rounded_full())
            .when(!self.circular, |el| el.rounded(theme.radius_md))
            .bg(bg)
            .flex()
            .items_center()
            .justify_center()
            .when(!self.disabled, |el| {
                el.group_hover(group_name.clone(), move |s| {
                    s.bg(hover_bg).text_color(hover_fg)
                })
            })
            .child(
                svg()
                    .path(self.icon.path())
                    .size(icon_size)
                    .flex_shrink_0()
                    .text_color(fg),
            );

        div()
            .id(self.id)
            .group(group_name)
            .relative()
            .size(metrics.avatar_header())
            .flex_shrink_0()
            .when(self.disabled, |el| el.opacity(0.45))
            .when(!self.disabled, |el| {
                el.cursor_pointer().when_some(self.on_click, |el, handler| {
                    el.on_click(move |_, window, cx| handler(window, cx))
                })
            })
            .child(surface)
            .when_some(indicator, |el, badge| el.child(badge))
    }
}

/// Reusable pill toggle switch matching the Vercel Geist design language.
#[derive(IntoElement)]
pub struct Switch {
    id: SharedString,
    checked: bool,
    on_toggle: Option<Box<dyn Fn(bool, &mut Window, &mut App) + 'static>>,
}

impl Switch {
    pub fn new(id: impl Into<SharedString>, checked: bool) -> Self {
        Self {
            id: id.into(),
            checked,
            on_toggle: None,
        }
    }

    pub fn on_toggle(mut self, handler: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_toggle = Some(Box::new(handler));
        self
    }
}

impl ContentElement for Switch {}

impl RenderOnce for Switch {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let next = !self.checked;
        let track_w = metrics.space_xxl() + metrics.space_lg();
        let track_h = metrics.space_xl() + metrics.space_xs();
        let thumb_s = metrics.space_xl() - metrics.space_xxs();
        let track_bg = if self.checked {
            theme.primary
        } else {
            theme.inset
        };
        let track_border = if self.checked {
            theme.primary
        } else {
            theme.border
        };
        let thumb_bg = if self.checked {
            theme.primary_foreground
        } else {
            theme.muted_foreground
        };

        div()
            .id(self.id)
            .w(track_w)
            .h(track_h)
            .flex_shrink_0()
            .p(metrics.space_xxs())
            .rounded_full()
            .bg(track_bg)
            .border_1()
            .border_color(track_border)
            .cursor_pointer()
            .flex()
            .items_center()
            .when(self.checked, |el| el.justify_end())
            .when(!self.checked, |el| el.justify_start())
            .when_some(self.on_toggle, |el, cb| {
                el.on_click(move |_, w, cx| cb(next, w, cx))
            })
            .child(div().size(thumb_s).rounded_full().bg(thumb_bg))
    }
}
