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
use objc2_foundation::{NSCopying, NSDictionary, NSObjectProtocol, NSRect};
use objc2_quartz_core::*;

use super::capture::Frozen;
use super::shot::Shot;
use super::ui;
use super::util::*;
use crate::aim;
use crate::model::{Rect, pt};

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
    static KEYS: Cell<Keys> = const { Cell::new(Keys { stale: Mods::NONE, held: Mods::NONE }) };
}

#[derive(Clone, Copy)]
struct Mods {
    shift: bool,
    option: bool,
}

impl Mods {
    const NONE: Self = Self { shift: false, option: false };

    fn of(flags: NSEventModifierFlags) -> Self {
        Self {
            shift: flags.contains(NSEventModifierFlags::Shift),
            option: flags.contains(NSEventModifierFlags::Option),
        }
    }
}

/// The shortcut that opens the overlay has Shift and Option in it. Keys still down from it are `stale` and
/// count only once they have been let go and pressed again.
#[derive(Clone, Copy)]
struct Keys {
    stale: Mods,
    held: Mods,
}

fn note_keys(e: &NSEvent) {
    let now = Mods::of(e.modifierFlags());
    let old = KEYS.get().stale;
    let stale = Mods { shift: old.shift && now.shift, option: old.option && now.option };
    let held = Mods { shift: now.shift && !stale.shift, option: now.option && !stale.option };
    KEYS.set(Keys { stale, held });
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
    /// Edge of the selection, or of the window under the pointer.
    border: Retained<CAShapeLayer>,
    /// The corners, and a dark rim that shows them on white.
    handles: Retained<CAShapeLayer>,
    rim: Retained<CAShapeLayer>,
    guides: [Retained<CALayer>; 2],
    size: Pill,
    app: Pill,
    app_icon: Retained<CALayer>,
    /// Key hints for areas and for windows.
    hints: [(Retained<CALayer>, CGSize); 2],
    loupe: Retained<CALayer>,
    loupe_image: Retained<CALayer>,
}

/// A dark rounded label.
struct Pill {
    layer: Retained<CALayer>,
    text: Retained<CATextLayer>,
    font: Retained<NSFont>,
}

struct Ivars {
    frozen: Frozen,
    layers: Layers,
    drag: Cell<Option<(CGPoint, CGPoint)>>,
    moving: Cell<bool>,
    cursor: Cell<Option<CGPoint>>,
    hovered: Cell<Option<usize>>,
    /// The window whose name and icon are in the pill.
    named: Cell<Option<usize>>,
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
            note_keys(e);
            let p = self.point(e);
            self.ivars().cursor.set(Some(p));
            if !WINDOW_MODE.get() {
                self.ivars().drag.set(Some((p, p)));
            }
            self.update();
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, e: &NSEvent) {
            note_keys(e);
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

        #[unsafe(method(flagsChanged:))]
        fn flags_changed(&self, e: &NSEvent) {
            note_keys(e);
            if self.ivars().drag.get().is_some() {
                self.update();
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

        let scale = frozen.scale;
        let dim = CAShapeLayer::new();
        dim.setFillRule(unsafe { kCAFillRuleEvenOdd });
        let border = CAShapeLayer::new();
        border.setFillColor(None);
        let handles = CAShapeLayer::new();
        handles.setFillColor(None);
        handles.setStrokeColor(Some(&NSColor::whiteColor().CGColor()));
        handles.setLineWidth(3.0);
        let rim = CAShapeLayer::new();
        rim.setFillColor(None);
        rim.setStrokeColor(Some(&grey(0.0, 0.4).CGColor()));
        rim.setLineWidth(4.5);
        rim.setLineCap(unsafe { kCALineCapSquare });

        // White with a dark edge, to show on any picture.
        let guides = [(1.0, size.height), (size.width, 1.0)].map(|(w, h)| {
            let line = CALayer::new();
            line.setFrame(rect(0.0, 0.0, w, h));
            line.setBackgroundColor(Some(&grey(1.0, 0.75).CGColor()));
            let edge = CALayer::new();
            let (dx, dy) = if w == 1.0 { (1.0, 0.0) } else { (0.0, -1.0) };
            edge.setFrame(rect(dx, dy, w, h));
            edge.setBackgroundColor(Some(&grey(0.0, 0.22).CGColor()));
            line.addSublayer(&edge);
            line
        });

        let size_pill = Pill::new(12.0, true, scale);
        let app = Pill::new(13.0, false, scale);
        let app_icon = CALayer::new();
        app_icon.setFrame(rect(8.0, (APP_PILL - APP_ICON) / 2.0, APP_ICON, APP_ICON));
        app_icon.setContentsGravity(unsafe { kCAGravityResizeAspect });
        app.layer.addSublayer(&app_icon);
        let hints = [
            hint(&[("Drag", "to select"), ("Space", "windows"), ("Esc", "cancel")], scale),
            hint(&[("Click", "to capture"), ("Space", "area"), ("Esc", "cancel")], scale),
        ];

        let loupe = CALayer::new();
        loupe.setFrame(rect(0.0, 0.0, LOUPE, LOUPE));
        loupe.setShadowOpacity(0.45);
        loupe.setShadowRadius(8.0);
        loupe.setShadowOffset(CGSize::new(0.0, -2.0));
        // With a path, the shadow is not worked out again each time the picture inside moves.
        let disc = unsafe { CGPath::with_ellipse_in_rect(rect(0.0, 0.0, LOUPE, LOUPE), std::ptr::null()) };
        loupe.setShadowPath(Some(&disc));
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
            line.setBackgroundColor(Some(&accent(0.75).CGColor()));
            loupe_image.addSublayer(&line);
        }

        root.addSublayer(&dim);
        root.addSublayer(&border);
        root.addSublayer(&rim);
        root.addSublayer(&handles);
        for g in &guides {
            root.addSublayer(g);
        }
        for (h, _) in &hints {
            root.addSublayer(h);
        }
        root.addSublayer(&loupe);
        root.addSublayer(&size_pill.layer);
        root.addSublayer(&app.layer);

        let this = Self::alloc(mtm()).set_ivars(Ivars {
            frozen,
            layers: Layers {
                dim,
                border,
                handles,
                rim,
                guides,
                size: size_pill,
                app,
                app_icon,
                hints,
                loupe,
                loupe_image,
            },
            drag: Cell::new(None),
            moving: Cell::new(false),
            cursor: Cell::new(None),
            hovered: Cell::new(None),
            named: Cell::new(None),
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
        let snap = |p: CGPoint| pt((p.x * s).round() / s, (p.y * s).round() / s);
        let held = KEYS.get().held;
        let size = self.bounds().size;
        Some(cg(aim::selection(snap(a), snap(b), held.shift, held.option, (size.width, size.height))))
    }

    fn update(&self) {
        let iv = self.ivars();
        let l = &iv.layers;
        let bounds = self.bounds();
        let screen = (bounds.size.width, bounds.size.height);
        let cursor = iv.cursor.get();
        let window_mode = WINDOW_MODE.get();
        let dragging = iv.drag.get().is_some();

        iv.hovered.set(cursor.filter(|_| window_mode).and_then(|c| {
            iv.frozen.windows.iter().position(|w| {
                let (o, s) = (w.rect.origin, w.rect.size);
                c.x >= o.x && c.x < o.x + s.width && c.y >= o.y && c.y < o.y + s.height
            })
        }));
        let area = self.selection().filter(|r| !window_mode && r.size.width > 0.0 && r.size.height > 0.0);
        let window = iv.hovered.get().map(|i| iv.frozen.windows[i].rect);

        CATransaction::begin();
        CATransaction::setDisableActions(true);

        // Dimmed less while aiming, so the screen can still be read.
        let shade = if area.is_some() || window_mode { 0.42 } else { 0.24 };
        l.dim.setFillColor(Some(&grey(0.0, shade).CGColor()));
        let path = CGMutablePath::new();
        unsafe { CGMutablePath::add_rect(Some(&path), std::ptr::null(), bounds) };
        if let Some(r) = area {
            unsafe { CGMutablePath::add_rect(Some(&path), std::ptr::null(), r) };
        }
        if let Some(r) = window {
            unsafe { CGMutablePath::add_rounded_rect(Some(&path), std::ptr::null(), r, WINDOW_RADIUS, WINDOW_RADIUS) };
        }
        l.dim.setPath(Some(&path));

        // Drawn just outside the edge, so it stays sharp and never hides what will be captured.
        l.border.setHidden(area.is_none() && window.is_none());
        if let Some(r) = area {
            let edge = unsafe { CGPath::with_rect(ui::inset(r, -0.5), std::ptr::null()) };
            l.border.setPath(Some(&edge));
            l.border.setLineWidth(1.0);
            l.border.setStrokeColor(Some(&NSColor::whiteColor().CGColor()));
            l.border.setFillColor(None);
        } else if let Some(r) = window {
            let radius = WINDOW_RADIUS + 1.5;
            let edge = unsafe { CGPath::with_rounded_rect(ui::inset(r, -1.5), radius, radius, std::ptr::null()) };
            l.border.setPath(Some(&edge));
            l.border.setLineWidth(3.0);
            l.border.setStrokeColor(Some(&accent(1.0).CGColor()));
            l.border.setFillColor(Some(&accent(0.2).CGColor()));
        }

        let roomy = area.filter(|r| r.size.width >= 30.0 && r.size.height >= 30.0);
        l.handles.setHidden(roomy.is_none());
        l.rim.setHidden(roomy.is_none());
        if let Some(r) = roomy {
            let path = brackets(ui::inset(r, -1.5));
            l.rim.setPath(Some(&path));
            l.handles.setPath(Some(&path));
        }

        let aiming = cursor.filter(|_| !window_mode && !dragging);
        let s = iv.frozen.scale;
        for (i, g) in l.guides.iter().enumerate() {
            g.setHidden(aiming.is_none());
            if let Some(c) = aiming {
                let (x, y) = ((c.x * s).floor() / s, (c.y * s).floor() / s);
                g.setFrame(if i == 0 { rect(x, 0.0, 1.0, screen.1) } else { rect(0.0, y, screen.0, 1.0) });
            }
        }

        // The loupe helps with aiming, so it stays out of window mode.
        let loupe = cursor.filter(|_| !window_mode).map(|c| {
            let from = iv.drag.get().map(|(a, _)| pt(a.x, a.y));
            let at = aim::loupe(pt(c.x, c.y), from, LOUPE, screen);
            let (w, h) = (LOUPE_POINTS / screen.0, LOUPE_POINTS / screen.1);
            l.loupe.setFrame(cg(at));
            l.loupe_image.setContentsRect(rect(c.x / screen.0 - w / 2.0, c.y / screen.1 - h / 2.0, w, h));
            at
        });
        l.loupe.setHidden(loupe.is_none());

        l.size.layer.setHidden(area.is_none());
        if let Some(r) = area {
            let text = format!("{:.0} × {:.0}", r.size.width * s, r.size.height * s);
            let w = l.size.fill(&text, 9.0, 9.0, SIZE_PILL);
            let (o, z) = (r.origin, r.size);
            let at = aim::label(Rect::new(o.x, o.y, z.width, z.height), (w, SIZE_PILL), loupe, screen);
            l.size.layer.setFrame(rect(at.x.round(), at.y.round(), w, SIZE_PILL));
        }

        self.show_app();
        self.show_hint(loupe);
        CATransaction::commit();
    }

    /// The icon and name in the middle of the window under the pointer.
    fn show_app(&self) {
        let iv = self.ivars();
        let l = &iv.layers;
        let target = iv.hovered.get().map(|i| (i, &iv.frozen.windows[i]));
        l.app.layer.setHidden(target.is_none());
        let Some((i, target)) = target else { return };
        if iv.named.replace(Some(i)) != Some(i) {
            let icon = app_icon(target, iv.frozen.scale);
            let left = if icon.is_some() { 8.0 + APP_ICON + 7.0 } else { 14.0 };
            unsafe { l.app_icon.setContents(icon.as_deref()) };
            let name = if target.title.is_empty() { "Window" } else { &target.title };
            let w = l.app.fill(name, left, 14.0, APP_PILL);
            l.app.layer.setBounds(rect(0.0, 0.0, w, APP_PILL));
        }
        // Centred on the part that is on this screen.
        let size = self.bounds().size;
        let r = target.rect;
        let (x0, x1) = (r.origin.x.max(0.0), (r.origin.x + r.size.width).min(size.width));
        let (y0, y1) = (r.origin.y.max(0.0), (r.origin.y + r.size.height).min(size.height));
        let w = l.app.layer.bounds().size.width;
        let at = Rect::new((x0 + x1 - w) / 2.0, (y0 + y1 - APP_PILL) / 2.0, w, APP_PILL);
        let at = aim::keep_on(at, (size.width, size.height));
        l.app.layer.setFrame(rect(at.x.round(), at.y.round(), w, APP_PILL));
    }

    /// The key hints, above the Dock or, when the pointer is there, below the menu bar.
    fn show_hint(&self, loupe: Option<Rect>) {
        let iv = self.ivars();
        let cursor = iv.cursor.get().filter(|_| iv.drag.get().is_none());
        let mode = WINDOW_MODE.get() as usize;
        for (i, (layer, size)) in iv.layers.hints.iter().enumerate() {
            let Some(c) = cursor.filter(|_| i == mode) else {
                layer.setHidden(true);
                continue;
            };
            let (full, free) = (iv.frozen.screen.frame(), iv.frozen.screen.visibleFrame());
            let bottom = free.origin.y - full.origin.y + 28.0;
            let top = free.origin.y - full.origin.y + free.size.height - 28.0 - size.height;
            let x = ((full.size.width - size.width) / 2.0).round();
            let at = Rect::new(x, bottom, size.width, size.height);
            let busy = at.grow(40.0).contains(pt(c.x, c.y)) || loupe.is_some_and(|l| l.intersect(&at).is_some());
            layer.setFrame(rect(x, if busy { top } else { bottom }.round(), size.width, size.height));
            layer.setHidden(false);
        }
    }
}

const SIZE_PILL: f64 = 24.0;
const APP_PILL: f64 = 40.0;
const APP_ICON: f64 = 26.0;
/// Close to what macOS uses. The system does not tell the radius of another app's window.
const WINDOW_RADIUS: f64 = 10.0;

fn grey(white: f64, alpha: f64) -> Retained<NSColor> {
    NSColor::colorWithWhite_alpha(white, alpha)
}

fn accent(alpha: f64) -> Retained<NSColor> {
    NSColor::controlAccentColor().colorWithAlphaComponent(alpha)
}

/// An L at each corner of `r`.
fn brackets(r: CGRect) -> objc2_core_foundation::CFRetained<CGMutablePath> {
    const ARM: f64 = 11.0;
    let path = CGMutablePath::new();
    let (x0, y0) = (r.origin.x, r.origin.y);
    let (x1, y1) = (x0 + r.size.width, y0 + r.size.height);
    for (x, y, dx, dy) in [(x0, y0, ARM, ARM), (x1, y0, -ARM, ARM), (x1, y1, -ARM, -ARM), (x0, y1, ARM, -ARM)] {
        unsafe {
            CGMutablePath::move_to_point(Some(&path), std::ptr::null(), x + dx, y);
            CGMutablePath::add_line_to_point(Some(&path), std::ptr::null(), x, y);
            CGMutablePath::add_line_to_point(Some(&path), std::ptr::null(), x, y + dy);
        }
    }
    path
}

fn app_icon(target: &super::capture::Target, scale: f64) -> Option<Retained<AnyObject>> {
    let pid = unsafe { target.window.owningApplication()?.processID() };
    let icon = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?.icon()?.copy();
    icon.setSize(CGSize::new(APP_ICON, APP_ICON));
    Some(icon.layerContentsForContentsScale(scale))
}

fn text_layer(font: &NSFont, color: &NSColor, scale: f64) -> Retained<CATextLayer> {
    let t = CATextLayer::new();
    // NSFont is toll-free bridged to the CTFont this expects.
    let _: () = unsafe { msg_send![&t, setFont: font] };
    t.setFontSize(font.pointSize());
    t.setForegroundColor(Some(&color.CGColor()));
    t.setContentsScale(scale);
    t
}

/// Sets the text and centres it in a row of height `h`, starting at `x`. Returns its width.
fn set_text(t: &CATextLayer, font: &NSFont, text: &str, x: f64, h: f64) -> f64 {
    let text = ns(text);
    let font: &AnyObject = font;
    let attributes = unsafe { NSDictionary::from_slices(&[NSFontAttributeName], &[font]) };
    let size = unsafe { text.sizeWithAttributes(Some(&attributes)) };
    let (w, th) = (size.width.ceil(), size.height.ceil());
    // A little wider than measured, so rounding never cuts the last letter.
    t.setFrame(rect(x, ((h - th) / 2.0).round(), w + 2.0, th));
    unsafe { t.setString(Some(&text)) };
    w
}

/// The dark background shared by everything that floats over the screenshot.
fn plate(radius: f64) -> Retained<CALayer> {
    let l = CALayer::new();
    l.setBackgroundColor(Some(&grey(0.11, 0.9).CGColor()));
    l.setCornerRadius(radius);
    l.setBorderWidth(0.5);
    l.setBorderColor(Some(&grey(1.0, 0.24).CGColor()));
    l.setShadowOpacity(0.28);
    l.setShadowRadius(6.0);
    l.setShadowOffset(CGSize::new(0.0, -2.0));
    l
}

impl Pill {
    fn new(size: f64, digits: bool, scale: f64) -> Self {
        let weight = unsafe { NSFontWeightMedium };
        let font = if digits {
            NSFont::monospacedDigitSystemFontOfSize_weight(size, weight)
        } else {
            NSFont::systemFontOfSize_weight(size, weight)
        };
        let layer = plate(if digits { 7.0 } else { APP_PILL / 2.0 });
        let text = text_layer(&font, &NSColor::whiteColor(), scale);
        layer.addSublayer(&text);
        Self { layer, text, font }
    }

    /// Sets the text and returns the width the pill needs.
    fn fill(&self, text: &str, left: f64, right: f64, h: f64) -> f64 {
        left + set_text(&self.text, &self.font, text, left, h) + right
    }
}

/// A row of keys, each drawn as a keycap, with what they do.
fn hint(items: &[(&str, &str)], scale: f64) -> (Retained<CALayer>, CGSize) {
    const H: f64 = 36.0;
    const CAP: f64 = 22.0;
    let bar = plate(12.0);
    let (key_font, font) = unsafe {
        (
            NSFont::systemFontOfSize_weight(11.5, NSFontWeightSemibold),
            NSFont::systemFontOfSize_weight(12.5, NSFontWeightRegular),
        )
    };
    let mut x = 7.0;
    for (key, what) in items {
        let cap = CALayer::new();
        cap.setBackgroundColor(Some(&grey(1.0, 0.17).CGColor()));
        cap.setCornerRadius(6.0);
        cap.setBorderWidth(0.5);
        cap.setBorderColor(Some(&grey(1.0, 0.3).CGColor()));
        let t = text_layer(&key_font, &NSColor::whiteColor(), scale);
        let w = set_text(&t, &key_font, key, 8.0, CAP) + 16.0;
        cap.setFrame(rect(x, (H - CAP) / 2.0, w, CAP));
        cap.addSublayer(&t);
        bar.addSublayer(&cap);
        x += w + 7.0;
        let t = text_layer(&font, &grey(1.0, 0.85), scale);
        x += set_text(&t, &font, what, x, H) + 18.0;
        bar.addSublayer(&t);
    }
    (bar, CGSize::new(x - 5.0, H))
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
    KEYS.set(Keys { stale: Mods::of(NSEvent::modifierFlags_class()), held: Mods::NONE });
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

/// The state before a drag, for the demo mode.
pub fn demo_aim(at: CGPoint) {
    if let Some(v) = views().first() {
        v.ivars().drag.set(None);
        v.ivars().cursor.set(Some(at));
        v.update();
    }
}

pub fn demo_close() {
    finish(None);
}
