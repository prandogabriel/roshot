//! Floating pieces: the preview that appears after a capture, pinned shots and short messages.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_core_foundation::{CGPoint, CGSize};
use objc2_foundation::{NSArray, NSObjectProtocol, NSRect, NSURL};
use objc2_quartz_core::{CALayer, kCAGravityResizeAspect};

use super::capture::HUD_LEVEL;
use super::overlay::KeyPanel;
use super::shot::{Shot, copy_text, ns_image};
use super::util::*;
use super::{editor, ocr};

thread_local! {
    static PREVIEWS: RefCell<Vec<Retained<KeyPanel>>> = const { RefCell::new(vec![]) };
    static PINS: RefCell<Vec<Retained<KeyPanel>>> = const { RefCell::new(vec![]) };
    static TOAST: RefCell<Option<Retained<KeyPanel>>> = const { RefCell::new(None) };
    static TOAST_ID: Cell<u64> = const { Cell::new(0) };
}

const MAX_PREVIEWS: usize = 4;
const WIDTH: f64 = 224.0;
const HEIGHT: f64 = 148.0;

const COPY: isize = 0;
const SAVE: isize = 1;
const EDIT: isize = 2;
const PIN: isize = 3;
const TEXT: isize = 4;
const CLOSE: isize = 5;

define_class!(
    /// A button that reacts to the first click even though its panel is not active.
    #[unsafe(super(NSButton, NSControl, NSView, NSResponder, objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OpenShotHudButton"]
    struct HudButton;

    impl HudButton {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _e: Option<&NSEvent>) -> bool {
            true
        }
    }
);

struct PreviewIvars {
    shot: Rc<Shot>,
    controls: Retained<NSView>,
    down: Cell<Option<CGPoint>>,
}

define_class!(
    #[unsafe(super(NSView, NSResponder, objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OpenShotPreviewView"]
    #[ivars = PreviewIvars]
    struct PreviewView;

    unsafe impl NSObjectProtocol for PreviewView {}

    unsafe impl NSDraggingSource for PreviewView {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn operations(&self, _s: &NSDraggingSession, _c: NSDraggingContext) -> NSDragOperation {
            NSDragOperation::Copy
        }

        #[unsafe(method(draggingSession:endedAtPoint:operation:))]
        fn ended(&self, _s: &NSDraggingSession, _p: CGPoint, op: NSDragOperation) {
            if op != NSDragOperation::None {
                self.dismiss();
            }
        }
    }

    impl PreviewView {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _e: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _e: &NSEvent) {
            self.ivars().controls.setHidden(false);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _e: &NSEvent) {
            self.ivars().controls.setHidden(true);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, e: &NSEvent) {
            if e.clickCount() == 2 {
                self.act(EDIT);
            } else {
                self.ivars().down.set(Some(e.locationInWindow()));
            }
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, e: &NSEvent) {
            let Some(start) = self.ivars().down.get() else { return };
            let p = e.locationInWindow();
            if (p.x - start.x).hypot(p.y - start.y) > 4.0 {
                self.ivars().down.set(None);
                self.drag_out(e);
            }
        }

        #[unsafe(method(pressed:))]
        fn pressed(&self, sender: &NSButton) {
            self.act(sender.tag());
        }
    }
);

impl PreviewView {
    fn new(shot: Rc<Shot>) -> Retained<Self> {
        let frame = rect(0.0, 0.0, WIDTH, HEIGHT);
        let controls = NSView::initWithFrame(NSView::alloc(mtm()), frame);
        controls.setHidden(true);
        let ivars = PreviewIvars { shot, controls, down: Cell::new(None) };
        let this: Retained<Self> =
            unsafe { msg_send![super(Self::alloc(mtm()).set_ivars(ivars)), initWithFrame: frame] };
        let iv = this.ivars();

        this.setWantsLayer(true);
        if let Some(layer) = this.layer() {
            layer.setCornerRadius(12.0);
            layer.setMasksToBounds(true);
            layer.setBackgroundColor(Some(&NSColor::colorWithWhite_alpha(0.13, 1.0).CGColor()));
            layer.setBorderWidth(1.0);
            layer.setBorderColor(Some(&NSColor::colorWithWhite_alpha(1.0, 0.22).CGColor()));
            let picture = CALayer::new();
            picture.setFrame(rect(5.0, 5.0, WIDTH - 10.0, HEIGHT - 10.0));
            picture.setContentsGravity(unsafe { kCAGravityResizeAspect });
            picture.setMinificationFilter(unsafe { objc2_quartz_core::kCAFilterTrilinear });
            let image: &AnyObject = iv.shot.image.as_ref();
            unsafe { picture.setContents(Some(image)) };
            layer.addSublayer(&picture);
        }

        let c = &iv.controls;
        c.setWantsLayer(true);
        if let Some(l) = c.layer() {
            l.setBackgroundColor(Some(&NSColor::colorWithWhite_alpha(0.0, 0.5).CGColor()));
        }
        let (mid, w) = (WIDTH / 2.0, 84.0);
        this.add_button("Copy", None, COPY, rect(mid - w / 2.0, HEIGHT / 2.0 + 4.0, w, 28.0));
        this.add_button("Save", None, SAVE, rect(mid - w / 2.0, HEIGHT / 2.0 - 32.0, w, 28.0));
        let (r, t) = (WIDTH - 34.0, HEIGHT - 34.0);
        this.add_button("Close", Some("xmark"), CLOSE, rect(8.0, t, 26.0, 26.0));
        this.add_button("Annotate", Some("pencil"), EDIT, rect(r, t, 26.0, 26.0));
        this.add_button("Pin to screen", Some("pin.fill"), PIN, rect(8.0, 8.0, 26.0, 26.0));
        this.add_button("Copy text", Some("text.viewfinder"), TEXT, rect(r, 8.0, 26.0, 26.0));
        this.addSubview(c);

        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                frame,
                NSTrackingAreaOptions::MouseEnteredAndExited | NSTrackingAreaOptions::ActiveAlways,
                Some(&this),
                None,
            )
        };
        this.addTrackingArea(&area);
        this
    }

    fn add_button(&self, title: &str, icon: Option<&str>, tag: isize, frame: NSRect) {
        let b: Retained<HudButton> =
            unsafe { msg_send![super(HudButton::alloc(mtm()).set_ivars(())), initWithFrame: frame] };
        b.setBordered(false);
        b.setTitle(&ns(if icon.is_some() { "" } else { title }));
        if let Some(icon) = icon {
            b.setImage(Some(&symbol(icon, title)));
            b.setImagePosition(NSCellImagePosition::ImageOnly);
        }
        b.setFont(Some(&NSFont::systemFontOfSize_weight(13.0, unsafe { NSFontWeightMedium })));
        b.setContentTintColor(Some(&NSColor::colorWithWhite_alpha(0.1, 1.0)));
        b.setToolTip(Some(&ns(title)));
        b.setWantsLayer(true);
        if let Some(l) = b.layer() {
            l.setBackgroundColor(Some(&NSColor::colorWithWhite_alpha(1.0, 0.92).CGColor()));
            l.setCornerRadius(frame.size.height / 2.0);
        }
        b.setTag(tag);
        unsafe {
            b.setTarget(Some(self));
            b.setAction(Some(sel!(pressed:)));
        }
        self.ivars().controls.addSubview(&b);
    }

    fn act(&self, tag: isize) {
        let shot = self.ivars().shot.clone();
        match tag {
            COPY => shot.copy(|ok| toast(if ok { "Copied" } else { "Could not copy the image" })),
            SAVE => shot.save(report_save),
            EDIT => editor::open(shot),
            PIN => pin(&shot),
            TEXT => copy_text_from(&shot),
            _ => {}
        }
        self.dismiss();
    }

    fn drag_out(&self, e: &NSEvent) {
        let shot = &self.ivars().shot;
        let path = match shot.temp_file() {
            Ok(p) => p,
            Err(err) => return toast(&err),
        };
        let url = NSURL::fileURLWithPath(&ns(&path.to_string_lossy()));
        let item = NSDraggingItem::initWithPasteboardWriter(NSDraggingItem::alloc(), ProtocolObject::from_ref(&*url));
        let (w, h) = shot.size_pt();
        let k = (160.0 / w).min(110.0 / h).min(1.0);
        let at = self.convertPoint_fromView(e.locationInWindow(), None);
        let frame = rect(at.x - w * k / 2.0, at.y - h * k / 2.0, w * k, h * k);
        unsafe { item.setDraggingFrame_contents(frame, Some(&ns_image(&shot.image, shot.scale))) };
        self.beginDraggingSessionWithItems_event_source(
            &NSArray::from_retained_slice(&[item]),
            e,
            ProtocolObject::from_ref(self),
        );
    }

    fn dismiss(&self) {
        if let Some(w) = self.window() {
            remove(&PREVIEWS, &w);
            layout();
        }
    }
}

/// Hides now, frees after the current event handler has returned.
fn remove(list: &'static std::thread::LocalKey<RefCell<Vec<Retained<KeyPanel>>>>, window: &NSWindow) {
    window.orderOut(None);
    let gone: Vec<_> = list.with_borrow_mut(|l| {
        let (gone, keep) = std::mem::take(l).into_iter().partition(|p| p.windowNumber() == window.windowNumber());
        *l = keep;
        gone
    });
    on_main(move || drop(gone));
}

/// Newest at the bottom left, older ones above it.
fn layout() {
    PREVIEWS.with_borrow(|l| {
        for (i, p) in l.iter().rev().enumerate() {
            let Some(screen) = p.screen().or_else(|| NSScreen::mainScreen(mtm())) else { continue };
            let v = screen.visibleFrame();
            p.setFrameOrigin(CGPoint::new(v.origin.x + 20.0, v.origin.y + 20.0 + i as f64 * (HEIGHT + 12.0)));
        }
    });
}

pub fn preview(shot: Rc<Shot>, screen: Option<Retained<NSScreen>>) {
    let screen = screen.or_else(|| NSScreen::mainScreen(mtm()));
    let origin = screen.map(|s| s.visibleFrame().origin).unwrap_or_default();
    let panel = KeyPanel::new(rect(origin.x + 20.0, origin.y + 20.0, WIDTH, HEIGHT), HUD_LEVEL);
    panel.setHasShadow(true);
    panel.setBecomesKeyOnlyIfNeeded(true);
    panel.setContentView(Some(&PreviewView::new(shot)));
    let oldest = PREVIEWS.with_borrow_mut(|l| {
        l.push(panel.clone());
        (l.len() > MAX_PREVIEWS).then(|| l[0].clone())
    });
    if let Some(p) = oldest {
        remove(&PREVIEWS, &p);
    }
    layout();
    panel.setAlphaValue(0.0);
    panel.orderFrontRegardless();
    fade(&panel, 1.0);
}

fn fade(panel: &KeyPanel, alpha: f64) {
    NSAnimationContext::beginGrouping();
    NSAnimationContext::currentContext().setDuration(0.16);
    let animator: Retained<NSWindow> = unsafe { msg_send![panel, animator] };
    animator.setAlphaValue(alpha);
    NSAnimationContext::endGrouping();
}

pub fn demo_hover() {
    PREVIEWS.with_borrow(|l| {
        if let Some(v) = l.last().and_then(|p| p.contentView()).and_then(|v| v.downcast::<PreviewView>().ok()) {
            v.ivars().controls.setHidden(false);
        }
    });
}

pub fn report_save(r: Result<std::path::PathBuf, String>) {
    match r {
        Ok(p) => {
            let dir = p.parent().and_then(|d| d.file_name()).unwrap_or_default();
            toast(&format!("Saved to {}", dir.to_string_lossy()));
        }
        Err(e) => toast(&format!("Could not save: {e}")),
    }
}

pub fn copy_text_from(shot: &Rc<Shot>) {
    ocr::recognize(shot.image.clone(), |r| match r {
        Ok(t) if t.is_empty() => toast("No text found"),
        Ok(t) => {
            copy_text(&t);
            let first: String = t.lines().next().unwrap_or_default().chars().take(40).collect();
            toast(&format!("Copied text: {first}"));
        }
        Err(e) => toast(&e),
    });
}

/// A short message near the bottom of the screen.
pub fn toast(text: &str) {
    let label = NSTextField::labelWithString(&ns(text), mtm());
    label.setFont(Some(&NSFont::systemFontOfSize_weight(13.0, unsafe { NSFontWeightMedium })));
    label.setTextColor(Some(&NSColor::whiteColor()));
    label.sizeToFit();
    let size = label.frame().size;
    let (w, h) = (size.width + 32.0, 36.0);
    label.setFrameOrigin(CGPoint::new(16.0, (h - size.height) / 2.0));
    let v = NSScreen::mainScreen(mtm()).map(|s| s.visibleFrame()).unwrap_or_default();
    let frame = rect(v.origin.x + (v.size.width - w) / 2.0, v.origin.y + 64.0, w, h);
    let panel = KeyPanel::new(frame, HUD_LEVEL);
    let body = NSView::initWithFrame(NSView::alloc(mtm()), rect(0.0, 0.0, w, h));
    body.setWantsLayer(true);
    if let Some(l) = body.layer() {
        l.setBackgroundColor(Some(&NSColor::colorWithWhite_alpha(0.1, 0.92).CGColor()));
        l.setCornerRadius(h / 2.0);
    }
    body.addSubview(&label);
    panel.setIgnoresMouseEvents(true);
    panel.setContentView(Some(&body));
    panel.orderFrontRegardless();
    if let Some(old) = TOAST.replace(Some(panel)) {
        old.orderOut(None);
    }
    let id = TOAST_ID.get() + 1;
    TOAST_ID.set(id);
    let hold = 1400 + text.len() as u64 * 25;
    after(hold, move || {
        if TOAST_ID.get() == id {
            TOAST.with_borrow(|p| p.iter().for_each(|p| fade(p, 0.0)));
            after(250, move || {
                if TOAST_ID.get() == id
                    && let Some(p) = TOAST.take()
                {
                    p.orderOut(None);
                }
            });
        }
    });
}

define_class!(
    #[unsafe(super(NSImageView, NSControl, NSView, NSResponder, objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OpenShotPinView"]
    struct PinView;

    impl PinView {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, e: &NSEvent) {
            let Some(w) = self.window() else { return };
            if e.clickCount() == 2 {
                remove(&PINS, &w);
            } else {
                w.makeKeyWindow();
                w.performWindowDragWithEvent(e);
            }
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, _e: &NSEvent) {
            if let Some(w) = self.window() {
                remove(&PINS, &w);
            }
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll(&self, e: &NSEvent) {
            if let Some(w) = self.window() {
                w.setAlphaValue((w.alphaValue() + e.scrollingDeltaY() * 0.01).clamp(0.2, 1.0));
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, e: &NSEvent) {
            if e.keyCode() == 53
                && let Some(w) = self.window()
            {
                remove(&PINS, &w);
            }
        }
    }
);

pub fn pin(shot: &Rc<Shot>) {
    let Some(screen) = NSScreen::mainScreen(mtm()) else { return };
    let v = screen.visibleFrame();
    let (w, h) = shot.size_pt();
    let k = (v.size.width * 0.8 / w).min(v.size.height * 0.8 / h).min(1.0);
    let (w, h) = (w * k, h * k);
    let frame = rect(v.origin.x + (v.size.width - w) / 2.0, v.origin.y + (v.size.height - h) / 2.0, w, h);
    let panel = KeyPanel::new(frame, NSFloatingWindowLevel);
    panel.setHasShadow(true);
    let view: Retained<PinView> =
        unsafe { msg_send![super(PinView::alloc(mtm()).set_ivars(())), initWithFrame: rect(0.0, 0.0, w, h)] };
    view.setImageScaling(NSImageScaling::ScaleAxesIndependently);
    let image = ns_image(&shot.image, shot.scale);
    image.setSize(CGSize::new(w, h));
    view.setImage(Some(&image));
    view.setToolTip(Some(&ns("Drag to move, scroll to fade, double-click to close")));
    panel.setContentView(Some(&view));
    panel.makeFirstResponder(Some(&view));
    panel.orderFrontRegardless();
    PINS.with_borrow_mut(|l| l.push(panel));
}
