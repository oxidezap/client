//! Custom client-side window frame and title bar for Windows & Linux
//! (modeled directly after Thrum's `window_chrome.rs`), using theme tokens.
//!
//! Window-frame geometry (title-bar height, corner radius, shadow inset,
//! caption button hitboxes, resize edge strips, and vector caption glyph
//! paths) intentionally uses named OS-pixel constants so hit-testing and
//! desktop window chrome match native OS metrics rather than text zoom.

use gpui::{
    AnyElement, App, Bounds, BoxShadow, CursorStyle, Decorations, Hsla, MouseButton, PathBuilder,
    Pixels, Point, ResizeEdge, SharedString, Window, WindowControlArea, canvas, div, point,
    prelude::*, px,
};
use gpui_component::ActiveTheme as _;

use crate::theme::ActiveProductTheme as _;
use crate::ui::{SurfaceRole, parts};

pub const TITLE_BAR_HEIGHT: f32 = 32.0;
const FRAME_CORNER_RADIUS: f32 = 12.0;
const FRAME_SHADOW_INSET: f32 = 10.0;
const CAPTION_BTN_WIDTH: f32 = 44.0;

#[derive(Clone, Copy, Debug, Default)]
pub struct FrameRadii {
    pub tl: Pixels,
    pub tr: Pixels,
    pub bl: Pixels,
    pub br: Pixels,
}

pub fn window_frame_radii(window: &Window) -> FrameRadii {
    let is_maximized = window.is_maximized();
    match window.window_decorations() {
        Decorations::Client { tiling } if !is_maximized => {
            let r = px(FRAME_CORNER_RADIUS);
            FrameRadii {
                tl: if tiling.top || tiling.left {
                    px(0.0)
                } else {
                    r
                },
                tr: if tiling.top || tiling.right {
                    px(0.0)
                } else {
                    r
                },
                bl: if tiling.bottom || tiling.left {
                    px(0.0)
                } else {
                    r
                },
                br: if tiling.bottom || tiling.right {
                    px(0.0)
                } else {
                    r
                },
            }
        }
        _ => FrameRadii::default(),
    }
}

#[derive(Clone, Debug, Default)]
pub struct TitleBarNetwork {
    pub connected: bool,
    pub logged_in: bool,
    pub reconnecting: bool,
    pub error: bool,
    pub rtt_ms: Option<u32>,
}

impl TitleBarNetwork {
    fn signal_bars(&self) -> usize {
        if !self.logged_in && !self.error {
            return 2;
        }
        if !self.connected || self.error {
            return 0;
        }
        if self.reconnecting {
            return 1;
        }
        match self.rtt_ms {
            Some(ms) if ms < 150 => 4,
            Some(ms) if ms < 350 => 3,
            Some(ms) if ms < 700 => 2,
            Some(_) => 1,
            None => 4,
        }
    }

    fn quality_color(&self, cx: &App) -> Hsla {
        let theme = cx.theme();
        if !self.logged_in && !self.error {
            return theme.primary;
        }
        if self.reconnecting {
            return theme.warning;
        }
        if !self.connected || self.error {
            return theme.danger;
        }
        match self.rtt_ms {
            Some(ms) if ms >= 700 => theme.danger,
            Some(ms) if ms >= 350 => theme.warning,
            _ => parts::online(cx),
        }
    }

    fn label(&self) -> String {
        if !self.logged_in {
            if self.error {
                return "Error".to_string();
            }
            if !self.connected && !self.reconnecting {
                return "Offline".to_string();
            }
            return "Link device".to_string();
        }
        if self.reconnecting {
            return "Reconnecting".to_string();
        }
        if !self.connected {
            return "Offline".to_string();
        }
        match self.rtt_ms {
            Some(ms) => format!("Live {ms}ms"),
            None => "Live".to_string(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CaptionIcon {
    Minimize,
    Maximize,
    Restore,
    Close,
}

/// Wraps the root window content with rounded corners, hairline border,
/// ambient drop shadow, and client-side resize handles on Windows & Linux.
pub fn window_frame(window: &mut Window, cx: &App, content: impl IntoElement) -> AnyElement {
    let theme = cx.theme();
    let is_dark = theme.mode.is_dark();
    let decorations = window.window_decorations();
    let is_maximized = window.is_maximized();

    let (use_client_frame, tiling) = match decorations {
        Decorations::Client { tiling } => (!is_maximized, tiling),
        Decorations::Server => (false, gpui::Tiling::default()),
    };

    if !use_client_frame {
        window.set_client_inset(px(0.0));
        return div()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .overflow_hidden()
            .child(content)
            .into_any_element();
    }

    let inset = if tiling.top && tiling.bottom && tiling.left && tiling.right {
        px(0.0)
    } else {
        px(FRAME_SHADOW_INSET)
    };
    window.set_client_inset(inset);

    let radii = window_frame_radii(window);
    let pad_t = if tiling.top { px(0.0) } else { inset };
    let pad_r = if tiling.right { px(0.0) } else { inset };
    let pad_b = if tiling.bottom { px(0.0) } else { inset };
    let pad_l = if tiling.left { px(0.0) } else { inset };

    let key_shadow = parts::scrim(cx).opacity(if is_dark { 0.30 } else { 0.12 });
    let ambient_shadow = parts::scrim(cx).opacity(if is_dark { 0.14 } else { 0.05 });

    div()
        .relative()
        .size_full()
        .pt(pad_t)
        .pr(pad_r)
        .pb(pad_b)
        .pl(pad_l)
        .child(
            div()
                .relative()
                .size_full()
                .bg(theme.background)
                .text_color(theme.foreground)
                .rounded_tl(radii.tl)
                .rounded_tr(radii.tr)
                .rounded_bl(radii.bl)
                .rounded_br(radii.br)
                .shadow(vec![
                    BoxShadow {
                        color: key_shadow,
                        offset: point(px(0.0), px(2.0)),
                        blur_radius: px(10.0),
                        spread_radius: px(-2.0),
                        inset: false,
                    },
                    BoxShadow {
                        color: ambient_shadow,
                        offset: point(px(0.0), px(0.0)),
                        blur_radius: px(4.0),
                        spread_radius: px(0.0),
                        inset: false,
                    },
                ])
                .overflow_hidden()
                .child(content)
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded_tl(radii.tl)
                        .rounded_tr(radii.tr)
                        .rounded_bl(radii.bl)
                        .rounded_br(radii.br)
                        .border_1()
                        .border_color(parts::border_subtle(cx)),
                ),
        )
        .when(!tiling.top, |d| d.child(resize_edge_strip(ResizeEdge::Top)))
        .when(!tiling.bottom, |d| {
            d.child(resize_edge_strip(ResizeEdge::Bottom))
        })
        .when(!tiling.left, |d| {
            d.child(resize_edge_strip(ResizeEdge::Left))
        })
        .when(!tiling.right, |d| {
            d.child(resize_edge_strip(ResizeEdge::Right))
        })
        .when(!tiling.top && !tiling.left, |d| {
            d.child(resize_corner_handle(ResizeEdge::TopLeft))
        })
        .when(!tiling.top && !tiling.right, |d| {
            d.child(resize_corner_handle(ResizeEdge::TopRight))
        })
        .when(!tiling.bottom && !tiling.left, |d| {
            d.child(resize_corner_handle(ResizeEdge::BottomLeft))
        })
        .when(!tiling.bottom && !tiling.right, |d| {
            d.child(resize_corner_handle(ResizeEdge::BottomRight))
        })
        .into_any_element()
}

/// Custom title bar with app label, 4-bar signal meter, full drag/double-click
/// maximize strip, and Windows/Linux vector caption buttons.
pub fn window_title_bar(window: &Window, network: &TitleBarNetwork, cx: &App) -> AnyElement {
    let is_macos = cfg!(target_os = "macos");
    let is_maximized = window.is_maximized();
    let radii = window_frame_radii(window);
    let metrics = cx.product().metrics;
    let left_inset = if is_macos { px(76.0) } else { px(6.0) };

    let bars = network.signal_bars();
    let dot_color = network.quality_color(cx);
    let muted_bar = parts::faint(cx).opacity(0.3);
    let label_color = if !network.logged_in || (network.connected && !network.reconnecting) {
        parts::subtle(cx)
    } else {
        dot_color
    };

    div()
        .id("window-title-bar")
        .h(px(TITLE_BAR_HEIGHT))
        .w_full()
        .flex_shrink_0()
        .bg(SurfaceRole::Rail.bg(cx))
        .rounded_tl(radii.tl)
        .rounded_tr(radii.tr)
        .flex()
        .items_center()
        .child(
            div()
                .flex_1()
                .h_full()
                .pl(left_inset)
                .flex()
                .items_center()
                .child(
                    div()
                        .id("window-app-title")
                        .h(px(22.0))
                        .px(metrics.space_md())
                        .flex()
                        .items_center()
                        .gap(metrics.space_sm())
                        .text_size(metrics.text_meta())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(cx.theme().foreground)
                        .child(
                            gpui::img("icons/oxidezap-logo.png")
                                .size(px(16.0))
                                .rounded(px(4.0)),
                        )
                        .child("OxideZap"),
                )
                .child(
                    div()
                        .id("window-network-pill")
                        .ml(metrics.space_xs())
                        .h(px(22.0))
                        .px(metrics.space_sm())
                        .flex()
                        .items_center()
                        .gap(metrics.space_xs())
                        .child(
                            div()
                                .flex()
                                .items_end()
                                .gap(px(1.5))
                                .children((1..=4).map(|b| {
                                    div()
                                        .w(px(2.2))
                                        .h(px(3.0 + b as f32 * 2.2))
                                        .rounded(px(1.0))
                                        .bg(if b <= bars { dot_color } else { muted_bar })
                                })),
                        )
                        .child(
                            div()
                                .text_size(metrics.text_micro())
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(label_color)
                                .child(network.label()),
                        ),
                )
                .child({
                    let drag = div()
                        .id("window-drag-region")
                        .flex_1()
                        .h_full()
                        .window_control_area(WindowControlArea::Drag);
                    // On Windows, `WindowControlArea::Drag` (`HTCAPTION`) already handles
                    // native drag-move and double-click maximize/restore. Calling
                    // `zoom_window()` manually in `on_mouse_down` toggles it a second time.
                    #[cfg(not(target_os = "windows"))]
                    let drag = drag
                        .on_mouse_down(MouseButton::Left, |ev, window, _| {
                            if ev.click_count >= 2 {
                                window.zoom_window();
                            }
                        })
                        .on_mouse_move(|ev, window, _| {
                            if ev.pressed_button == Some(MouseButton::Left) {
                                window.start_window_move();
                            }
                        });
                    drag
                }),
        )
        .when(!is_macos, |bar| {
            bar.child(caption_button(
                "win-btn-min",
                CaptionIcon::Minimize,
                WindowControlArea::Min,
                px(0.0),
                cx,
                |window| window.minimize_window(),
            ))
            .child(caption_button(
                "win-btn-max",
                if is_maximized {
                    CaptionIcon::Restore
                } else {
                    CaptionIcon::Maximize
                },
                WindowControlArea::Max,
                px(0.0),
                cx,
                |window| window.zoom_window(),
            ))
            .child(caption_button(
                "win-btn-close",
                CaptionIcon::Close,
                WindowControlArea::Close,
                radii.tr,
                cx,
                |window| window.remove_window(),
            ))
        })
        .into_any_element()
}

fn caption_button(
    id: impl Into<SharedString>,
    icon: CaptionIcon,
    area: WindowControlArea,
    top_right_radius: Pixels,
    cx: &App,
    on_click: impl Fn(&mut Window) + 'static,
) -> AnyElement {
    let is_close = icon == CaptionIcon::Close;
    let idle_fg = parts::subtle(cx);
    let hover_bg = if is_close {
        cx.theme().danger
    } else {
        cx.theme().list_hover
    };
    let active_bg = if is_close {
        cx.theme().danger_active
    } else {
        cx.theme().list_active
    };
    let hover_fg = if is_close {
        cx.theme().danger_foreground
    } else {
        cx.theme().foreground
    };

    div()
        .id(id.into())
        .w(px(CAPTION_BTN_WIDTH))
        .h_full()
        .rounded_tr(top_right_radius)
        .flex()
        .items_center()
        .justify_center()
        .window_control_area(area)
        .text_color(idle_fg)
        .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
        .active(move |s| s.bg(active_bg).text_color(hover_fg))
        .on_click(move |_, window, _| on_click(window))
        .child(caption_icon_canvas(icon))
        .into_any_element()
}

fn resize_edge_strip(edge: ResizeEdge) -> AnyElement {
    let offset = px(FRAME_SHADOW_INSET - 4.0);
    let thickness = px(8.0);
    let corner = px(FRAME_SHADOW_INSET + 8.0);
    let (cursor, el) = match edge {
        ResizeEdge::Top => (
            CursorStyle::ResizeUpDown,
            div()
                .id("resize-top")
                .absolute()
                .top(offset)
                .left(corner)
                .right(corner)
                .h(thickness),
        ),
        ResizeEdge::Bottom => (
            CursorStyle::ResizeUpDown,
            div()
                .id("resize-bottom")
                .absolute()
                .bottom(offset)
                .left(corner)
                .right(corner)
                .h(thickness),
        ),
        ResizeEdge::Left => (
            CursorStyle::ResizeLeftRight,
            div()
                .id("resize-left")
                .absolute()
                .left(offset)
                .top(corner)
                .bottom(corner)
                .w(thickness),
        ),
        ResizeEdge::Right => (
            CursorStyle::ResizeLeftRight,
            div()
                .id("resize-right")
                .absolute()
                .right(offset)
                .top(corner)
                .bottom(corner)
                .w(thickness),
        ),
        _ => return div().into_any_element(),
    };
    el.cursor(cursor)
        .on_mouse_down(MouseButton::Left, move |_, window, _| {
            window.start_window_resize(edge);
        })
        .into_any_element()
}

fn resize_corner_handle(edge: ResizeEdge) -> AnyElement {
    let offset = px(FRAME_SHADOW_INSET - 4.0);
    let size_px = px(14.0);
    let (cursor, el) = match edge {
        ResizeEdge::TopLeft => (
            CursorStyle::ResizeUpLeftDownRight,
            div()
                .id("resize-tl")
                .absolute()
                .top(offset)
                .left(offset)
                .size(size_px),
        ),
        ResizeEdge::TopRight => (
            CursorStyle::ResizeUpRightDownLeft,
            div()
                .id("resize-tr")
                .absolute()
                .top(offset)
                .right(offset)
                .size(size_px),
        ),
        ResizeEdge::BottomLeft => (
            CursorStyle::ResizeUpRightDownLeft,
            div()
                .id("resize-bl")
                .absolute()
                .bottom(offset)
                .left(offset)
                .size(size_px),
        ),
        ResizeEdge::BottomRight => (
            CursorStyle::ResizeUpLeftDownRight,
            div()
                .id("resize-br")
                .absolute()
                .bottom(offset)
                .right(offset)
                .size(size_px),
        ),
        _ => return div().into_any_element(),
    };
    el.cursor(cursor)
        .on_mouse_down(MouseButton::Left, move |_, window, _| {
            window.start_window_resize(edge);
        })
        .into_any_element()
}

fn caption_icon_canvas(icon: CaptionIcon) -> AnyElement {
    canvas(
        move |_bounds, _window, _cx| {},
        move |bounds: Bounds<Pixels>, (), window: &mut Window, _cx: &mut App| {
            let color = window.text_style().color;
            let stroke = px(1.25);
            let ox = bounds.origin.x;
            let oy = bounds.origin.y;
            let wf = f32::from(bounds.size.width);
            let hf = f32::from(bounds.size.height);
            let p = |x: f32, y: f32| -> Point<Pixels> { point(ox + px(x), oy + px(y)) };

            match icon {
                CaptionIcon::Minimize => {
                    let mut b = PathBuilder::stroke(stroke);
                    let y = hf * 0.5;
                    b.move_to(p(0.5, y));
                    b.line_to(p(wf - 0.5, y));
                    if let Ok(path) = b.build() {
                        window.paint_path(path, color);
                    }
                }
                CaptionIcon::Maximize => {
                    if let Ok(path) =
                        rounded_rect_path(bounds.origin, 0.5, 0.5, wf - 1.0, hf - 1.0, 1.8, stroke)
                    {
                        window.paint_path(path, color);
                    }
                }
                CaptionIcon::Restore => {
                    if let Ok(path) =
                        rounded_rect_path(bounds.origin, 0.5, 2.5, wf - 3.0, hf - 3.0, 1.5, stroke)
                    {
                        window.paint_path(path, color);
                    }
                    let mut b = PathBuilder::stroke(stroke);
                    b.move_to(p(2.5, 2.5));
                    b.line_to(p(2.5, 1.6));
                    b.curve_to(p(3.8, 0.5), p(2.5, 0.5));
                    b.line_to(p(wf - 1.8, 0.5));
                    b.curve_to(p(wf - 0.5, 1.8), p(wf - 0.5, 0.5));
                    b.line_to(p(wf - 0.5, hf - 3.2));
                    b.curve_to(p(wf - 1.8, hf - 2.0), p(wf - 0.5, hf - 2.0));
                    b.line_to(p(wf - 2.5, hf - 2.0));
                    if let Ok(path) = b.build() {
                        window.paint_path(path, color);
                    }
                }
                CaptionIcon::Close => {
                    let inset = 1.0;
                    let mut b1 = PathBuilder::stroke(stroke);
                    b1.move_to(p(inset, inset));
                    b1.line_to(p(wf - inset, hf - inset));
                    if let Ok(path) = b1.build() {
                        window.paint_path(path, color);
                    }
                    let mut b2 = PathBuilder::stroke(stroke);
                    b2.move_to(p(wf - inset, inset));
                    b2.line_to(p(inset, hf - inset));
                    if let Ok(path) = b2.build() {
                        window.paint_path(path, color);
                    }
                }
            }
        },
    )
    .w(px(10.0))
    .h(px(10.0))
    .into_any_element()
}

fn rounded_rect_path(
    origin: Point<Pixels>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    stroke: Pixels,
) -> Result<gpui::Path<Pixels>, anyhow::Error> {
    let p =
        |px_x: f32, px_y: f32| -> Point<Pixels> { point(origin.x + px(px_x), origin.y + px(px_y)) };
    let mut b = PathBuilder::stroke(stroke);
    b.move_to(p(x + r, y));
    b.line_to(p(x + w - r, y));
    b.curve_to(p(x + w, y + r), p(x + w, y));
    b.line_to(p(x + w, y + h - r));
    b.curve_to(p(x + w - r, y + h), p(x + w, y + h));
    b.line_to(p(x + r, y + h));
    b.curve_to(p(x, y + h - r), p(x, y + h));
    b.line_to(p(x, y + r));
    b.curve_to(p(x + r, y), p(x, y));
    b.close();
    b.build()
}
