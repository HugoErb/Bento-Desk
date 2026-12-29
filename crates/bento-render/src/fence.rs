//! Fence backgrounds (below the icons) and frames (title bar, tabs,
//! buttons, resize ring, above the icons).
//!
//! The frame body is fully transparent (alpha 0) so clicks reach the real
//! icons. The resize ring and hidden title use alpha 1: invisible, but hit
//! testable.

use bento_core::color::Rgba;
use bento_core::geometry::{Point, Rect, dip_to_px};
use bento_core::grid::FrameMetrics;
use bento_core::image::Image;
use bento_core::model::{
    BackdropEffect, BorderColor, BorderHover, BorderLine, BorderStyle, FenceStyle, TitleAlign,
};
use bento_core::outline::{Corners, gradient_axis};
use bento_core::snap::Edges;
use bento_win::gfx::{Align, Canvas, Dash, Paint, RectF, TextStyle};

use crate::icons;
use crate::theme::{ICON_FONT, Theme, scale};

/// Almost invisible color used for hit-testable areas.
const HIT: Rgba = Rgba::new(0, 0, 0, 1);

/// One tab as shown in the title bar.
#[derive(Clone, Debug, PartialEq)]
pub struct TabView {
    pub title: String,
    pub color: Rgba,
}

/// Scroll state of the fence content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrollView {
    pub first_row: u32,
    pub max_first_row: u32,
    pub visible_rows: u32,
}

/// Portal specific title buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PortalHeader {
    pub can_go_up: bool,
    pub show_folder_icon: bool,
}

/// Everything needed to draw a frame.
#[derive(Clone, Debug)]
pub struct FrameView<'a> {
    pub width: i32,
    pub height: i32,
    pub dpi: u32,
    pub style: &'a FenceStyle,
    pub tabs: Vec<TabView>,
    pub active_tab: usize,
    pub title_visible: bool,
    pub hovered: bool,
    pub rolled_up: bool,
    pub scroll: Option<ScrollView>,
    pub portal: Option<PortalHeader>,
    pub drop_tab: Option<usize>,
    pub lock: Option<LockHint>,
    pub accent: Rgba,
}

/// Padlock shown next to the title when a locked fence refuses an action.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LockHint {
    /// Horizontal shift, DIP.
    pub dx: f32,
    /// Opacity, 0 to 1.
    pub opacity: f32,
}

/// The padlock trembles, stays still, then fades out (milliseconds).
const LOCK_SHAKE: f32 = 500.0;
const LOCK_FADE: f32 = 250.0;
const LOCK_SHOWN: f32 = 1500.0;
/// Period (milliseconds) and first swing (DIP) of the tremor.
const LOCK_PERIOD: f32 = 100.0;
const LOCK_SWING: f32 = 3.0;

impl LockHint {
    /// Padlock `ms` milliseconds after the refusal, `None` once gone.
    pub fn at(ms: f32) -> Option<LockHint> {
        if ms >= LOCK_SHOWN {
            return None;
        }
        let dx = if ms < LOCK_SHAKE {
            (ms / LOCK_PERIOD * std::f32::consts::TAU).sin() * LOCK_SWING * (1.0 - ms / LOCK_SHAKE)
        } else {
            0.0
        };
        Some(LockHint {
            dx,
            opacity: ((LOCK_SHOWN - ms) / LOCK_FADE).min(1.0),
        })
    }
}

/// Region of a frame under a point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameHit {
    /// Transparent body (only reachable for portals).
    Body,
    Title,
    Tab(usize),
    Menu,
    PortalUp,
    PortalOpen,
    ScrollUp,
    ScrollDown,
    Resize(Edges),
}

/// Positions of the frame parts, local pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameLayout {
    pub metrics: FrameMetrics,
    pub title: Rect,
    pub title_text: Rect,
    pub tabs: Vec<Rect>,
    pub menu_btn: Rect,
    pub up_btn: Option<Rect>,
    pub open_btn: Option<Rect>,
    pub scroll_up: Option<Rect>,
    pub scroll_down: Option<Rect>,
    pub body: Rect,
    pub width: i32,
    pub height: i32,
    pub rolled_up: bool,
}

impl FrameLayout {
    pub fn new(v: &FrameView<'_>) -> FrameLayout {
        let m = FrameMetrics::for_dpi(v.dpi);
        let s = |d: i32| dip_to_px(d, v.dpi);
        let full = Rect::from_xywh(0, 0, v.width, v.height);
        let title = m.title(&full);
        let btn = m.title_height;
        let mut right = title.right - s(4);
        let menu_btn = Rect::new(right - btn, title.top, right, title.bottom);
        right = menu_btn.left;
        let (mut up_btn, mut open_btn) = (None, None);
        if let Some(p) = v.portal {
            let o = Rect::new(right - btn, title.top, right, title.bottom);
            open_btn = Some(o);
            right = o.left;
            if p.can_go_up {
                let u = Rect::new(right - btn, title.top, right, title.bottom);
                up_btn = Some(u);
                right = u.left;
            }
        }
        let mut left = title.left + s(10);
        if v.portal.is_some_and(|p| p.show_folder_icon) {
            left += s(22);
        }
        let title_text = Rect::new(left, title.top, right.max(left), title.bottom);
        let tabs = if v.tabs.len() > 1 {
            let n = i32::try_from(v.tabs.len()).unwrap_or(1);
            let avail = (right - title.left - s(6)).max(n);
            let w = (avail / n).min(s(160));
            (0..n)
                .map(|i| {
                    Rect::new(
                        title.left + s(6) + i * w,
                        title.top + s(4),
                        title.left + s(6) + (i + 1) * w - s(2),
                        title.bottom - s(3),
                    )
                })
                .collect()
        } else {
            Vec::new()
        };
        let body = m.body(&full);
        let (mut scroll_up, mut scroll_down) = (None, None);
        if !v.rolled_up && v.scroll.is_some_and(|sc| sc.max_first_row > 0) {
            let bw = s(18);
            scroll_up = Some(Rect::new(
                body.right - bw,
                body.top,
                body.right,
                body.top + bw,
            ));
            scroll_down = Some(Rect::new(
                body.right - bw,
                body.bottom - bw,
                body.right,
                body.bottom,
            ));
        }
        FrameLayout {
            metrics: m,
            title,
            title_text,
            tabs,
            menu_btn,
            up_btn,
            open_btn,
            scroll_up,
            scroll_down,
            body,
            width: v.width,
            height: v.height,
            rolled_up: v.rolled_up,
        }
    }

    /// What is under a local point.
    pub fn hit(&self, p: Point, portal: bool) -> FrameHit {
        let rb = self.metrics.resize_border;
        let edges = Edges {
            left: p.x < rb,
            right: p.x >= self.width - rb,
            top: p.y < rb / 2,
            bottom: !self.rolled_up && p.y >= self.height - rb,
        };
        if edges.any() {
            return FrameHit::Resize(edges);
        }
        if self.menu_btn.contains(p) {
            return FrameHit::Menu;
        }
        if self.up_btn.is_some_and(|r| r.contains(p)) {
            return FrameHit::PortalUp;
        }
        if self.open_btn.is_some_and(|r| r.contains(p)) {
            return FrameHit::PortalOpen;
        }
        if let Some(i) = self.tabs.iter().position(|r| r.contains(p)) {
            return FrameHit::Tab(i);
        }
        if self.title.contains(p) {
            return FrameHit::Title;
        }
        if self.scroll_up.is_some_and(|r| r.contains(p)) {
            return FrameHit::ScrollUp;
        }
        if self.scroll_down.is_some_and(|r| r.contains(p)) {
            return FrameHit::ScrollDown;
        }
        let _ = portal;
        FrameHit::Body
    }
}

/// Color of the title text for a style.
pub fn title_color(style: &FenceStyle, bg: Rgba) -> Rgba {
    style
        .title_color
        .unwrap_or_else(|| bg.with_alpha(255).contrasting_text())
}

/// Opaque color seen under the title text: the band laid over `bg`.
pub fn title_band_seen(style: &FenceStyle, bg: Rgba) -> Rgba {
    let band = style.title_band();
    bg.with_alpha(255)
        .mix(band.with_alpha(255), f32::from(band.a) / 255.0)
}

fn button(c: &mut Canvas<'_>, r: Rect, glyph: &str, fg: Rgba, hovered: bool, dpi: u32) {
    let rf = RectF::from(r).inset(3.0 * scale(dpi));
    if hovered {
        c.fill_round_rect(rf, 4.0 * scale(dpi), fg.with_alpha(0x22));
    } else {
        c.fill_rect(RectF::from(r), HIT);
    }
    let mut st = TextStyle::new(ICON_FONT, 11.0 * scale(dpi), fg);
    st.align = Align::Center;
    c.text(glyph, RectF::from(r), &st);
}

/// Area and alignment of a single title. A centered title is centered on
/// the whole band, so the buttons on the right do not shift it.
fn title_placement(l: &FrameLayout, align: TitleAlign) -> (Rect, Align) {
    let t = l.title_text;
    match align {
        TitleAlign::Left => (t, Align::Left),
        TitleAlign::Right => (t, Align::Right),
        TitleAlign::Center => {
            let inset = (t.left - l.title.left).max(l.title.right - t.right);
            let left = l.title.left + inset;
            let right = (l.title.right - inset).max(left);
            (Rect::new(left, t.top, right, t.bottom), Align::Center)
        }
    }
}

/// Places a padlock `size` wide next to a title `text` wide drawn in `area`:
/// after it, before it when aligned to the right, without moving the title.
/// The padlock may go up to `limit` on the right; a title too long for both
/// is shortened. Returns the area left to the title and the padlock.
fn lock_placement(
    area: RectF,
    align: Align,
    text: f32,
    size: f32,
    gap: f32,
    limit: f32,
) -> (RectF, RectF) {
    if align == Align::Right {
        let x = (area.right - text - gap - size).max(area.left);
        let title = RectF::new(
            (x + size + gap).min(area.right),
            area.top,
            area.right,
            area.bottom,
        );
        return (title, RectF::new(x, area.top, x + size, area.bottom));
    }
    let text = text.min(area.width());
    let end = match align {
        Align::Center => (area.left + area.right + text) / 2.0,
        _ => area.left + text,
    };
    let x = (end + gap).min(limit - size).max(area.left);
    let title = if x < end + gap {
        RectF::new(area.left, area.top, (x - gap).max(area.left), area.bottom)
    } else {
        area
    };
    (title, RectF::new(x, area.top, x + size, area.bottom))
}

/// Draws a title in `area`, with the padlock of `v` next to it if any (see
/// [`lock_placement`]).
fn draw_title(
    c: &mut Canvas<'_>,
    v: &FrameView<'_>,
    title: &str,
    area: RectF,
    st: &TextStyle,
    limit: f32,
) {
    let Some(lock) = v.lock else {
        c.text(title, area, st);
        return;
    };
    let s = scale(v.dpi);
    let size = st.size;
    let (text, _) = c.gfx().measure(title, st, 10_000.0);
    let (area, at) = lock_placement(area, st.align, text.ceil(), size, 6.0 * s, limit);
    c.text(title, area, st);
    let alpha = f32::from(st.color.a) * lock.opacity;
    let mut icon = TextStyle::new(ICON_FONT, size, st.color.with_alpha(alpha as u8));
    icon.align = Align::Center;
    let dx = lock.dx * s;
    // Wider than the glyph, which would be trimmed otherwise.
    let r = RectF::new(at.left - size + dx, at.top, at.right + size + dx, at.bottom);
    c.text(icons::LOCK, r, &icon);
}

/// Draws a frame. `hover` is the local cursor position when hovered.
pub fn draw_frame(c: &mut Canvas<'_>, v: &FrameView<'_>, l: &FrameLayout, hover: Option<Point>) {
    let s = scale(v.dpi);
    let bg = v
        .tabs
        .get(v.active_tab)
        .map(|t| t.color)
        .unwrap_or_else(|| v.style.tint.to_rgba());
    let fg = title_color(v.style, title_band_seen(v.style, bg));

    // Invisible but hit-testable resize ring.
    let rb = l.metrics.resize_border as f32;
    let (w, h) = (v.width as f32, v.height as f32);
    let full = RectF::xywh(0.0, 0.0, w, h);
    let corners = fence_corners(v.style, full, v.dpi);
    if !v.rolled_up {
        c.fill_rect(RectF::new(0.0, l.title.bottom as f32, rb, h), HIT);
        c.fill_rect(RectF::new(w - rb, l.title.bottom as f32, w, h), HIT);
        c.fill_rect(RectF::new(rb, h - rb, w - rb, h), HIT);
    }

    // Title area: always hit-testable, drawn when visible.
    let title = RectF::from(l.title);
    if v.title_visible {
        let band = v.style.title_band();
        if v.rolled_up {
            c.fill_shape(title, &corners, band);
        } else {
            // Rounded top corners, square bottom ones, in a single fill: two
            // overlapping translucent fills would leave a darker strip.
            let below = corners.0.into_iter().fold(0.0, f32::max);
            c.push_clip(title);
            c.fill_shape(
                RectF::new(title.left, title.top, title.right, title.bottom + below),
                &corners,
                band,
            );
            c.pop_clip();
        }
    } else {
        c.fill_rect(title, HIT);
    }

    if v.title_visible {
        let mut st = TextStyle::new(&v.style.title_font, f32::from(v.style.title_size) * s, fg);
        st.bold = v.style.title_bold;
        if l.tabs.is_empty() {
            if v.portal.is_some_and(|p| p.show_folder_icon) {
                let mut ic = TextStyle::new(ICON_FONT, 13.0 * s, fg);
                ic.align = Align::Center;
                let r = Rect::new(
                    l.title.left + dip_to_px(8, v.dpi),
                    l.title.top,
                    l.title_text.left,
                    l.title.bottom,
                );
                c.text(icons::FOLDER, RectF::from(r), &ic);
            }
            let title_txt = v
                .tabs
                .get(v.active_tab)
                .map(|t| t.title.as_str())
                .unwrap_or("");
            let (area, align) = title_placement(l, v.style.title_align);
            let mut ts = st.clone();
            ts.align = align;
            let limit = l.title_text.right as f32;
            draw_title(c, v, title_txt, RectF::from(area), &ts, limit);
        } else {
            for (i, (r, t)) in l.tabs.iter().zip(&v.tabs).enumerate() {
                let rf = RectF::from(*r);
                let active = i == v.active_tab;
                let alpha = if active { 0xE0 } else { 0x70 };
                c.fill_round_rect(rf, 5.0 * s, t.color.with_alpha(alpha));
                if v.drop_tab == Some(i) {
                    c.stroke_round_rect(rf.inset(1.0), 5.0 * s, v.accent, 2.0 * s);
                }
                let mut ts = st.clone();
                ts.color = title_color(v.style, t.color);
                ts.align = Align::Center;
                ts.bold = active;
                let area = rf.inset(4.0 * s);
                if active {
                    draw_title(c, v, &t.title, area, &ts, area.right);
                } else {
                    c.text(&t.title, area, &ts);
                }
            }
        }
        let hov = |r: Rect| hover.is_some_and(|p| r.contains(p));
        if v.hovered {
            button(c, l.menu_btn, icons::MORE, fg, hov(l.menu_btn), v.dpi);
        }
        if let Some(r) = l.up_btn {
            button(c, r, icons::UP, fg, hov(r), v.dpi);
        }
        if let Some(r) = l.open_btn {
            button(c, r, icons::OPEN, fg, hov(r), v.dpi);
        }
    }

    // Scroll buttons and position.
    if let (Some(up), Some(down), Some(sc)) = (l.scroll_up, l.scroll_down, v.scroll) {
        let track = RectF::new(
            up.left as f32 + up.width() as f32 * 0.4,
            up.bottom as f32,
            up.left as f32 + up.width() as f32 * 0.6,
            down.top as f32,
        );
        c.fill_round_rect(track, 2.0 * s, Rgba::new(255, 255, 255, 0x20));
        let total = (sc.max_first_row + sc.visible_rows).max(1) as f32;
        let th = (track.height() * sc.visible_rows as f32 / total).max(8.0 * s);
        let ty = track.top
            + (track.height() - th) * (sc.first_row as f32 / sc.max_first_row.max(1) as f32);
        c.fill_round_rect(
            RectF::new(track.left, ty, track.right, ty + th),
            2.0 * s,
            fg.with_alpha(0x90),
        );
        let can_up = sc.first_row > 0;
        let can_down = sc.first_row < sc.max_first_row;
        for (r, g, on) in [
            (up, icons::CHEVRON_UP, can_up),
            (down, icons::CHEVRON_DOWN, can_down),
        ] {
            let col = if on { fg } else { fg.with_alpha(0x50) };
            c.fill_round_rect(RectF::from(r), 4.0 * s, Rgba::new(0, 0, 0, 0x40));
            let mut st = TextStyle::new(ICON_FONT, 9.0 * s, col);
            st.align = Align::Center;
            c.text(g, RectF::from(r), &st);
        }
    }

    // Border last: neither the title band nor icon copies hide it.
    if let Some(paint) = border_paint(v.style, bg, v.accent, v.hovered, full) {
        let line = v.style.border_style.title_line;
        if line > 0 && v.title_visible && !v.rolled_up {
            let line = f32::from(line.min(BorderStyle::MAX_TITLE_LINE));
            // Between the sides of the border, not over them.
            let [_, right, _, left] = v.style.border_style.sides.to_array();
            let side = |on: bool| {
                if on {
                    line_px(v.style, v.dpi) as f32
                } else {
                    0.0
                }
            };
            let under = RectF::new(
                side(left),
                title.bottom - (line * s).floor().max(1.0),
                w - side(right),
                title.bottom,
            );
            c.fill_rect(under, paint);
        }
        draw_border(c, full, v.style, v.dpi, paint);
    }
}

/// Everything needed to draw a background.
#[derive(Clone, Debug)]
pub struct BackdropView<'a> {
    pub width: i32,
    pub height: i32,
    pub dpi: u32,
    pub style: &'a FenceStyle,
    /// Tint replacing the style tint (Chameleon).
    pub tint: Option<Rgba>,
    /// Blurred wallpaper and where its top-left lands, local pixels.
    pub blur: Option<(&'a Image, RectF)>,
    /// Highlight when the fence is a drop target or selected in Peek.
    pub highlight: Option<Rgba>,
    /// The mouse is over the fence.
    pub hovered: bool,
    pub accent: Rgba,
}

/// Thickness of the border line, in physical pixels. The thinnest one is a
/// single pixel at any scale, dots and double lines need a few to show.
fn line_px(style: &FenceStyle, dpi: u32) -> i32 {
    let b = &style.border_style;
    let width = match b.width.min(BorderStyle::MAX_WIDTH) {
        0 | 1 => 1,
        dip => (f32::from(dip) * scale(dpi)).floor() as i32,
    };
    width.max(match b.line {
        BorderLine::Solid | BorderLine::Dashed => 1,
        BorderLine::Dotted => 2,
        BorderLine::Double => 3,
    })
}

/// Width of the border drawn around a fence, in physical pixels.
/// Magnetism uses it so that two snapped fences share one border line.
/// 0 when the border is not always there on every side: the fences then
/// simply touch.
pub fn border_width(style: &FenceStyle, dpi: u32) -> i32 {
    let b = &style.border_style;
    if style.border && b.hover != BorderHover::Only && b.sides.all() {
        line_px(style, dpi)
    } else {
        0
    }
}

/// Corner radii of a fence drawn in `r`, in pixels.
pub fn fence_corners(style: &FenceStyle, r: RectF, dpi: u32) -> Corners {
    style
        .corner_radii()
        .to_px(scale(dpi))
        .fit(r.width(), r.height())
}

/// The background of the fence changes when the mouse enters or leaves it
/// (its border is part of the frame).
pub fn glow_follows_hover(style: &FenceStyle) -> bool {
    let b = &style.border_style;
    style.border && b.glow_size > 0 && b.hover != BorderHover::Same
}

/// Color of the border of a fence of color `bg` drawn in `r`, `None` when
/// it is not shown.
pub fn border_paint(
    style: &FenceStyle,
    bg: Rgba,
    accent: Rgba,
    hovered: bool,
    r: RectF,
) -> Option<Paint> {
    let b = &style.border_style;
    if !style.border || (b.hover == BorderHover::Only && !hovered) {
        return None;
    }
    if b.hover == BorderHover::Color && hovered {
        return Some(b.hover_tint.to_rgba().into());
    }
    let custom = b.tint.to_rgba();
    let color = match b.color {
        BorderColor::Auto if bg.with_alpha(255).luminance() > 0.5 => Rgba::new(0, 0, 0, 0x30),
        BorderColor::Auto => Rgba::new(255, 255, 255, 0x26),
        BorderColor::Accent => accent.with_alpha(custom.a),
        BorderColor::Fence => bg.with_alpha(custom.a),
        BorderColor::Custom => custom,
    };
    Some(match b.gradient {
        None => color.into(),
        Some(g) => {
            let (start, end) = gradient_axis(r.to_array(), f32::from(g.angle));
            Paint::Linear {
                start,
                end,
                from: color,
                to: g.tint.to_rgba(),
            }
        }
    })
}

/// Draws the border of a fence along the inside of `r`.
pub fn draw_border(c: &mut Canvas<'_>, r: RectF, style: &FenceStyle, dpi: u32, paint: Paint) {
    let corners = fence_corners(style, r, dpi);
    let sides = style.border_style.sides.to_array();
    let w = line_px(style, dpi) as f32;
    let mut line = |width: f32, inset: f32, dash: Dash| {
        let d = inset + width / 2.0;
        c.stroke_shape(r.inset(d), &corners.inset(d), sides, width, dash, paint);
    };
    match style.border_style.line {
        BorderLine::Solid => line(w, 0.0, Dash::Solid),
        BorderLine::Dashed => line(
            w,
            0.0,
            Dash::Dashes {
                dash: w * 3.0 + 2.0,
                gap: w * 2.0 + 1.0,
            },
        ),
        BorderLine::Dotted => line(
            w,
            0.0,
            Dash::Dots {
                step: w * 2.0 + 1.0,
            },
        ),
        BorderLine::Double => {
            let thin = (w / 3.0).round().max(1.0);
            line(thin, 0.0, Dash::Solid);
            line(thin, w - thin, Dash::Solid);
        }
    }
}

/// Most lines drawn for a glow: it is drawn again at each frame of the
/// roll-up animation.
const GLOW_LINES: f32 = 16.0;

/// Glow fading from the border towards the inside: nested lines, more and
/// more transparent.
fn draw_glow(c: &mut Canvas<'_>, r: RectF, style: &FenceStyle, dpi: u32, paint: Paint) {
    let b = &style.border_style;
    let size = f32::from(b.glow_size.min(BorderStyle::MAX_GLOW)) * scale(dpi);
    if size <= 0.0 {
        return;
    }
    // The automatic border is almost transparent, its glow would not show.
    let paint = match paint {
        Paint::Solid(p) if b.color == BorderColor::Auto && b.hover != BorderHover::Color => {
            p.with_alpha(255).into()
        }
        p => p,
    };
    let corners = fence_corners(style, r, dpi);
    let sides = b.sides.to_array();
    let step = (size / GLOW_LINES).ceil();
    let count = (size / step).ceil();
    let strength = f32::from(b.glow_strength.min(100)) / 100.0;
    let start = line_px(style, dpi) as f32;
    for k in 0..count as i32 {
        let at = k as f32 + 0.5;
        let fade = (1.0 - at / count).powi(2);
        let d = start + at * step;
        c.stroke_shape(
            r.inset(d),
            &corners.inset(d),
            sides,
            step,
            Dash::Solid,
            paint.faded(strength * fade),
        );
    }
}

/// Draws a background: blurred wallpaper (optional), tint, glow. The border
/// is part of the frame ([`draw_frame`]).
pub fn draw_backdrop(c: &mut Canvas<'_>, v: &BackdropView<'_>) {
    let s = scale(v.dpi);
    // Fills cover the whole window so that two snapped fences, or a fence and
    // a screen edge, meet without a half-transparent seam.
    let full = RectF::xywh(0.0, 0.0, v.width as f32, v.height as f32);
    let corners = fence_corners(v.style, full, v.dpi);
    if v.style.effect == BackdropEffect::Blur
        && let Some((img, at)) = v.blur
    {
        c.fill_shape_image(full, &corners, img, at, 1.0);
    }
    let tint = v.tint.unwrap_or_else(|| v.style.tint.to_rgba());
    c.fill_shape(full, &corners, tint);
    if let Some(paint) = border_paint(v.style, tint, v.accent, v.hovered, full) {
        draw_glow(c, full, v.style, v.dpi, paint);
    }
    if let Some(h) = v.highlight {
        let width = 2.0 * s;
        c.stroke_shape(
            full.inset(1.5),
            &corners,
            [true; 4],
            width,
            Dash::Solid,
            h.into(),
        );
    }
}

/// Theme-independent helper for tests and previews.
pub fn default_theme() -> Theme {
    Theme::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(style: &FenceStyle, tabs: usize, portal: bool) -> FrameView<'_> {
        FrameView {
            width: 300,
            height: 200,
            dpi: 96,
            style,
            tabs: (0..tabs)
                .map(|i| TabView {
                    title: format!("T{i}"),
                    color: Rgba::BLACK,
                })
                .collect(),
            active_tab: 0,
            title_visible: true,
            hovered: true,
            rolled_up: false,
            scroll: Some(ScrollView {
                first_row: 0,
                max_first_row: 2,
                visible_rows: 2,
            }),
            portal: portal.then_some(PortalHeader {
                can_go_up: true,
                show_folder_icon: true,
            }),
            drop_tab: None,
            lock: None,
            accent: Rgba::WHITE,
        }
    }

    #[test]
    fn hit_regions() {
        let st = FenceStyle::default();
        let v = view(&st, 1, false);
        let l = FrameLayout::new(&v);
        assert_eq!(
            l.hit(Point::new(1, 100), false),
            FrameHit::Resize(Edges {
                left: true,
                ..Edges::NONE
            })
        );
        assert_eq!(l.hit(Point::new(150, 10), false), FrameHit::Title);
        assert_eq!(l.hit(Point::new(150, 120), false), FrameHit::Body);
        assert_eq!(l.hit(Point::new(285, 10), false), FrameHit::Menu);
        let corner = l.hit(Point::new(299, 199), false);
        assert_eq!(
            corner,
            FrameHit::Resize(Edges {
                right: true,
                bottom: true,
                ..Edges::NONE
            })
        );
        assert!(matches!(
            l.hit(Point::new(285, 40), false),
            FrameHit::ScrollUp
        ));
    }

    #[test]
    fn padlock_trembles_then_fades() {
        // Both ways, less and less.
        let dx = |ms| LockHint::at(ms).unwrap().dx;
        assert!(dx(25.0) > 2.0 && dx(75.0) < -2.0);
        assert!(dx(425.0).abs() < dx(25.0) / 2.0);
        assert_eq!(dx(900.0), 0.0);
        let opacity = |ms| LockHint::at(ms).unwrap().opacity;
        assert_eq!(opacity(0.0), 1.0);
        assert_eq!(opacity(1200.0), 1.0);
        assert!(opacity(1400.0) < 0.5);
        assert_eq!(LockHint::at(1500.0), None);
    }

    #[test]
    fn padlock_next_to_the_title() {
        let area = RectF::new(10.0, 0.0, 210.0, 30.0);
        let place = |align, text| lock_placement(area, align, text, 16.0, 4.0, 230.0);
        // After the title, which stays where it is.
        let (title, lock) = place(Align::Left, 100.0);
        assert_eq!((title.left, title.right), (10.0, 210.0));
        assert_eq!((lock.left, lock.right), (114.0, 130.0));
        let (title, lock) = place(Align::Center, 100.0);
        assert_eq!((title.left, title.right), (10.0, 210.0));
        assert_eq!(lock.left, 164.0);
        // Before a title aligned to the right.
        let (title, lock) = place(Align::Right, 100.0);
        assert_eq!(title.right, 210.0);
        assert_eq!((lock.left, lock.right), (90.0, 106.0));
        // Too long: the title is shortened, the padlock stays inside.
        for align in [Align::Left, Align::Center] {
            let (title, lock) = lock_placement(area, align, 500.0, 16.0, 4.0, 210.0);
            assert_eq!(lock.right, 210.0);
            assert_eq!(title.right, 190.0);
        }
        let (title, lock) = place(Align::Right, 500.0);
        assert_eq!((lock.left, title.left), (10.0, 30.0));
    }

    #[test]
    fn border_width_for_magnetism() {
        let mut st = FenceStyle::default();
        // One pixel by default, as before the border had settings.
        assert_eq!(border_width(&st, 96), 1);
        assert_eq!(border_width(&st, 144), 1);
        assert_eq!(border_width(&st, 192), 1);
        st.border_style.width = 4;
        assert_eq!(border_width(&st, 120), 5);
        st.border_style.width = 200;
        assert_eq!(border_width(&st, 96), 6);
        st.border_style.width = 1;
        st.border_style.line = BorderLine::Double;
        assert_eq!(border_width(&st, 96), 3);
        // Never wider than the resize ring of the frame.
        st.border_style.width = BorderStyle::MAX_WIDTH;
        for dpi in [96, 120, 144, 168, 192, 240] {
            assert!(border_width(&st, dpi) <= FrameMetrics::for_dpi(dpi).resize_border);
        }
        // Not always there on every side: nothing to share.
        st.border_style.hover = BorderHover::Only;
        assert_eq!(border_width(&st, 96), 0);
        st.border_style.hover = BorderHover::Color;
        assert_eq!(border_width(&st, 96), 6);
        st.border_style.sides.left = false;
        assert_eq!(border_width(&st, 96), 0);
        st.border_style.sides.left = true;
        st.border = false;
        assert_eq!(border_width(&st, 96), 0);
    }

    #[test]
    fn border_colors() {
        let r = RectF::xywh(0.0, 0.0, 100.0, 50.0);
        let accent = Rgba::rgb(10, 20, 30);
        let bg = Rgba::new(200, 0, 0, 40);
        let mut st = FenceStyle::default();
        let paint = |st: &FenceStyle, hovered| border_paint(st, bg, accent, hovered, r);
        assert_eq!(
            paint(&st, false),
            Some(Rgba::new(255, 255, 255, 0x26).into())
        );
        st.border_style.tint.transparency = 50;
        st.border_style.color = BorderColor::Accent;
        assert_eq!(paint(&st, false), Some(accent.with_alpha(128).into()));
        st.border_style.color = BorderColor::Fence;
        assert_eq!(paint(&st, false), Some(bg.with_alpha(128).into()));
        st.border_style.hover = BorderHover::Color;
        let hover = st.border_style.hover_tint.to_rgba();
        assert_eq!(paint(&st, true), Some(hover.into()));
        assert_eq!(paint(&st, false), Some(bg.with_alpha(128).into()));
        st.border_style.hover = BorderHover::Only;
        assert_eq!(paint(&st, false), None);
        assert!(paint(&st, true).is_some());
        st.border = false;
        assert_eq!(paint(&st, true), None);
    }

    #[test]
    fn tabs_and_portal_buttons() {
        let st = FenceStyle::default();
        let v = view(&st, 3, true);
        let l = FrameLayout::new(&v);
        assert_eq!(l.tabs.len(), 3);
        assert!(l.up_btn.is_some() && l.open_btn.is_some());
        let t1 = l.tabs[1].center();
        assert_eq!(l.hit(t1, true), FrameHit::Tab(1));
        let up = l.up_btn.map(|r| r.center()).unwrap();
        assert_eq!(l.hit(up, true), FrameHit::PortalUp);
    }
}
