//! Monitors, display configuration keys and conversion of fence geometry.

use serde::{Deserialize, Serialize};

use crate::geometry::{Point, Rect, dip_to_px, mul_div, px_to_dip};
use crate::model::{FenceGeometry, Layout};

/// One monitor as seen by the app.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MonitorInfo {
    /// Stable identity: monitor device path when available, otherwise the
    /// GDI device name.
    pub id: String,
    /// Friendly name for the UI.
    pub name: String,
    /// Full monitor rectangle, physical pixels.
    pub rect: Rect,
    /// Work area (without taskbars), physical pixels.
    pub work: Rect,
    pub dpi: u32,
    pub primary: bool,
}

/// Key identifying a display configuration: monitor identities with their
/// resolution, position and DPI. Order independent.
pub fn display_key(monitors: &[MonitorInfo]) -> String {
    let mut parts: Vec<String> = monitors
        .iter()
        .map(|m| {
            format!(
                "{}@{}x{}+{}+{}@{}",
                m.id,
                m.rect.width(),
                m.rect.height(),
                m.rect.left,
                m.rect.top,
                m.dpi
            )
        })
        .collect();
    parts.sort();
    parts.join("|")
}

/// False while a monitor is only known by its GDI name (`\\.\DISPLAY1`):
/// right after a display change Windows may not report the device paths
/// yet, and such a configuration would look new.
pub fn identities_complete(monitors: &[MonitorInfo]) -> bool {
    monitors.iter().all(|m| !m.id.starts_with(r"\\.\"))
}

/// Short human readable description, for example `2 écrans : 2560x1440, 1920x1080`.
pub fn describe(monitors: &[MonitorInfo]) -> String {
    let sizes: Vec<String> = monitors
        .iter()
        .map(|m| format!("{}x{}", m.rect.width(), m.rect.height()))
        .collect();
    format!("{} : {}", monitors.len(), sizes.join(", "))
}

/// Monitor with the given id, or the primary, or the first.
pub fn find_monitor<'a>(monitors: &'a [MonitorInfo], id: &str) -> Option<&'a MonitorInfo> {
    monitors
        .iter()
        .find(|m| m.id == id)
        .or_else(|| monitors.iter().find(|m| m.primary))
        .or_else(|| monitors.first())
}

/// Monitor that shows most of `r`, falling back to the nearest one.
pub fn monitor_for_rect<'a>(monitors: &'a [MonitorInfo], r: &Rect) -> Option<&'a MonitorInfo> {
    let best = monitors
        .iter()
        .max_by_key(|m| m.rect.overlap_area(r))
        .filter(|m| m.rect.overlap_area(r) > 0);
    best.or_else(|| {
        let c = r.center();
        monitors
            .iter()
            .min_by_key(|m| m.rect.center().distance_sq(c))
    })
}

/// Monitor showing a fence and its physical rectangle, before it is kept
/// inside the work area.
fn raw_px<'a>(g: &FenceGeometry, monitors: &'a [MonitorInfo]) -> Option<(&'a MonitorInfo, Rect)> {
    let m = find_monitor(monitors, &g.monitor)?;
    let r = Rect::new(
        m.rect.left + dip_to_px(g.rect.left, m.dpi),
        m.rect.top + dip_to_px(g.rect.top, m.dpi),
        m.rect.left + dip_to_px(g.rect.right, m.dpi),
        m.rect.top + dip_to_px(g.rect.bottom, m.dpi),
    );
    Some((m, r))
}

/// How the fences shown on one monitor are squeezed into its work area when
/// they do not fit (smaller fallback screen, side bar reserving a part of
/// the screen). Display only: the stored geometry keeps the size chosen by
/// the user, found back as soon as the space is there again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenFit {
    pub monitor: String,
    /// Bounding rectangle of the fences, physical pixels.
    from: Rect,
    /// Where that rectangle is shown.
    to: Rect,
}

impl ScreenFit {
    fn map(v: i32, from_start: i32, from_len: i32, to_start: i32, to_len: i32) -> i32 {
        to_start + mul_div(v - from_start, to_len, from_len.max(1))
    }

    /// Displayed rectangle of a stored one.
    pub fn apply(&self, r: &Rect) -> Rect {
        let (f, t) = (&self.from, &self.to);
        Rect::new(
            Self::map(r.left, f.left, f.width(), t.left, t.width()),
            Self::map(r.top, f.top, f.height(), t.top, t.height()),
            Self::map(r.right, f.left, f.width(), t.left, t.width()),
            Self::map(r.bottom, f.top, f.height(), t.top, t.height()),
        )
    }

    /// Stored rectangle of a displayed one.
    pub fn invert(&self, r: &Rect) -> Rect {
        let (f, t) = (&self.from, &self.to);
        Rect::new(
            Self::map(r.left, t.left, t.width(), f.left, f.width()),
            Self::map(r.top, t.top, t.height(), f.top, f.height()),
            Self::map(r.right, t.left, t.width(), f.left, f.width()),
            Self::map(r.bottom, t.top, t.height(), f.top, f.height()),
        )
    }
}

/// Squeezes needed to show `fences` (the fences of the current page)
/// without overlap: one per monitor whose fences, taken together, do not
/// fit in its work area. Fences that fit are left alone.
pub fn screen_fits(fences: &[FenceGeometry], monitors: &[MonitorInfo]) -> Vec<ScreenFit> {
    let mut boxes: Vec<(&MonitorInfo, Rect)> = Vec::new();
    for g in fences {
        let Some((m, r)) = raw_px(g, monitors) else {
            continue;
        };
        match boxes.iter_mut().find(|(bm, _)| bm.id == m.id) {
            Some((_, b)) => *b = b.union(&r),
            None => boxes.push((m, r)),
        }
    }
    boxes
        .into_iter()
        .filter(|(m, b)| !m.work.contains_rect(b))
        .map(|(m, from)| {
            let w = from.width().min(m.work.width());
            let h = from.height().min(m.work.height());
            let x = from.left.clamp(m.work.left, m.work.right - w);
            let y = from.top.clamp(m.work.top, m.work.bottom - h);
            ScreenFit {
                monitor: m.id.clone(),
                from,
                to: Rect::from_xywh(x, y, w, h),
            }
        })
        .collect()
}

/// Physical rectangle of a fence, kept visible on its monitor.
pub fn geometry_to_px(g: &FenceGeometry, monitors: &[MonitorInfo]) -> Option<Rect> {
    geometry_to_px_fit(g, monitors, &[])
}

/// Physical rectangle of a fence with the squeeze of its monitor (see
/// [`screen_fits`]), kept visible on its monitor.
pub fn geometry_to_px_fit(
    g: &FenceGeometry,
    monitors: &[MonitorInfo],
    fits: &[ScreenFit],
) -> Option<Rect> {
    let (m, mut r) = raw_px(g, monitors)?;
    if let Some(f) = fits.iter().find(|f| f.monitor == m.id) {
        r = f.apply(&r);
    }
    Some(r.clamp_inside(&m.work))
}

/// Geometry of a physical rectangle, relative to the monitor showing it.
pub fn px_to_geometry(r: &Rect, monitors: &[MonitorInfo]) -> Option<FenceGeometry> {
    px_to_geometry_fit(r, monitors, &[])
}

/// Geometry of a displayed rectangle, undoing the squeeze of its monitor
/// (see [`screen_fits`]).
pub fn px_to_geometry_fit(
    r: &Rect,
    monitors: &[MonitorInfo],
    fits: &[ScreenFit],
) -> Option<FenceGeometry> {
    let m = monitor_for_rect(monitors, r)?;
    let r = fits
        .iter()
        .find(|f| f.monitor == m.id)
        .map_or(*r, |f| f.invert(r));
    Some(FenceGeometry {
        monitor: m.id.clone(),
        rect: Rect::new(
            px_to_dip(r.left - m.rect.left, m.dpi),
            px_to_dip(r.top - m.rect.top, m.dpi),
            px_to_dip(r.right - m.rect.left, m.dpi),
            px_to_dip(r.bottom - m.rect.top, m.dpi),
        ),
    })
}

/// Bounding rectangle of all monitors.
pub fn virtual_screen(monitors: &[MonitorInfo]) -> Rect {
    monitors
        .iter()
        .fold(Rect::default(), |acc, m| acc.union(&m.rect))
}

/// Monitor under a point.
pub fn monitor_at(monitors: &[MonitorInfo], p: Point) -> Option<&MonitorInfo> {
    monitors.iter().find(|m| m.rect.contains(p))
}

/// Swaps the content of two monitors in a layout ("Échanger le contenu des
/// écrans"). Fences keep their relative position, scaled to the new size.
pub fn swap_monitors(layout: &mut Layout, a: &MonitorInfo, b: &MonitorInfo) {
    let remap = |g: &mut FenceGeometry, from: &MonitorInfo, to: &MonitorInfo| {
        let fw = px_to_dip(from.rect.width(), from.dpi).max(1);
        let fh = px_to_dip(from.rect.height(), from.dpi).max(1);
        let tw = px_to_dip(to.rect.width(), to.dpi).max(1);
        let th = px_to_dip(to.rect.height(), to.dpi).max(1);
        let x = crate::geometry::mul_div(g.rect.left, tw, fw);
        let y = crate::geometry::mul_div(g.rect.top, th, fh);
        g.rect = Rect::from_xywh(x, y, g.rect.width(), g.rect.height());
        g.monitor = to.id.clone();
    };
    for page in &mut layout.pages {
        for fence in &mut page.fences {
            let g = &mut fence.geometry;
            if g.monitor == a.id {
                remap(g, a, b);
            } else if g.monitor == b.id {
                remap(g, b, a);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Fence, Page};

    fn mon(id: &str, rect: Rect, dpi: u32, primary: bool) -> MonitorInfo {
        MonitorInfo {
            id: id.into(),
            name: id.into(),
            rect,
            work: rect,
            dpi,
            primary,
        }
    }

    fn two() -> Vec<MonitorInfo> {
        vec![
            mon("A", Rect::new(0, 0, 1920, 1080), 96, true),
            mon("B", Rect::new(1920, 0, 1920 + 2560, 1440), 144, false),
        ]
    }

    #[test]
    fn gdi_names_are_incomplete_identities() {
        let mut m = two();
        assert!(identities_complete(&m));
        m[1].id = r"\\.\DISPLAY2".into();
        assert!(!identities_complete(&m));
    }

    #[test]
    fn key_is_order_independent() {
        let mut m = two();
        let k1 = display_key(&m);
        m.reverse();
        assert_eq!(k1, display_key(&m));
        m[0].dpi = 192;
        assert_ne!(k1, display_key(&m));
    }

    #[test]
    fn geometry_round_trip_with_dpi() {
        let m = two();
        let px = Rect::from_xywh(2000, 100, 300, 150);
        let g = px_to_geometry(&px, &m).unwrap();
        assert_eq!(g.monitor, "B");
        assert_eq!(g.rect, Rect::from_xywh(53, 67, 200, 100));
        let back = geometry_to_px(&g, &m).unwrap();
        assert!((back.left - px.left).abs() <= 1);
        assert_eq!(back.width(), 300);
    }

    #[test]
    fn missing_monitor_falls_back_to_primary() {
        let m = two();
        let g = FenceGeometry {
            monitor: "gone".into(),
            rect: Rect::from_xywh(10, 10, 100, 100),
        };
        let r = geometry_to_px(&g, &m).unwrap();
        assert!(m[0].rect.contains_rect(&r));
    }

    #[test]
    fn off_screen_rect_is_clamped() {
        let m = two();
        let g = FenceGeometry {
            monitor: "A".into(),
            rect: Rect::from_xywh(1900, 1000, 300, 300),
        };
        let r = geometry_to_px(&g, &m).unwrap();
        assert!(m[0].work.contains_rect(&r));
    }

    fn geom(monitor: &str, x: i32, y: i32, w: i32, h: i32) -> FenceGeometry {
        FenceGeometry {
            monitor: monitor.into(),
            rect: Rect::from_xywh(x, y, w, h),
        }
    }

    /// Three fences, each a third of a 1920 px wide screen.
    fn thirds() -> Vec<FenceGeometry> {
        vec![
            geom("A", 0, 0, 640, 400),
            geom("A", 640, 0, 640, 400),
            geom("A", 1280, 0, 640, 400),
        ]
    }

    #[test]
    fn fences_that_fit_are_left_alone() {
        let m = vec![mon("A", Rect::new(0, 0, 1920, 1080), 96, true)];
        let fits = screen_fits(&thirds(), &m);
        assert!(fits.is_empty());
        let r = geometry_to_px_fit(&thirds()[2], &m, &fits).unwrap();
        assert_eq!(r, Rect::from_xywh(1280, 0, 640, 400));
    }

    #[test]
    fn narrow_work_area_squeezes_fences_without_overlap() {
        // A side bar takes the right 180 px of the only screen.
        let mut a = mon("A", Rect::new(0, 0, 1920, 1080), 96, true);
        a.work = Rect::new(0, 0, 1740, 1080);
        let m = vec![a];
        let g = thirds();
        let fits = screen_fits(&g, &m);
        let r: Vec<Rect> = g
            .iter()
            .map(|g| geometry_to_px_fit(g, &m, &fits).unwrap())
            .collect();
        assert_eq!(r[0].left, 0);
        assert_eq!(r[2].right, 1740);
        assert!(r[0].right <= r[1].left && r[1].right <= r[2].left);
        assert_eq!(r[1].height(), 400);
        // Back to stored geometry: the squeeze is display only.
        let back = px_to_geometry_fit(&r[2], &m, &fits).unwrap();
        assert_eq!(back.monitor, "A");
        assert!((back.rect.left - 1280).abs() <= 1);
        assert!((back.rect.width() - 640).abs() <= 1);
    }

    #[test]
    fn fences_of_a_missing_screen_fit_the_fallback_one() {
        // Fences of the big screen B shown on the smaller primary A.
        let m = vec![mon("A", Rect::new(0, 0, 1280, 720), 96, true)];
        let g = vec![geom("B", 0, 0, 1280, 500), geom("B", 1280, 0, 1280, 500)];
        let fits = screen_fits(&g, &m);
        let r0 = geometry_to_px_fit(&g[0], &m, &fits).unwrap();
        let r1 = geometry_to_px_fit(&g[1], &m, &fits).unwrap();
        assert_eq!((r0.left, r1.right), (0, 1280));
        assert!(r0.right <= r1.left);
    }

    #[test]
    fn swap_moves_fences() {
        let m = two();
        let mut l = Layout {
            pages: vec![Page {
                fences: vec![Fence {
                    geometry: FenceGeometry {
                        monitor: "A".into(),
                        rect: Rect::from_xywh(960, 540, 100, 100),
                    },
                    ..Fence::default()
                }],
                ..Page::default()
            }],
            ..Layout::default()
        };
        swap_monitors(&mut l, &m[0], &m[1]);
        let g = &l.pages[0].fences[0].geometry;
        assert_eq!(g.monitor, "B");
        assert_eq!(g.rect.width(), 100);
        assert_eq!(virtual_screen(&m), Rect::new(0, 0, 4480, 1440));
    }
}
