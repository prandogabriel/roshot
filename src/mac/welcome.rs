//! The first-run window: asks for the screen permission, then shows the one shortcut to remember.

use std::cell::{Cell, OnceCell, RefCell};
use std::process::Command;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_core_foundation::CGSize;
use objc2_core_graphics::{CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess};
use objc2_foundation::{NSBundle, NSNotification, NSObject, NSObjectProtocol};

use super::form::{self, Card, KeyLine, MARGIN, PAD, Pane};
use super::util::*;
use super::{app, hotkeys, prefs};
use crate::keys::Action;

const WIDTH: f64 = 480.0;
const HEIGHT: f64 = 424.0;
const INNER: f64 = WIDTH - 2.0 * MARGIN;

struct Ivars {
    window: OnceCell<Retained<NSWindow>>,
    /// What the window shows now, if anything.
    allowed: Cell<Option<bool>>,
    /// Set by the demo to show a state without the permission being that way.
    pretend: Option<bool>,
}

thread_local!(static OPEN: RefCell<Option<Retained<Welcome>>> = const { RefCell::new(None) });

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OpenShotWelcome"]
    #[ivars = Ivars]
    struct Welcome;

    unsafe impl NSObjectProtocol for Welcome {}

    unsafe impl NSWindowDelegate for Welcome {
        #[unsafe(method(windowWillClose:))]
        fn will_close(&self, _n: &NSNotification) {
            // Closed on purpose: do not come back at the next launch, only when a capture needs it.
            self.remember();
            on_main(|| {
                drop(OPEN.take());
                app::deactivate_if_idle();
            });
        }
    }

    impl Welcome {
        #[unsafe(method(allow:))]
        fn allow(&self, _s: Option<&AnyObject>) {
            // Adds OpenShot to the list there, and the first time also shows the system's own prompt.
            CGRequestScreenCaptureAccess();
            open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture");
        }

        #[unsafe(method(reopen:))]
        fn reopen(&self, _s: Option<&AnyObject>) {
            relaunch();
        }

        #[unsafe(method(done:))]
        fn done(&self, _s: Option<&AnyObject>) {
            if let Some(w) = self.ivars().window.get() {
                w.close();
            }
        }
    }
);

pub fn is_allowed() -> bool {
    CGPreflightScreenCaptureAccess()
}

/// Opens the window, or brings it forward.
pub fn show() {
    open(None);
}

/// Shows one of the two states whatever the permission is, for pictures.
pub fn demo(allowed: bool) {
    open(Some(allowed));
}

fn open(pretend: Option<bool>) {
    app::activate();
    if let Some(w) = OPEN.with_borrow(Clone::clone) {
        if let Some(w) = w.ivars().window.get() {
            w.makeKeyAndOrderFront(None);
        }
        return;
    }
    let w = Welcome::alloc(mtm()).set_ivars(Ivars { window: OnceCell::new(), allowed: Cell::new(None), pretend });
    let w: Retained<Welcome> = unsafe { msg_send![super(w), init] };
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm()),
            rect(0.0, 0.0, WIDTH, HEIGHT),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::FullSizeContentView,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&ns("Welcome to OpenShot"));
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    window.setTitlebarAppearsTransparent(true);
    window.setMovableByWindowBackground(true);
    window.setCollectionBehavior(NSWindowCollectionBehavior::MoveToActiveSpace);
    window.setDelegate(Some(ProtocolObject::from_ref(&*w)));
    let _ = w.ivars().window.set(window.clone());
    w.update();
    window.center();
    OPEN.set(Some(w));
    window.makeKeyAndOrderFront(None);
    poll();
}

/// Closes the window. Returns whether it was open.
pub fn close() -> bool {
    let window = OPEN.with_borrow(|w| w.as_ref().and_then(|w| w.ivars().window.get().cloned()));
    window.map(|w| w.close()).is_some()
}

/// Follows the permission for as long as the window is open.
fn poll() {
    after(1000, || {
        if let Some(w) = OPEN.with_borrow(Clone::clone) {
            w.update();
            poll();
        }
    });
}

impl Welcome {
    fn remember(&self) {
        if self.ivars().pretend.is_none() {
            prefs::set(prefs::WELCOMED, true);
        }
    }

    fn update(&self) {
        let iv = self.ivars();
        let allowed = iv.pretend.unwrap_or_else(is_allowed);
        if iv.allowed.replace(Some(allowed)) == Some(allowed) {
            return;
        }
        if allowed {
            self.remember();
        }
        if let Some(w) = iv.window.get() {
            w.setContentView(Some(&self.content(allowed)));
        }
    }

    fn content(&self, allowed: bool) -> Retained<Pane> {
        let pane = Pane::new(WIDTH, HEIGHT);
        pane.addSubview(&form::app_icon(rect((WIDTH - 88.0) / 2.0, 36.0, 88.0, 88.0)));
        let title = form::centered(form::label("Welcome to OpenShot", 22.0, rect(0.0, 134.0, WIDTH, 28.0)));
        title.setFont(Some(&NSFont::systemFontOfSize_weight(22.0, unsafe { NSFontWeightSemibold })));
        pane.addSubview(&title);
        let line = "Capture, mark up and share your screen from the menu bar.";
        let line = form::centered(form::label(line, 13.0, rect(MARGIN, 166.0, INNER, 17.0)));
        line.setTextColor(Some(&NSColor::secondaryLabelColor()));
        pane.addSubview(&line);

        let card = Card::new(rect(MARGIN, 206.0, INNER, 56.0), 1);
        let icon = symbol("rectangle.inset.filled.badge.record", "")
            .imageWithSymbolConfiguration(&NSImageSymbolConfiguration::configurationWithPointSize_weight(
                20.0,
                unsafe { NSFontWeightRegular },
            ))
            .unwrap_or_default();
        let icon = NSImageView::imageViewWithImage(&icon, mtm());
        icon.setContentTintColor(Some(&NSColor::controlAccentColor()));
        icon.setAccessibilityElement(false);
        icon.setFrameSize(CGSize::new(32.0, 28.0));
        card.trailing(&icon, 0, PAD + 32.0);
        let (mark, color, text) = if allowed {
            ("checkmark.circle.fill", NSColor::systemGreenColor(), "Allowed")
        } else {
            ("exclamationmark.circle.fill", NSColor::systemOrangeColor(), "Not Allowed")
        };
        let status = form::label(text, 13.0, rect(0.0, 0.0, 10.0, 17.0));
        status.sizeToFit();
        let left = card.trailing(&status, 0, INNER - PAD);
        let mark = NSImageView::imageViewWithImage(&symbol(mark, ""), mtm());
        mark.setContentTintColor(Some(&color));
        mark.setAccessibilityElement(false);
        mark.setFrameSize(CGSize::new(18.0, 18.0));
        let left = card.trailing(&mark, 0, left - 3.0);
        let x = PAD + 44.0;
        let detail = "Nothing you capture leaves this Mac.";
        card.caption(0, x, left - x - 10.0, "Screen Recording", detail);
        pane.addSubview(&card);

        let note = |text: &str, y: f64, h: f64| {
            pane.addSubview(&form::centered(form::small(text, rect(MARGIN + 10.0, y, INNER - 20.0, h))));
        };
        let button = |title: &str, action| {
            let b = form::push(title, self, action);
            b.setControlSize(NSControlSize::Large);
            b.sizeToFit();
            let size = b.frame().size;
            b.setFrameSize(CGSize::new(size.width.max(120.0), size.height));
            pane.addSubview(&b);
            b
        };
        let buttons = if allowed {
            let area = prefs::shortcut(Action::Area);
            let (before, caps, after) = match area {
                Some(s) => ("You are ready. Press", s.caps(hotkeys::typed(s.code)), "to capture an area."),
                None => ("You are ready. Choose Capture Area in the menu bar.", vec![], ""),
            };
            pane.addSubview(&KeyLine::new(before, caps, after, rect(MARGIN, 280.0, INNER, 28.0)));
            note(
                "After your first capture, macOS may ask to let OpenShot bypass the private window picker. \
                 Choose Allow.",
                320.0,
                28.0,
            );
            vec![button("Done", sel!(done:))]
        } else {
            note(
                "Turn on OpenShot in System Settings, under Screen & System Audio Recording. \
                 If this window does not notice, reopen OpenShot.",
                294.0,
                28.0,
            );
            vec![button("Quit & Reopen", sel!(reopen:)), button("Open System Settings", sel!(allow:))]
        };
        if let Some(main) = buttons.last() {
            main.setKeyEquivalent(&ns("\r"));
        }
        let total: f64 =
            buttons.iter().map(|b| form::visible_width(b)).sum::<f64>() + 12.0 * (buttons.len() - 1) as f64;
        let mut x = ((WIDTH - total) / 2.0).round();
        for b in &buttons {
            form::place(b, x, HEIGHT - 24.0 - b.frame().size.height);
            x += form::visible_width(b) + 12.0;
        }
        pane
    }
}

/// Quits, and has a small helper open the app again once this process is gone: macOS would otherwise only bring
/// the old one forward. The first-run window comes back to confirm that it worked.
fn relaunch() {
    const WAIT: &str = "i=0; while kill -0 \"$1\" 2>/dev/null && [ $i -lt 100 ]; do sleep 0.1; i=$((i+1)); done; \
                        exec /usr/bin/open \"$2\"";
    let path = NSBundle::mainBundle().bundlePath().to_string();
    let id = std::process::id().to_string();
    prefs::set(prefs::WELCOMED, false);
    // `open` hands its environment on, and the app should start as if from the Finder.
    match Command::new("/bin/sh").args(["-c", WAIT, "sh", &id, &path]).env_clear().spawn() {
        Ok(_) => NSApplication::sharedApplication(mtm()).terminate(None),
        Err(e) => super::hud::toast(&format!("Could not reopen OpenShot: {e}")),
    }
}
