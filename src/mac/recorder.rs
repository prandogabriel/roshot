//! A field that records a keyboard shortcut: click it, press the keys, done.

use std::cell::Cell;

use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::*;
use objc2_core_foundation::CGRect;
use objc2_foundation::{NSObjectProtocol, NSRect};

use super::util::*;
use super::{hotkeys, prefs, ui};
use crate::keys::{Action, Mods, Shortcut};

/// Called with the new shortcut, or `None` to clear it. Returns false to refuse it and keep listening.
type Save = Box<dyn Fn(Action, Option<Shortcut>) -> bool>;

pub struct Ivars {
    action: Action,
    save: Save,
    listening: Cell<bool>,
    held: Cell<Mods>,
}

const ESCAPE: u16 = 53;
const DELETE: [u16; 2] = [51, 117];
const TAB: u16 = 48;
/// Space and Return.
const PRESS: [u16; 2] = [49, 36];

define_class!(
    #[unsafe(super(NSView, NSResponder, objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OpenShotRecorder"]
    #[ivars = Ivars]
    pub struct Recorder;

    unsafe impl NSObjectProtocol for Recorder {}

    impl Recorder {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        // Like a button: Tab only stops here when the user has turned on keyboard navigation.
        #[unsafe(method(canBecomeKeyView))]
        fn can_become_key_view(&self) -> bool {
            NSApplication::sharedApplication(mtm()).isFullKeyboardAccessEnabled()
        }

        #[unsafe(method(resignFirstResponder))]
        fn resign(&self) -> bool {
            self.stop();
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, e: &NSEvent) {
            let p = self.convertPoint_fromView(e.locationInWindow(), None);
            if self.can_clear() && p.x >= self.clear_box().origin.x {
                (self.ivars().save)(self.ivars().action, None);
            } else {
                self.listen();
            }
        }

        // Combinations with Command arrive here first, before the menu bar can act on them.
        #[unsafe(method(performKeyEquivalent:))]
        fn key_equivalent(&self, e: &NSEvent) -> bool {
            self.ivars().listening.get() && self.key(e)
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, e: &NSEvent) {
            if !self.key(e) {
                unsafe { msg_send![super(self), keyDown: e] }
            }
        }

        #[unsafe(method(flagsChanged:))]
        fn flags_changed(&self, e: &NSEvent) {
            self.ivars().held.set(mods(e));
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(accessibilityPerformPress))]
        fn accessibility_press(&self) -> bool {
            self.listen();
            true
        }

        #[unsafe(method(focusRingMaskBounds))]
        fn focus_bounds(&self) -> NSRect {
            self.bounds()
        }

        #[unsafe(method(drawFocusRingMask))]
        fn draw_focus(&self) {
            ui::rounded(self.bounds(), 6.0).fill();
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _r: NSRect) {
            self.paint();
        }
    }
);

fn mods(e: &NSEvent) -> Mods {
    let f = e.modifierFlags();
    [
        (NSEventModifierFlags::Control, Mods::CONTROL),
        (NSEventModifierFlags::Option, Mods::OPTION),
        (NSEventModifierFlags::Shift, Mods::SHIFT),
        (NSEventModifierFlags::Command, Mods::COMMAND),
    ]
    .into_iter()
    .filter(|(flag, _)| f.contains(*flag))
    .fold(Mods::default(), |all, (_, m)| all.with(m))
}

impl Recorder {
    pub fn new(action: Action, frame: CGRect, save: Save) -> Retained<Self> {
        let ivars = Ivars { action, save, listening: Cell::new(false), held: Cell::default() };
        let this: Retained<Self> =
            unsafe { msg_send![super(Self::alloc(mtm()).set_ivars(ivars)), initWithFrame: frame] };
        this.setToolTip(Some(&ns("Click, then press the new shortcut. Delete removes it, Escape cancels")));
        this.setAccessibilityElement(true);
        this.setAccessibilityRole(Some(unsafe { NSAccessibilityButtonRole }));
        this.setAccessibilityLabel(Some(&ns(&format!("Shortcut for {}", action.info().title))));
        this.refresh();
        this
    }

    /// Shows the stored shortcut again after it changed.
    pub fn refresh(&self) {
        let text = prefs::shortcut(self.ivars().action).map_or("None".into(), hotkeys::label);
        unsafe { self.setAccessibilityValue(Some(&*ns(&text))) };
        self.setNeedsDisplay(true);
    }

    pub fn listen(&self) {
        let Some(w) = self.window() else { return };
        w.makeFirstResponder(Some(self));
        self.ivars().held.set(Mods::default());
        if !self.ivars().listening.replace(true) {
            hotkeys::suspend();
        }
        self.setNeedsDisplay(true);
    }

    /// Stops listening without a change.
    pub fn stop(&self) {
        if self.ivars().listening.replace(false) {
            hotkeys::apply();
            self.setNeedsDisplay(true);
        }
    }

    fn finish(&self) {
        self.stop();
        if !NSApplication::sharedApplication(mtm()).isFullKeyboardAccessEnabled()
            && let Some(w) = self.window()
        {
            w.makeFirstResponder(None);
        }
    }

    /// Returns whether the key was used.
    fn key(&self, e: &NSEvent) -> bool {
        let iv = self.ivars();
        let (code, mods) = (e.keyCode(), mods(e));
        let plain = mods == Mods::default();
        if plain && DELETE.contains(&code) {
            (iv.save)(iv.action, None);
            self.finish();
            return true;
        }
        if !iv.listening.get() {
            let press = plain && PRESS.contains(&code);
            if press {
                self.listen();
            }
            return press;
        }
        if code == TAB && (plain || mods == Mods::SHIFT) {
            self.stop();
            return false;
        }
        // A held key repeats, which would beat the same refusal in again and again.
        if e.isARepeat() {
            return true;
        }
        if (plain && code == ESCAPE) || (iv.save)(iv.action, Some(Shortcut { code, mods })) {
            self.finish();
        }
        true
    }

    fn can_clear(&self) -> bool {
        !self.ivars().listening.get() && prefs::shortcut(self.ivars().action).is_some()
    }

    fn clear_box(&self) -> CGRect {
        let b = self.bounds().size;
        rect(b.width - b.height, 0.0, b.height, b.height)
    }

    fn paint(&self) {
        let iv = self.ivars();
        let b = self.bounds();
        let listening = iv.listening.get();
        ui::surface().set();
        ui::rounded(b, 6.0).fill();
        if listening { NSColor::controlAccentColor() } else { NSColor::labelColor().colorWithAlphaComponent(0.18) }
            .set();
        ui::rounded(ui::inset(b, 0.5), 5.5).stroke();
        let (text, color) = match (listening, prefs::shortcut(iv.action)) {
            (true, _) if iv.held.get() != Mods::default() => (iv.held.get().to_string(), NSColor::labelColor()),
            (true, _) => ("Press Keys…".into(), NSColor::secondaryLabelColor()),
            (_, Some(s)) => (hotkeys::label(s), NSColor::labelColor()),
            _ => ("Record Shortcut".into(), NSColor::secondaryLabelColor()),
        };
        ui::draw_text(&text, 13.0, &color, b);
        if self.can_clear() {
            ui::draw_symbol("xmark.circle.fill", 12.0, &NSColor::secondaryLabelColor(), self.clear_box());
        }
    }
}
