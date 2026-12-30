//! The selection screen: a frozen copy of each display that you drag on.
//! Everything is a Core Animation layer, so moving the selection never redraws the screenshot.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::*;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGImage, CGMutablePath, CGPath};
use objc2_foundation::{NSObjectProtocol, NSRect};
use objc2_quartz_core::*;

use super::capture::Frozen;
use super::shot::Shot;
use super::util::*;

pub enum Picked {
    Area { shot: Rc<Shot>, display: u32, rect: CGRect },
    Window(Retained<objc2_screen_capture_kit::SCWindow>),
}

type Done = Box<dyn FnOnce(Option<Picked>)>;

struct Session {
    panels: Vec<Retained<KeyPanel>>,
    done: Done,
}

thread_local! {
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
    static WINDOW_MODE: Cell<bool> = const { Cell::new(false) };
}

define_class!(
    /// A borderless panel that accepts the keyboard without activating the app.
    #[unsafe(super(NSPanel, NSWindow, NSResponder, objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OpenShotKeyPanel"]
    pub struct KeyPanel;

    impl KeyPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            true
        }
    }
);

impl KeyPanel {
    pub fn new(frame: NSRect, level: NSWindowLevel) -> Retained<Self> {
        let this = Self::alloc(mtm()).set_ivars(());
        let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        let this: Retained<Self> = unsafe {
            msg_send![super(this), initWithContentRect: frame, styleMask: style, backing: NSBackingStoreType::Buffered, defer: false]
        };
        unsafe { this.setReleasedWhenClosed(false) };
        this.setLevel(level);
        this.setOpaque(false);
        this.setBackgroundColor(Some(&NSColor::clearColor()));
        this.setHidesOnDeactivate(false);
        this.setAnimationBehavior(NSWindowAnimationBehavior::None);
        this.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        this
    }
}

struct Layers {
    dim: Retained<CAShapeLayer>,
    border: Retained<CAShapeLayer>,
    label: Retained<CALayer>,
    label_text: Retained<CATextLayer>,
    loupe: Retained<CALayer>,
    loupe_image: Retained<CALayer>,
}

struct Ivars {
    frozen: Frozen,
    layers: Layers,
    drag: Cell<Option<(CGPoint, CGPoint)>>,
    moving: Cell<bool>,
    cursor: Cell<Option<CGPoint>>,
    hovered: Cell<Option<usize>>,
}

define_class!(
    #[unsafe(super(NSView, NSResponder, objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OpenShotOverlayView"]
    #[ivars = Ivars]
    struct OverlayView;

    unsafe impl NSObjectProtocol for OverlayView {}

    impl OverlayView {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _e: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(resetCursorRects))]
        fn reset_cursor_rects(&self) {
            self.addCursorRect_cursor(self.bounds(), &cursor());
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _e: &NSEvent) {
            if let Some(w) = self.window() {
                w.makeKeyWindow();
            }
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _e: &NSEvent) {
            if self.ivars().drag.get().is_none() {
                self.ivars().cursor.set(None);
                self.update();
            }
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, e: &NSEvent) {
            self.ivars().cursor.set(Some(self.point(e)));
            cursor().set();
            self.update();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, e: &NSEvent) {
            let p = self.point(e);
            self.ivars().cursor.set(Some(p));
            if !WINDOW_MODE.get() {
                self.ivars().drag.set(Some((p, p)));
            }
            self.update();
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, e: &NSEvent) {
            let iv = self.ivars();
            let p = self.point(e);
            iv.cursor.set(Some(p));
            if let Some((mut a, b)) = iv.drag.get() {
                if iv.moving.get() {
                    a = CGPoint::new(a.x + p.x - b.x, a.y + p.y - b.y);
                }
                iv.drag.set(Some((a, p)));
            }
            self.update();
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _e: &NSEvent) {
            if WINDOW_MODE.get() {
                if let Some(i) = self.ivars().hovered.get() {
                    finish(Some(Picked::Window(self.ivars().frozen.windows[i].window.clone())));
                }
                return;
            }
            let picked = self.selection().filter(|r| r.size.width >= 3.0 && r.size.height >= 3.0);
            self.ivars().drag.set(None);
            self.ivars().moving.set(false);
            match picked.and_then(|r| Some((r, crop(&self.ivars().frozen, r)?))) {
                Some((rect, shot)) => {
                    let display = super::capture::display_id(&self.ivars().frozen.screen);
                    finish(Some(Picked::Area { shot, display, rect }));
                }
                None => self.update(),
            }
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, _e: &NSEvent) {
            finish(None);
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, e: &NSEvent) {
            match e.keyCode() {
                53 => finish(None),
                49 if self.ivars().drag.get().is_some() => self.ivars().moving.set(true),
                49 if !e.isARepeat() => {
                    WINDOW_MODE.set(!WINDOW_MODE.get());
                    cursor().set();
                    refresh_all();
                }
                _ => {}
            }
        }

        #[unsafe(method(keyUp:))]
        fn key_up(&self, e: &NSEvent) {
            if e.keyCode() == 49 {
                self.ivars().moving.set(false);
            }
        }
    }
);

fn cursor() -> Retained<NSCursor> {
    if WINDOW_MODE.get() { NSCursor::pointingHandCursor() } else { NSCursor::crosshairCursor() }
}

/// Crop using a rectangle in screen points with its origin at the bottom left.
pub fn crop(f: &Frozen, r: CGRect) -> Option<Rc<Shot>> {
    let s = f.scale;
    let height = CGImage::height(Some(&f.image)) as f64;
    let px = crate::model::Rect::new(
        r.origin.x * s,
        height - (r.origin.y + r.size.height) * s,
        r.size.width * s,
        r.size.height * s,
    );
    let px = rect(px.x.round(), px.y.round(), px.w.round(), px.h.round());
    Some(Shot::new(CGImage::with_image_in_rect(Some(&f.image), px)?, s))
}

const LOUPE: f64 = 116.0;
const LOUPE_POINTS: f64 = 14.5;

impl OverlayView {
    fn new(frozen: Frozen) -> Retained<Self> {
        let size = frozen.screen.frame().size;
        let bounds = rect(0.0, 0.0, size.width, size.height);
        let root = CALayer::new();
        let image: &AnyObject = frozen.image.as_ref();
        unsafe { root.setContents(Some(image)) };

        let dim = CAShapeLayer::new();
        dim.setFillColor(Some(&NSColor::colorWithWhite_alpha(0.0, 0.38).CGColor()));
        dim.setFillRule(unsafe { kCAFillRuleEvenOdd });
        let border = CAShapeLayer::new();
        border.setStrokeColor(Some(&NSColor::whiteColor().CGColor()));
        border.setFillColor(None);
        border.setLineWidth(1.0);

        let label = CALayer::new();
        label.setBackgroundColor(Some(&NSColor::colorWithWhite_alpha(0.08, 0.86).CGColor()));
        label.setCornerRadius(6.0);
        let label_text = CATextLayer::new();
        let font = NSFont::monospacedDigitSystemFontOfSize_weight(12.0, unsafe { NSFontWeightMedium });
        unsafe {
            {
                let _: () = msg_send![&label_text, setFont: &*font];
            }
        };
        label_text.setFontSize(12.0);
        label_text.setForegroundColor(Some(&NSColor::whiteColor().CGColor()));
        label_text.setAlignmentMode(unsafe { kCAAlignmentCenter });
        label_text.setContentsScale(frozen.scale);
        label.addSublayer(&label_text);

        let loupe = CALayer::new();
        loupe.setFrame(rect(0.0, 0.0, LOUPE, LOUPE));
        loupe.setShadowOpacity(0.45);
        loupe.setShadowRadius(8.0);
        loupe.setShadowOffset(CGSize::new(0.0, -2.0));
        let loupe_image = CALayer::new();
        loupe_image.setFrame(rect(0.0, 0.0, LOUPE, LOUPE));
        loupe_image.setCornerRadius(LOUPE / 2.0);
        loupe_image.setMasksToBounds(true);
        loupe_image.setBorderWidth(2.0);
        loupe_image.setBorderColor(Some(&NSColor::whiteColor().CGColor()));
        loupe_image.setBackgroundColor(Some(&NSColor::blackColor().CGColor()));
        loupe_image.setMagnificationFilter(unsafe { kCAFilterNearest });
        unsafe { loupe_image.setContents(Some(image)) };
        loupe.addSublayer(&loupe_image);
        let mid = LOUPE / 2.0;
        for r in [rect(mid - 0.5, 0.0, 1.0, LOUPE), rect(0.0, mid - 0.5, LOUPE, 1.0)] {
            let line = CALayer::new();
            line.setFrame(r);
            line.setBackgroundColor(Some(&rgba([0.04, 0.52, 1.0], 0.75).CGColor()));
            loupe_image.addSublayer(&line);
        }

        root.addSublayer(&dim);
        root.addSublayer(&border);
        root.addSublayer(&loupe);
        root.addSublayer(&label);

        let this = Self::alloc(mtm()).set_ivars(Ivars {
            frozen,
            layers: Layers { dim, border, label, label_text, loupe, loupe_image },
            drag: Cell::new(None),
            moving: Cell::new(false),
            cursor: Cell::new(None),
            hovered: Cell::new(None),
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: bounds] };
        this.setLayer(Some(&root));
        this.setWantsLayer(true);
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                bounds,
                NSTrackingAreaOptions::MouseMoved
                    | NSTrackingAreaOptions::MouseEnteredAndExited
                    | NSTrackingAreaOptions::ActiveAlways,
                Some(&this),
                None,
            )
        };
        this.addTrackingArea(&area);
        this
    }

    fn point(&self, e: &NSEvent) -> CGPoint {
        let p = self.convertPoint_fromView(e.locationInWindow(), None);
        let size = self.bounds().size;
        CGPoint::new(p.x.clamp(0.0, size.width), p.y.clamp(0.0, size.height))
    }

    /// The dragged rectangle, aligned to whole pixels.
    fn selection(&self) -> Option<CGRect> {
        let (a, b) = self.ivars().drag.get()?;
        let s = self.ivars().frozen.scale;
        let snap = |v: f64| (v * s).round() / s;
        let (x, y) = (snap(a.x.min(b.x)), snap(a.y.min(b.y)));
        Some(rect(x, y, snap(a.x.max(b.x)) - x, snap(a.y.max(b.y)) - y))
    }

    fn update(&self) {
        let iv = self.ivars();
        let l = &iv.layers;
        let bounds = self.bounds();
        let cursor = iv.cursor.get();
        let window_mode = WINDOW_MODE.get();

        iv.hovered.set(cursor.filter(|_| window_mode).and_then(|c| {
            iv.frozen.windows.iter().position(|w| {
                let (o, s) = (w.rect.origin, w.rect.size);
                c.x >= o.x && c.x < o.x + s.width && c.y >= o.y && c.y < o.y + s.height
            })
        }));
        let hole = if window_mode {
            iv.hovered.get().map(|i| iv.frozen.windows[i].rect)
        } else {
            self.selection().filter(|r| r.size.width > 0.0 && r.size.height > 0.0)
        };

        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let path = CGMutablePath::new();
        unsafe {
            CGMutablePath::add_rect(Some(&path), std::ptr::null(), bounds);
            if let Some(h) = hole {
                CGMutablePath::add_rect(Some(&path), std::ptr::null(), h);
            }
        }
        l.dim.setPath(Some(&path));
        l.border.setPath(hole.map(|h| unsafe { CGPath::with_rect(h, std::ptr::null()) }).as_deref());
        l.border.setLineWidth(if window_mode { 3.0 } else { 1.0 });
        let edge = if window_mode { rgb([0.04, 0.52, 1.0]) } else { NSColor::whiteColor() };
        l.border.setStrokeColor(Some(&edge.CGColor()));

        // The loupe helps with aiming, so it stays out of window mode.
        l.loupe.setHidden(cursor.is_none() || window_mode);
        let mut loupe_at = None;
        if let Some(c) = cursor.filter(|_| !window_mode) {
            let gap = 22.0;
            let x = if c.x + gap + LOUPE > bounds.size.width { c.x - gap - LOUPE } else { c.x + gap };
            let y = if c.y - gap - LOUPE - 30.0 < 0.0 { c.y + gap + 30.0 } else { c.y - gap - LOUPE };
            l.loupe.setFrame(rect(x, y, LOUPE, LOUPE));
            loupe_at = Some((x, y));
            let (w, h) = (LOUPE_POINTS / bounds.size.width, LOUPE_POINTS / bounds.size.height);
            l.loupe_image.setContentsRect(rect(
                c.x / bounds.size.width - w / 2.0,
                c.y / bounds.size.height - h / 2.0,
                w,
                h,
            ));
        }

        let s = iv.frozen.scale;
        let text = match (hole, cursor) {
            (Some(_), _) if window_mode => iv.hovered.get().map(|i| iv.frozen.windows[i].title.clone()),
            (Some(h), _) => Some(format!("{:.0} × {:.0}", h.size.width * s, h.size.height * s)),
            (None, Some(_)) if window_mode => Some("Point at a window  ·  Space for area".into()),
            (None, Some(_)) => Some("Drag to select  ·  Space for windows".into()),
            _ => None,
        };
        l.label.setHidden(text.is_none());
        if let Some(text) = text {
            let w = text.chars().count() as f64 * 7.2 + 18.0;
            let (x, y) = match (loupe_at, hole) {
                (Some((x, y)), _) => (x + LOUPE / 2.0 - w / 2.0, y - 30.0),
                (None, Some(h)) => (h.origin.x + h.size.width / 2.0 - w / 2.0, h.origin.y + h.size.height / 2.0 - 11.0),
                _ => {
                    let c = cursor.unwrap_or_default();
                    (c.x - w / 2.0, c.y - 48.0)
                }
            };
            let x = x.clamp(6.0, (bounds.size.width - w - 6.0).max(6.0));
            let y = y.clamp(6.0, bounds.size.height - 28.0);
            l.label.setFrame(rect(x.round(), y.round(), w, 22.0));
            l.label_text.setFrame(rect(0.0, 2.0, w, 17.0));
            unsafe { l.label_text.setString(Some(ns(&text).as_ref())) };
        }
        CATransaction::commit();
    }
}

fn views() -> Vec<Retained<OverlayView>> {
    SESSION.with_borrow(|s| {
        s.iter().flat_map(|s| &s.panels).filter_map(|p| p.contentView()?.downcast::<OverlayView>().ok()).collect()
    })
}

fn refresh_all() {
    for v in views() {
        if let Some(w) = v.window() {
            w.invalidateCursorRectsForView(&v);
        }
        v.update();
    }
}

pub fn is_open() -> bool {
    SESSION.with_borrow(|s| s.is_some())
}

pub fn open(frozen: Vec<Frozen>, window_mode: bool, done: impl FnOnce(Option<Picked>) + 'static) {
    if is_open() {
        return;
    }
    WINDOW_MODE.set(window_mode);
    let mouse = NSEvent::mouseLocation();
    let mut panels = vec![];
    for f in frozen {
        let frame = f.screen.frame();
        let panel = KeyPanel::new(frame, NSScreenSaverWindowLevel);
        let view = OverlayView::new(f);
        let (x, y) = (mouse.x - frame.origin.x, mouse.y - frame.origin.y);
        let here = x >= 0.0 && y >= 0.0 && x < frame.size.width && y < frame.size.height;
        if here {
            view.ivars().cursor.set(Some(CGPoint::new(x, y)));
        }
        panel.setAcceptsMouseMovedEvents(true);
        panel.setContentView(Some(&view));
        panel.makeFirstResponder(Some(&view));
        panels.push((panel, here));
    }
    SESSION.set(Some(Session { panels: panels.iter().map(|(p, _)| p.clone()).collect(), done: Box::new(done) }));
    refresh_all();
    for (panel, _) in &panels {
        panel.orderFrontRegardless();
    }
    if let Some((panel, _)) = panels.iter().find(|(_, here)| *here).or(panels.first()) {
        panel.makeKeyWindow();
    }
    cursor().set();
}

fn finish(picked: Option<Picked>) {
    let Some(session) = SESSION.take() else { return };
    for p in &session.panels {
        p.orderOut(None);
    }
    NSCursor::arrowCursor().set();
    // The panels own the view whose event handler we are in, so let it return before they go.
    on_main(move || {
        let Session { panels, done } = session;
        done(picked);
        drop(panels);
    });
}

/// Drives the overlay without a mouse, for the demo mode used by CI.
pub fn demo(a: CGPoint, b: CGPoint) {
    if let Some(v) = views().first() {
        v.ivars().drag.set((!WINDOW_MODE.get()).then_some((a, b)));
        v.ivars().cursor.set(Some(b));
        v.update();
    }
}

pub fn demo_close() {
    finish(None);
}
