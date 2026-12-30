//! Floating pieces: the preview that appears after a capture, pinned shots and short messages.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, ClassType, DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
    CGInterpolationQuality, kCGColorSpaceSRGB,
};
use objc2_foundation::{NSArray, NSObjectProtocol, NSURL};
use objc2_quartz_core::*;

use super::capture::HUD_LEVEL;
use super::overlay::KeyPanel;
use super::shot::{Shot, copy_text, ns_image};
use super::ui::{self, Button, Look};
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
/// From the edge of the screen, and between stacked cards.
const EDGE: f64 = 20.0;
const BETWEEN: f64 = 12.0;
/// How far a card travels when it comes and goes. Short, so it never shows on a display to the left.
const TRAVEL: f64 = 90.0;

const COPY: isize = 0;
const SAVE: isize = 1;
const EDIT: isize = 2;
const PIN: isize = 3;
const TEXT: isize = 4;
const CLOSE: isize = 5;
const TRASH: isize = 6;

/// Fades a view in and out. A newer fade takes over from one that is still running.
struct Fader {
    view: Retained<NSView>,
    turn: Rc<Cell<u64>>,
}

impl Fader {
    /// The view starts hidden, so that invisible buttons cannot be clicked.
    fn new(view: Retained<NSView>) -> Self {
        view.setHidden(true);
        view.setAlphaValue(0.0);
        Self { view, turn: Rc::default() }
    }

    fn show(&self, on: bool) {
        let turn = next(&self.turn);
        let (from, to) = (self.view.alphaValue(), if on { 1.0 } else { 0.0 });
        if on {
            self.view.setHidden(false);
        }
        let (view, now) = (self.view.clone(), self.turn.clone());
        let (view2, now2) = (view.clone(), now.clone());
        ui::animate(
            move |t| {
                if now.get() == turn {
                    view.setAlphaValue(from + (to - from) * t);
                }
            },
            move || {
                if now2.get() == turn {
                    view2.setHidden(!on);
                }
            },
        );
    }
}

fn next(turn: &Cell<u64>) -> u64 {
    turn.set(turn.get() + 1);
    turn.get()
}

/// Moves and fades a window. Like [`Fader`], only the newest move of a window runs, and only it calls `done`.
fn glide(panel: &Retained<KeyPanel>, turns: &Rc<Cell<u64>>, to: CGPoint, alpha: f64, done: impl FnOnce() + 'static) {
    let turn = next(turns);
    let (from, a0) = (panel.frame().origin, panel.alphaValue());
    let (panel, now, now2) = (panel.clone(), turns.clone(), turns.clone());
    ui::animate(
        move |t| {
            if now.get() == turn {
                panel.setFrameOrigin(CGPoint::new(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t));
                panel.setAlphaValue(a0 + (alpha - a0) * t);
            }
        },
        move || {
            if now2.get() == turn {
                done();
            }
        },
    );
}

fn tracking(view: &NSView) {
    let area = unsafe {
        NSTrackingArea::initWithRect_options_owner_userInfo(
            NSTrackingArea::alloc(),
            rect(0.0, 0.0, 0.0, 0.0),
            NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::ActiveAlways
                | NSTrackingAreaOptions::InVisibleRect,
            Some(view),
            None,
        )
    };
    view.addTrackingArea(&area);
}

fn plain_view(frame: CGRect) -> Retained<NSView> {
    let v = NSView::initWithFrame(NSView::alloc(mtm()), frame);
    v.setWantsLayer(true);
    v
}

fn picture_layer(shot: &Shot, frame: CGRect) -> Retained<CALayer> {
    let l = CALayer::new();
    l.setFrame(frame);
    l.setContentsGravity(unsafe { kCAGravityResize });
    l.setMinificationFilter(unsafe { kCAFilterTrilinear });
    let image: &AnyObject = shot.image.as_ref();
    unsafe { l.setContents(Some(image)) };
    l
}

/// Rounds a view and gives it a hairline that separates it from a background of the same colour.
fn round(view: &NSView, radius: f64) {
    view.setWantsLayer(true);
    if let Some(l) = view.layer() {
        l.setCornerRadius(radius);
        l.setCornerCurve(unsafe { kCACornerCurveContinuous });
        l.setMasksToBounds(true);
        l.setBorderWidth(1.0);
        l.setBorderColor(Some(&NSColor::colorWithWhite_alpha(1.0, 0.25).CGColor()));
    }
}

struct PreviewIvars {
    /// A recording's first picture if there is a `recording`.
    shot: Rc<Shot>,
    recording: Option<PathBuf>,
    controls: Fader,
    down: Cell<Option<CGPoint>>,
    turns: Rc<Cell<u64>>,
    /// How far two fingers have pulled the card to the right, so negative on the way out.
    swipe: Cell<f64>,
    gone: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSView, NSResponder, objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RoshotPreviewView"]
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
            self.ivars().controls.show(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _e: &NSEvent) {
            self.ivars().controls.show(false);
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

        #[unsafe(method(scrollWheel:))]
        fn scroll(&self, e: &NSEvent) {
            self.swipe(e);
        }

        #[unsafe(method(pressed:))]
        fn pressed(&self, sender: &NSButton) {
            self.act(sender.tag());
        }
    }
);

impl PreviewView {
    fn new(shot: Rc<Shot>, recording: Option<PathBuf>) -> Retained<Self> {
        let frame = rect(0.0, 0.0, WIDTH, HEIGHT);
        let controls = plain_view(frame);
        // White buttons with dark icons on a dimmed blur read well on any picture, in light and dark mode.
        ui::pin_appearance(&controls, false);
        let ivars = PreviewIvars {
            shot: shot.clone(),
            recording,
            controls: Fader::new(controls.clone()),
            down: Cell::new(None),
            turns: Rc::default(),
            swipe: Cell::new(0.0),
            gone: Cell::new(false),
        };
        let this: Retained<Self> =
            unsafe { msg_send![super(Self::alloc(mtm()).set_ivars(ivars)), initWithFrame: frame] };
        round(&this, ui::CARD_RADIUS);
        if let Some(l) = this.layer() {
            l.setBackgroundColor(Some(&NSColor::colorWithWhite_alpha(0.13, 1.0).CGColor()));
        }

        let (w, h) = shot.size_pt();
        let fill = (WIDTH / w).max(HEIGHT / h);
        let whole = ((WIDTH - 16.0) / w).min((HEIGHT - 16.0) / h);
        let centred = |k: f64| rect((WIDTH - w * k) / 2.0, (HEIGHT - h * k) / 2.0, w * k, h * k);
        let picture = plain_view(frame);
        if let Some(l) = picture.layer() {
            l.addSublayer(&picture_layer(&shot, centred(fill)));
        }
        this.addSubview(&picture);
        // Filling the card is nicest, but would cut most of a long strip and blow up a tiny shot. Those are
        // shown whole on a blurred copy of themselves.
        if whole / fill < 0.45 || fill > 1.6 {
            this.addSubview(&blur(&shot, centred(fill), 0.25));
            let front = plain_view(frame);
            if let Some(l) = front.layer() {
                let picture = picture_layer(&shot, centred(whole.min(1.0)));
                picture.setCornerRadius(4.0);
                picture.setMasksToBounds(true);
                l.addSublayer(&picture);
            }
            this.addSubview(&front);
        }

        let film = this.ivars().recording.is_some();
        if film {
            this.addSubview(&play_badge());
        }

        controls.addSubview(&blur(&shot, centred(fill), 0.4));
        let (mid, w) = (WIDTH / 2.0, 84.0);
        let (r, t) = (WIDTH - 34.0, HEIGHT - 34.0);
        let title = || Look::Title { accent: false };
        let film_buttons = [
            (title(), "Copy", COPY, rect(mid - w / 2.0, HEIGHT / 2.0 + 4.0, w, ui::CONTROL)),
            (title(), "Show (in Finder)", SAVE, rect(mid - w / 2.0, HEIGHT / 2.0 - 32.0, w, ui::CONTROL)),
            (Look::Round("xmark"), "Close", CLOSE, rect(8.0, t, 26.0, 26.0)),
            (Look::Round("play.fill"), "Play", EDIT, rect(r, t, 26.0, 26.0)),
            (Look::Round("trash"), "Move to Trash", TRASH, rect(8.0, 8.0, 26.0, 26.0)),
        ];
        let buttons = [
            (title(), "Copy", COPY, rect(mid - w / 2.0, HEIGHT / 2.0 + 4.0, w, ui::CONTROL)),
            (title(), "Save", SAVE, rect(mid - w / 2.0, HEIGHT / 2.0 - 32.0, w, ui::CONTROL)),
            (Look::Round("xmark"), "Close", CLOSE, rect(8.0, t, 26.0, 26.0)),
            (Look::Round("pencil"), "Annotate", EDIT, rect(r, t, 26.0, 26.0)),
            (Look::Round("pin.fill"), "Pin to screen", PIN, rect(8.0, 8.0, 26.0, 26.0)),
            (Look::Round("text.viewfinder"), "Copy text", TEXT, rect(r, 8.0, 26.0, 26.0)),
        ];
        for (look, label, tag, frame) in if film { film_buttons.to_vec() } else { buttons.to_vec() } {
            controls.addSubview(&Button::new(look, label, frame, &this, sel!(pressed:), tag));
        }
        this.addSubview(&controls);
        tracking(&this);
        this
    }

    fn act(&self, tag: isize) {
        if let Some(path) = &self.ivars().recording {
            act_on_file(path, tag);
            return self.dismiss();
        }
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
        let file = self.ivars().recording.clone().map_or_else(|| shot.temp_file(), Ok);
        let path = match file {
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

    /// Two fingers to the left push the card off the screen.
    fn swipe(&self, e: &NSEvent) {
        let iv = self.ivars();
        let Some(w) = self.window().filter(|_| !iv.gone.get()) else { return };
        let phase = e.phase();
        if phase.intersects(NSEventPhase::Ended | NSEventPhase::Cancelled) {
            iv.swipe.set(0.0);
            return layout();
        }
        if phase.contains(NSEventPhase::Began) {
            iv.swipe.set(0.0);
        }
        // A mouse wheel and the glide after the fingers have left have no phase.
        let (dx, dy) = (e.scrollingDeltaX(), e.scrollingDeltaY());
        if phase.is_empty() || dx.abs() <= dy.abs() {
            return;
        }
        // Follow the fingers, whichever way the system scrolls.
        iv.swipe.set(iv.swipe.get() + if e.isDirectionInvertedFromDevice() { dx } else { -dx });
        let pull = iv.swipe.get();
        if pull < -60.0 {
            return self.dismiss();
        }
        let shift = if pull > 0.0 { pull * 0.15 } else { pull };
        next(&iv.turns);
        w.setFrameOrigin(CGPoint::new(corner(&w).x + shift, w.frame().origin.y));
        w.setAlphaValue(1.0 + shift.min(0.0) / 120.0);
    }

    /// Slides out to the left while the other cards close the gap.
    fn dismiss(&self) {
        let iv = self.ivars();
        let Some(w) = self.window() else { return };
        if iv.gone.replace(true) {
            return;
        }
        w.setIgnoresMouseEvents(true);
        for panel in take_out(&PREVIEWS, &w) {
            let o = panel.frame().origin;
            let to = CGPoint::new(o.x.min(corner(&w).x - TRAVEL), o.y);
            let last = panel.clone();
            glide(&panel, &iv.turns, to, 0.0, move || {
                last.orderOut(None);
                on_main(move || drop(last));
            });
        }
        layout();
    }
}

/// A dimmed blur of the whole card, shown under the controls. It is made once from the shot, because a visual
/// effect view hides the picture almost completely.
fn blur(shot: &Shot, picture: CGRect, dim: f64) -> Retained<NSView> {
    let view = plain_view(rect(0.0, 0.0, WIDTH, HEIGHT));
    let Some(l) = view.layer() else { return view };
    l.setBackgroundColor(Some(&NSColor::colorWithWhite_alpha(0.13, 1.0).CGColor()));
    // Shrinking to a few pixels and growing back smoothly is a blur that costs next to nothing.
    const SHRINK: f64 = 9.0;
    let small = scaled(picture, 1.0 / SHRINK);
    let (w, h) = ((WIDTH / SHRINK).round(), (HEIGHT / SHRINK).round());
    let soft = redraw(&shot.image, w, h, small).and_then(|i| redraw(&i, WIDTH, HEIGHT, rect(0.0, 0.0, WIDTH, HEIGHT)));
    for (contents, shade) in [(soft, 0.0), (None, dim)] {
        let layer = CALayer::new();
        layer.setFrame(rect(0.0, 0.0, WIDTH, HEIGHT));
        layer.setBackgroundColor(Some(&NSColor::colorWithWhite_alpha(0.0, shade).CGColor()));
        if let Some(i) = &contents {
            let i: &AnyObject = i.as_ref();
            unsafe { layer.setContents(Some(i)) };
        }
        l.addSublayer(&layer);
    }
    view
}

fn scaled(r: CGRect, k: f64) -> CGRect {
    rect(r.origin.x * k, r.origin.y * k, r.size.width * k, r.size.height * k)
}

/// Draws `image` at `place` on an opaque canvas of `w` by `h` pixels.
fn redraw(image: &CGImage, w: f64, h: f64, place: CGRect) -> Option<CFRetained<CGImage>> {
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    let info = CGImageAlphaInfo::NoneSkipLast.0;
    let ctx = unsafe { CGBitmapContextCreate(std::ptr::null_mut(), w as usize, h as usize, 8, 0, Some(&space), info) }?;
    CGContext::set_interpolation_quality(Some(&ctx), CGInterpolationQuality::High);
    CGContext::draw_image(Some(&ctx), place, Some(image));
    CGBitmapContextCreateImage(Some(&ctx))
}

type Panels = std::thread::LocalKey<RefCell<Vec<Retained<KeyPanel>>>>;

fn take_out(list: &'static Panels, window: &NSWindow) -> Vec<Retained<KeyPanel>> {
    list.with_borrow_mut(|l| {
        let (gone, keep) = std::mem::take(l).into_iter().partition(|p| std::ptr::eq::<NSWindow>(&****p, window));
        *l = keep;
        gone
    })
}

/// Hides now, frees after the current event handler has returned.
fn remove(list: &'static Panels, window: &NSWindow) {
    window.orderOut(None);
    let gone = take_out(list, window);
    on_main(move || drop(gone));
}

/// Where the newest card goes on the window's screen.
fn corner(w: &NSWindow) -> CGPoint {
    let v = w.screen().or_else(|| NSScreen::mainScreen(mtm())).map(|s| s.visibleFrame()).unwrap_or_default();
    CGPoint::new(v.origin.x + EDGE, v.origin.y + EDGE)
}

fn preview_view(p: &KeyPanel) -> Option<Retained<PreviewView>> {
    p.contentView()?.downcast().ok()
}

/// Newest at the bottom left, older ones above it. Cards that are elsewhere slide to their place.
fn layout() {
    let panels = PREVIEWS.with_borrow(|l| l.clone());
    for (i, p) in panels.iter().rev().enumerate() {
        let Some(view) = preview_view(p) else { continue };
        let mut to = corner(p);
        to.y += i as f64 * (HEIGHT + BETWEEN);
        let at = p.frame().origin;
        if (at.x - to.x).abs() < 0.5 && (at.y - to.y).abs() < 0.5 && p.alphaValue() == 1.0 {
            continue;
        }
        let turns = view.ivars().turns.clone();
        let panel = p.clone();
        glide(p, &turns, to, 1.0, move || {
            // A card that arrives under a resting pointer gets no "entered" event.
            let (m, f) = (NSEvent::mouseLocation(), panel.frame());
            let (x, y) = (m.x - f.origin.x, m.y - f.origin.y);
            if x >= 0.0 && y >= 0.0 && x < f.size.width && y < f.size.height {
                view.ivars().controls.show(true);
            }
        });
    }
}

fn act_on_file(path: &Path, tag: isize) {
    let url = NSURL::fileURLWithPath(&ns(&path.to_string_lossy()));
    let files = NSArray::from_retained_slice(std::slice::from_ref(&url));
    let workspace = NSWorkspace::sharedWorkspace();
    match tag {
        COPY => {
            let pb = NSPasteboard::generalPasteboard();
            pb.clearContents();
            let ok = pb.writeObjects(&NSArray::from_slice(&[ProtocolObject::from_ref(&*url)]));
            toast(if ok { "Copied" } else { "Could not copy the recording" });
        }
        SAVE => workspace.activateFileViewerSelectingURLs(&files),
        EDIT => {
            workspace.openURL(&url);
        }
        TRASH => workspace.recycleURLs_completionHandler(&files, None),
        _ => {}
    }
}

/// Tells a recording from a screenshot at a glance.
fn play_badge() -> Retained<NSView> {
    const SIZE: f64 = 44.0;
    let config = NSImageSymbolConfiguration::configurationWithPointSize_weight(36.0, unsafe { NSFontWeightRegular });
    let image = symbol("play.circle.fill", "Recording").imageWithSymbolConfiguration(&config).unwrap_or_default();
    let v = NSImageView::imageViewWithImage(&image, mtm());
    v.setContentTintColor(Some(&NSColor::whiteColor()));
    v.setFrame(rect((WIDTH - SIZE) / 2.0, (HEIGHT - SIZE) / 2.0, SIZE, SIZE));
    let shadow = NSShadow::new();
    shadow.setShadowBlurRadius(6.0);
    shadow.setShadowColor(Some(&NSColor::colorWithWhite_alpha(0.0, 0.5)));
    v.setWantsLayer(true);
    v.setShadow(Some(&shadow));
    Retained::into_super(Retained::into_super(v))
}

pub fn preview(shot: Rc<Shot>, screen: Option<Retained<NSScreen>>) {
    card(PreviewView::new(shot, None), screen);
}

/// A finished recording, with its first picture.
pub fn recording(path: PathBuf, first: Rc<Shot>, screen: Option<Retained<NSScreen>>) {
    card(PreviewView::new(first, Some(path)), screen);
}

fn card(view: Retained<PreviewView>, screen: Option<Retained<NSScreen>>) {
    let screen = screen.or_else(|| NSScreen::mainScreen(mtm()));
    let o = screen.map(|s| s.visibleFrame().origin).unwrap_or_default();
    let panel = KeyPanel::new(rect(o.x + EDGE - TRAVEL, o.y + EDGE, WIDTH, HEIGHT), HUD_LEVEL);
    panel.setHasShadow(true);
    panel.setBecomesKeyOnlyIfNeeded(true);
    panel.setContentView(Some(&view));
    panel.setAlphaValue(0.0);
    panel.orderFrontRegardless();
    let oldest = PREVIEWS.with_borrow_mut(|l| {
        l.push(panel);
        (l.len() > MAX_PREVIEWS).then(|| l[0].clone())
    });
    match oldest.and_then(|p| preview_view(&p)) {
        Some(v) => v.dismiss(),
        None => layout(),
    }
}

pub fn demo_hover() {
    if let Some(v) = PREVIEWS.with_borrow(|l| l.last().cloned()).and_then(|p| preview_view(&p)) {
        v.ivars().controls.show(true);
    }
}

/// Shows the close button of the newest pinned shot, for the demo mode.
pub fn demo_pin_hover() {
    let view = PINS.with_borrow(|l| l.last().cloned()).and_then(|p| p.contentView());
    if let Some(v) = view.and_then(|v| v.downcast::<PinView>().ok()) {
        v.ivars().close.show(true);
    }
}

/// Takes every floating piece away, for the demo mode.
pub fn demo_clear() {
    for p in PREVIEWS.take().into_iter().chain(PINS.take()).chain(TOAST.take()) {
        p.orderOut(None);
    }
}

pub fn report_save(r: Result<std::path::PathBuf, String>) {
    match r {
        Ok(p) => {
            let dir = p.parent().and_then(|d| d.file_name()).unwrap_or_default();
            toast_as(Tone::Done, &format!("Saved to {}", dir.to_string_lossy()));
        }
        Err(e) => toast_as(Tone::Problem, &format!("Could not save: {e}")),
    }
}

pub fn copy_text_from(shot: &Rc<Shot>) {
    ocr::recognize(shot.image.clone(), |r| match r {
        Ok(t) if t.is_empty() => toast_as(Tone::Problem, "No text found"),
        Ok(t) => {
            copy_text(&t);
            let first: String = t.lines().next().unwrap_or_default().chars().take(40).collect();
            toast_as(Tone::Done, &format!("Copied text: {first}"));
        }
        Err(e) => toast_as(Tone::Problem, &e),
    });
}

#[derive(Clone, Copy, PartialEq)]
pub enum Tone {
    Done,
    Problem,
    Note,
}

/// A short message near the bottom of the screen. Its icon follows from the words. Use [`toast_as`] when the
/// text comes from somewhere else.
pub fn toast(text: &str) {
    let t = text.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
    let tone =
        if has(&["could not", "couldn", "cannot", "can't", "fail", "error", "denied", "no longer", "another app"])
            || t.starts_with("no ")
        {
            Tone::Problem
        } else if has(&["copied", "saved"]) {
            Tone::Done
        } else {
            Tone::Note
        };
    toast_as(tone, text);
}

pub fn toast_as(tone: Tone, text: &str) {
    const H: f64 = 40.0;
    const ICON: f64 = 20.0;
    /// How far it rises while it appears.
    const RISE: f64 = 12.0;
    let v = NSScreen::mainScreen(mtm()).map(|s| s.visibleFrame()).unwrap_or_default();

    let label = NSTextField::labelWithString(&ns(text), mtm());
    label.setFont(Some(&NSFont::systemFontOfSize_weight(13.0, unsafe { NSFontWeightMedium })));
    label.setTextColor(Some(&NSColor::labelColor()));
    label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    label.sizeToFit();
    let mut size = label.frame().size;
    let left = 14.0 + ICON + 7.0;
    size.width = size.width.ceil().min(v.size.width - 80.0 - left);
    let w = left + size.width + 18.0;
    label.setFrame(rect(left, ((H - size.height) / 2.0).round(), size.width, size.height));

    let (name, color) = match tone {
        Tone::Done => ("checkmark.circle.fill", NSColor::systemGreenColor()),
        Tone::Problem => ("exclamationmark.triangle.fill", NSColor::systemOrangeColor()),
        Tone::Note => ("info.circle.fill", NSColor::secondaryLabelColor()),
    };
    let config = NSImageSymbolConfiguration::configurationWithPointSize_weight(16.0, unsafe { NSFontWeightMedium });
    let image = symbol(name, "").imageWithSymbolConfiguration(&config).unwrap_or_default();
    let icon = NSImageView::imageViewWithImage(&image, mtm());
    icon.setContentTintColor(Some(&color));
    icon.setFrame(rect(14.0, (H - ICON) / 2.0, ICON, ICON));

    let place = CGPoint::new((v.origin.x + (v.size.width - w) / 2.0).round(), v.origin.y + 64.0);
    let panel = KeyPanel::new(rect(place.x, place.y - RISE, w, H), HUD_LEVEL);
    let body = ui::round_glass(rect(0.0, 0.0, w, H), NSVisualEffectMaterial::HUDWindow, H / 2.0);
    body.addSubview(&icon);
    body.addSubview(&label);
    panel.setHasShadow(true);
    panel.setIgnoresMouseEvents(true);
    panel.setContentView(Some(&body));
    panel.setAlphaValue(0.0);
    panel.orderFrontRegardless();
    if let Some(old) = TOAST.replace(Some(panel.clone())) {
        old.orderOut(None);
    }
    let id = TOAST_ID.get() + 1;
    TOAST_ID.set(id);
    let turns = Rc::new(Cell::new(0));
    glide(&panel, &turns, place, 1.0, || {});
    after(1600 + text.len() as u64 * 25, move || {
        if TOAST_ID.get() != id {
            return;
        }
        glide(&panel, &turns, place, 0.0, move || {
            if TOAST_ID.get() == id
                && let Some(p) = TOAST.take()
            {
                p.orderOut(None);
            }
        });
    });
}

/// How close to a corner of a pinned shot a drag resizes it.
const GRIP: f64 = 18.0;
/// The shorter side of a pinned shot never gets smaller than this, unless it was from the start.
const MIN_PIN: f64 = 60.0;

/// A drag on a corner. The opposite corner stays where it is.
#[derive(Clone, Copy)]
struct Resize {
    fixed: CGPoint,
    left: bool,
    bottom: bool,
    /// From the pointer to the corner it took hold of.
    grab: CGPoint,
}

struct PinIvars {
    picture: Retained<CALayer>,
    /// Size at which it was pinned, in points.
    size: CGSize,
    close: Fader,
    resize: Cell<Option<Resize>>,
}

define_class!(
    #[unsafe(super(NSView, NSResponder, objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RoshotPinView"]
    #[ivars = PinIvars]
    struct PinView;

    impl PinView {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _e: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _e: &NSEvent) {
            self.ivars().close.show(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _e: &NSEvent) {
            self.ivars().close.show(false);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, e: &NSEvent) {
            let Some(w) = self.window() else { return };
            if e.clickCount() == 2 {
                return remove(&PINS, &w);
            }
            w.makeKeyWindow();
            let resize = self.corner_at(e.locationInWindow());
            self.ivars().resize.set(resize);
            if resize.is_none() {
                w.performWindowDragWithEvent(e);
            }
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, _e: &NSEvent) {
            let Some(r) = self.ivars().resize.get() else { return };
            let m = NSEvent::mouseLocation();
            let (x, y) = (m.x + r.grab.x, m.y + r.grab.y);
            let dx = if r.left { r.fixed.x - x } else { x - r.fixed.x };
            let dy = if r.bottom { r.fixed.y - y } else { y - r.fixed.y };
            let natural = self.ivars().size;
            self.scale_to((dx / natural.width).max(dy / natural.height), |w, h| {
                let x = if r.left { r.fixed.x - w } else { r.fixed.x };
                let y = if r.bottom { r.fixed.y - h } else { r.fixed.y };
                CGPoint::new(x, y)
            });
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _e: &NSEvent) {
            self.ivars().resize.set(None);
        }

        #[unsafe(method(magnifyWithEvent:))]
        fn magnify(&self, e: &NSEvent) {
            let Some(w) = self.window() else { return };
            let f = w.frame();
            let k = f.size.width / self.ivars().size.width * (1.0 + e.magnification());
            let mid = CGPoint::new(f.origin.x + f.size.width / 2.0, f.origin.y + f.size.height / 2.0);
            self.scale_to(k, |w, h| CGPoint::new(mid.x - w / 2.0, mid.y - h / 2.0));
        }

        #[unsafe(method(resetCursorRects))]
        fn reset_cursor_rects(&self) {
            // These cursors came with macOS 15.
            if !NSCursor::class().responds_to(sel!(frameResizeCursorFromPosition:inDirections:)) {
                return;
            }
            let b = self.bounds().size;
            let (r, t) = (b.width - GRIP, b.height - GRIP);
            for (x, y, position) in [
                (0.0, 0.0, NSCursorFrameResizePosition::BottomLeft),
                (r, 0.0, NSCursorFrameResizePosition::BottomRight),
                (0.0, t, NSCursorFrameResizePosition::TopLeft),
                (r, t, NSCursorFrameResizePosition::TopRight),
            ] {
                let cursor = NSCursor::frameResizeCursorFromPosition_inDirections(
                    position,
                    NSCursorFrameResizeDirections::All,
                );
                self.addCursorRect_cursor(rect(x, y, GRIP, GRIP), &cursor);
            }
        }

        #[unsafe(method(closePressed:))]
        fn close_pressed(&self, _sender: &NSButton) {
            self.close();
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, _e: &NSEvent) {
            self.close();
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll(&self, e: &NSEvent) {
            if let Some(w) = self.window() {
                w.setAlphaValue((w.alphaValue() + e.scrollingDeltaY() * 0.01).clamp(0.2, 1.0));
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, e: &NSEvent) {
            if e.keyCode() == 53 {
                self.close();
            }
        }
    }
);

impl PinView {
    fn new(shot: &Shot, size: CGSize) -> Retained<Self> {
        let frame = rect(0.0, 0.0, size.width, size.height);
        let picture = picture_layer(shot, frame);
        // Clicks beside the button fall through to the shot, so the corner under it still resizes.
        let holder = plain_view(rect(0.0, size.height - 40.0, 40.0, 40.0));
        holder.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinYMargin);
        ui::pin_appearance(&holder, false);
        let ivars =
            PinIvars { picture: picture.clone(), size, close: Fader::new(holder.clone()), resize: Cell::new(None) };
        let this: Retained<Self> =
            unsafe { msg_send![super(Self::alloc(mtm()).set_ivars(ivars)), initWithFrame: frame] };
        round(&this, 10.0);
        if let Some(l) = this.layer() {
            l.addSublayer(&picture);
        }
        // A tiny shot has no room for a button. Double-click, right-click and Esc still close it.
        if size.width >= 56.0 && size.height >= 40.0 {
            let b =
                Button::new(Look::Round("xmark"), "Close", rect(8.0, 8.0, 24.0, 24.0), &this, sel!(closePressed:), 0);
            let shadow = NSShadow::new();
            shadow.setShadowColor(Some(&NSColor::colorWithWhite_alpha(0.0, 0.4)));
            shadow.setShadowBlurRadius(4.0);
            shadow.setShadowOffset(CGSize::new(0.0, -1.0));
            b.setWantsLayer(true);
            b.setShadow(Some(&shadow));
            // Solid, because there is no dimming between it and the picture.
            if let Some(l) = b.layer() {
                l.setBackgroundColor(Some(&NSColor::whiteColor().CGColor()));
                l.setCornerRadius(12.0);
            }
            holder.addSubview(&b);
            this.addSubview(&holder);
        }
        this.setToolTip(Some(&ns(
            "Drag to move. Drag a corner or pinch to resize. Scroll to fade. Double-click to close.",
        )));
        tracking(&this);
        this
    }

    fn close(&self) {
        if let Some(w) = self.window() {
            remove(&PINS, &w);
        }
    }

    fn corner_at(&self, p: CGPoint) -> Option<Resize> {
        let f = self.window()?.frame();
        // On a tiny shot the middle must stay free for moving it.
        let grip = GRIP.min(f.size.width / 3.0).min(f.size.height / 3.0);
        let (left, right) = (p.x <= grip, p.x >= f.size.width - grip);
        let (bottom, top) = (p.y <= grip, p.y >= f.size.height - grip);
        if !(left || right) || !(bottom || top) {
            return None;
        }
        let x = |left: bool| if left { f.origin.x } else { f.origin.x + f.size.width };
        let y = |bottom: bool| if bottom { f.origin.y } else { f.origin.y + f.size.height };
        let m = NSEvent::mouseLocation();
        Some(Resize {
            fixed: CGPoint::new(x(!left), y(!bottom)),
            left,
            bottom,
            grab: CGPoint::new(x(left) - m.x, y(bottom) - m.y),
        })
    }

    /// Resizes to `k` times the first size. `origin` gives the new place from the new width and height.
    fn scale_to(&self, k: f64, origin: impl Fn(f64, f64) -> CGPoint) {
        let Some(w) = self.window() else { return };
        let size = self.ivars().size;
        let screen = w.screen().or_else(|| NSScreen::mainScreen(mtm())).map(|s| s.frame().size).unwrap_or_default();
        let least = (MIN_PIN / size.width.min(size.height)).min(1.0);
        let most = (screen.width / size.width).min(screen.height / size.height).max(1.0) * 1.5;
        let k = k.min(most).max(least);
        let (width, height) = ((size.width * k).round(), (size.height * k).round());
        let o = origin(width, height);
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        w.setFrame_display(rect(o.x, o.y, width, height), true);
        self.ivars().picture.setFrame(rect(0.0, 0.0, width, height));
        CATransaction::commit();
        w.invalidateShadow();
        w.invalidateCursorRectsForView(self);
    }
}

pub fn pin(shot: &Rc<Shot>) {
    let Some(screen) = NSScreen::mainScreen(mtm()) else { return };
    let v = screen.visibleFrame();
    let (w, h) = shot.size_pt();
    let k = (v.size.width * 0.8 / w).min(v.size.height * 0.8 / h).min(1.0);
    let (w, h) = ((w * k).round().max(1.0), (h * k).round().max(1.0));
    let at =
        CGPoint::new((v.origin.x + (v.size.width - w) / 2.0).round(), (v.origin.y + (v.size.height - h) / 2.0).round());
    let panel = KeyPanel::new(rect(at.x, at.y, w, h), NSFloatingWindowLevel);
    panel.setHasShadow(true);
    let view = PinView::new(shot, CGSize::new(w, h));
    panel.setContentView(Some(&view));
    panel.makeFirstResponder(Some(&view));
    panel.setAlphaValue(0.0);
    panel.orderFrontRegardless();
    glide(&panel, &Rc::default(), at, 1.0, || {});
    PINS.with_borrow_mut(|l| l.push(panel));
}
