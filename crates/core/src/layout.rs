//! Where the islands go: side by side, the whole row in the middle of the screen.

use crate::{rect, Rect};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Item<K> {
    pub kind: K,
    pub w: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed<K> {
    pub kind: K,
    pub x: f32,
    pub w: f32,
}

/// A row of islands, centred as a whole.
pub fn row<K: Copy>(items: &[Item<K>], width: f32, gap: f32) -> Vec<Placed<K>> {
    let total = items.iter().map(|i| i.w + gap).sum::<f32>() - gap;
    let mut x = ((width - total) / 2.0).round();
    let mut out = Vec::with_capacity(items.len());
    for i in items {
        out.push(Placed { kind: i.kind, x, w: i.w });
        x += i.w + gap;
    }
    out
}

/// One island of a row takes a different width and the others make room for it. `hold` says which
/// point of it stays where it was: 0 is the left edge, 1 the right one. Who no longer fits is left out.
pub fn grow<K: Copy + PartialEq>(row: &[Placed<K>], who: K, w: f32, hold: f32, width: f32, gap: f32, margin: f32) -> Vec<Placed<K>> {
    let Some(at) = row.iter().position(|p| p.kind == who) else { return row.to_vec() };
    let (old, last) = (row[at], (width - margin - w).max(margin));
    let new = Placed { x: (old.x + (old.w - w) * hold).round().clamp(margin, last), w, ..old };
    let mut out = vec![new];
    let mut x = new.x;
    for p in row[..at].iter().rev() {
        x -= gap + p.w;
        if x < margin {
            break;
        }
        out.insert(0, Placed { x, ..*p });
    }
    let mut x = new.x + new.w + gap;
    for p in &row[at + 1..] {
        if x + p.w > width - margin {
            break;
        }
        out.push(Placed { x, ..*p });
        x += p.w + gap;
    }
    out
}

/// How many apps fit. With overflow one slot goes to the "more" button.
pub fn fit_apps(count: usize, slot: f32, pad: f32, room: f32) -> usize {
    let slots = ((room - pad) / slot).floor().max(1.0) as usize;
    if count <= slots {
        count
    } else {
        slots.saturating_sub(1)
    }
}

/// Where a dragged thing belongs, given the centres of all things in order (its own included).
/// A neighbour gives way only once the pointer passes its centre.
pub fn drop_index(centres: &[f32], from: usize, x: f32) -> usize {
    let mut i = from;
    while i + 1 < centres.len() && x > centres[i + 1] {
        i += 1;
    }
    while i > 0 && x < centres[i - 1] {
        i -= 1;
    }
    i
}

pub fn move_item<T>(v: &mut Vec<T>, from: usize, to: usize) {
    if from != to && from < v.len() && to < v.len() {
        let x = v.remove(from);
        v.insert(to, x);
    }
}

/// Where a window of that size goes when it is dropped at a point: around it, but never over the
/// edges of `work`, and no larger than that.
pub fn land(size: (f32, f32), at: (f32, f32), work: Rect) -> Rect {
    let (w, h) = (size.0.min(work.w), size.1.min(work.h));
    let within = |v: f32, a: f32, b: f32| v.clamp(a, b.max(a)).round();
    rect(within(at.0 - w / 2.0, work.x, work.right() - w), within(at.1 - h / 2.0, work.y, work.bottom() - h), w, h)
}

/// Tight bounding box `(x, y, w, h)` covering `boxes`, clamped to `0..w` and `0..h`.
/// Empty input yields `(0, 0, 1, 1)` so an input window stays tiny and never spans the screen.
pub fn input_bounds(boxes: &[(i32, i32, i32, i32, i32)], w: i32, h: i32) -> (i32, i32, i32, i32) {
    let (mw, mh) = (w.max(0), h.max(0));
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for &(l, t, r, b, _) in boxes {
        let (l, t, r, b) = (l.clamp(0, mw), t.clamp(0, mh), r.clamp(0, mw), b.clamp(0, mh));
        if r > l && b > t {
            min_x = min_x.min(l);
            min_y = min_y.min(t);
            max_x = max_x.max(r);
            max_y = max_y.max(b);
        }
    }
    if min_x < max_x && min_y < max_y {
        (min_x, min_y, max_x - min_x, max_y - min_y)
    } else {
        (0, 0, 1, 1)
    }
}

/// Touch edge gestures: how close to the screen border a finger must come down, and how far it
/// must travel, in device-independent pixels (multiplied by the monitor DPI scale).
pub const EDGE_ZONE: f32 = 20.0;
pub const EDGE_SWIPE: f32 = 44.0;
/// How far a touch moves before it is clear it is not an edge swipe after all.
pub const EDGE_ABANDON: f32 = 12.0;

pub fn edge_zone(scale: f32) -> f32 {
    EDGE_ZONE * scale
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeGesture {
    /// Bottom edge, swipe up: Start.
    Start,
    /// Right edge, swipe inwards: Quick settings.
    Quick,
    /// Bottom-right corner, swipe up or inwards: Quick settings.
    Corner,
}

/// Which edge gesture a touch beginning at monitor coordinates `(x, y)` can become.
pub fn edge_gesture_at(width: i32, height: i32, scale: f32, x: i32, y: i32) -> Option<EdgeGesture> {
    let zone = edge_zone(scale);
    let (rx, ry) = ((width - x) as f32, (height - y) as f32);
    let (right, bottom) = (rx >= 0.0 && rx <= zone, ry >= 0.0 && ry <= zone);
    match (right, bottom) {
        (true, true) => Some(EdgeGesture::Corner),
        (true, false) => Some(EdgeGesture::Quick),
        (false, true) => Some(EdgeGesture::Start),
        (false, false) => None,
    }
}

/// Whether movement `(dx, dy)` from the starting point has completed the edge gesture.
pub fn edge_swipe(gesture: EdgeGesture, scale: f32, dx: i32, dy: i32) -> bool {
    let threshold = EDGE_SWIPE * scale;
    let (left, up) = (-(dx as f32), -(dy as f32));
    match gesture {
        EdgeGesture::Start => up >= threshold && up >= left.abs() * 0.5,
        EdgeGesture::Quick => left >= threshold && left >= up.abs() * 0.5,
        EdgeGesture::Corner => {
            (up >= threshold && up >= left.abs() * 0.5)
                || (left >= threshold && left >= up.abs() * 0.5)
                || (up > 0.0 && left > 0.0 && up + left >= threshold)
        }
    }
}

/// True once a candidate edge gesture has clearly turned into an ordinary scroll or tap elsewhere.
pub fn edge_abandoned(gesture: EdgeGesture, scale: f32, dx: i32, dy: i32) -> bool {
    let limit = EDGE_ABANDON * scale;
    let (left, up) = (-(dx as f32), -(dy as f32));
    match gesture {
        EdgeGesture::Start => up < 0.0 || (left.abs() > up && left.abs() > limit),
        EdgeGesture::Quick => left < 0.0 || (up.abs() > left && up.abs() > limit),
        EdgeGesture::Corner => up + left < 0.0 && up.abs().max(left.abs()) > limit,
    }
}

/// How much of a screen's height is left above the keyboard on it, both as `left, top, right, bottom`.
/// A small keyboard that floats somewhere, or one on another screen, takes nothing.
pub fn above_keyboard(screen: (i32, i32, i32, i32), keyboard: (i32, i32, i32, i32)) -> i32 {
    let (left, top, right, bottom) = screen;
    let whole = bottom - top;
    let across = keyboard.2.min(right) - keyboard.0.max(left);
    let docked = keyboard.1 > top && keyboard.1 < bottom && keyboard.3 >= bottom - 8 && across * 2 > right - left;
    if docked {
        // On a very low screen there is no place for both.
        (keyboard.1 - top).max(whole / 3)
    } else {
        whole
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_docked_keyboard_takes_room_and_a_floating_one_does_not() {
        let screen = (0, 0, 2880, 1920);
        assert_eq!(above_keyboard(screen, (0, 1100, 2880, 1920)), 1100);
        assert_eq!(above_keyboard(screen, (1800, 1300, 2700, 1800)), 1920);
        assert_eq!(above_keyboard(screen, (0, 200, 2880, 1920)), 640);
        // Hidden below the edge, and on the screen next to it.
        assert_eq!(above_keyboard(screen, (0, 1920, 2880, 2700)), 1920);
        assert_eq!(above_keyboard(screen, (2880, 1100, 5760, 1920)), 1920);
        assert_eq!(above_keyboard((-1920, -200, 0, 880), (-1920, 500, 0, 880)), 700);
    }
    #[test]
    fn a_dropped_window_stays_on_its_screen() {
        let work = rect(-1920.0, 360.0, 1920.0, 1040.0);
        assert_eq!(land((800.0, 600.0), (-960.0, 880.0), work), rect(-1360.0, 580.0, 800.0, 600.0));
        assert_eq!(land((800.0, 600.0), (-1919.0, 361.0), work), rect(-1920.0, 360.0, 800.0, 600.0));
        assert_eq!(land((800.0, 600.0), (-1.0, 1399.0), work), rect(-800.0, 800.0, 800.0, 600.0));
        assert_eq!(land((2560.0, 1400.0), (-5.0, 900.0), work), work);
    }
    fn it(k: char, w: f32) -> Item<char> {
        Item { kind: k, w }
    }
    fn even(p: &[Placed<char>]) -> bool {
        p.windows(2).all(|w| (w[1].x - w[0].x - w[0].w - 8.0).abs() < 1e-3)
    }
    #[test]
    fn the_row_is_centred_whatever_is_in_it() {
        for items in [vec![it('p', 230.0)], vec![it('s', 232.0), it('p', 230.0), it('a', 346.0), it('i', 96.0)], vec![it('p', 200.0), it('a', 300.0)]] {
            let p = row(&items, 1920.0, 8.0);
            let last = p.last().unwrap();
            assert!(even(&p) && p.len() == items.len(), "{p:?}");
            assert!((p[0].x - (1920.0 - last.x - last.w)).abs() <= 1.0, "{p:?}");
        }
    }
    #[test]
    fn neighbours_step_back_from_the_one_that_grows() {
        let r = row(&[it('s', 200.0), it('p', 200.0), it('a', 300.0)], 1200.0, 8.0);
        let p = grow(&r, 'p', 400.0, 0.5, 1200.0, 8.0, 8.0);
        assert!(even(&p) && p.len() == 3);
        assert_eq!(p[1].x + 200.0, r[1].x + 100.0, "it stays over the same place");
        // The one at the end grows outwards and nobody has to move.
        let p = grow(&r, 's', 300.0, 1.0, 1200.0, 8.0, 8.0);
        assert_eq!((p[0].x + p[0].w, p[1], p[2]), (r[0].x + r[0].w, r[1], r[2]));
    }
    #[test]
    fn what_grows_stays_on_the_screen() {
        let r = row(&[it('w', 100.0), it('s', 200.0), it('p', 200.0), it('a', 300.0)], 1000.0, 8.0);
        let p = grow(&r, 's', 400.0, 1.0, 1000.0, 8.0, 8.0);
        assert_eq!(p[0], Placed { kind: 's', x: 8.0, w: 400.0 });
        assert!(even(&p) && p.last().unwrap().x + p.last().unwrap().w <= 992.0);
        assert_eq!(p.iter().map(|p| p.kind).collect::<String>(), "spa", "the outermost gives way");
    }
    #[test]
    fn overflow_keeps_room_for_more() {
        assert_eq!(fit_apps(5, 40.0, 10.0, 210.0), 5);
        assert_eq!(fit_apps(6, 40.0, 10.0, 210.0), 4);
        assert_eq!(fit_apps(3, 40.0, 10.0, 0.0), 0);
    }
    #[test]
    fn neighbours_wait_for_the_pointer() {
        let c = [20.0, 60.0, 100.0, 140.0];
        assert_eq!(drop_index(&c, 1, 95.0), 1);
        assert_eq!(drop_index(&c, 1, 101.0), 2);
        assert_eq!(drop_index(&c, 1, 500.0), 3);
        assert_eq!(drop_index(&c, 3, 19.0), 0);
        let mut v = vec![1, 2, 3, 4];
        move_item(&mut v, 0, 2);
        assert_eq!(v, [2, 3, 1, 4]);
    }
    #[test]
    fn edge_gestures_start_only_at_the_bottom_and_right_edges() {
        let scale = 1.75;
        assert_eq!(edge_gesture_at(1000, 800, scale, 500, 800 - 20), Some(EdgeGesture::Start));
        assert_eq!(edge_gesture_at(1000, 800, scale, 1000 - 20, 400), Some(EdgeGesture::Quick));
        assert_eq!(edge_gesture_at(1000, 800, scale, 1000 - 20, 800 - 20), Some(EdgeGesture::Corner));
        assert_eq!(edge_gesture_at(1000, 800, scale, 500, 400), None);
        assert_eq!(edge_gesture_at(1000, 800, scale, 1000, 800), Some(EdgeGesture::Corner));
        // At 1.75x the zone is about 35 px and the swipe about 77 px.
        assert_eq!(edge_gesture_at(1000, 800, scale, 500, 800 - 34), Some(EdgeGesture::Start));
        assert_eq!(edge_gesture_at(1000, 800, scale, 500, 800 - 37), None);
        assert!(edge_swipe(EdgeGesture::Start, scale, 0, -77));
        assert!(!edge_swipe(EdgeGesture::Start, scale, 0, -76));
        assert!(!edge_swipe(EdgeGesture::Start, scale, -90, -20));
        assert!(edge_swipe(EdgeGesture::Start, scale, -20, -77));
        assert!(edge_swipe(EdgeGesture::Quick, scale, -77, 0));
        assert!(edge_swipe(EdgeGesture::Quick, scale, -77, -20));
        assert!(!edge_swipe(EdgeGesture::Quick, scale, -10, -120));
        assert!(edge_swipe(EdgeGesture::Corner, scale, 0, -77));
        assert!(edge_swipe(EdgeGesture::Corner, scale, -77, 0));
        assert!(edge_swipe(EdgeGesture::Corner, scale, -40, -40));
        assert!(!edge_swipe(EdgeGesture::Corner, scale, 0, 100));
        assert!(edge_abandoned(EdgeGesture::Start, scale, 40, 0));
        assert!(!edge_abandoned(EdgeGesture::Start, scale, 4, -20));
        assert!(edge_abandoned(EdgeGesture::Quick, scale, 0, 40));
        assert!(!edge_abandoned(EdgeGesture::Quick, scale, -20, 4));
    }
    #[test]
    fn input_bounds_tightly_wraps_active_regions() {
        assert_eq!(input_bounds(&[], 1920, 1080), (0, 0, 1, 1));
        assert_eq!(input_bounds(&[(500, 500, 500, 520, 0), (-50, -50, -10, -10, 0)], 1920, 1080), (0, 0, 1, 1));
        let bar_and_panel = [(400, 1020, 1520, 1080, 20), (760, 420, 1160, 1020, 24)];
        let b = input_bounds(&bar_and_panel, 1920, 1080);
        assert_eq!(b, (400, 420, 1120, 660));
        assert!(b.2 < 1920 && b.3 < 1080);
        assert_eq!(input_bounds(&[(-40, 1030, 2000, 1120, 18)], 1920, 1080), (0, 1030, 1920, 50));
    }
}
