//! Where the mini player goes and how large it is. Pure arithmetic, from the
//! top left, in whatever units the platform places windows in.

use serde::{Deserialize, Serialize};

/// The gap to the edges of the screen, the reach of a corner's pull, and the
/// smallest size the controls fit in: all in logical pixels.
pub const MARGIN: f64 = 16.0;
const REACH: f64 = 56.0;
pub const MIN: (f64, f64) = (208.0, 117.0);
/// The most of the screen's width or height it opens at.
const MOST: f64 = 0.8;
/// Shapes beyond these get black bars instead of an unusable sliver.
const ASPECTS: (f64, f64) = (0.45, 3.2);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// A screen's area without the menu bar, Dock or taskbar, and how many units
/// make a logical pixel there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screen {
    pub area: Rect,
    pub unit: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    /// Where players put it.
    #[default]
    BottomRight,
}

impl Corner {
    fn new(right: bool, bottom: bool) -> Self {
        match (right, bottom) {
            (false, false) => Corner::TopLeft,
            (true, false) => Corner::TopRight,
            (false, true) => Corner::BottomLeft,
            (true, true) => Corner::BottomRight,
        }
    }
    fn right(self) -> bool {
        matches!(self, Corner::TopRight | Corner::BottomRight)
    }
    fn bottom(self) -> bool {
        matches!(self, Corner::BottomLeft | Corner::BottomRight)
    }
}

impl Rect {
    pub fn centre(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    fn contains(&self, (x, y): (f64, f64)) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    /// How much of it `other` covers.
    fn overlap(&self, other: &Rect) -> f64 {
        let w = (self.x + self.w).min(other.x + other.w) - self.x.max(other.x);
        let h = (self.y + self.h).min(other.y + other.h) - self.y.max(other.y);
        w.max(0.0) * h.max(0.0)
    }

    /// The same place and size, give or take the platform's rounding.
    pub fn is_near(&self, other: &Rect) -> bool {
        [self.x - other.x, self.y - other.y, self.w - other.w, self.h - other.h].iter().all(|d| d.abs() < 2.0)
    }

    /// The same window at another size, with `corner` staying where it is.
    pub fn resized(&self, (w, h): (f64, f64), corner: Corner) -> Rect {
        Rect {
            x: if corner.right() { self.x + self.w - w } else { self.x },
            y: if corner.bottom() { self.y + self.h - h } else { self.y },
            w,
            h,
        }
    }
}

/// The screen most of `rect` is on, else the first (the main one).
pub fn screen_of(rect: &Rect, screens: &[Screen]) -> Option<Screen> {
    let centred = screens.iter().find(|s| s.area.contains(rect.centre()));
    // Reversed, since `max_by` takes the last of equals.
    centred.or_else(|| screens.iter().rev().max_by(|a, b| a.area.overlap(rect).total_cmp(&b.area.overlap(rect)))).copied()
}

pub fn clamp_aspect(aspect: f64) -> f64 {
    if aspect.is_finite() { aspect.clamp(ASPECTS.0, ASPECTS.1) } else { 16.0 / 9.0 }
}

/// The size for a picture of `aspect`. `side` is the side of the square with
/// the same area, in logical pixels, so wide and tall videos come out alike.
pub fn size(side: f64, aspect: f64, screen: &Screen) -> (f64, f64) {
    let (w, h) = (side * aspect.sqrt() * screen.unit, side / aspect.sqrt() * screen.unit);
    let grow = (MIN.0 * screen.unit / w).max(MIN.1 * screen.unit / h).max(1.0);
    let shrink = (screen.area.w * MOST / (w * grow)).min(screen.area.h * MOST / (h * grow)).min(1.0);
    ((w * grow * shrink).round(), (h * grow * shrink).round())
}

/// The smallest size, in logical pixels, that keeps `aspect`.
pub fn min_size(aspect: f64) -> (f64, f64) {
    let grow = (MIN.0 / (MIN.1 * aspect)).max(1.0);
    (MIN.1 * aspect * grow, MIN.1 * grow)
}

/// The corner of the screen `rect` is nearest to.
pub fn corner_of(rect: &Rect, screen: &Screen) -> Corner {
    let ((x, y), (cx, cy)) = (rect.centre(), screen.area.centre());
    Corner::new(x >= cx, y >= cy)
}

/// A window of this size in a corner of the screen.
pub fn in_corner(corner: Corner, (w, h): (f64, f64), screen: &Screen) -> Rect {
    let (area, margin) = (screen.area, MARGIN * screen.unit);
    Rect {
        x: if corner.right() { area.x + area.w - w - margin } else { area.x + margin },
        y: if corner.bottom() { area.y + area.h - h - margin } else { area.y + margin },
        w,
        h,
    }
}

/// `spot`, or the nearest place to it, away from its corner, where a window
/// of its size covers none of `others`. With no room for that, a step away
/// from each of them, so all can be seen.
pub fn beside(spot: Rect, corner: Corner, others: &[Rect], screen: &Screen) -> Rect {
    let moved = |x: f64, y: f64| Rect {
        x: if corner.right() { spot.x - x } else { spot.x + x },
        y: if corner.bottom() { spot.y - y } else { spot.y + y },
        ..spot
    };
    let fits = |r: &Rect| screen.area.overlap(r) >= r.w * r.h - 1.0;
    let gap = MARGIN * screen.unit;
    let columns = (0..).map(|n| moved(f64::from(n) * (spot.w + gap), 0.0)).take_while(fits);
    let mut places = columns.flat_map(|c| (0..).map(move |n| Rect { y: moved(0.0, f64::from(n) * (spot.h + gap)).y, ..c }).take_while(fits));
    if let Some(free) = places.find(|r| others.iter().all(|o| r.overlap(o) == 0.0)) {
        return free;
    }
    // Further than a corner's pull, or it would end up in the corner after all.
    let step = (REACH + 8.0) * screen.unit;
    let mut steps = (0..).map(|n| moved(f64::from(n) * step, f64::from(n) * step)).take_while(fits);
    steps.find(|r| others.iter().all(|o| (o.x - r.x).abs() >= step / 2.0 || (o.y - r.y).abs() >= step / 2.0)).unwrap_or(spot)
}

/// Whether the user can have given a window this size: at the most the mini
/// player opens at, or beyond, it was maximised or the like, and shrunk to fit.
pub fn chosen(rect: &Rect, screen: &Screen) -> bool {
    rect.w < screen.area.w * MOST - 1.0 && rect.h < screen.area.h * MOST - 1.0
}

/// Where a window let go at `rect` ends up: pulled into a corner it's close
/// to, back onto a screen if hardly any of it is on one, else where it is.
pub fn settled(rect: &Rect, screens: &[Screen]) -> Option<Rect> {
    let screen = screen_of(rect, screens)?;
    let spot = in_corner(corner_of(rect, &screen), (rect.w, rect.h), &screen);
    let reach = REACH * screen.unit;
    let near = (spot.x - rect.x).abs() <= reach && (spot.y - rect.y).abs() <= reach;
    let seen: f64 = screens.iter().map(|s| s.area.overlap(rect)).sum();
    (near || seen < rect.w * rect.h / 4.0).then_some(spot)
}

/// Where the full window goes back to: where it was, unless that screen has
/// gone, in which case the middle of `fallback`.
pub fn returned(rect: &Rect, screens: &[Screen], fallback: &Screen) -> Rect {
    // Its top edge has to be on a screen, or it can't be moved.
    let top = Rect { h: 32.0 * fallback.unit, ..*rect };
    if screens.iter().any(|s| s.area.overlap(&top) > top.w * top.h / 4.0) {
        return *rect;
    }
    let area = fallback.area;
    let (w, h) = (rect.w.min(area.w), rect.h.min(area.h));
    Rect { x: area.x + (area.w - w) / 2.0, y: area.y + (area.h - h) / 2.0, w, h }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT: Screen = Screen { area: Rect { x: 0.0, y: 25.0, w: 1440.0, h: 800.0 }, unit: 1.0 };
    const RIGHT: Screen = Screen { area: Rect { x: 1440.0, y: 0.0, w: 2880.0, h: 1700.0 }, unit: 2.0 };

    #[test]
    fn sizes_keep_the_shape_and_stay_usable() {
        for aspect in [16.0 / 9.0, 2.39, 1.0, 9.0 / 16.0, 3.2] {
            for side in [20.0, 300.0, 5000.0] {
                for screen in [&LEFT, &RIGHT] {
                    let (w, h) = size(side, aspect, screen);
                    assert!((w / h - aspect).abs() < 0.02, "{aspect} at {side}: {w}×{h}");
                    assert!(w >= MIN.0 * screen.unit - 1.0 && h >= MIN.1 * screen.unit - 1.0, "{aspect} at {side}: {w}×{h}");
                    assert!(w <= screen.area.w * MOST + 1.0 && h <= screen.area.h * MOST + 1.0, "{aspect} at {side}: {w}×{h}");
                }
            }
            let (w, h) = min_size(aspect);
            assert!((w / h - aspect).abs() < 0.01 && w >= MIN.0 - 0.01 && h >= MIN.1 - 0.01);
        }
    }

    #[test]
    fn a_new_shape_keeps_the_corner_it_is_in() {
        let at = in_corner(Corner::BottomRight, (400.0, 225.0), &LEFT);
        let corner = corner_of(&at, &LEFT);
        assert_eq!(corner, Corner::BottomRight);
        let tall = at.resized(size(300.0, 9.0 / 16.0, &LEFT), corner);
        assert_eq!((tall.x + tall.w, tall.y + tall.h), (1440.0 - MARGIN, 825.0 - MARGIN));
    }

    #[test]
    fn corners_pull_and_lost_windows_come_back() {
        let screens = [LEFT, RIGHT];
        let spot = in_corner(Corner::TopRight, (400.0, 225.0), &LEFT);
        assert_eq!(settled(&Rect { x: spot.x - 30.0, y: spot.y + 40.0, ..spot }, &screens), Some(spot));
        assert_eq!(settled(&Rect { x: 500.0, y: 300.0, ..spot }, &screens), None, "left where it's put");
        // The screen on the right has been unplugged.
        let gone = in_corner(Corner::BottomRight, (800.0, 450.0), &RIGHT);
        let back = settled(&gone, &[LEFT]).unwrap();
        assert_eq!(LEFT.area.overlap(&back), back.w * back.h);
        let full = Rect { x: 1600.0, y: 100.0, w: 2560.0, h: 1500.0 };
        assert_eq!(returned(&full, &screens, &LEFT), full);
        let back = returned(&full, &[LEFT], &LEFT);
        assert_eq!(LEFT.area.overlap(&back), back.w * back.h);
    }

    #[test]
    fn a_size_it_was_forced_into_is_not_the_users() {
        for screen in [&LEFT, &RIGHT] {
            assert!(chosen(&in_corner(Corner::BottomRight, size(300.0, 16.0 / 9.0, screen), screen), screen));
            // Maximised, and then given the picture's shape again.
            assert!(!chosen(&screen.area, screen));
            for aspect in [0.45, 9.0 / 16.0, 1.0, 16.0 / 9.0, 3.2] {
                let (w, h) = size(5000.0, aspect, screen);
                assert!(!chosen(&Rect { w, h, ..screen.area }, screen), "{aspect}");
            }
        }
    }

    #[test]
    fn a_second_one_does_not_cover_the_first() {
        for screen in [LEFT, RIGHT] {
            for corner in [Corner::TopLeft, Corner::TopRight, Corner::BottomLeft, Corner::BottomRight] {
                for side in [300.0, 5000.0] {
                    let spot = in_corner(corner, size(side, 16.0 / 9.0, &screen), &screen);
                    let mut open: Vec<Rect> = Vec::new();
                    for n in 0..3 {
                        let at = beside(spot, corner, &open, &screen);
                        assert_eq!(at == spot, n == 0, "only the first is in the corner");
                        assert_eq!(settled(&at, &[screen]).unwrap_or(at), at, "it stays there");
                        assert!(screen.area.overlap(&at) >= at.w * at.h - 1.0, "{at:?} is on screen");
                        if side < 1000.0 {
                            assert!(open.iter().all(|o| at.overlap(o) == 0.0), "{at:?} is clear of {open:?}");
                        }
                        assert!(!open.contains(&at));
                        open.push(at);
                    }
                }
            }
        }
    }
}
