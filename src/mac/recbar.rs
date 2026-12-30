//! The recording controls: a small bar under the area with the sound switches, then the time and Stop.
//! The bar and the outline belong to this app, which every recording leaves out.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2::{MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_av_foundation::*;
use objc2_core_foundation::{CGPoint, CGRect};
use objc2_core_graphics::{CGMutablePath, CGPath};
use objc2_foundation::{NSObjectProtocol, NSSize, NSURL};
use objc2_quartz_core::*;

use super::capture::{self, HUD_LEVEL};
use super::overlay::KeyPanel;
use super::record::{self, Recording};
use super::shot::Shot;
use super::ui::{self, Button, Capsule, Look};
use super::util::*;
use super::{app, hud, prefs};
use crate::model::Rect;
use crate::recording::time_label;

enum Stage {
    Ready,
    Starting,
    Live { recording: Recording, paused: bool },
}

struct Bar {
    panel: Retained<KeyPanel>,
    outline: Option<Outline>,
    screen: Retained<NSScreen>,
    /// In points from the bottom left of the screen. None is the whole screen.
    area: Option<CGRect>,
    stage: Stage,
    time: Option<Retained<NSTextField>>,
}

struct Outline {
    panel: Retained<KeyPanel>,
    dim: Retained<CAShapeLayer>,
    border: Retained<CAShapeLayer>,
}

thread_local! {
    static BAR: RefCell<Option<Bar>> = const { RefCell::new(None) };
    /// Goes up with every bar, so that late replies meant for an earlier one are recognized.
    static TURN: Cell<u64> = const { Cell::new(0) };
    static SAVING: Cell<usize> = const { Cell::new(0) };
    static WHEN_SAVED: RefCell<Vec<Box<dyn FnOnce()>>> = const { RefCell::new(vec![]) };
}

const CANCEL: isize = 0;
const SYSTEM: isize = 1;
const MICROPHONE: isize = 2;
const START: isize = 3;
const PAUSE: isize = 4;
const DISCARD: isize = 5;
const STOP: isize = 6;

const HEIGHT: f64 = 48.0;
const PAD: f64 = 10.0;

define_class!(
    #[unsafe(super(NSView, NSResponder, objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RoshotRecordingBar"]
    struct BarView;

    unsafe impl NSObjectProtocol for BarView {}

    impl BarView {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _e: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, e: &NSEvent) {
            if let Some(w) = self.window() {
                w.performWindowDragWithEvent(e);
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, e: &NSEvent) {
            let ready = BAR.with_borrow(|b| b.as_ref().is_some_and(|b| matches!(b.stage, Stage::Ready)));
            match e.keyCode() {
                36 | 76 if ready => press(START),
                53 if ready => press(CANCEL),
                _ => {}
            }
        }

        #[unsafe(method(pressed:))]
        fn pressed(&self, sender: &NSButton) {
            press(sender.tag());
        }
    }
);

/// Acts after the current event is over, because the bar's contents are replaced along the way.
fn press(tag: isize) {
    on_main(move || match tag {
        CANCEL => close(),
        SYSTEM => {
            prefs::set(prefs::RECORD_SYSTEM, !prefs::get(prefs::RECORD_SYSTEM));
            fill();
        }
        MICROPHONE => toggle_microphone(),
        START => begin(),
        PAUSE => pause(),
        DISCARD => discard(),
        STOP => stop(),
        _ => {}
    });
}

fn microphone_access() -> AVAuthorizationStatus {
    unsafe { AVMediaTypeAudio.map(|m| AVCaptureDevice::authorizationStatusForMediaType(m)) }
        .unwrap_or(AVAuthorizationStatus::Denied)
}

/// Wanted and allowed.
fn microphone_on() -> bool {
    prefs::get(prefs::RECORD_MICROPHONE) && microphone_access() == AVAuthorizationStatus::Authorized
}

fn toggle_microphone() {
    if microphone_on() {
        prefs::set(prefs::RECORD_MICROPHONE, false);
        return fill();
    }
    let access = microphone_access();
    if access == AVAuthorizationStatus::Authorized {
        prefs::set(prefs::RECORD_MICROPHONE, true);
        fill();
    } else if access == AVAuthorizationStatus::NotDetermined {
        let reply = RcBlock::new(|yes: Bool| {
            let yes = yes.as_bool();
            on_main(move || {
                prefs::set(prefs::RECORD_MICROPHONE, yes);
                fill();
            });
        });
        if let Some(m) = unsafe { AVMediaTypeAudio } {
            unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(m, &reply) };
        }
    } else if alert(
        "Allow Roshot to use the microphone",
        "Turn on Roshot under Privacy & Security, Microphone. Recordings never leave your Mac.",
        &["Open System Settings", "Later"],
    ) {
        open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone");
    }
}

fn alert(title: &str, text: &str, buttons: &[&str]) -> bool {
    #[allow(deprecated)]
    NSApplication::sharedApplication(mtm()).activateIgnoringOtherApps(true);
    let a = NSAlert::new(mtm());
    a.setMessageText(&ns(title));
    a.setInformativeText(&ns(text));
    for b in buttons {
        a.addButtonWithTitle(&ns(b));
    }
    a.runModal() == NSAlertFirstButtonReturn
}

fn label(text: &str, size: f64, color: &NSColor) -> Retained<NSTextField> {
    let l = NSTextField::labelWithString(&ns(text), mtm());
    l.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(size, unsafe { NSFontWeightMedium })));
    l.setTextColor(Some(color));
    l.sizeToFit();
    l
}

/// Rebuilds the bar for its stage and puts it in place. A bar that was dragged stays around where it is.
fn fill() {
    BAR.with_borrow_mut(|bar| {
        let Some(bar) = bar else { return };
        let view: Retained<BarView> = unsafe {
            msg_send![super(BarView::alloc(mtm()).set_ivars(())), initWithFrame: rect(0.0, 0.0, 10.0, HEIGHT)]
        };
        let y = (HEIGHT - ui::CONTROL) / 2.0;
        let mut x = PAD;
        let mut parts: Vec<Retained<NSView>> = vec![];
        let button = |look, text: &str, tag, x: f64, w: f64| {
            Button::new(look, text, rect(x, y, w, ui::CONTROL), &view, sel!(pressed:), tag)
        };
        let middle = |l: &NSTextField, x: f64| {
            l.setFrameOrigin(CGPoint::new(x, ((HEIGHT - l.frame().size.height) / 2.0).round()))
        };
        bar.time = None;
        match &bar.stage {
            Stage::Ready | Stage::Starting => {
                let ready = matches!(bar.stage, Stage::Ready);
                parts.push(as_view(button(Look::Round("xmark"), "Cancel (Esc)", CANCEL, x, ui::CONTROL)));
                x += ui::CONTROL + ui::GAP;
                parts.push(Retained::into_super(Capsule::new(rect(x, y, 80.0, ui::CONTROL))));
                let (system, mic) = (prefs::get(prefs::RECORD_SYSTEM), microphone_on());
                let icon = if system { "speaker.wave.2.fill" } else { "speaker.slash.fill" };
                let text = if system { "Mac sound is on" } else { "Mac sound is off" };
                let b = button(Look::Tool(icon), text, SYSTEM, x, 40.0);
                b.set_on(system);
                b.setEnabled(ready);
                parts.push(as_view(b));
                let icon = if mic { "mic.fill" } else { "mic.slash.fill" };
                let text = if mic { "Microphone is on" } else { "Microphone is off" };
                let b = button(Look::Tool(icon), text, MICROPHONE, x + 40.0, 40.0);
                b.set_on(mic);
                b.setEnabled(ready);
                parts.push(as_view(b));
                x += 80.0 + ui::GAP + 4.0;
                let size = bar.area.map_or(bar.screen.frame().size, |a| a.size);
                let l =
                    label(&format!("{:.0} × {:.0}", size.width, size.height), 12.0, &NSColor::secondaryLabelColor());
                middle(&l, x);
                x += l.frame().size.width.ceil() + ui::GAP + 4.0;
                parts.push(as_view(l));
                let b = button(Look::Title { accent: true }, "Record (Return)", START, x, 84.0);
                b.setEnabled(ready);
                parts.push(as_view(b));
                x += 84.0;
            }
            Stage::Live { recording, paused } => {
                let color = if *paused { NSColor::tertiaryLabelColor() } else { NSColor::systemRedColor() };
                let dot = label("●", 13.0, &color);
                middle(&dot, x + 2.0);
                x += dot.frame().size.width.ceil() + 6.0;
                parts.push(as_view(dot));
                // Room for hours, so the bar does not change width along the way.
                let l = label("0:00:00", 14.0, &NSColor::labelColor());
                middle(&l, x);
                x += l.frame().size.width.ceil() + ui::GAP;
                l.setStringValue(&ns(&time_label(recording.length())));
                bar.time = Some(l.clone());
                parts.push(as_view(l));
                let (icon, text) = if *paused { ("play.fill", "Resume") } else { ("pause.fill", "Pause") };
                parts.push(as_view(button(Look::Round(icon), text, PAUSE, x, ui::CONTROL)));
                x += ui::CONTROL + ui::GAP;
                parts.push(as_view(button(Look::Round("trash"), "Discard", DISCARD, x, ui::CONTROL)));
                x += ui::CONTROL + ui::GAP;
                parts.push(as_view(button(Look::Title { accent: true }, "Stop", STOP, x, 64.0)));
                x += 64.0;
            }
        }
        let width = (x + PAD).ceil();
        view.setFrameSize(NSSize::new(width, HEIGHT));
        let bounds = rect(0.0, 0.0, width, HEIGHT);
        view.addSubview(&ui::round_glass(bounds, NSVisualEffectMaterial::Popover, HEIGHT / 2.0));
        for p in &parts {
            view.addSubview(p);
        }

        let old = bar.panel.frame();
        let at = if old.size.width > 1.0 {
            CGPoint::new((old.origin.x + (old.size.width - width) / 2.0).round(), old.origin.y)
        } else {
            place(&bar.screen, bar.area, width)
        };
        bar.panel.setFrame_display(rect(at.x, at.y, width, HEIGHT), false);
        bar.panel.setContentView(Some(&view));
        bar.panel.makeFirstResponder(Some(&view));
        bar.panel.invalidateShadow();
    });
}

fn as_view<T: objc2::Message + AsRef<NSView>>(v: Retained<T>) -> Retained<NSView> {
    objc2::Message::retain((*v).as_ref())
}

/// Under the area, above it if there is no room, and otherwise inside it.
fn place(screen: &NSScreen, area: Option<CGRect>, width: f64) -> CGPoint {
    const SPACE: f64 = 12.0;
    let (f, v) = (screen.frame(), screen.visibleFrame());
    let (low, high) = (v.origin.y + SPACE, v.origin.y + v.size.height - HEIGHT - SPACE);
    let (centre, y) = match area {
        None => (v.origin.x + v.size.width / 2.0, low + 28.0),
        Some(a) => {
            let bottom = f.origin.y + a.origin.y;
            let (under, above) = (bottom - SPACE - HEIGHT, bottom + a.size.height + SPACE);
            let y = if under >= low {
                under
            } else if above <= high {
                above
            } else {
                bottom.max(v.origin.y) + SPACE
            };
            (f.origin.x + a.origin.x + a.size.width / 2.0, y)
        }
    };
    let (left, right) = (v.origin.x + SPACE, v.origin.x + v.size.width - width - SPACE);
    CGPoint::new((centre - width / 2.0).clamp(left, right.max(left)).round(), y.round())
}

/// Marks the area. Clicks go through it to what is being recorded.
fn outline(screen: &NSScreen, area: CGRect) -> Outline {
    let frame = screen.frame();
    let bounds = rect(0.0, 0.0, frame.size.width, frame.size.height);
    let panel = KeyPanel::new(frame, HUD_LEVEL);
    panel.setIgnoresMouseEvents(true);
    let dim = CAShapeLayer::new();
    let path = CGMutablePath::new();
    unsafe {
        CGMutablePath::add_rect(Some(&path), std::ptr::null(), bounds);
        CGMutablePath::add_rect(Some(&path), std::ptr::null(), area);
    }
    dim.setPath(Some(&path));
    dim.setFillRule(unsafe { kCAFillRuleEvenOdd });
    dim.setFillColor(Some(&NSColor::colorWithWhite_alpha(0.0, 0.3).CGColor()));
    let border = CAShapeLayer::new();
    let edge = unsafe { CGPath::with_rect(ui::inset(area, -1.0), std::ptr::null()) };
    border.setPath(Some(&edge));
    border.setFillColor(None);
    border.setLineWidth(2.0);
    border.setStrokeColor(Some(&NSColor::whiteColor().CGColor()));
    let view = NSView::initWithFrame(NSView::alloc(mtm()), bounds);
    view.setWantsLayer(true);
    if let Some(l) = view.layer() {
        l.addSublayer(&dim);
        l.addSublayer(&border);
    }
    panel.setContentView(Some(&view));
    panel.orderFrontRegardless();
    Outline { panel, dim, border }
}

/// Shows the bar for an area of a screen, or for the whole screen.
pub fn open(screen: Retained<NSScreen>, area: Option<CGRect>) {
    if is_open() {
        return;
    }
    TURN.set(TURN.get() + 1);
    let whole = screen.frame().size;
    // A window can hang over the edge of the screen.
    let area = area.map(|a| {
        let (x, y) = (a.origin.x.clamp(0.0, whole.width), a.origin.y.clamp(0.0, whole.height));
        let right = (a.origin.x + a.size.width).clamp(x, whole.width);
        let top = (a.origin.y + a.size.height).clamp(y, whole.height);
        rect(x, y, right - x, top - y)
    });
    let outline = area.map(|a| outline(&screen, a));
    let panel = KeyPanel::new(rect(0.0, 0.0, 1.0, HEIGHT), HUD_LEVEL);
    panel.setHasShadow(true);
    BAR.set(Some(Bar { panel: panel.clone(), outline, screen, area, stage: Stage::Ready, time: None }));
    fill();
    panel.orderFrontRegardless();
    panel.makeKeyWindow();
}

pub fn is_open() -> bool {
    BAR.with_borrow(|b| b.is_some())
}

/// The recording shortcuts and menu items move an open bar on: start when ready, stop when live.
/// Returns false if there is no bar.
pub fn advance() -> bool {
    enum Next {
        Begin,
        Stop,
        Wait,
    }
    let next = BAR.with_borrow(|b| {
        b.as_ref().map(|b| match b.stage {
            Stage::Ready => Next::Begin,
            Stage::Starting => Next::Wait,
            Stage::Live { .. } => Next::Stop,
        })
    });
    match next {
        Some(Next::Begin) => begin(),
        Some(Next::Stop) => stop(),
        Some(Next::Wait) => {}
        None => return false,
    }
    true
}

/// Takes the bar off the screen.
fn take() -> Option<Bar> {
    let bar = BAR.take()?;
    TURN.set(TURN.get() + 1);
    bar.panel.orderOut(None);
    if let Some(o) = &bar.outline {
        o.panel.orderOut(None);
    }
    app::show_recording(None);
    Some(bar)
}

fn close() {
    // Dropping a bar whose recording is still starting makes the late reply discard it.
    drop(take());
}

fn begin() {
    let options = BAR.with_borrow_mut(|b| {
        let b = b.as_mut().filter(|b| matches!(b.stage, Stage::Ready))?;
        b.stage = Stage::Starting;
        Some(record::Options {
            display: capture::display_id(&b.screen),
            area: b.area.map(|a| Rect::new(a.origin.x, a.origin.y, a.size.width, a.size.height)),
            system_sound: prefs::get(prefs::RECORD_SYSTEM),
            microphone: microphone_on(),
        })
    });
    let Some(options) = options else { return };
    fill();
    let turn = TURN.get();
    record::start(options, move |r| {
        if TURN.get() != turn {
            if let Ok(r) = r {
                r.discard();
            }
            return;
        }
        match r {
            Ok(recording) => live(recording),
            Err(e) => {
                close();
                hud::toast(&format!("Could not record: {e}"));
            }
        }
    });
}

fn live(recording: Recording) {
    BAR.with_borrow_mut(|b| {
        let Some(b) = b else { return };
        b.stage = Stage::Live { recording, paused: false };
        if let Some(o) = &b.outline {
            o.dim.setHidden(true);
            o.border.setStrokeColor(Some(&NSColor::systemRedColor().CGColor()));
        }
        // Hands the keyboard back to the app that is being recorded.
        b.panel.orderOut(None);
        b.panel.setBecomesKeyOnlyIfNeeded(true);
        b.panel.orderFrontRegardless();
    });
    fill();
    tick(TURN.get());
}

fn tick(turn: u64) {
    if TURN.get() != turn {
        return;
    }
    let state = BAR.with_borrow(|b| {
        let b = b.as_ref()?;
        let Stage::Live { recording, .. } = &b.stage else { return None };
        let problem = recording.tick();
        let time = time_label(recording.length());
        if let Some(l) = &b.time {
            l.setStringValue(&ns(&time));
        }
        Some((time, problem))
    });
    let Some((time, problem)) = state else { return };
    if problem.is_some() {
        // The disk is full, for example. Stopping reports it.
        return stop();
    }
    app::show_recording(Some(&time));
    after(200, move || tick(turn));
}

fn pause() {
    BAR.with_borrow_mut(|b| {
        if let Some(Stage::Live { recording, paused }) = b.as_mut().map(|b| &mut b.stage) {
            if *paused {
                recording.resume()
            } else {
                recording.pause()
            }
            *paused = !*paused;
        }
    });
    fill();
}

fn discard() {
    let turn = TURN.get();
    let paused = BAR.with_borrow(|b| match b.as_ref().map(|b| &b.stage) {
        Some(Stage::Live { paused, .. }) => *paused,
        _ => true,
    });
    if !paused {
        pause();
    }
    let sure = !alert("Discard this recording?", "It cannot be brought back.", &["Keep Recording", "Discard"]);
    if TURN.get() != turn {
        return;
    }
    if !sure {
        if !paused {
            pause();
        }
        return;
    }
    if let Some(Bar { stage: Stage::Live { recording, .. }, .. }) = take() {
        recording.discard();
    }
}

/// Ends the recording and shows it. Also called when the system ends it. Does nothing without one.
pub fn stop() {
    let live = BAR.with_borrow(|b| b.as_ref().is_some_and(|b| matches!(b.stage, Stage::Live { .. })));
    if !live {
        return;
    }
    let Some(Bar { stage: Stage::Live { recording, .. }, screen, .. }) = take() else { return };
    SAVING.set(SAVING.get() + 1);
    recording.stop(move |r| {
        match r {
            Ok(path) => show(path, screen),
            Err(e) => hud::toast(&format!("Could not save the recording: {e}")),
        }
        SAVING.set(SAVING.get() - 1);
        if SAVING.get() == 0 {
            WHEN_SAVED.take().into_iter().for_each(|f| f());
        }
    });
}

/// Stops any recording and runs `f` once its file is complete. Returns false, without running it, if there is
/// nothing to wait for.
pub fn finish_then(f: impl FnOnce() + 'static) -> bool {
    stop();
    if SAVING.get() == 0 {
        return false;
    }
    WHEN_SAVED.with_borrow_mut(|w| w.push(Box::new(f)));
    true
}

/// Puts the finished recording in the corner, with its first picture.
fn show(path: PathBuf, screen: Retained<NSScreen>) {
    let url = NSURL::fileURLWithPath(&ns(&path.to_string_lossy()));
    let images = unsafe {
        let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
        let images = AVAssetImageGenerator::assetImageGeneratorWithAsset(&asset);
        images.setMaximumSize(NSSize::new(900.0, 900.0));
        images
    };
    let job = Cell::new(Some(Carry::new((path, screen))));
    let block = RcBlock::new(move |image: *mut objc2_core_graphics::CGImage, _t, _e| {
        let Some(job) = job.take() else { return };
        let image = std::ptr::NonNull::new(image).map(|p| unsafe { objc2_core_foundation::CFRetained::retain(p) });
        let both = Carry::new((job, image));
        on_main(move || {
            let (job, image) = both.take();
            let (path, screen) = job.take();
            match image {
                Some(i) => hud::recording(path, Shot::new(i, 2.0), Some(screen)),
                None => hud::report_save(Ok(path)),
            }
        });
    });
    let start = unsafe { objc2_core_media::CMTime::new(0, 1) };
    unsafe { images.generateCGImageAsynchronouslyForTime_completionHandler(start, &block) };
}
