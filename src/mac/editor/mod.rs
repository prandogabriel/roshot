//! The editor window: this file is the canvas, `chrome` is the bars and panel around it.

mod chrome;

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_core_foundation::{CGPoint, CGSize};
use objc2_foundation::{NSAffineTransform, NSNotification, NSObjectProtocol, NSRect};

use super::hud::{self, report_save, toast};
use super::shot::{Shot, ns_image};
use super::util::*;
use super::{app, prefs, render, ui};
use crate::model::*;
use chrome::{Chrome, FOOT};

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
    backdrop: Option<Backdrop>,
    /// Screen points per point of the screenshot. None fits the window.
    zoom: Option<f64>,
    pan: (f64, f64),
}

/// Everything below the annotations, drawn once for what it depends on. Redraws are then plain copies.
struct Backdrop {
    size: (usize, usize),
    frame: Frame,
    crop: Option<Rect>,
    plain: bool,
    image: Retained<NSImage>,
}

struct Ivars {
    shot: Rc<Shot>,
    art: render::Art,
    state: RefCell<State>,
    chrome: OnceCell<Chrome>,
    panel_open: Cell<bool>,
    /// While the panel slides, the old backdrop is stretched instead of drawn again.
    sliding: Cell<bool>,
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
    #[name = "RoshotCanvas"]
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
                WINDOWS.with_borrow_mut(|l| l.retain(|w| !std::ptr::eq(&**w, &*me)));
                me.setDelegate(None);
                app::deactivate_if_idle();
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
            self.sync_zoom();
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
            self.sync();
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, e: &NSEvent) {
            if !self.key(e) {
                let _: () = unsafe { msg_send![super(self), keyDown: e] };
            }
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll(&self, e: &NSEvent) {
            let k = if e.hasPreciseScrollingDeltas() { 1.0 } else { 12.0 };
            if e.modifierFlags().contains(NSEventModifierFlags::Command) {
                self.zoom_by((e.scrollingDeltaY() * k * 0.01).exp());
            } else {
                self.commit_text();
                let mut s = self.ivars().state.borrow_mut();
                s.pan = (s.pan.0 + e.scrollingDeltaX() * k, s.pan.1 + e.scrollingDeltaY() * k);
                self.keep_in_view(&mut s);
                drop(s);
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(magnifyWithEvent:))]
        fn magnify(&self, e: &NSEvent) {
            self.zoom_by(1.0 + e.magnification());
        }

        #[unsafe(method(pickTool:))]
        fn pick_tool(&self, b: &NSButton) {
            let t = Tool::ALL[b.tag() as usize];
            // The crop button is a toggle.
            let again = t == Tool::Crop && self.ivars().state.borrow().tool == t;
            self.set_tool(if again { Tool::Select } else { t });
        }

        #[unsafe(method(togglePanel:))]
        fn toggle_panel(&self, _s: Option<&AnyObject>) {
            self.show_panel(!self.ivars().panel_open.get(), true);
        }

        #[unsafe(method(pickFill:))]
        fn pick_fill(&self, b: &NSButton) {
            self.choose_fill(b.tag());
        }

        #[unsafe(method(addPicture:))]
        fn add_picture(&self, _s: Option<&AnyObject>) {
            self.choose_picture();
        }

        #[unsafe(method(slide:))]
        fn slide(&self, c: &NSSlider) {
            self.slid(c);
        }

        #[unsafe(method(pickRatio:))]
        fn pick_ratio(&self, p: &NSPopUpButton) {
            let ratio = chrome::RATIOS[p.indexOfSelectedItem().max(0) as usize].1;
            self.reframe(|f| f.ratio = ratio);
        }

        #[unsafe(method(usePreset:))]
        fn use_preset(&self, i: &NSMenuItem) {
            if let Some((_, look)) = prefs::presets().get(i.tag() as usize) {
                self.apply_look(look);
            }
        }

        #[unsafe(method(usePrevious:))]
        fn use_previous(&self, _s: Option<&AnyObject>) {
            if let Some(look) = prefs::text(prefs::LAST_LOOK) {
                self.apply_look(&look);
            }
        }

        #[unsafe(method(startWith:))]
        fn start_with(&self, i: &NSMenuItem) {
            let name = usize::try_from(i.tag()).ok().and_then(|n| prefs::presets().get(n).map(|p| p.0.clone()));
            prefs::set_text(prefs::START_PRESET, &name.unwrap_or_default());
            self.sync();
        }

        #[unsafe(method(savePreset:))]
        fn save_preset(&self, _s: Option<&AnyObject>) {
            self.name_preset();
        }

        #[unsafe(method(deletePreset:))]
        fn delete_preset(&self, _s: Option<&AnyObject>) {
            self.remove_preset();
        }

        #[unsafe(method(showStyle:))]
        fn show_style(&self, b: &NSButton) {
            self.open_style(b);
        }

        #[unsafe(method(pickZoom:))]
        fn pick_zoom(&self, i: &NSMenuItem) {
            self.set_zoom((i.tag() > 0).then(|| i.tag() as f64 / 100.0));
        }

        #[unsafe(method(zoomIn:))]
        fn zoom_in(&self, _s: Option<&AnyObject>) {
            self.zoom_by(1.25);
        }

        #[unsafe(method(zoomOut:))]
        fn zoom_out(&self, _s: Option<&AnyObject>) {
            self.zoom_by(0.8);
        }

        #[unsafe(method(zoomToFit:))]
        fn zoom_to_fit(&self, _s: Option<&AnyObject>) {
            self.set_zoom(None);
        }

        #[unsafe(method(saveDocumentAs:))]
        fn save_as(&self, _s: Option<&AnyObject>) {
            self.ask_where_to_save();
        }

        #[unsafe(method(shareShot:))]
        fn share(&self, b: &NSButton) {
            self.open_share(b);
        }

        #[unsafe(method(pinShot:))]
        fn pin(&self, _s: Option<&AnyObject>) {
            if let Some(shot) = self.flatten() {
                hud::pin(&shot);
            }
        }

        #[unsafe(method(readText:))]
        fn read_text(&self, _s: Option<&AnyObject>) {
            self.commit_text();
            hud::copy_text_from(&self.ivars().shot);
        }

        #[unsafe(method(pickColor:))]
        fn pick_color(&self, b: &NSButton) {
            self.set_color(b.tag() as usize);
            self.close_style();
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
            self.sync();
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
            zoom: None,
            pan: (0.0, 0.0),
        };
        let ivars = Ivars {
            shot,
            state: RefCell::new(state),
            art: render::Art::default(),
            chrome: OnceCell::new(),
            panel_open: Cell::new(false),
            sliding: Cell::new(false),
            closing: Cell::new(false),
        };
        unsafe { msg_send![super(Self::alloc(mtm()).set_ivars(ivars)), initWithFrame: frame] }
    }

    /// Stroke width in image pixels, so lines look the same on Retina and standard shots.
    fn stroke(&self, i: usize) -> f64 {
        WIDTHS[i].0 * self.ivars().shot.scale
    }

    /// The part of the image space on show: with the background, or the bare image while cropping.
    fn shown(&self, s: &State) -> Rect {
        let doc = &s.history.doc;
        if s.tool == Tool::Crop { doc.full() } else { doc.frame.layout(doc.visible()).canvas }
    }

    fn fit(&self, s: &State) -> Fit {
        let (v, b) = (self.shown(s), self.bounds().size);
        let whole = ((b.width - 2.0 * PAD) / v.w)
            .min((b.height - 2.0 * PAD) / v.h)
            .min(1.0 / self.ivars().shot.scale)
            .max(0.001);
        let k = s.zoom.map_or(whole, |z| z / self.ivars().shot.scale);
        let x = ((b.width - v.w * k) / 2.0 + s.pan.0).round();
        let y = ((b.height - v.h * k) / 2.0 + s.pan.1).round();
        Fit { k, dx: x - v.x * k, dy: y - v.y * k }
    }

    /// Limits panning to where the picture is larger than the window.
    fn keep_in_view(&self, s: &mut State) {
        let (v, b, k) = (self.shown(s), self.bounds().size, self.fit(s).k);
        let slack = |have: f64, view: f64| ((have * k + 2.0 * PAD - view) / 2.0).max(0.0);
        let (x, y) = (slack(v.w, b.width), slack(v.h, b.height));
        s.pan = (s.pan.0.clamp(-x, x), s.pan.1.clamp(-y, y));
    }

    fn set_zoom(&self, z: Option<f64>) {
        self.commit_text();
        let mut s = self.ivars().state.borrow_mut();
        let before = s.zoom.unwrap_or(self.fit(&s).k * self.ivars().shot.scale);
        s.zoom = z.map(|z| z.clamp(0.1, 8.0));
        // Keep the middle of the view where it is.
        let grow = s.zoom.map_or(0.0, |z| z / before);
        s.pan = (s.pan.0 * grow, s.pan.1 * grow);
        self.keep_in_view(&mut s);
        drop(s);
        self.sync_zoom();
        self.setNeedsDisplay(true);
    }

    fn zoom_by(&self, k: f64) {
        let now = {
            let s = self.ivars().state.borrow();
            self.fit(&s).k * self.ivars().shot.scale
        };
        self.set_zoom(Some(now * k));
    }

    /// One undoable change to the background.
    fn reframe(&self, f: impl FnOnce(&mut Frame)) {
        self.commit_text();
        let mut s = self.ivars().state.borrow_mut();
        // The crop tool hides the background, so leave it to show the change.
        if s.tool == Tool::Crop {
            s.tool = Tool::Select;
        }
        s.history.edit(|d| f(&mut d.frame));
        s.dirty = true;
        prefs::set_text(prefs::LAST_LOOK, &s.history.doc.frame.encode());
        drop(s);
        self.sync();
    }

    fn image_point(&self, e: &NSEvent) -> Pt {
        let p = self.convertPoint_fromView(e.locationInWindow(), None);
        self.fit(&self.ivars().state.borrow()).to_image(p)
    }

    fn paint(&self) {
        let iv = self.ivars();
        let mut s = iv.state.borrow_mut();
        let fit = self.fit(&s);
        let v = self.shown(&s);
        let plain = s.tool == Tool::Crop;
        // Never more pixels than the screenshot has.
        let k = (fit.k * self.window().map_or(2.0, |w| w.backingScaleFactor())).min(1.0);
        let size = ((v.w * k).round() as usize, (v.h * k).round() as usize);
        let doc = &s.history.doc;
        let good = s.backdrop.as_ref().is_some_and(|b| {
            b.plain == plain
                && (plain || (b.frame == doc.frame && b.crop == doc.crop))
                && (b.size == size || iv.sliding.get())
        });
        if !good && let Some(image) = render::backdrop(doc, &iv.shot.image, &iv.art, plain, k) {
            let (frame, crop) = (doc.frame.clone(), doc.crop);
            s.backdrop = Some(Backdrop { size, frame, crop, plain, image: ns_image(&image, 1.0) });
        }
        let s = &*s;
        let doc = &s.history.doc;

        if ui::is_dark() { NSColor::colorWithWhite_alpha(0.11, 1.0) } else { NSColor::whiteColor() }.set();
        NSBezierPath::fillRect(self.bounds());
        let area = fit.rect(v);
        NSGraphicsContext::saveGraphicsState_class();
        let shadow = NSShadow::new();
        shadow.setShadowBlurRadius(10.0);
        shadow.setShadowOffset(CGSize::new(0.0, -2.0));
        shadow.setShadowColor(Some(&NSColor::colorWithWhite_alpha(0.0, 0.28)));
        shadow.set();
        if let Some(b) = &s.backdrop {
            render::draw_image(&b.image, Rect::new(area.origin.x, area.origin.y, area.size.width, area.size.height));
        }
        NSGraphicsContext::restoreGraphicsState_class();

        NSGraphicsContext::saveGraphicsState_class();
        NSBezierPath::clipRect(if plain { area } else { fit.rect(doc.crop.unwrap_or(v)) });
        let t = NSAffineTransform::transform();
        t.translateXBy_yBy(fit.dx, fit.dy);
        t.scaleBy(fit.k);
        t.concat();
        let skip = s.typing.as_ref().and_then(|t| t.index);
        render::draw_items(doc, &iv.shot.image, s.draft.as_ref(), skip);
        NSGraphicsContext::restoreGraphicsState_class();

        if plain {
            let r = match s.drag {
                Some(Drag::Crop(a, b)) => Rect::span(a, b).intersect(&v).unwrap_or(v),
                _ => doc.visible(),
            };
            self.paint_crop(area, fit.rect(r));
        }
        if let Some(item) = s.selected.and_then(|i| doc.items.get(i)) {
            let accent = NSColor::controlAccentColor();
            let handles = item.handles();
            if handles.is_empty() {
                accent.set();
                let path = ui::rounded(fit.rect(item.bounds().grow(item.width)), 4.0);
                path.setLineWidth(1.5);
                path.stroke();
            }
            for h in handles {
                let c = fit.to_view(h);
                let dot = ui::rounded(rect(c.x - 5.0, c.y - 5.0, 10.0, 10.0), 5.0);
                NSColor::whiteColor().set();
                dot.fill();
                accent.set();
                dot.setLineWidth(2.0);
                dot.stroke();
            }
        }
    }

    fn paint_crop(&self, all: NSRect, r: NSRect) {
        let shade = NSBezierPath::bezierPathWithRect(all);
        shade.appendBezierPathWithRect(r);
        shade.setWindingRule(NSWindingRule::EvenOdd);
        NSColor::colorWithWhite_alpha(0.0, 0.5).set();
        shade.fill();
        let (x, y, w, h) = (r.origin.x, r.origin.y, r.size.width, r.size.height);
        NSColor::colorWithWhite_alpha(1.0, 0.45).set();
        for i in 1..3 {
            let (a, b) = (w * i as f64 / 3.0, h * i as f64 / 3.0);
            NSBezierPath::fillRect(rect(x + a, y, 0.75, h));
            NSBezierPath::fillRect(rect(x, y + b, w, 0.75));
        }
        NSColor::whiteColor().set();
        let edge = NSBezierPath::bezierPathWithRect(r);
        edge.setLineWidth(1.0);
        edge.stroke();
        let (long, thick) = (18.0_f64.min(w / 2.0).min(h / 2.0), 3.0);
        for (cx, sx) in [(x, 1.0), (x + w, -1.0)] {
            for (cy, sy) in [(y, 1.0), (y + h, -1.0)] {
                let bar = |w: f64, h: f64| {
                    rect(
                        if sx > 0.0 { cx - thick } else { cx + thick - w },
                        if sy > 0.0 { cy - thick } else { cy + thick - h },
                        w,
                        h,
                    )
                };
                NSBezierPath::fillRect(bar(long, thick));
                NSBezierPath::fillRect(bar(thick, long));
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
                if c == 'g' {
                    self.show_panel(!self.ivars().panel_open.get(), true);
                } else if let Some(t) = Tool::from_key(c) {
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
        self.sync();
    }

    fn set_tool(&self, t: Tool) {
        self.commit_text();
        let mut s = self.ivars().state.borrow_mut();
        if s.tool != t {
            s.selected = None;
        }
        s.tool = t;
        drop(s);
        self.sync();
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
        self.sync();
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
        self.sync();
        true
    }

    fn flatten(&self) -> Option<Rc<Shot>> {
        self.commit_text();
        let iv = self.ivars();
        let image = render::export(&iv.state.borrow().history.doc, &iv.shot.image, &iv.art);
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
}

/// Space around the picture.
const PAD: f64 = 26.0;
const MIN_WIDTH: f64 = 780.0;

pub fn open(shot: Rc<Shot>) {
    let m = mtm();
    let screen = NSScreen::mainScreen(m).map(|s| s.visibleFrame()).unwrap_or(rect(0.0, 0.0, 1280.0, 800.0));
    let (w, h) = shot.size_pt();
    let w = (w + 2.0 * PAD).clamp(MIN_WIDTH, (screen.size.width * 0.92).max(MIN_WIDTH));
    // Tall enough for the whole background panel, where the screen allows it.
    let most = (screen.size.height * 0.92).max(460.0);
    let h = (h + 2.0 * PAD + BAR + FOOT).clamp(most.min(640.0), most);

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
    window.setContentMinSize(CGSize::new(MIN_WIDTH, 420.0));
    // A unified toolbar makes the title bar as tall as ours, which centres the window buttons in it.
    let spacer = NSToolbar::new(m);
    window.setToolbar(Some(&spacer));
    window.setToolbarStyle(NSWindowToolbarStyle::Unified);

    let root = ui::glass(rect(0.0, 0.0, w, h), NSVisualEffectMaterial::Sidebar);
    let canvas = Canvas::new(shot, rect(0.0, FOOT, w, h - BAR - FOOT));
    canvas.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    canvas.setClipsToBounds(true);
    root.addSubview(&canvas);
    canvas.build_chrome(&root);
    window.setContentView(Some(&root));
    window.setContentSize(CGSize::new(w, h));
    window.setDelegate(Some(ProtocolObject::from_ref(&*canvas)));
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
    window.center();

    canvas.start_with_preset();
    app::activate();
    window.makeKeyAndOrderFront(None);
    window.makeFirstResponder(Some(&canvas));
    WINDOWS.with_borrow_mut(|l| l.push(window));
}

fn newest() -> Option<Retained<Canvas>> {
    let window = WINDOWS.with_borrow(|l| l.last().cloned())?;
    window.contentView()?.subviews().iter().find_map(|v| v.downcast::<Canvas>().ok())
}

/// Fills the newest editor with one of everything, for the demo mode used by CI.
pub fn demo() {
    let Some(c) = newest() else { return };
    let drag = |t: Tool, color: usize, pts: &[(f64, f64)]| {
        c.set_tool(t);
        c.set_color(color);
        c.press(pt(pts[0].0, pts[0].1), false);
        pts[1..].iter().for_each(|p| c.drag_to(pt(p.0, p.1), false));
        c.release();
        c.ivars().state.borrow_mut().selected = None;
    };
    drag(Tool::Rect, 4, &[(80.0, 80.0), (420.0, 220.0)]);
    drag(Tool::Fill, 6, &[(440.0, 250.0), (520.0, 300.0)]);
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
    newest()?.flatten()
}

/// Opens the background panel with a fill, by its place in the panel, for the demo mode.
pub fn demo_background(fill: isize) {
    let Some(c) = newest() else { return };
    c.show_panel(true, false);
    c.choose_fill(fill);
}

/// Opens the colour and size popover, for the demo mode.
pub fn demo_style() {
    if let Some(c) = newest() {
        c.demo_style();
    }
}
