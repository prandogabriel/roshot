//! The annotation window.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_core_foundation::{CGPoint, CGSize};
use objc2_foundation::{NSAffineTransform, NSNotification, NSObjectProtocol, NSRect};

use super::hud::{report_save, toast};
use super::shot::{Shot, ns_image};
use super::util::*;
use super::{app, render};
use crate::model::*;

const BAR: f64 = 52.0;
const COLORS: [([f64; 3], &str); 7] = [
    ([1.0, 0.23, 0.19], "Red"),
    ([1.0, 0.58, 0.0], "Orange"),
    ([1.0, 0.84, 0.04], "Yellow"),
    ([0.2, 0.78, 0.35], "Green"),
    ([0.04, 0.52, 1.0], "Blue"),
    ([0.0, 0.0, 0.0], "Black"),
    ([1.0, 1.0, 1.0], "White"),
];
const WIDTHS: [(f64, &str); 3] = [(2.0, "S"), (4.0, "M"), (7.0, "L")];

thread_local!(static WINDOWS: RefCell<Vec<Retained<NSWindow>>> = const { RefCell::new(vec![]) });

#[derive(Clone, Copy)]
enum Drag {
    /// Drawing `State::draft` from this point.
    Draw(Pt),
    Move(usize, Pt),
    Handle(usize, usize),
    Crop(Pt, Pt),
}

struct Typing {
    field: Retained<NSTextField>,
    at: Pt,
    size: f64,
    color: [f64; 3],
    /// Set when an existing item is being edited.
    index: Option<usize>,
}

struct State {
    history: History,
    tool: Tool,
    color: usize,
    width: usize,
    selected: Option<usize>,
    draft: Option<Item>,
    drag: Option<Drag>,
    typing: Option<Typing>,
    dirty: bool,
    /// The screenshot resampled to the size it is shown at, so that redraws are plain copies.
    backdrop: Option<((usize, usize), Retained<NSImage>)>,
}

struct Ivars {
    shot: Rc<Shot>,
    state: RefCell<State>,
    tools: RefCell<Vec<Retained<NSButton>>>,
    swatches: RefCell<Vec<Retained<NSButton>>>,
    closing: Cell<bool>,
}

/// Maps image pixels to view points.
#[derive(Clone, Copy)]
struct Fit {
    k: f64,
    dx: f64,
    dy: f64,
}

impl Fit {
    fn to_view(self, p: Pt) -> CGPoint {
        CGPoint::new(p.x * self.k + self.dx, p.y * self.k + self.dy)
    }
    fn to_image(self, p: CGPoint) -> Pt {
        pt((p.x - self.dx) / self.k, (p.y - self.dy) / self.k)
    }
    fn rect(self, r: Rect) -> NSRect {
        let o = self.to_view(pt(r.x, r.y));
        rect(o.x, o.y, r.w * self.k, r.h * self.k)
    }
}

define_class!(
    #[unsafe(super(NSView, NSResponder, objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OpenShotCanvas"]
    #[ivars = Ivars]
    struct Canvas;

    unsafe impl NSObjectProtocol for Canvas {}

    unsafe impl NSWindowDelegate for Canvas {
        #[unsafe(method(windowShouldClose:))]
        fn should_close(&self, _w: &NSWindow) -> bool {
            self.commit_text();
            !self.ivars().state.borrow().dirty || self.ivars().closing.get() || self.confirm_close()
        }

        #[unsafe(method(windowWillClose:))]
        fn will_close(&self, _n: &NSNotification) {
            let Some(me) = self.window() else { return };
            on_main(move || {
                let empty = WINDOWS.with_borrow_mut(|l| {
                    l.retain(|w| !std::ptr::eq(&**w, &*me));
                    l.is_empty()
                });
                // The canvas is its own button target; dropping the content view frees both.
                me.setDelegate(None);
                if empty {
                    NSApplication::sharedApplication(mtm())
                        .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
                }
            });
        }
    }

    unsafe impl NSControlTextEditingDelegate for Canvas {
        #[unsafe(method(controlTextDidChange:))]
        fn text_changed(&self, _n: &NSNotification) {
            let s = self.ivars().state.borrow();
            if let Some(t) = &s.typing {
                let k = self.fit(&s).k;
                let w = render::measure(&t.field.stringValue().to_string(), t.size).width * k;
                let h = t.field.frame().size.height;
                t.field.setFrameSize(CGSize::new(w + t.size * k + 12.0, h));
            }
        }

        #[unsafe(method(controlTextDidEndEditing:))]
        fn text_ended(&self, _n: &NSNotification) {
            self.commit_text();
        }

        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn command(&self, _c: &NSControl, _t: &NSTextView, s: Sel) -> bool {
            let done = s == sel!(cancelOperation:) || s == sel!(insertNewline:);
            if done {
                self.commit_text();
            }
            done
        }
    }

    unsafe impl NSTextFieldDelegate for Canvas {}

    impl Canvas {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _r: NSRect) {
            self.paint();
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: CGSize) {
            self.commit_text();
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(resetCursorRects))]
        fn reset_cursor_rects(&self) {
            let cursor = match self.ivars().state.borrow().tool {
                Tool::Select => NSCursor::arrowCursor(),
                Tool::Text => NSCursor::IBeamCursor(),
                _ => NSCursor::crosshairCursor(),
            };
            self.addCursorRect_cursor(self.bounds(), &cursor);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, e: &NSEvent) {
            if self.commit_text() {
                return;
            }
            if let Some(w) = self.window() {
                w.makeFirstResponder(Some(self));
            }
            self.press(self.image_point(e), e.clickCount() == 2);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, e: &NSEvent) {
            self.drag_to(self.image_point(e), e.modifierFlags().contains(NSEventModifierFlags::Shift));
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _e: &NSEvent) {
            self.release();
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, e: &NSEvent) {
            if !self.key(e) {
                let _: () = unsafe { msg_send![super(self), keyDown: e] };
            }
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(pickTool:))]
        fn pick_tool(&self, b: &NSButton) {
            self.set_tool(Tool::ALL[b.tag() as usize]);
        }

        #[unsafe(method(pickColor:))]
        fn pick_color(&self, b: &NSButton) {
            self.set_color(b.tag() as usize);
        }

        #[unsafe(method(pickWidth:))]
        fn pick_width(&self, c: &NSSegmentedControl) {
            self.commit_text();
            let i = c.selectedSegment().clamp(0, 2) as usize;
            let mut s = self.ivars().state.borrow_mut();
            s.width = i;
            let width = self.stroke(i);
            restyle(&mut s, |item| {
                if !matches!(item.shape, Shape::Text { .. } | Shape::Blur(_)) {
                    item.width = width;
                }
            });
            drop(s);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(undo:))]
        fn undo(&self, _s: Option<&AnyObject>) {
            self.commit_text();
            self.step(History::undo);
        }

        #[unsafe(method(redo:))]
        fn redo(&self, _s: Option<&AnyObject>) {
            self.commit_text();
            self.step(History::redo);
        }

        #[unsafe(method(copy:))]
        fn copy(&self, _s: Option<&AnyObject>) {
            if let Some(shot) = self.flatten() {
                shot.copy(|ok| toast(if ok { "Copied" } else { "Could not copy the image" }));
            }
        }

        #[unsafe(method(saveDocument:))]
        fn save(&self, _s: Option<&AnyObject>) {
            if let Some(shot) = self.flatten() {
                shot.save(report_save);
            }
        }
    }
);

/// Applies a style change to the selected item as one undo step.
fn restyle(s: &mut State, f: impl FnOnce(&mut Item)) {
    if let Some(i) = s.selected {
        s.history.edit(|d| f(&mut d.items[i]));
        s.dirty = true;
    }
}

impl Canvas {
    fn new(shot: Rc<Shot>, frame: NSRect) -> Retained<Self> {
        let (w, h) = shot.size_px();
        let state = State {
            history: History::new(Doc::new(w, h)),
            tool: Tool::Arrow,
            color: 0,
            width: 1,
            selected: None,
            draft: None,
            drag: None,
            typing: None,
            dirty: false,
            backdrop: None,
        };
        let ivars = Ivars {
            shot,
            state: RefCell::new(state),
            tools: RefCell::default(),
            swatches: RefCell::default(),
            closing: Cell::new(false),
        };
        unsafe { msg_send![super(Self::alloc(mtm()).set_ivars(ivars)), initWithFrame: frame] }
    }

    /// Stroke width in image pixels, so lines look the same on Retina and standard shots.
    fn stroke(&self, i: usize) -> f64 {
        WIDTHS[i].0 * self.ivars().shot.scale
    }

    fn shown(&self, s: &State) -> Rect {
        if s.tool == Tool::Crop { s.history.doc.full() } else { s.history.doc.visible() }
    }

    fn fit(&self, s: &State) -> Fit {
        let (v, b) = (self.shown(s), self.bounds().size);
        let pad = 24.0;
        let k = ((b.width - 2.0 * pad) / v.w)
            .min((b.height - 2.0 * pad) / v.h)
            .min(1.0 / self.ivars().shot.scale)
            .max(0.001);
        let (x, y) = (((b.width - v.w * k) / 2.0).round(), ((b.height - v.h * k) / 2.0).round());
        Fit { k, dx: x - v.x * k, dy: y - v.y * k }
    }

    fn image_point(&self, e: &NSEvent) -> Pt {
        let p = self.convertPoint_fromView(e.locationInWindow(), None);
        self.fit(&self.ivars().state.borrow()).to_image(p)
    }

    fn paint(&self) {
        let iv = self.ivars();
        let mut s = iv.state.borrow_mut();
        let fit = self.fit(&s);
        let backing = self.window().map_or(2.0, |w| w.backingScaleFactor());
        let full = s.history.doc.full();
        let want = (
            (full.w * fit.k * backing).round().max(1.0) as usize,
            (full.h * fit.k * backing).round().max(1.0) as usize,
        );
        if s.backdrop.as_ref().is_none_or(|(size, _)| *size != want) {
            let small = render::resample(&iv.shot.image, want.0, want.1);
            s.backdrop = Some((want, ns_image(small.as_deref().unwrap_or(&iv.shot.image), 1.0)));
        }
        let s = &*s;
        let Some((_, backdrop)) = &s.backdrop else { return };
        let v = self.shown(s);

        NSGraphicsContext::saveGraphicsState_class();
        NSBezierPath::clipRect(fit.rect(v));
        let t = NSAffineTransform::transform();
        t.translateXBy_yBy(fit.dx, fit.dy);
        t.scaleBy(fit.k);
        t.concat();
        let skip = s.typing.as_ref().and_then(|t| t.index);
        render::draw(&s.history.doc, &iv.shot.image, backdrop, s.draft.as_ref(), skip);
        NSGraphicsContext::restoreGraphicsState_class();

        let accent = rgb(COLORS[4].0);
        if s.tool == Tool::Crop {
            let r = match s.drag {
                Some(Drag::Crop(a, b)) => Rect::span(a, b).intersect(&v).unwrap_or(v),
                _ => s.history.doc.visible(),
            };
            let shade = NSBezierPath::bezierPathWithRect(fit.rect(v));
            shade.appendBezierPathWithRect(fit.rect(r));
            shade.setWindingRule(NSWindingRule::EvenOdd);
            NSColor::colorWithWhite_alpha(0.0, 0.55).set();
            shade.fill();
            NSColor::whiteColor().set();
            let edge = NSBezierPath::bezierPathWithRect(fit.rect(r));
            edge.setLineWidth(1.5);
            edge.stroke();
        }
        if let Some(item) = s.selected.and_then(|i| s.history.doc.items.get(i)) {
            let handles = item.handles();
            if handles.is_empty() {
                accent.set();
                let b = fit.rect(item.bounds().grow(item.width));
                let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, 4.0, 4.0);
                path.setLineWidth(1.5);
                path.stroke();
            }
            for h in handles {
                let c = fit.to_view(h);
                let dot = NSBezierPath::bezierPathWithOvalInRect(rect(c.x - 5.0, c.y - 5.0, 10.0, 10.0));
                NSColor::whiteColor().set();
                dot.fill();
                accent.set();
                dot.setLineWidth(2.0);
                dot.stroke();
            }
        }
    }

    fn press(&self, p: Pt, double: bool) {
        let mut guard = self.ivars().state.borrow_mut();
        let s = &mut *guard;
        let slop = 6.0 / self.fit(s).k;
        let (color, width) = (COLORS[s.color].0, self.stroke(s.width));
        let begin = |shape| Some(Item { shape, color, width });
        let empty = Rect::span(p, p);
        // A selected item can be reshaped whatever the tool, so a new arrow is adjustable at once.
        if let Some(i) = s.selected
            && s.tool != Tool::Crop
            && let Some(h) = s.history.doc.items[i].handles().iter().position(|h| h.dist(p) <= slop * 1.6)
        {
            s.history.begin();
            s.drag = Some(Drag::Handle(i, h));
            return;
        }
        s.selected = None;
        s.draft = match s.tool {
            Tool::Select => {
                s.selected = s.history.doc.top_hit(p, slop);
                if let Some(i) = s.selected {
                    if double && matches!(s.history.doc.items[i].shape, Shape::Text { .. }) {
                        drop(guard);
                        return self.type_text(p, Some(i));
                    }
                    s.history.begin();
                    s.drag = Some(Drag::Move(i, p));
                }
                return;
            }
            Tool::Crop => {
                s.drag = Some(Drag::Crop(p, p));
                return;
            }
            Tool::Text => {
                let hit = s.history.doc.top_hit(p, slop);
                let index = hit.filter(|i| matches!(s.history.doc.items[*i].shape, Shape::Text { .. }));
                drop(guard);
                return self.type_text(p, index);
            }
            Tool::Counter => {
                let n = s.history.doc.next_counter();
                begin(Shape::Counter { at: p, n })
            }
            Tool::Arrow => begin(Shape::Arrow(p, p)),
            Tool::Line => begin(Shape::Line(p, p)),
            Tool::Rect => begin(Shape::Rect(empty)),
            Tool::Fill => begin(Shape::Fill(empty)),
            Tool::Ellipse => begin(Shape::Ellipse(empty)),
            Tool::Blur => begin(Shape::Blur(empty)),
            Tool::Pen => begin(Shape::Pen(vec![p])),
            Tool::Highlight => begin(Shape::Highlight(vec![p])),
        };
        s.drag = Some(Drag::Draw(p));
    }

    fn drag_to(&self, p: Pt, shift: bool) {
        let mut guard = self.ivars().state.borrow_mut();
        let s = &mut *guard;
        match s.drag {
            Some(Drag::Draw(a)) => {
                let b = if shift { constrain(s.tool, a, p) } else { p };
                match s.draft.as_mut().map(|d| &mut d.shape) {
                    Some(Shape::Arrow(_, e) | Shape::Line(_, e)) => *e = b,
                    Some(Shape::Rect(r) | Shape::Fill(r) | Shape::Ellipse(r) | Shape::Blur(r)) => *r = Rect::span(a, b),
                    Some(Shape::Pen(ps) | Shape::Highlight(ps)) => {
                        if shift {
                            ps.truncate(1);
                        }
                        ps.push(if shift { constrain(Tool::Line, a, p) } else { p });
                    }
                    Some(Shape::Counter { at, .. }) => *at = p,
                    _ => {}
                }
            }
            Some(Drag::Move(i, from)) => {
                s.history.doc.items[i].translate(p.x - from.x, p.y - from.y);
                s.drag = Some(Drag::Move(i, p));
            }
            Some(Drag::Handle(i, h)) => {
                let now = s.history.doc.items[i].drag_handle(h, p);
                s.drag = Some(Drag::Handle(i, now));
            }
            Some(Drag::Crop(a, _)) => s.drag = Some(Drag::Crop(a, p)),
            None => {}
        }
    }

    fn release(&self) {
        let mut guard = self.ivars().state.borrow_mut();
        let s = &mut *guard;
        match s.drag.take() {
            Some(Drag::Draw(_)) => {
                if let Some(item) = s.draft.take().filter(|i| !i.is_degenerate()) {
                    let reshapable = !item.handles().is_empty();
                    s.history.edit(|d| d.items.push(item));
                    s.selected = reshapable.then(|| s.history.doc.items.len() - 1);
                    s.dirty = true;
                }
            }
            Some(Drag::Move(..) | Drag::Handle(..)) => {
                s.dirty |= s.history.commit();
            }
            Some(Drag::Crop(a, b)) => {
                s.history.edit(|d| d.set_crop(Rect::span(a, b)));
                s.dirty = true;
            }
            None => {}
        }
    }

    fn key(&self, e: &NSEvent) -> bool {
        if e.modifierFlags().intersects(NSEventModifierFlags::Command | NSEventModifierFlags::Control) {
            return false;
        }
        let nudge = |dx: f64, dy: f64| {
            let k = if e.modifierFlags().contains(NSEventModifierFlags::Shift) { 10.0 } else { 1.0 };
            let k = k * self.ivars().shot.scale;
            restyle(&mut self.ivars().state.borrow_mut(), |i| i.translate(dx * k, dy * k));
        };
        match e.keyCode() {
            51 | 117 => {
                let mut s = self.ivars().state.borrow_mut();
                if let Some(i) = s.selected.take() {
                    s.history.edit(|d| drop(d.items.remove(i)));
                    s.dirty = true;
                }
            }
            53 | 36 => {
                self.ivars().state.borrow_mut().selected = None;
                self.set_tool(Tool::Select);
            }
            123 => nudge(-1.0, 0.0),
            124 => nudge(1.0, 0.0),
            125 => nudge(0.0, 1.0),
            126 => nudge(0.0, -1.0),
            _ => {
                let c = e.charactersIgnoringModifiers().and_then(|c| c.to_string().chars().next());
                let Some(c) = c else { return false };
                if let Some(t) = Tool::from_key(c) {
                    self.set_tool(t);
                } else if let Some(d) = c.to_digit(10).filter(|d| (1..=COLORS.len() as u32).contains(d)) {
                    self.set_color(d as usize - 1);
                } else {
                    return false;
                }
            }
        }
        true
    }

    fn step(&self, f: fn(&mut History) -> bool) {
        let mut s = self.ivars().state.borrow_mut();
        s.selected = None;
        s.drag = None;
        s.draft = None;
        if f(&mut s.history) {
            s.dirty = true;
        } else {
            NSBeep();
        }
        drop(s);
        self.setNeedsDisplay(true);
    }

    fn set_tool(&self, t: Tool) {
        self.commit_text();
        let mut s = self.ivars().state.borrow_mut();
        if s.tool != t {
            s.selected = None;
        }
        s.tool = t;
        drop(s);
        self.sync_toolbar();
        if let Some(w) = self.window() {
            w.invalidateCursorRectsForView(self);
            w.makeFirstResponder(Some(self));
        }
        self.setNeedsDisplay(true);
    }

    fn set_color(&self, i: usize) {
        self.commit_text();
        let mut s = self.ivars().state.borrow_mut();
        s.color = i;
        restyle(&mut s, |item| item.color = COLORS[i].0);
        drop(s);
        self.sync_toolbar();
        self.setNeedsDisplay(true);
    }

    fn sync_toolbar(&self) {
        let s = self.ivars().state.borrow();
        for (b, t) in self.ivars().tools.borrow().iter().zip(Tool::ALL) {
            let on = t == s.tool;
            let tint = if on { NSColor::controlAccentColor() } else { NSColor::labelColor() };
            b.setContentTintColor(Some(&tint));
            if let Some(l) = b.layer() {
                let fill = if on { 0.18 } else { 0.0 };
                l.setBackgroundColor(Some(&NSColor::controlAccentColor().colorWithAlphaComponent(fill).CGColor()));
            }
        }
        for (i, b) in self.ivars().swatches.borrow().iter().enumerate() {
            if let Some(l) = b.layer() {
                let on = i == s.color;
                l.setBorderWidth(if on { 3.0 } else { 1.0 });
                let edge = if on { NSColor::controlAccentColor() } else { NSColor::tertiaryLabelColor() };
                l.setBorderColor(Some(&edge.CGColor()));
            }
        }
    }

    fn type_text(&self, p: Pt, index: Option<usize>) {
        let mut guard = self.ivars().state.borrow_mut();
        let s = &mut *guard;
        let fit = self.fit(s);
        let (mut at, mut size, mut color) =
            (p, self.stroke(s.width) * 3.0 + 10.0 * self.ivars().shot.scale, COLORS[s.color].0);
        let mut text = String::new();
        if let Some(item) = index.and_then(|i| s.history.doc.items.get(i))
            && let Shape::Text { bounds, text: old, size: old_size } = &item.shape
        {
            (at, size, color, text) = (pt(bounds.x, bounds.y), *old_size, item.color, old.clone());
        } else {
            at.y -= size * 0.6;
        }
        let field = NSTextField::new(mtm());
        field.setFont(Some(&NSFont::boldSystemFontOfSize(size * fit.k)));
        field.setTextColor(Some(&rgb(color)));
        field.setStringValue(&ns(&text));
        field.setBordered(false);
        field.setDrawsBackground(false);
        field.setFocusRingType(NSFocusRingType::None);
        field.setMaximumNumberOfLines(1);
        if let Some(c) = field.cell() {
            c.setScrollable(true);
        }
        let m = render::measure(if text.is_empty() { "Text" } else { &text }, size);
        let o = fit.to_view(at);
        // The cell insets its text by two points.
        field.setFrame(rect(o.x - 2.0, o.y, m.width * fit.k + size * fit.k + 12.0, m.height * fit.k + 4.0));
        field.setPlaceholderString(Some(&ns("Text")));
        unsafe { field.setDelegate(Some(ProtocolObject::from_ref(self))) };
        s.selected = None;
        s.typing = Some(Typing { field: field.clone(), at, size, color, index });
        drop(guard);
        self.addSubview(&field);
        if let Some(w) = self.window() {
            w.makeFirstResponder(Some(&field));
        }
    }

    /// Ends text entry. Returns whether any was in progress.
    fn commit_text(&self) -> bool {
        // Taken first: removing the field sends "did end editing", which calls back in here.
        let Some(t) = self.ivars().state.borrow_mut().typing.take() else { return false };
        let text = t.field.stringValue().to_string();
        if let Some(w) = self.window() {
            w.makeFirstResponder(Some(self));
        }
        t.field.removeFromSuperview();
        let m = render::measure(&text, t.size);
        let shape = Shape::Text { bounds: Rect::new(t.at.x, t.at.y, m.width, m.height), text, size: t.size };
        let item = Item { shape, color: t.color, width: self.stroke(1) };
        let mut s = self.ivars().state.borrow_mut();
        let empty = item.is_degenerate();
        s.history.edit(|d| match t.index {
            Some(i) if empty => drop(d.items.remove(i)),
            Some(i) => d.items[i] = item,
            None if empty => {}
            None => d.items.push(item),
        });
        s.dirty |= !empty || t.index.is_some();
        drop(s);
        self.setNeedsDisplay(true);
        true
    }

    fn flatten(&self) -> Option<Rc<Shot>> {
        self.commit_text();
        let iv = self.ivars();
        let image = render::export(&iv.state.borrow().history.doc, &iv.shot.image);
        match image {
            Some(i) => {
                iv.state.borrow_mut().dirty = false;
                Some(Shot::new(i, iv.shot.scale))
            }
            None => {
                toast("Could not render the image");
                None
            }
        }
    }

    fn confirm_close(&self) -> bool {
        let alert = NSAlert::new(mtm());
        alert.setMessageText(&ns("Keep your annotations?"));
        alert.setInformativeText(&ns("They have not been copied or saved yet."));
        alert.addButtonWithTitle(&ns("Copy and Close"));
        alert.addButtonWithTitle(&ns("Cancel"));
        alert.addButtonWithTitle(&ns("Discard")).setHasDestructiveAction(true);
        let r = alert.runModal();
        if r == NSAlertFirstButtonReturn {
            let _: () = unsafe { msg_send![self, copy: None::<&AnyObject>] };
        }
        r != NSAlertSecondButtonReturn
    }

    fn build_toolbar(&self, width: f64) -> Retained<NSVisualEffectView> {
        let m = mtm();
        let bar = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(m), rect(0.0, 0.0, width, BAR));
        bar.setMaterial(NSVisualEffectMaterial::HeaderView);
        let button = |icon: &str, tip: &str, action: Sel, tag: usize, x: f64| {
            let b = unsafe { NSButton::buttonWithImage_target_action(&symbol(icon, tip), Some(self), Some(action), m) };
            b.setBordered(false);
            b.setToolTip(Some(&ns(tip)));
            b.setTag(tag as isize);
            b.setFrame(rect(x, (BAR - 30.0) / 2.0, 30.0, 30.0));
            b.setWantsLayer(true);
            if let Some(l) = b.layer() {
                l.setCornerRadius(7.0);
            }
            b
        };
        // Leaves room for the window's close and zoom buttons.
        let mut x = 84.0;
        for (i, t) in Tool::ALL.into_iter().enumerate() {
            let (icon, name, key) = t.info();
            let tip = format!("{name} ({})", key.to_ascii_uppercase());
            let b = button(icon, &tip, sel!(pickTool:), i, x);
            bar.addSubview(&b);
            self.ivars().tools.borrow_mut().push(b);
            x += 32.0;
        }
        x += 12.0;
        for (i, (c, name)) in COLORS.into_iter().enumerate() {
            let b = NSButton::initWithFrame(NSButton::alloc(m), rect(x, (BAR - 20.0) / 2.0, 20.0, 20.0));
            b.setBordered(false);
            b.setTitle(&ns(""));
            b.setToolTip(Some(&ns(&format!("{name} ({})", i + 1))));
            b.setAccessibilityLabel(Some(&ns(name)));
            b.setTag(i as isize);
            b.setWantsLayer(true);
            if let Some(l) = b.layer() {
                l.setCornerRadius(10.0);
                l.setBackgroundColor(Some(&rgb(c).CGColor()));
            }
            unsafe {
                b.setTarget(Some(self));
                b.setAction(Some(sel!(pickColor:)));
            }
            bar.addSubview(&b);
            self.ivars().swatches.borrow_mut().push(b);
            x += 25.0;
        }
        x += 12.0;
        let seg =
            NSSegmentedControl::initWithFrame(NSSegmentedControl::alloc(m), rect(x, (BAR - 24.0) / 2.0, 96.0, 24.0));
        seg.setSegmentCount(3);
        for (i, (_, l)) in WIDTHS.iter().enumerate() {
            seg.setLabel_forSegment(&ns(l), i as isize);
            seg.setWidth_forSegment(28.0, i as isize);
        }
        seg.setSelectedSegment(1);
        seg.setToolTip(Some(&ns("Line and text size")));
        unsafe {
            seg.setTarget(Some(self));
            seg.setAction(Some(sel!(pickWidth:)));
        }
        bar.addSubview(&seg);

        let mut x = width - 12.0;
        let text = |title: &str, tip: &str, action: Sel, w: f64, x: &mut f64| {
            let b = unsafe { NSButton::buttonWithTitle_target_action(&ns(title), Some(self), Some(action), m) };
            *x -= w;
            b.setFrame(rect(*x, (BAR - 30.0) / 2.0, w, 30.0));
            b.setToolTip(Some(&ns(tip)));
            b.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            bar.addSubview(&b);
            *x -= 4.0;
            b
        };
        let copy = text("Copy", "Copy (⌘C)", sel!(copy:), 72.0, &mut x);
        copy.setBezelColor(Some(&NSColor::controlAccentColor()));
        text("Save", "Save (⌘S)", sel!(saveDocument:), 72.0, &mut x);
        for (icon, tip, action) in
            [("arrow.uturn.forward", "Redo (⇧⌘Z)", sel!(redo:)), ("arrow.uturn.backward", "Undo (⌘Z)", sel!(undo:))]
        {
            x -= 32.0;
            let b = button(icon, tip, action, 0, x);
            b.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            bar.addSubview(&b);
        }
        self.sync_toolbar();
        bar
    }
}

const MIN_WIDTH: f64 = 960.0;

pub fn open(shot: Rc<Shot>) {
    let m = mtm();
    let screen = NSScreen::mainScreen(m).map(|s| s.visibleFrame()).unwrap_or(rect(0.0, 0.0, 1280.0, 800.0));
    let (w, h) = shot.size_pt();
    let w = (w + 48.0).clamp(MIN_WIDTH, (screen.size.width * 0.92).max(MIN_WIDTH));
    let h = (h + 48.0 + BAR).clamp(420.0, screen.size.height * 0.92);

    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::Miniaturizable
        | NSWindowStyleMask::Resizable
        | NSWindowStyleMask::FullSizeContentView;
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(m),
            rect(0.0, 0.0, w, h),
            style,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&ns(&shot.name));
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    window.setTitlebarAppearsTransparent(true);
    window.setContentMinSize(CGSize::new(MIN_WIDTH, 360.0));
    // A unified toolbar makes the title bar as tall as ours, which centres the window buttons in it.
    let spacer = NSToolbar::new(m);
    window.setToolbar(Some(&spacer));
    window.setToolbarStyle(NSWindowToolbarStyle::Unified);

    let root = NSView::initWithFrame(NSView::alloc(m), rect(0.0, 0.0, w, h));
    let canvas = Canvas::new(shot, rect(0.0, 0.0, w, h - BAR));
    let both = NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable;
    canvas.setAutoresizingMask(both);
    let bar = canvas.build_toolbar(w);
    bar.setFrameOrigin(CGPoint::new(0.0, h - BAR));
    bar.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMinYMargin);
    root.addSubview(&canvas);
    root.addSubview(&bar);
    window.setContentView(Some(&root));
    window.setContentSize(CGSize::new(w, h));
    window.setDelegate(Some(ProtocolObject::from_ref(&*canvas)));
    window.center();

    app::activate();
    window.makeKeyAndOrderFront(None);
    window.makeFirstResponder(Some(&canvas));
    WINDOWS.with_borrow_mut(|l| l.push(window));
}

/// Fills the newest editor with one of everything, for the demo mode used by CI.
pub fn demo() {
    let canvas = WINDOWS.with_borrow(|l| {
        let views = l.last()?.contentView()?.subviews();
        views.iter().find_map(|v| v.downcast::<Canvas>().ok())
    });
    let Some(c) = canvas else { return };
    let drag = |t: Tool, color: usize, pts: &[(f64, f64)]| {
        c.set_tool(t);
        c.set_color(color);
        c.press(pt(pts[0].0, pts[0].1), false);
        pts[1..].iter().for_each(|p| c.drag_to(pt(p.0, p.1), false));
        c.release();
        c.ivars().state.borrow_mut().selected = None;
    };
    drag(Tool::Rect, 4, &[(80.0, 80.0), (420.0, 220.0)]);
    drag(Tool::Ellipse, 3, &[(500.0, 80.0), (760.0, 220.0)]);
    drag(Tool::Blur, 0, &[(130.0, 92.0), (230.0, 108.0)]);
    drag(Tool::Highlight, 2, &[(80.0, 460.0), (250.0, 460.0), (520.0, 460.0)]);
    drag(Tool::Pen, 1, &[(820.0, 100.0), (880.0, 200.0), (940.0, 90.0), (1000.0, 210.0)]);
    drag(Tool::Counter, 0, &[(560.0, 340.0)]);
    drag(Tool::Counter, 2, &[(640.0, 340.0)]);
    c.set_color(0);
    c.type_text(pt(700.0, 460.0), None);
    if let Some(t) = &c.ivars().state.borrow().typing {
        t.field.setStringValue(&ns("Olá, ação!"));
    }
    c.commit_text();
    drag(Tool::Arrow, 0, &[(1000.0, 600.0), (700.0, 360.0)]);
    c.set_tool(Tool::Select);
    let last = c.ivars().state.borrow().history.doc.items.len() - 1;
    c.ivars().state.borrow_mut().selected = Some(last);
    c.setNeedsDisplay(true);
}

/// The flattened result of the newest editor, for the demo mode.
pub fn demo_export() -> Option<Rc<Shot>> {
    let window = WINDOWS.with_borrow(|l| l.last().cloned())?;
    let canvas = window.contentView()?.subviews().iter().find_map(|v| v.downcast::<Canvas>().ok())?;
    canvas.flatten()
}
