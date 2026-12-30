//! Geometry of the selection screen. Points, origin at the bottom left. No platform code, so it can be tested
//! anywhere.

use crate::model::{Pt, Rect, pt};

/// The rectangle dragged from `a` to `p`. `square` keeps the sides equal and `centre` grows it around `a`.
/// Both stay on a screen of the given size.
pub fn selection(a: Pt, p: Pt, square: bool, centre: bool, screen: (f64, f64)) -> Rect {
    let (mut dx, mut dy) = (p.x - a.x, p.y - a.y);
    let room = |a: f64, d: f64, size: f64| {
        let r = if centre {
            a.min(size - a)
        } else if d < 0.0 {
            a
        } else {
            size - a
        };
        r.max(0.0)
    };
    let (rx, ry) = (room(a.x, dx, screen.0), room(a.y, dy, screen.1));
    if square {
        let side = dx.abs().max(dy.abs()).min(rx).min(ry);
        (dx, dy) = (side.copysign(dx), side.copysign(dy));
    } else if centre {
        (dx, dy) = (dx.abs().min(rx), dy.abs().min(ry));
    }
    let from = if centre { pt(a.x - dx, a.y - dy) } else { a };
    Rect::span(from, pt(a.x + dx, a.y + dy))
}

const MARGIN: f64 = 6.0;
const GAP: f64 = 10.0;

fn on_screen(r: &Rect, screen: (f64, f64)) -> bool {
    r.x >= MARGIN && r.y >= MARGIN && r.right() <= screen.0 - MARGIN && r.bottom() <= screen.1 - MARGIN
}

/// Moves `r` the shortest way onto the screen.
pub fn keep_on(r: Rect, screen: (f64, f64)) -> Rect {
    let fit = |v: f64, len: f64, size: f64| v.min(size - MARGIN - len).max(MARGIN);
    Rect::new(fit(r.x, r.w, screen.0), fit(r.y, r.h, screen.1), r.w, r.h)
}

/// Where the size label goes: outside the selection when there is room, never on one of its corners, never on
/// the loupe.
pub fn label(sel: Rect, size: (f64, f64), avoid: Option<Rect>, screen: (f64, f64)) -> Rect {
    let (w, h) = size;
    let (left, middle) = (sel.x + (sel.w - w) / 2.0, sel.y + (sel.h - h) / 2.0);
    let slide = |x: f64, y: f64| Rect::new(keep_on(Rect::new(x, y, w, h), screen).x, y, w, h);
    // Next to the loupe is for tiny selections in a corner of the screen.
    let near = avoid.unwrap_or(sel);
    let beside = near.x + (near.w - w) / 2.0;
    let places = [
        slide(left, sel.y - GAP - h),
        slide(left, sel.bottom() + GAP),
        Rect::new(sel.right() + GAP, middle, w, h),
        Rect::new(sel.x - GAP - w, middle, w, h),
        Rect::new(left, sel.y + GAP, w, h),
        Rect::new(left, middle, w, h),
        slide(beside, near.y - GAP - h),
        slide(beside, near.bottom() + GAP),
    ];
    let corners = [pt(sel.x, sel.y), pt(sel.right(), sel.y), pt(sel.x, sel.bottom()), pt(sel.right(), sel.bottom())];
    let clear = |r: &&Rect| {
        on_screen(r, screen)
            && !corners.iter().any(|c| r.grow(4.0).contains(*c))
            && avoid.is_none_or(|a| r.intersect(&a).is_none())
    };
    places.iter().find(clear).copied().unwrap_or_else(|| keep_on(places[0], screen))
}

/// Where the loupe goes: diagonally off the pointer, on the side away from the start of the drag.
pub fn loupe(p: Pt, from: Option<Pt>, d: f64, screen: (f64, f64)) -> Rect {
    const OFF: f64 = 22.0;
    let place = |v: f64, after: bool, size: f64| {
        let (lo, hi) = (v - OFF - d, v + OFF);
        let after = if after { hi + d <= size - MARGIN } else { lo < MARGIN };
        if after { hi } else { lo }
    };
    let right = from.is_none_or(|a| p.x >= a.x);
    let up = from.is_some_and(|a| p.y > a.y);
    Rect::new(place(p.x, right, screen.0), place(p.y, up, screen.1), d, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: (f64, f64) = (1000.0, 700.0);

    #[test]
    fn plain_drag_in_any_direction() {
        let want = Rect::new(100.0, 100.0, 50.0, 80.0);
        for (a, p) in [((100.0, 100.0), (150.0, 180.0)), ((150.0, 180.0), (100.0, 100.0))] {
            assert_eq!(selection(pt(a.0, a.1), pt(p.0, p.1), false, false, SCREEN), want);
        }
    }

    #[test]
    fn shift_makes_a_square_that_stays_on_screen() {
        let a = pt(100.0, 100.0);
        assert_eq!(selection(a, pt(150.0, 180.0), true, false, SCREEN), Rect::new(100.0, 100.0, 80.0, 80.0));
        assert_eq!(selection(a, pt(90.0, 20.0), true, false, SCREEN), Rect::new(20.0, 20.0, 80.0, 80.0));
        assert_eq!(selection(a, pt(900.0, 110.0), true, false, SCREEN), Rect::new(100.0, 100.0, 600.0, 600.0));
    }

    #[test]
    fn option_grows_from_the_centre() {
        let a = pt(100.0, 100.0);
        assert_eq!(selection(a, pt(130.0, 80.0), false, true, SCREEN), Rect::new(70.0, 80.0, 60.0, 40.0));
        assert_eq!(selection(a, pt(130.0, 80.0), true, true, SCREEN), Rect::new(70.0, 70.0, 60.0, 60.0));
        assert_eq!(selection(a, pt(500.0, 110.0), false, true, SCREEN), Rect::new(0.0, 90.0, 200.0, 20.0));
    }

    #[test]
    fn label_and_loupe_stay_clear_everywhere() {
        let size = (90.0, 24.0);
        let stops = [0.0, 3.0, 40.0, 200.0, 350.0, 500.0, 660.0, 697.0, 700.0];
        for x0 in stops {
            for y0 in stops {
                for x1 in stops.map(|v| v * 10.0 / 7.0) {
                    for y1 in stops {
                        let (a, p) = (pt(x0, y0), pt(x1, y1));
                        let sel = selection(a, p, false, false, SCREEN);
                        let glass = loupe(p, Some(a), 116.0, SCREEN);
                        assert!(on_screen(&glass, SCREEN), "{sel:?} {glass:?}");
                        let l = label(sel, size, Some(glass), SCREEN);
                        assert!(on_screen(&l, SCREEN), "{sel:?} {l:?}");
                        assert!(l.intersect(&glass).is_none(), "{sel:?} {l:?} {glass:?}");
                        for c in [pt(sel.x, sel.y), pt(sel.right(), sel.bottom())] {
                            assert!(!l.contains(c), "{sel:?} {l:?}");
                        }
                    }
                }
            }
        }
    }
}
