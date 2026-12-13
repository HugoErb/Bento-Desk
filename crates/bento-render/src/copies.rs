//! Copies of desktop icons drawn by Bento Desk while a fence rolls or
//! unrolls. Explorer cannot cut an icon in half: during the animation the
//! real icons wait off screen and these copies, drawn in the frame window,
//! are cut by the moving edge of the fence.

use bento_core::color::Rgba;
use bento_core::geometry::{Point, dip_to_px};
use bento_core::image::Image;
use bento_win::gfx::{Align, Canvas, RectF, TextStyle};

/// Images of a desktop icon, see [`bento_win::shell::DesktopItemImage`].
pub type IconImage = bento_win::shell::DesktopItemImage;

/// Font of the desktop icon labels.
#[derive(Clone, Debug, PartialEq)]
pub struct LabelFont {
    pub family: String,
    /// Height in pixels at 96 DPI.
    pub size: f32,
}

impl Default for LabelFont {
    fn default() -> LabelFont {
        LabelFont {
            family: "Segoe UI".to_owned(),
            size: 12.0,
        }
    }
}

/// One icon to draw.
pub struct IconCopy<'a> {
    pub icon: &'a IconImage,
    pub label: &'a str,
    /// Position given to Explorer for the real icon, in surface pixels.
    pub at: Point,
}

/// Desktop metrics shared by every copy, physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CopyMetrics {
    pub icon_size: i32,
    /// Horizontal desktop icon spacing: the width of a label.
    pub label_width: i32,
    pub dpi: u32,
}

/// Space Explorer leaves above the image of a desktop icon (DIP).
const IMAGE_TOP: i32 = 5;
/// Space between the image and its label (DIP).
const LABEL_GAP: i32 = 3;

/// Rectangles of the image and of the label (two lines at most) of an
/// icon placed at `at`.
pub fn copy_rects(at: Point, m: &CopyMetrics, line_height: f32) -> (RectF, RectF) {
    let size = m.icon_size.max(1) as f32;
    let image = RectF::xywh(
        at.x as f32,
        (at.y + dip_to_px(IMAGE_TOP, m.dpi)) as f32,
        size,
        size,
    );
    let center = image.left + size / 2.0;
    let half = m.label_width.max(1) as f32 / 2.0;
    let top = image.bottom + dip_to_px(LABEL_GAP, m.dpi) as f32;
    let label = RectF::new(center - half, top, center + half, top + 2.0 * line_height);
    (image, label)
}

/// Overlay (shortcut arrow...) over the bottom-left corner of an image,
/// two thirds of its size, as Explorer draws it.
fn overlay_rect(image: RectF) -> RectF {
    let side = (image.width() * 2.0 / 3.0).floor();
    RectF::xywh(image.left, image.bottom - side, side, side)
}

/// Administrator shield over the bottom-right corner of an image, half
/// its size, as Explorer draws it.
fn shield_rect(image: RectF) -> RectF {
    let side = (image.width() / 2.0).floor();
    RectF::xywh(image.right - side, image.bottom - side, side, side)
}

/// `inner` scaled to fit `outer`, keeping its proportions, centered.
fn fit(inner: &Image, outer: RectF) -> RectF {
    let (w, h) = (inner.width.max(1) as f32, inner.height.max(1) as f32);
    let k = (outer.width() / w).min(outer.height() / h);
    let (dw, dh) = (w * k, h * k);
    RectF::xywh(
        outer.left + (outer.width() - dw) / 2.0,
        outer.top + (outer.height() - dh) / 2.0,
        dw,
        dh,
    )
}

/// Draws the copies like Explorer draws the desktop icons: image, overlay,
/// white label with a dark shadow.
pub fn draw_copies(c: &mut Canvas<'_>, copies: &[IconCopy<'_>], m: &CopyMetrics, font: &LabelFont) {
    let size = font.size * m.dpi as f32 / 96.0;
    let line_height = (size * 1.33).round();
    let mut text = TextStyle::new(&font.family, size, Rgba::new(255, 255, 255, 255));
    text.align = Align::Center;
    text.vcenter = false;
    text.wrap = true;
    let mut shadow = text.clone();
    shadow.color = Rgba::new(0, 0, 0, 0xA0);
    for cp in copies {
        let (image, label) = copy_rects(cp.at, m, line_height);
        c.image(&cp.icon.image, fit(&cp.icon.image, image), 1.0);
        if let Some(ov) = &cp.icon.overlay {
            c.image(ov, overlay_rect(image), 1.0);
        }
        if let Some(sh) = &cp.icon.shield {
            c.image(sh, shield_rect(image), 1.0);
        }
        match &cp.icon.label {
            // Drawn by GDI like Explorer: copied pixel for pixel.
            Some(img) => {
                let left = (label.left + label.right - img.width as f32) / 2.0;
                let at = RectF::xywh(left.round(), label.top, img.width as f32, img.height as f32);
                c.image(img, at, 1.0);
            }
            None => {
                let off = RectF::new(
                    label.left + 1.0,
                    label.top + 1.0,
                    label.right + 1.0,
                    label.bottom + 1.0,
                );
                c.text(cp.label, off, &shadow);
                c.text(cp.label, label, &text);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_and_label_follow_explorer_layout() {
        let m = CopyMetrics {
            icon_size: 48,
            label_width: 96,
            dpi: 96,
        };
        let (image, label) = copy_rects(Point::new(43, 33), &m, 16.0);
        assert_eq!(image, RectF::xywh(43.0, 38.0, 48.0, 48.0));
        // Label centered under the image, as wide as the desktop spacing.
        assert_eq!(label, RectF::new(19.0, 89.0, 115.0, 121.0));
    }

    #[test]
    fn overlay_sits_in_the_bottom_left_corner() {
        let r = overlay_rect(RectF::xywh(43.0, 38.0, 48.0, 48.0));
        assert_eq!(r, RectF::xywh(43.0, 54.0, 32.0, 32.0));
        let r = shield_rect(RectF::xywh(43.0, 38.0, 48.0, 48.0));
        assert_eq!(r, RectF::xywh(67.0, 62.0, 24.0, 24.0));
    }

    #[test]
    fn thumbnails_keep_their_proportions() {
        let wide = Image::new(64, 32);
        let r = fit(&wide, RectF::xywh(0.0, 0.0, 48.0, 48.0));
        assert_eq!(r, RectF::xywh(0.0, 12.0, 48.0, 24.0));
    }
}
