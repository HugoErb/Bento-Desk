//! Outline of a fence: rounded corners of any radius, drawn sides, dashes
//! and gradient axis. Pure geometry in pixels, turned into Direct2D paths by
//! `bento_win::gfx`.
//!
//! Rectangles are `[left, top, right, bottom]`. Corners and sides go
//! clockwise: corner `i` is where side `i` starts (corner 0 is the top left
//! one, side 0 the top one).

use std::f32::consts::{FRAC_1_SQRT_2, FRAC_PI_2, FRAC_PI_4};

pub type Pt = (f32, f32);

/// Corner radii: top left, top right, bottom right, bottom left.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Corners(pub [f32; 4]);

impl Corners {
    pub fn uniform(radius: f32) -> Corners {
        Corners([radius; 4])
    }

    /// The common radius when the four corners are alike.
    pub fn common(&self) -> Option<f32> {
        let [a, rest @ ..] = self.0;
        rest.iter().all(|r| *r == a).then_some(a)
    }

    /// Radii of the parallel outline `d` pixels further inside.
    pub fn inset(&self, d: f32) -> Corners {
        Corners(self.0.map(|r| (r - d).max(0.0)))
    }

    /// Radii reduced, all by the same factor, so that two corners never
    /// overlap on a side of a `width` x `height` rectangle.
    pub fn fit(&self, width: f32, height: f32) -> Corners {
        let [tl, tr, br, bl] = self.0.map(|r| r.max(0.0));
        let factor = [
            (width, tl + tr),
            (height, tr + br),
            (width, br + bl),
            (height, bl + tl),
        ]
        .into_iter()
        .filter(|(_, sum)| *sum > 0.0)
        .map(|(side, sum)| side.max(0.0) / sum)
        .fold(1.0, f32::min);
        Corners([tl, tr, br, bl].map(|r| r * factor))
    }
}

/// Part of a contour, from the end of the previous one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Segment {
    Line(Pt),
    /// Clockwise arc of a circle.
    Arc {
        to: Pt,
        radius: f32,
        /// Angle covered, in radians.
        sweep: f32,
    },
}

/// Line to draw without lifting the pen.
#[derive(Clone, Debug, PartialEq)]
pub struct Contour {
    pub start: Pt,
    pub segments: Vec<Segment>,
    pub closed: bool,
}

impl Contour {
    pub fn length(&self) -> f32 {
        let mut at = self.start;
        let mut sum = 0.0;
        for s in &self.segments {
            match *s {
                Segment::Line(to) => {
                    sum += (to.0 - at.0).hypot(to.1 - at.1);
                    at = to;
                }
                Segment::Arc { to, radius, sweep } => {
                    sum += radius * sweep;
                    at = to;
                }
            }
        }
        sum
    }
}

/// Direction of each side, clockwise.
const DIR: [Pt; 4] = [(1.0, 0.0), (0.0, 1.0), (-1.0, 0.0), (0.0, -1.0)];

fn along(p: Pt, d: Pt, k: f32) -> Pt {
    (p.0 + d.0 * k, p.1 + d.1 * k)
}

/// Contours of the drawn `sides` of a rounded rectangle: a closed one with
/// the four sides, else one per run of adjacent sides. Half of a rounded
/// corner belongs to each of its two sides. A square corner next to a
/// missing side is passed by `extend` pixels (half of the line width), so
/// that the line reaches the edge.
pub fn outline(rect: [f32; 4], corners: &Corners, sides: [bool; 4], extend: f32) -> Vec<Contour> {
    let [l, t, r, b] = rect;
    if r <= l || b <= t {
        return Vec::new();
    }
    let radii = corners.fit(r - l, b - t).0;
    let points = [(l, t), (r, t), (r, b), (l, b)];
    let side_start = |i: usize| along(points[i], DIR[i], radii[i]);
    let side_end = |i: usize| along(points[(i + 1) % 4], DIR[i], -radii[(i + 1) % 4]);
    // Middle of the arc of corner `i`.
    let middle = |i: usize| {
        let center = along(side_start(i), DIR[(i + 3) % 4], -radii[i]);
        (
            center.0 + (points[i].0 - center.0) * FRAC_1_SQRT_2,
            center.1 + (points[i].1 - center.1) * FRAC_1_SQRT_2,
        )
    };
    let arc = |i: usize, to: Pt, sweep: f32| Segment::Arc {
        to,
        radius: radii[i],
        sweep,
    };

    if sides == [true; 4] {
        let mut segments = Vec::with_capacity(8);
        for i in 0..4 {
            segments.push(Segment::Line(side_end(i)));
            let next = (i + 1) % 4;
            if radii[next] > 0.0 {
                segments.push(arc(next, side_start(next), FRAC_PI_2));
            }
        }
        return vec![Contour {
            start: side_start(0),
            segments,
            closed: true,
        }];
    }

    let mut out = Vec::new();
    for first in (0..4).filter(|&i| sides[i] && !sides[(i + 3) % 4]) {
        let mut segments = Vec::new();
        let start = if radii[first] > 0.0 {
            segments.push(arc(first, side_start(first), FRAC_PI_4));
            middle(first)
        } else {
            along(points[first], DIR[first], -extend)
        };
        let mut i = first;
        loop {
            let next = (i + 1) % 4;
            let rounded = radii[next] > 0.0;
            if sides[next] {
                segments.push(Segment::Line(side_end(i)));
                if rounded {
                    segments.push(arc(next, side_start(next), FRAC_PI_2));
                }
                i = next;
                continue;
            }
            if rounded {
                segments.push(Segment::Line(side_end(i)));
                segments.push(arc(next, middle(next), FRAC_PI_4));
            } else {
                segments.push(Segment::Line(along(points[next], DIR[i], extend)));
            }
            break;
        }
        out.push(Contour {
            start,
            segments,
            closed: false,
        });
    }
    out
}

/// Dash and gap stretched a little so that a whole number of them covers
/// `length`: no seam on a closed contour, a dash at both ends of an open one.
pub fn fit_dashes(length: f32, dash: f32, gap: f32, closed: bool) -> (f32, f32) {
    let total = if closed { length } else { length + gap };
    let period = dash + gap;
    if total <= 0.0 || period <= 0.0 {
        return (dash, gap);
    }
    let count = (total / period).round().max(1.0);
    // An open contour ends with a dash: only its gaps and dashes inside
    // `length` are stretched.
    let scale = if closed {
        length / (count * period)
    } else {
        length / (count * period - gap).max(f32::EPSILON)
    };
    (dash * scale, gap * scale)
}

/// Ends of the axis of a linear gradient covering `rect`. 0 degrees goes
/// from left to right, 90 from top to bottom.
pub fn gradient_axis(rect: [f32; 4], degrees: f32) -> (Pt, Pt) {
    let [l, t, r, b] = rect;
    let (sin, cos) = degrees.to_radians().sin_cos();
    let half = ((r - l) * cos).abs() / 2.0 + ((b - t) * sin).abs() / 2.0;
    let center = ((l + r) / 2.0, (t + b) / 2.0);
    (
        along(center, (cos, sin), -half),
        along(center, (cos, sin), half),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: [f32; 4] = [0.0, 0.0, 100.0, 60.0];

    fn near(a: Pt, b: Pt) {
        assert!(
            (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3,
            "{a:?} {b:?}"
        );
    }

    fn end(c: &Contour) -> Pt {
        match c.segments.last() {
            Some(Segment::Line(to) | Segment::Arc { to, .. }) => *to,
            None => c.start,
        }
    }

    #[test]
    fn four_sides_make_one_closed_contour() {
        let c = outline(R, &Corners::uniform(10.0), [true; 4], 1.0);
        assert_eq!(c.len(), 1);
        assert!(c[0].closed);
        near(end(&c[0]), c[0].start);
        let expected = 2.0 * (80.0 + 40.0) + 2.0 * std::f32::consts::PI * 10.0;
        assert!((c[0].length() - expected).abs() < 1e-2);
        // Square corners: four lines.
        let c = outline(R, &Corners::default(), [true; 4], 1.0);
        assert_eq!(c[0].segments.len(), 4);
        assert_eq!(c[0].length(), 320.0);
    }

    #[test]
    fn one_side_takes_half_of_its_corners() {
        let c = outline(R, &Corners::uniform(10.0), [true, false, false, false], 1.0);
        assert_eq!(c.len(), 1);
        assert!(!c[0].closed);
        let k = 10.0 * (1.0 - FRAC_1_SQRT_2);
        near(c[0].start, (k, k));
        near(end(&c[0]), (100.0 - k, k));
        // Square corners: the line goes up to the edges.
        let c = outline(R, &Corners::default(), [false, true, false, false], 2.0);
        near(c[0].start, (100.0, -2.0));
        near(end(&c[0]), (100.0, 62.0));
    }

    #[test]
    fn runs_of_sides() {
        let square = Corners::default();
        // Opposite sides.
        assert_eq!(
            outline(R, &square, [true, false, true, false], 0.0).len(),
            2
        );
        // Left and top: one run across the first corner.
        let c = outline(R, &square, [true, false, false, true], 0.0);
        assert_eq!(c.len(), 1);
        near(c[0].start, (0.0, 60.0));
        near(end(&c[0]), (100.0, 0.0));
        assert!(outline(R, &square, [false; 4], 0.0).is_empty());
        assert!(outline([5.0, 5.0, 5.0, 9.0], &square, [true; 4], 0.0).is_empty());
    }

    #[test]
    fn radii_fit_the_rectangle() {
        let c = Corners::uniform(20.0);
        assert_eq!(c.fit(100.0, 60.0), c);
        assert_eq!(c.fit(100.0, 30.0), Corners::uniform(15.0));
        let c = Corners([30.0, 0.0, 0.0, 10.0]).fit(100.0, 20.0);
        assert_eq!(c, Corners([15.0, 0.0, 0.0, 5.0]));
        assert_eq!(c.common(), None);
        assert_eq!(Corners::uniform(4.0).common(), Some(4.0));
        assert_eq!(
            Corners([8.0, 2.0, 0.0, 4.0]).inset(3.0),
            Corners([5.0, 0.0, 0.0, 1.0])
        );
    }

    #[test]
    fn dashes_fill_the_contour() {
        let (d, g) = fit_dashes(103.0, 6.0, 4.0, true);
        let n = 103.0 / (d + g);
        assert!((n - n.round()).abs() < 1e-3);
        let (d, g) = fit_dashes(103.0, 6.0, 4.0, false);
        let n = (103.0 + g) / (d + g);
        assert!((n - n.round()).abs() < 1e-3);
        assert!((d / g - 1.5).abs() < 1e-3);
        // Dots of an open contour: one at each end.
        let (d, g) = fit_dashes(50.0, 0.0, 7.0, false);
        assert_eq!(d, 0.0);
        let n = 50.0 / g;
        assert!((n - n.round()).abs() < 1e-3);
        assert_eq!(fit_dashes(0.0, 3.0, 2.0, true), (3.0, 2.0));
    }

    #[test]
    fn gradient_covers_the_rectangle() {
        let (a, b) = gradient_axis(R, 0.0);
        near(a, (0.0, 30.0));
        near(b, (100.0, 30.0));
        let (a, b) = gradient_axis(R, 90.0);
        near(a, (50.0, 0.0));
        near(b, (50.0, 60.0));
    }
}
