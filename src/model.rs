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
    Rect,
    Fill,
    Ellipse,
    Line,
    Arrow,
    Text,
    Blur,
    Counter,
    Pen,
    Highlight,
    Crop,
}

impl Tool {
    /// In toolbar order. Crop has its own button, so it comes last.
    pub const ALL: [Tool; 12] = [
        Tool::Select,
        Tool::Rect,
        Tool::Fill,
        Tool::Ellipse,
        Tool::Line,
        Tool::Arrow,
        Tool::Text,
        Tool::Blur,
        Tool::Counter,
        Tool::Pen,
        Tool::Highlight,
        Tool::Crop,
    ];

    /// SF Symbol name, label and single-key shortcut.
    pub fn info(self) -> (&'static str, &'static str, char) {
        match self {
            Tool::Select => ("cursorarrow", "Select", 'v'),
            Tool::Crop => ("crop", "Crop", 'c'),
            Tool::Arrow => ("arrow.up.right", "Arrow", 'a'),
            Tool::Line => ("line.diagonal", "Line", 'l'),
            Tool::Rect => ("rectangle", "Rectangle", 'r'),
            Tool::Fill => ("rectangle.fill", "Filled rectangle", 'f'),
            Tool::Ellipse => ("circle", "Ellipse", 'o'),
            Tool::Pen => ("pencil.tip", "Pen", 'p'),
            Tool::Highlight => ("highlighter", "Highlighter", 'h'),
            Tool::Text => ("textformat", "Text", 't'),
            Tool::Counter => ("1.circle.fill", "Counter", 'n'),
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
    Fill(Rect),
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
            Shape::Rect(r) | Shape::Fill(r) | Shape::Ellipse(r) | Shape::Blur(r) => *r,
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
            Shape::Text { .. } | Shape::Counter { .. } | Shape::Blur(_) | Shape::Fill(_) => {
                self.bounds().grow(slop).contains(p)
            }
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
            Shape::Rect(r) | Shape::Fill(r) | Shape::Ellipse(r) | Shape::Blur(r) => shift(r),
            Shape::Text { bounds, .. } => shift(bounds),
            Shape::Counter { at, .. } => *at = at.shifted(dx, dy),
            Shape::Pen(ps) | Shape::Highlight(ps) => ps.iter_mut().for_each(|p| *p = p.shifted(dx, dy)),
        }
    }

    /// Points the user can drag to reshape the item.
    pub fn handles(&self) -> Vec<Pt> {
        match &self.shape {
            Shape::Arrow(a, b) | Shape::Line(a, b) => vec![*a, *b],
            Shape::Rect(r) | Shape::Fill(r) | Shape::Ellipse(r) | Shape::Blur(r) => r.corners().to_vec(),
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
            Shape::Rect(r) | Shape::Fill(r) | Shape::Ellipse(r) | Shape::Blur(r) => {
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
            Shape::Rect(r) | Shape::Fill(r) | Shape::Ellipse(r) | Shape::Blur(r) => r.w < 4.0 || r.h < 4.0,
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

/// What fills the space around the screenshot.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Fill {
    #[default]
    None,
    Gradient(usize),
    Color([f64; 3]),
    Wallpaper {
        blur: bool,
    },
    /// The screenshot itself, blurred.
    Screenshot,
    Image(String),
}

/// The background settings. The amounts run from 0 to 1 and scale with the screenshot.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Frame {
    pub fill: Fill,
    pub padding: f64,
    pub inset: f64,
    pub corners: f64,
    pub shadow: f64,
    pub ratio: Option<(u32, u32)>,
}

/// Where a frame puts things, in image pixels. The canvas reaches outside the image.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub canvas: Rect,
    pub card: Rect,
    pub radius: f64,
    pub blur: f64,
}

impl Frame {
    /// Choose a fill. The first one also brings a look that shows it off.
    pub fn choose(&mut self, fill: Fill) {
        let blank = Frame { fill: self.fill.clone(), ..Frame::default() };
        if fill != Fill::None && *self == blank {
            *self = Frame { padding: 0.35, corners: 0.3, shadow: 0.5, ..blank };
        }
        self.fill = fill;
    }

    pub fn layout(&self, shot: Rect) -> Layout {
        if self.fill == Fill::None {
            return Layout { canvas: shot, card: shot, radius: 0.0, blur: 0.0 };
        }
        let unit = (shot.w + shot.h) / 2.0;
        let card = shot.grow((self.inset * unit * 0.12).round());
        let mut canvas = card.grow((self.padding * unit * 0.3).round());
        if let Some((a, b)) = self.ratio {
            let want = a as f64 / b as f64;
            let (w, h) = (canvas.w.max(canvas.h * want).round(), canvas.h.max(canvas.w / want).round());
            canvas =
                Rect::new(canvas.x - ((w - canvas.w) / 2.0).round(), canvas.y - ((h - canvas.h) / 2.0).round(), w, h);
        }
        let radius = self.corners * card.w.min(card.h) * 0.1;
        Layout { canvas, card, radius, blur: self.shadow * unit * 0.08 }
    }

    /// One line of text, for presets.
    pub fn encode(&self) -> String {
        let hex = |c: [f64; 3]| c.map(|v| format!("{:02x}", (v * 255.0).round() as u8)).concat();
        let fill = match &self.fill {
            Fill::None => "none".into(),
            Fill::Gradient(i) => format!("gradient:{i}"),
            Fill::Color(c) => format!("color:{}", hex(*c)),
            Fill::Wallpaper { blur: false } => "wallpaper".into(),
            Fill::Wallpaper { blur: true } => "wallpaper:blur".into(),
            Fill::Screenshot => "screenshot".into(),
            Fill::Image(path) => format!("image:{path}"),
        };
        let ratio = self.ratio.map_or("auto".into(), |(a, b)| format!("{a}x{b}"));
        format!("{}|{}|{}|{}|{ratio}|{fill}", self.padding, self.inset, self.corners, self.shadow)
    }

    pub fn decode(s: &str) -> Option<Frame> {
        // The fill is last because a path may contain the separator.
        let mut p = s.splitn(6, '|');
        let mut amount = || p.next()?.parse::<f64>().ok().filter(|v| (0.0..=1.0).contains(v));
        let (padding, inset, corners, shadow) = (amount()?, amount()?, amount()?, amount()?);
        let ratio = match p.next()? {
            "auto" => None,
            r => {
                let (a, b) = r.split_once('x')?;
                Some((a.parse().ok().filter(|v| *v > 0)?, b.parse().ok().filter(|v| *v > 0)?))
            }
        };
        let fill = p.next()?;
        let fill = match fill.split_once(':') {
            None if fill == "none" => Fill::None,
            None if fill == "wallpaper" => Fill::Wallpaper { blur: false },
            None if fill == "screenshot" => Fill::Screenshot,
            Some(("wallpaper", _)) => Fill::Wallpaper { blur: true },
            Some(("gradient", i)) => Fill::Gradient(i.parse().ok()?),
            Some(("color", c)) => Fill::Color(hex(u32::from_str_radix(c, 16).ok()?)),
            Some(("image", path)) => Fill::Image(path.into()),
            _ => return None,
        };
        Some(Frame { fill, padding, inset, corners, shadow, ratio })
    }
}

pub const fn hex(c: u32) -> [f64; 3] {
    [(c >> 16 & 255) as f64 / 255.0, (c >> 8 & 255) as f64 / 255.0, (c & 255) as f64 / 255.0]
}

/// A soft gradient: two colours at an angle, with glows of colour, x, y and radius laid over them.
pub struct Gradient {
    pub base: (u32, u32, f64),
    pub glows: [(u32, f64, f64, f64); 2],
}

const fn gradient(a: u32, b: u32, angle: f64, g: (u32, f64, f64, f64), h: (u32, f64, f64, f64)) -> Gradient {
    Gradient { base: (a, b, angle), glows: [g, h] }
}

pub const GRADIENTS: [Gradient; 15] = [
    gradient(0x3b2a7a, 0xe8836b, -50.0, (0xff5f8f, 0.75, 0.35, 0.6), (0x5a4fff, 0.1, 0.1, 0.6)),
    gradient(0x24357a, 0xc48fd0, -70.0, (0x7a6be0, 0.5, 0.45, 0.6), (0xf0a8c8, 0.95, 0.95, 0.5)),
    gradient(0x0b1f4d, 0x1e63b0, -45.0, (0x2fa0e8, 0.8, 0.25, 0.5), (0x14143c, 0.1, 0.9, 0.6)),
    gradient(0x1f8a86, 0xb6ecc2, -40.0, (0xe5f8d0, 0.85, 0.15, 0.5), (0x137a80, 0.1, 0.8, 0.5)),
    gradient(0xff7a5c, 0xffc27a, -55.0, (0xff5c7c, 0.15, 0.2, 0.6), (0xffe1a0, 0.9, 0.85, 0.5)),
    gradient(0x5b2be0, 0x2ec4ff, -35.0, (0xf06bff, 0.3, 0.2, 0.5), (0xffffff, 0.85, 0.75, 0.35)),
    gradient(0xe9e4ea, 0xd5dbe8, -45.0, (0xf7dfd2, 0.25, 0.75, 0.6), (0xc9d8f0, 0.85, 0.2, 0.5)),
    gradient(0xb9cfc9, 0xeed3b8, -30.0, (0xf4e8d8, 0.7, 0.3, 0.5), (0x9fb8c8, 0.1, 0.1, 0.5)),
    gradient(0x3f7bff, 0xa9dcff, -60.0, (0xd9c2ff, 0.2, 0.75, 0.5), (0xffffff, 0.8, 0.2, 0.4)),
    gradient(0x0a0a24, 0x2c1a66, -50.0, (0x5a35d8, 0.85, 0.2, 0.5), (0x0f4c8a, 0.1, 0.9, 0.5)),
    gradient(0x1d3b5c, 0xe8b987, -90.0, (0xf2d2a2, 0.5, 1.0, 0.6), (0x3f6f98, 0.5, 0.3, 0.5)),
    gradient(0x3a1c32, 0xb5403a, -40.0, (0xff7c50, 0.9, 0.8, 0.5), (0x1f1830, 0.1, 0.2, 0.6)),
    gradient(0xffb21a, 0xff4d3d, -60.0, (0xff2f6e, 0.15, 0.85, 0.6), (0xffe680, 0.85, 0.1, 0.5)),
    gradient(0x101418, 0x333b45, -45.0, (0x55616e, 0.85, 0.15, 0.5), (0x080a0c, 0.1, 0.9, 0.5)),
    gradient(0xf78fb3, 0x8fb4ff, -30.0, (0xffd0a8, 0.2, 0.2, 0.5), (0xb58cff, 0.8, 0.8, 0.5)),
];

pub const PLAIN: [u32; 14] = [
    0x111111, 0xd64550, 0xe8893a, 0xe5ad33, 0x3d8f57, 0x3f87dd, 0x7a3fe0, 0xffffff, 0xf4b9b5, 0xf6c98b, 0xf3e09a,
    0xb2e6bc, 0xb0d3f5, 0xd3bdf5,
];

#[derive(Clone, Debug, PartialEq)]
pub struct Doc {
    pub size: (f64, f64),
    pub items: Vec<Item>,
    pub crop: Option<Rect>,
    pub frame: Frame,
}

impl Doc {
    pub fn new(w: f64, h: f64) -> Self {
        Self { size: (w, h), items: vec![], crop: None, frame: Frame::default() }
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
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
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

/// Blurs four-byte pixels in place: three box passes each way, which come close to a Gaussian.
pub fn blur(px: &mut [u8], w: usize, h: usize, radius: usize) {
    // `n` pixels, `step` bytes apart. Beyond an end, the last pixel repeats.
    let mut line = |start: usize, step: usize, n: usize| {
        for c in 0..4 {
            let old: Vec<u32> = (0..n).map(|i| px[start + i * step + c] as u32).collect();
            let at = |i: isize| old[i.clamp(0, n as isize - 1) as usize];
            let r = radius as isize;
            let mut sum: u32 = (-r..=r).map(at).sum();
            for i in 0..n {
                px[start + i * step + c] = (sum / (2 * r as u32 + 1)) as u8;
                sum = sum + at(i as isize + r + 1) - at(i as isize - r);
            }
        }
    };
    for _ in 0..3 {
        (0..h).for_each(|y| line(y * w * 4, 4, w));
        (0..w).for_each(|x| line(x * 4, w * 4, h));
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
    fn frames_survive_encoding() {
        let looks = [
            Frame::default(),
            Frame { fill: Fill::Gradient(3), padding: 0.25, ratio: Some((16, 9)), ..Frame::default() },
            Frame { fill: Fill::Color(hex(0x3f87dd)), corners: 1.0, ..Frame::default() },
            Frame { fill: Fill::Wallpaper { blur: true }, shadow: 0.5, ..Frame::default() },
            Frame { fill: Fill::Wallpaper { blur: false }, ..Frame::default() },
            Frame { fill: Fill::Screenshot, inset: 0.1, ..Frame::default() },
            Frame { fill: Fill::Image("/tmp/a|b: c.png".into()), ..Frame::default() },
        ];
        for f in looks {
            assert_eq!(Frame::decode(&f.encode()), Some(f));
        }
        for bad in ["", "1|2", "9|0|0|0|auto|none", "0|0|0|0|0x9|none", "0|0|0|0|auto|what"] {
            assert_eq!(Frame::decode(bad), None, "{bad}");
        }
    }

    #[test]
    fn layout_wraps_the_shot_and_keeps_the_ratio() {
        let shot = Rect::new(10.0, 20.0, 800.0, 600.0);
        let mut f = Frame { padding: 0.5, ..Frame::default() };
        assert_eq!(f.layout(shot).canvas, shot);
        f.fill = Fill::Gradient(0);
        for ratio in [None, Some((16, 9)), Some((1, 1)), Some((9, 16))] {
            f.ratio = ratio;
            let l = f.layout(shot);
            assert_eq!(l.canvas.intersect(&l.card), Some(l.card));
            assert!((l.canvas.x + l.canvas.w / 2.0 - 410.0).abs() <= 1.0);
            if let Some((a, b)) = ratio {
                assert!((l.canvas.w / l.canvas.h - a as f64 / b as f64).abs() < 0.01);
            }
        }
    }

    #[test]
    fn the_first_fill_brings_a_look_and_later_ones_keep_yours() {
        let mut f = Frame::default();
        f.choose(Fill::Gradient(1));
        assert!(f.padding > 0.0 && f.shadow > 0.0);
        f.padding = 0.9;
        f.choose(Fill::Screenshot);
        assert_eq!(f.padding, 0.9);
    }

    #[test]
    fn tool_keys_are_unique() {
        for t in Tool::ALL {
            assert_eq!(Tool::from_key(t.info().2), Some(t));
        }
    }

    #[test]
    fn blur_spreads_a_dot_and_keeps_flat_areas() {
        let mut flat = vec![200u8; 9 * 7 * 4];
        blur(&mut flat, 9, 7, 2);
        assert!(flat.iter().all(|v| *v == 200));
        let mut dot = vec![0u8; 9 * 9 * 4];
        dot[(4 * 9 + 4) * 4] = 255;
        blur(&mut dot, 9, 9, 1);
        let at = |x: usize, y: usize| dot[(y * 9 + x) * 4];
        assert!(at(4, 4) > at(5, 4) && at(5, 4) > 0 && at(4, 4) < 60);
        assert_eq!(at(3, 4), at(5, 4));
        assert_eq!(at(4, 3), at(4, 5));
    }
}
