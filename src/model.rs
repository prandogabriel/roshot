//! Annotation document: geometry, hit testing and undo. No platform code, so it is testable anywhere.
//! All coordinates are image pixels with the origin at the top left.

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Pt {
    pub x: f64,
    pub y: f64,
}

pub const fn pt(x: f64, y: f64) -> Pt {
    Pt { x, y }
}

impl Pt {
    pub fn dist(self, o: Pt) -> f64 {
        (self.x - o.x).hypot(self.y - o.y)
    }
    fn shifted(self, dx: f64, dy: f64) -> Pt {
        pt(self.x + dx, self.y + dy)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }
    /// The rectangle spanned by two opposite corners, in any order.
    pub fn span(a: Pt, b: Pt) -> Self {
        Self::new(a.x.min(b.x), a.y.min(b.y), (a.x - b.x).abs(), (a.y - b.y).abs())
    }
    pub fn right(&self) -> f64 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }
    pub fn contains(&self, p: Pt) -> bool {
        p.x >= self.x && p.x < self.right() && p.y >= self.y && p.y < self.bottom()
    }
    pub fn grow(&self, d: f64) -> Self {
        Self::new(self.x - d, self.y - d, self.w + 2.0 * d, self.h + 2.0 * d)
    }
    pub fn intersect(&self, o: &Rect) -> Option<Rect> {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        let (r, b) = (self.right().min(o.right()), self.bottom().min(o.bottom()));
        (r > x && b > y).then(|| Rect::new(x, y, r - x, b - y))
    }
    /// Snap outwards to whole pixels.
    pub fn integral(&self) -> Rect {
        let (x, y) = (self.x.floor(), self.y.floor());
        Rect::new(x, y, self.right().ceil() - x, self.bottom().ceil() - y)
    }
    fn corners(&self) -> [Pt; 4] {
        [pt(self.x, self.y), pt(self.right(), self.y), pt(self.right(), self.bottom()), pt(self.x, self.bottom())]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Select,
    Crop,
    Arrow,
    Line,
    Rect,
    Ellipse,
    Pen,
    Highlight,
    Text,
    Counter,
    Blur,
}

impl Tool {
    pub const ALL: [Tool; 11] = [
        Tool::Select,
        Tool::Crop,
        Tool::Arrow,
        Tool::Line,
        Tool::Rect,
        Tool::Ellipse,
        Tool::Pen,
        Tool::Highlight,
        Tool::Text,
        Tool::Counter,
        Tool::Blur,
    ];

    /// SF Symbol name, label and single-key shortcut.
    pub fn info(self) -> (&'static str, &'static str, char) {
        match self {
            Tool::Select => ("cursorarrow", "Select", 'v'),
            Tool::Crop => ("crop", "Crop", 'c'),
            Tool::Arrow => ("arrow.up.right", "Arrow", 'a'),
            Tool::Line => ("line.diagonal", "Line", 'l'),
            Tool::Rect => ("rectangle", "Rectangle", 'r'),
            Tool::Ellipse => ("circle", "Ellipse", 'o'),
            Tool::Pen => ("pencil.tip", "Pen", 'p'),
            Tool::Highlight => ("highlighter", "Highlighter", 'h'),
            Tool::Text => ("textformat", "Text", 't'),
            Tool::Counter => ("1.circle", "Counter", 'n'),
            Tool::Blur => ("checkerboard.rectangle", "Pixelate", 'b'),
        }
    }

    pub fn from_key(c: char) -> Option<Tool> {
        let c = c.to_ascii_lowercase();
        Self::ALL.into_iter().find(|t| t.info().2 == c)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Arrow(Pt, Pt),
    Line(Pt, Pt),
    Rect(Rect),
    Ellipse(Rect),
    Pen(Vec<Pt>),
    Highlight(Vec<Pt>),
    /// Bounds are measured by the renderer when the text is committed.
    Text {
        bounds: Rect,
        text: String,
        size: f64,
    },
    Counter {
        at: Pt,
        n: usize,
    },
    Blur(Rect),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub shape: Shape,
    pub color: [f64; 3],
    pub width: f64,
}

impl Item {
    pub fn counter_radius(&self) -> f64 {
        self.width * 3.0 + 8.0
    }

    pub fn bounds(&self) -> Rect {
        match &self.shape {
            Shape::Arrow(a, b) | Shape::Line(a, b) => Rect::span(*a, *b),
            Shape::Rect(r) | Shape::Ellipse(r) | Shape::Blur(r) => *r,
            Shape::Text { bounds, .. } => *bounds,
            Shape::Counter { at, .. } => Rect::new(at.x, at.y, 0.0, 0.0).grow(self.counter_radius()),
            Shape::Pen(ps) | Shape::Highlight(ps) => {
                let first = ps.first().copied().unwrap_or_default();
                let (mut lo, mut hi) = (first, first);
                for p in ps {
                    lo = pt(lo.x.min(p.x), lo.y.min(p.y));
                    hi = pt(hi.x.max(p.x), hi.y.max(p.y));
                }
                Rect::span(lo, hi)
            }
        }
    }

    pub fn hit(&self, p: Pt, slop: f64) -> bool {
        let reach = self.width / 2.0 + slop;
        match &self.shape {
            Shape::Arrow(a, b) | Shape::Line(a, b) => segment_distance(p, *a, *b) <= reach,
            // Outlines are grabbed by the edge so that things behind them stay reachable.
            Shape::Rect(r) => {
                let inner = r.grow(-reach);
                r.grow(reach).contains(p) && !(inner.w > 0.0 && inner.h > 0.0 && inner.contains(p))
            }
            Shape::Ellipse(r) => {
                let (rx, ry) = (r.w / 2.0, r.h / 2.0);
                let (dx, dy) = (p.x - r.x - rx, p.y - r.y - ry);
                let inside = |rx: f64, ry: f64| rx > 0.0 && ry > 0.0 && (dx / rx).powi(2) + (dy / ry).powi(2) <= 1.0;
                inside(rx + reach, ry + reach) && !inside(rx - reach, ry - reach)
            }
            Shape::Pen(ps) | Shape::Highlight(ps) => {
                let reach = if matches!(self.shape, Shape::Highlight(_)) { self.width * 2.0 + slop } else { reach };
                ps.first().is_some_and(|f| f.dist(p) <= reach)
                    || ps.windows(2).any(|w| segment_distance(p, w[0], w[1]) <= reach)
            }
            Shape::Text { .. } | Shape::Counter { .. } | Shape::Blur(_) => self.bounds().grow(slop).contains(p),
        }
    }

    pub fn translate(&mut self, dx: f64, dy: f64) {
        let shift = |r: &mut Rect| {
            r.x += dx;
            r.y += dy;
        };
        match &mut self.shape {
            Shape::Arrow(a, b) | Shape::Line(a, b) => {
                *a = a.shifted(dx, dy);
                *b = b.shifted(dx, dy);
            }
            Shape::Rect(r) | Shape::Ellipse(r) | Shape::Blur(r) => shift(r),
            Shape::Text { bounds, .. } => shift(bounds),
            Shape::Counter { at, .. } => *at = at.shifted(dx, dy),
            Shape::Pen(ps) | Shape::Highlight(ps) => ps.iter_mut().for_each(|p| *p = p.shifted(dx, dy)),
        }
    }

    /// Points the user can drag to reshape the item.
    pub fn handles(&self) -> Vec<Pt> {
        match &self.shape {
            Shape::Arrow(a, b) | Shape::Line(a, b) => vec![*a, *b],
            Shape::Rect(r) | Shape::Ellipse(r) | Shape::Blur(r) => r.corners().to_vec(),
            _ => vec![],
        }
    }

    /// Move handle `i` to `p`. For boxes, returns the handle now under the cursor,
    /// which changes when the box is dragged through itself.
    pub fn drag_handle(&mut self, i: usize, p: Pt) -> usize {
        match &mut self.shape {
            Shape::Arrow(a, b) | Shape::Line(a, b) => {
                *if i == 0 { a } else { b } = p;
                i
            }
            Shape::Rect(r) | Shape::Ellipse(r) | Shape::Blur(r) => {
                let fixed = r.corners()[(i + 2) % 4];
                *r = Rect::span(fixed, p);
                match (p.x >= fixed.x, p.y >= fixed.y) {
                    (false, false) => 0,
                    (true, false) => 1,
                    (true, true) => 2,
                    (false, true) => 3,
                }
            }
            _ => i,
        }
    }

    /// Too small to be intentional: an accidental click with a drawing tool.
    pub fn is_degenerate(&self) -> bool {
        match &self.shape {
            Shape::Arrow(a, b) | Shape::Line(a, b) => a.dist(*b) < 4.0,
            Shape::Rect(r) | Shape::Ellipse(r) | Shape::Blur(r) => r.w < 4.0 || r.h < 4.0,
            Shape::Pen(ps) | Shape::Highlight(ps) => ps.len() < 2,
            Shape::Text { text, .. } => text.trim().is_empty(),
            Shape::Counter { .. } => false,
        }
    }
}

fn segment_distance(p: Pt, a: Pt, b: Pt) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 { 0.0 } else { (((p.x - a.x) * dx + (p.y - a.y) * dy) / len2).clamp(0.0, 1.0) };
    p.dist(pt(a.x + t * dx, a.y + t * dy))
}

/// With shift held: lines snap to 45 degree steps, boxes become squares.
pub fn constrain(tool: Tool, a: Pt, b: Pt) -> Pt {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    match tool {
        Tool::Arrow | Tool::Line => {
            let step = std::f64::consts::FRAC_PI_4;
            let angle = (dy.atan2(dx) / step).round() * step;
            let len = dx.hypot(dy);
            pt(a.x + len * angle.cos(), a.y + len * angle.sin())
        }
        _ => {
            let side = dx.abs().max(dy.abs());
            pt(a.x + side.copysign(dx), a.y + side.copysign(dy))
        }
    }
}

/// Outline of a tapered arrow from `a` to its tip at `b`.
pub fn arrow_outline(a: Pt, b: Pt, width: f64) -> [Pt; 7] {
    let len = a.dist(b).max(0.001);
    let (ux, uy) = ((b.x - a.x) / len, (b.y - a.y) / len);
    let head = (width * 4.5).min(len * 0.7);
    let half_head = head * 0.52;
    let (tail, neck) = (width * 0.25, (width * 0.65).min(half_head * 0.6));
    let at = |along: f64, side: f64| pt(a.x + ux * along - uy * side, a.y + uy * along + ux * side);
    [
        at(0.0, tail),
        at(len - head * 0.85, neck),
        at(len - head, half_head),
        b,
        at(len - head, -half_head),
        at(len - head * 0.85, -neck),
        at(0.0, -tail),
    ]
}

#[derive(Clone, Debug, PartialEq)]
pub struct Doc {
    pub size: (f64, f64),
    pub items: Vec<Item>,
    pub crop: Option<Rect>,
}

impl Doc {
    pub fn new(w: f64, h: f64) -> Self {
        Self { size: (w, h), items: vec![], crop: None }
    }
    pub fn full(&self) -> Rect {
        Rect::new(0.0, 0.0, self.size.0, self.size.1)
    }
    pub fn visible(&self) -> Rect {
        self.crop.unwrap_or(self.full())
    }
    pub fn set_crop(&mut self, r: Rect) {
        self.crop = r.integral().intersect(&self.full()).filter(|r| r.w >= 8.0 && r.h >= 8.0 && *r != self.full());
    }
    pub fn top_hit(&self, p: Pt, slop: f64) -> Option<usize> {
        self.items.iter().rposition(|i| i.hit(p, slop))
    }
    pub fn next_counter(&self) -> usize {
        self.items
            .iter()
            .filter_map(|i| if let Shape::Counter { n, .. } = i.shape { Some(n) } else { None })
            .max()
            .unwrap_or(0)
            + 1
    }
}

/// Undo by snapshot: documents are a handful of vector items, so clones are tiny.
pub struct History {
    pub doc: Doc,
    undo: Vec<Doc>,
    redo: Vec<Doc>,
    pending: Option<Doc>,
}

impl History {
    pub fn new(doc: Doc) -> Self {
        Self { doc, undo: vec![], redo: vec![], pending: None }
    }
    /// Start a change, such as a drag. Nothing is recorded unless the document differs at `commit`.
    pub fn begin(&mut self) {
        self.pending.get_or_insert_with(|| self.doc.clone());
    }
    /// Returns whether anything changed.
    pub fn commit(&mut self) -> bool {
        let Some(before) = self.pending.take().filter(|b| *b != self.doc) else { return false };
        self.undo.push(before);
        self.redo.clear();
        true
    }
    pub fn edit(&mut self, f: impl FnOnce(&mut Doc)) {
        self.commit();
        self.begin();
        f(&mut self.doc);
        self.commit();
    }
    pub fn undo(&mut self) -> bool {
        self.commit();
        let Some(prev) = self.undo.pop() else { return false };
        self.redo.push(std::mem::replace(&mut self.doc, prev));
        true
    }
    pub fn redo(&mut self) -> bool {
        self.commit();
        let Some(next) = self.redo.pop() else { return false };
        self.undo.push(std::mem::replace(&mut self.doc, next));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(shape: Shape) -> Item {
        Item { shape, color: [1.0, 0.0, 0.0], width: 4.0 }
    }

    #[test]
    fn span_accepts_any_corner_order() {
        assert_eq!(Rect::span(pt(10.0, 20.0), pt(4.0, 2.0)), Rect::new(4.0, 2.0, 6.0, 18.0));
    }

    #[test]
    fn crop_is_clamped_to_the_image_and_ignores_slivers() {
        let mut d = Doc::new(100.0, 50.0);
        d.set_crop(Rect::new(-10.0, 10.4, 60.0, 100.0));
        assert_eq!(d.crop, Some(Rect::new(0.0, 10.0, 50.0, 40.0)));
        d.set_crop(Rect::new(5.0, 5.0, 2.0, 2.0));
        assert_eq!(d.crop, None);
        d.set_crop(d.full());
        assert_eq!(d.crop, None);
    }

    #[test]
    fn hit_prefers_the_topmost_item_and_box_centres_are_open() {
        let mut d = Doc::new(200.0, 200.0);
        d.items.push(item(Shape::Line(pt(0.0, 50.0), pt(100.0, 50.0))));
        d.items.push(item(Shape::Rect(Rect::new(0.0, 0.0, 100.0, 100.0))));
        assert_eq!(d.top_hit(pt(50.0, 50.0), 2.0), Some(0));
        assert_eq!(d.top_hit(pt(0.0, 50.0), 2.0), Some(1));
        assert_eq!(d.top_hit(pt(50.0, 80.0), 2.0), None);
    }

    #[test]
    fn tiny_boxes_can_still_be_grabbed() {
        assert!(item(Shape::Rect(Rect::new(10.0, 10.0, 5.0, 5.0))).hit(pt(12.0, 12.0), 4.0));
    }

    #[test]
    fn dragging_a_corner_through_the_box_switches_handle() {
        let mut i = item(Shape::Rect(Rect::new(10.0, 10.0, 20.0, 20.0)));
        let h = i.drag_handle(2, pt(0.0, 0.0));
        assert_eq!(h, 0);
        assert_eq!(i.bounds(), Rect::new(0.0, 0.0, 10.0, 10.0));
        assert_eq!(i.drag_handle(h, pt(5.0, 5.0)), 0);
        assert_eq!(i.bounds(), Rect::new(5.0, 5.0, 5.0, 5.0));
    }

    #[test]
    fn constrain_snaps() {
        let p = constrain(Tool::Arrow, pt(0.0, 0.0), pt(100.0, 8.0));
        assert!(p.y.abs() < 1e-9 && p.x > 100.0);
        assert_eq!(constrain(Tool::Rect, pt(0.0, 0.0), pt(-30.0, 10.0)), pt(-30.0, 30.0));
    }

    #[test]
    fn arrow_tip_is_exact_even_when_short() {
        for len in [1.0, 10.0, 500.0] {
            let o = arrow_outline(pt(0.0, 0.0), pt(len, 0.0), 6.0);
            assert_eq!(o[3], pt(len, 0.0));
            assert!(o.iter().all(|p| p.x >= -1e-9 && p.x <= len + 1e-9));
        }
    }

    #[test]
    fn undo_redo_and_no_op_drags() {
        let mut h = History::new(Doc::new(10.0, 10.0));
        h.begin();
        assert!(!h.commit());
        assert!(!h.undo());
        h.edit(|d| d.items.push(item(Shape::Counter { at: pt(1.0, 1.0), n: 1 })));
        assert_eq!(h.doc.next_counter(), 2);
        assert!(h.undo() && h.doc.items.is_empty());
        assert!(h.redo() && h.doc.items.len() == 1);
        h.undo();
        h.edit(|d| d.set_crop(Rect::new(0.0, 0.0, 9.0, 9.0)));
        assert!(!h.redo());
    }

    #[test]
    fn tool_keys_are_unique() {
        for t in Tool::ALL {
            assert_eq!(Tool::from_key(t.info().2), Some(t));
        }
    }
}
