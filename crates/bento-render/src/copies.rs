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

/// Space Explorer leaves above the image of a desktop icon, in physical
/// pixels at every scale (measured at 100 and 125 %).
const IMAGE_TOP: i32 = 5;
/// Space between the image and its label, in physical pixels too.
const LABEL_GAP: i32 = 3;

/// Rectangles of the image and of the label (two lines at most) of an
/// icon placed at `at`.
pub fn copy_rects(at: Point, m: &CopyMetrics, line_height: f32) -> (RectF, RectF) {
    let size = m.icon_size.max(1) as f32;
    let image = RectF::xywh(at.x as f32, (at.y + IMAGE_TOP) as f32, size, size);
    let center = image.left + size / 2.0;
    let half = m.label_width.max(1) as f32 / 2.0;
    let top = image.bottom + LABEL_GAP as f32;
    let label = RectF::new(center - half, top, center + half, top + 2.0 * line_height);
    (image, label)
}

/// Overlay (shortcut arrow...) in the bottom-left corner of an image, at
/// its own size (never larger than the image), as Explorer draws it.
fn overlay_rect(image: RectF, overlay: &Image) -> RectF {
    let side = (overlay.width.max(overlay.height) as f32).min(image.width());
    RectF::xywh(image.left, image.bottom - side, side, side)
}

/// Administrator shield over the bottom-right corner of an image, at its
/// own size (never larger than the image): the shell gives it already
/// scaled and placed as Explorer draws it.
fn shield_rect(image: RectF, shield: &Image) -> RectF {
    let side = (shield.width.max(shield.height) as f32).min(image.width());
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
            c.image(ov, overlay_rect(image, ov), 1.0);
        }
        if let Some(sh) = &cp.icon.shield {
            c.image(sh, shield_rect(image, sh), 1.0);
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

/// Whether Explorer has painted the real icon of `icon`, placed at `at`,
/// in `shot` (pixels of the desktop list view as it paints them, same
/// origin as `at`): the opaque pixels of its image are there. A generic
/// icon shown while Explorer reads the real one, or an empty place, does
/// not match. The corners where Explorer draws the shortcut arrow and the
/// shield are left out (it scales them its own way at some sizes); images
/// Explorer scales (thumbnails) cannot be compared: they count as painted.
pub fn icon_painted(shot: &Image, at: Point, icon: &IconImage, m: &CopyMetrics) -> bool {
    let size = m.icon_size.max(1);
    let img = &icon.image;
    if img.width != size as u32 || img.height != size as u32 {
        return true;
    }
    let (rect, _) = copy_rects(at, m, 0.0);
    let (left, top) = (rect.left as i32, rect.top as i32);
    let ov_side = icon
        .overlay
        .as_ref()
        .map_or(0, |o| overlay_rect(rect, o).width() as i32);
    // Left out even without a known shield: the shell does not report every
    // shield Explorer draws.
    let sh_side = icon.shield.as_ref().map_or(size / 2, |s| {
        (shield_rect(rect, s).width() as i32).max(size / 2)
    });
    let (mut compared, mut wrong) = (0u32, 0u32);
    for y in 0..size {
        for x in 0..size {
            let in_overlay = x < ov_side && y >= size - ov_side;
            let in_shield = x >= size - sh_side && y >= size - sh_side;
            let i = ((y * size + x) * 4) as usize;
            if in_overlay || in_shield || img.pixels[i + 3] < 255 {
                continue;
            }
            let (sx, sy) = (left + x, top + y);
            if sx < 0 || sy < 0 || sx >= shot.width as i32 || sy >= shot.height as i32 {
                return false;
            }
            let j = ((sy as u32 * shot.width + sx as u32) * 4) as usize;
            compared += 1;
            if (0..3).any(|k| shot.pixels[j + k].abs_diff(img.pixels[i + k]) > 48) {
                wrong += 1;
            }
        }
    }
    // A few pixels may differ (rounding of the shell).
    wrong * 20 <= compared
}

/// Whether the place of an icon at `at` is empty in `shot` (pixels of the
/// desktop list view as it paints them, transparent where it has no
/// icon): Explorer has moved the real icon away and painted the place
/// again. Outside the shot counts as empty.
pub fn icon_cleared(shot: &Image, at: Point, m: &CopyMetrics) -> bool {
    let size = m.icon_size.max(1);
    let (rect, _) = copy_rects(at, m, 0.0);
    let (left, top) = (rect.left as i32, rect.top as i32);
    let (sw, sh) = (shot.width as i32, shot.height as i32);
    (top.max(0)..(top + size).min(sh)).all(|y| {
        (left.max(0)..(left + size).min(sw))
            .all(|x| shot.pixels[((y * sw + x) * 4 + 3) as usize] == 0)
    })
}

/// The real icon of an item at `at` as Explorer painted it in `shot`,
/// premultiplied: its image square with what Explorer draws over it
/// (shortcut arrow, shield, other overlays). Copied from there, a copy is
/// exact whatever the icon. `None` outside the shot, or when Explorer
/// highlights the icon (hovered or selected, its whole cell is filled):
/// the pixels around the image square are then not transparent.
pub fn captured_icon(shot: &Image, at: Point, m: &CopyMetrics) -> Option<Image> {
    let size = m.icon_size.max(1);
    let (rect, _) = copy_rects(at, m, 0.0);
    let (left, top) = (rect.left as i32, rect.top as i32);
    let margin = dip_to_px(3, m.dpi).max(1);
    let (sw, sh) = (shot.width as i32, shot.height as i32);
    if left - margin < 0 || top - margin < 0 || left + size + margin > sw || top + size > sh {
        return None;
    }
    let alpha = |x: i32, y: i32| shot.pixels[((y * sw + x) * 4 + 3) as usize];
    let row_clear = (left - margin..left + size + margin).all(|x| alpha(x, top - margin) == 0);
    let sides_clear = (top..top + size)
        .all(|y| alpha(left - margin, y) == 0 && alpha(left + size + margin - 1, y) == 0);
    if !row_clear || !sides_clear {
        return None;
    }
    let mut out = Image::new(size as u32, size as u32);
    for y in 0..size {
        let from = (((top + y) * sw + left) * 4) as usize;
        let to = (y * size * 4) as usize;
        let n = (size * 4) as usize;
        out.pixels[to..to + n].copy_from_slice(&shot.pixels[from..from + n]);
    }
    Some(out)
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
        // At 125 %, the margins stay the same (measured on Explorer).
        let m = CopyMetrics {
            icon_size: 60,
            label_width: 120,
            dpi: 120,
        };
        let (image, label) = copy_rects(Point::new(44, 39), &m, 20.0);
        assert_eq!(image, RectF::xywh(44.0, 44.0, 60.0, 60.0));
        assert_eq!(label.top, 107.0);
    }

    #[test]
    fn overlay_sits_unscaled_in_the_bottom_left_corner() {
        // As Explorer draws it (measured): 32-pixel overlay over icons of
        // 48 and 32 pixels, 48-pixel one over icons of 96.
        let ov32 = Image::new(32, 32);
        let r = overlay_rect(RectF::xywh(43.0, 38.0, 48.0, 48.0), &ov32);
        assert_eq!(r, RectF::xywh(43.0, 54.0, 32.0, 32.0));
        let r = overlay_rect(RectF::xywh(43.0, 38.0, 32.0, 32.0), &ov32);
        assert_eq!(r, RectF::xywh(43.0, 38.0, 32.0, 32.0));
        let r = overlay_rect(RectF::xywh(43.0, 38.0, 96.0, 96.0), &Image::new(48, 48));
        assert_eq!(r, RectF::xywh(43.0, 86.0, 48.0, 48.0));
        // Never larger than the icon.
        let r = overlay_rect(RectF::xywh(43.0, 38.0, 16.0, 16.0), &ov32);
        assert_eq!(r, RectF::xywh(43.0, 38.0, 16.0, 16.0));
        let r = shield_rect(RectF::xywh(43.0, 38.0, 48.0, 48.0), &Image::new(24, 24));
        assert_eq!(r, RectF::xywh(67.0, 62.0, 24.0, 24.0));
        // The corner given by the shell, whatever its size.
        let r = shield_rect(RectF::xywh(43.0, 38.0, 96.0, 96.0), &Image::new(48, 48));
        assert_eq!(r, RectF::xywh(91.0, 86.0, 48.0, 48.0));
        let r = shield_rect(RectF::xywh(43.0, 38.0, 16.0, 16.0), &Image::new(24, 24));
        assert_eq!(r, RectF::xywh(43.0, 38.0, 16.0, 16.0));
    }

    #[test]
    fn thumbnails_keep_their_proportions() {
        let wide = Image::new(64, 32);
        let r = fit(&wide, RectF::xywh(0.0, 0.0, 48.0, 48.0));
        assert_eq!(r, RectF::xywh(0.0, 12.0, 48.0, 24.0));
    }

    fn solid(w: u32, h: u32, bgra: [u8; 4]) -> Image {
        Image {
            width: w,
            height: h,
            pixels: bgra.repeat((w * h) as usize),
        }
    }

    fn icon(image: Image) -> IconImage {
        IconImage {
            image,
            overlay: None,
            shield: None,
            label: None,
        }
    }

    fn metrics() -> CopyMetrics {
        CopyMetrics {
            icon_size: 48,
            label_width: 96,
            dpi: 96,
        }
    }

    /// `shot` with `img` copied at the image place of an icon at `at`.
    fn paint(shot: &mut Image, img: &Image, at: Point) {
        let (r, _) = copy_rects(at, &metrics(), 0.0);
        for y in 0..img.height {
            for x in 0..img.width {
                let s = ((y * img.width + x) * 4) as usize;
                let d = (((r.top as u32 + y) * shot.width + r.left as u32 + x) * 4) as usize;
                shot.pixels[d..d + 4].copy_from_slice(&img.pixels[s..s + 4]);
            }
        }
    }

    #[test]
    fn painted_icon_is_recognized() {
        let real = icon(solid(48, 48, [30, 120, 220, 255]));
        let mut shot = solid(200, 200, [0, 0, 0, 0]);
        let at = Point::new(40, 30);
        assert!(!icon_painted(&shot, at, &real, &metrics()));
        paint(&mut shot, &real.image, at);
        assert!(icon_painted(&shot, at, &real, &metrics()));
        // Elsewhere: not there.
        assert!(!icon_painted(
            &shot,
            Point::new(100, 100),
            &real,
            &metrics()
        ));
    }

    #[test]
    fn moved_away_icon_leaves_its_place_empty() {
        let real = icon(solid(48, 48, [30, 120, 220, 255]));
        let mut shot = solid(200, 200, [0, 0, 0, 0]);
        let at = Point::new(40, 30);
        assert!(icon_cleared(&shot, at, &metrics()));
        paint(&mut shot, &real.image, at);
        assert!(!icon_cleared(&shot, at, &metrics()));
        // A single pixel left (an edge being repainted) is not empty yet.
        let mut edge = solid(200, 200, [0, 0, 0, 0]);
        let (r, _) = copy_rects(at, &metrics(), 0.0);
        let j = (((r.bottom as u32 - 1) * 200 + r.right as u32 - 1) * 4 + 3) as usize;
        edge.pixels[j] = 40;
        assert!(!icon_cleared(&edge, at, &metrics()));
        // Another place, or partly outside the shot.
        assert!(icon_cleared(&shot, Point::new(120, 120), &metrics()));
        assert!(icon_cleared(&shot, Point::new(180, 190), &metrics()));
    }

    #[test]
    fn generic_icon_is_not_the_real_one() {
        let real = icon(solid(48, 48, [30, 120, 220, 255]));
        let mut shot = solid(200, 200, [0, 0, 0, 0]);
        let at = Point::new(40, 30);
        paint(&mut shot, &solid(48, 48, [250, 250, 250, 255]), at);
        assert!(!icon_painted(&shot, at, &real, &metrics()));
    }

    #[test]
    fn shortcut_arrow_and_shield_are_handled() {
        let mut real = icon(solid(48, 48, [30, 120, 220, 255]));
        real.overlay = Some(solid(32, 32, [255, 255, 255, 255]));
        real.shield = Some(solid(32, 32, [0, 200, 0, 255]));
        let mut drawn = real.image.clone();
        for y in 16..48u32 {
            for x in 0..32u32 {
                let i = ((y * 48 + x) * 4) as usize;
                drawn.pixels[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        // Explorer's scaled shield: other pixels, not compared.
        for y in 24..48u32 {
            for x in 24..48u32 {
                let i = ((y * 48 + x) * 4) as usize;
                drawn.pixels[i..i + 4].copy_from_slice(&[0, 90, 0, 255]);
            }
        }
        let mut shot = solid(200, 200, [0, 0, 0, 0]);
        let at = Point::new(40, 30);
        paint(&mut shot, &drawn, at);
        assert!(icon_painted(&shot, at, &real, &metrics()));
        // A shield Explorer draws but the shell did not report.
        let unknown = IconImage {
            shield: None,
            ..real.clone()
        };
        assert!(icon_painted(&shot, at, &unknown, &metrics()));
        // Explorer draws the arrow its own way at some sizes: its corner
        // is not compared either.
        let mut shot = solid(200, 200, [0, 0, 0, 0]);
        paint(&mut shot, &real.image, at);
        assert!(icon_painted(&shot, at, &real, &metrics()));
    }

    #[test]
    fn painted_icon_is_copied_from_the_list_view() {
        let real = solid(48, 48, [30, 120, 220, 255]);
        let mut shot = solid(200, 200, [0, 0, 0, 0]);
        let at = Point::new(40, 30);
        paint(&mut shot, &real, at);
        assert_eq!(captured_icon(&shot, at, &metrics()), Some(real.clone()));
        // Highlighted (hovered or selected): the whole cell is filled.
        let mut lit = solid(200, 200, [60, 40, 20, 60]);
        paint(&mut lit, &real, at);
        assert_eq!(captured_icon(&lit, at, &metrics()), None);
        // Too close to the edge of the shot.
        assert_eq!(captured_icon(&shot, Point::new(170, 30), &metrics()), None);
    }

    #[test]
    fn scaled_images_count_as_painted() {
        let thumb = icon(solid(64, 32, [30, 120, 220, 255]));
        let shot = solid(200, 200, [0, 0, 0, 0]);
        assert!(icon_painted(&shot, Point::new(40, 30), &thumb, &metrics()));
    }
}
