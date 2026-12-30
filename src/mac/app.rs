//! Menu bar item, permissions and the flow from shortcut to preview.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_core_foundation::CGRect;
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol, NSURL};

use super::capture::{self, Frozen};
use super::overlay::{self, Picked};
use super::shot::Shot;
use super::util::*;
use super::{demo, hotkeys, hud, prefs, settings, tour, welcome};
use crate::keys::{self, ACTIONS, Action};

thread_local! {
    static BUSY: Cell<bool> = const { Cell::new(false) };
    static LAST_AREA: Cell<Option<(u32, CGRect)>> = const { Cell::new(None) };
    static DELEGATE: OnceCell<Retained<Delegate>> = const { OnceCell::new() };
}

struct Ivars {
    status: OnceCell<Retained<NSStatusItem>>,
    /// One menu item for each of [`ACTIONS`].
    captures: RefCell<Vec<Retained<NSMenuItem>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RoshotDelegate"]
    #[ivars = Ivars]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSApplicationDelegate for Delegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn launched(&self, _n: &NSNotification) {
            self.start();
        }

        // Opening the app again while it runs, for example from Spotlight, should visibly do something.
        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn reopen(&self, _a: &NSApplication, _windows: bool) -> bool {
            if !has_regular_window() {
                if welcome::is_allowed() { settings::show(None) } else { welcome::show() }
            }
            true
        }
    }

    unsafe impl NSMenuDelegate for Delegate {
        // Shortcuts, and the keyboard layout that names their keys, can change at any time.
        #[unsafe(method(menuNeedsUpdate:))]
        fn refresh(&self, _m: &NSMenu) {
            for (item, info) in self.ivars().captures.borrow().iter().zip(ACTIONS) {
                let (key, mods) = match prefs::shortcut(info.action) {
                    Some(s) => (keys::menu_key(s.code, hotkeys::typed(s.code)), menu_mods(s.mods)),
                    None => (None, NSEventModifierFlags::empty()),
                };
                item.setKeyEquivalent(&ns(&key.map(String::from).unwrap_or_default()));
                item.setKeyEquivalentModifierMask(mods);
            }
        }
    }

    impl Delegate {
        #[unsafe(method(capture:))]
        fn capture(&self, item: &NSMenuItem) {
            let Some(action) = ACTIONS.get(item.tag() as usize).map(|i| i.action) else { return };
            // Give the menu time to fade out of the picture.
            after(220, move || perform(action));
        }

        #[unsafe(method(openSettings:))]
        fn open_settings(&self, _s: Option<&AnyObject>) {
            settings::show(None);
        }

        #[unsafe(method(openAbout:))]
        fn open_about(&self, _s: Option<&AnyObject>) {
            settings::show(Some(settings::Tab::About));
        }

        #[unsafe(method(openFolder:))]
        fn open_folder(&self, _s: Option<&AnyObject>) {
            let dir = prefs::save_dir();
            let _ = std::fs::create_dir_all(&dir);
            NSWorkspace::sharedWorkspace().openURL(&NSURL::fileURLWithPath(&ns(&dir.to_string_lossy())));
        }
    }
);

impl Delegate {
    fn start(&self) {
        self.build_status_menu();
        build_main_menu();
        prefs::migrate();
        hotkeys::install();
        let registered = hotkeys::apply();
        if demo::requested() {
            return demo::run();
        }
        if tour::requested() {
            return tour::run();
        }
        if !registered {
            hud::toast("Another app is using one of the Roshot shortcuts");
        }
        if !prefs::get(prefs::WELCOMED) {
            welcome::show();
        }
    }

    fn build_status_menu(&self) {
        let menu = NSMenu::new(mtm());
        menu.setDelegate(Some(ProtocolObject::from_ref(self)));
        let add = |title: &str, icon: &str, action: Sel, key: &str| {
            let item = menu_item(title, action, key);
            unsafe { item.setTarget(Some(self)) };
            item.setImage(Some(&symbol(icon, "")));
            menu.addItem(&item);
            item
        };
        for (i, info) in ACTIONS.iter().enumerate() {
            let item = add(info.title, info.icon, sel!(capture:), "");
            item.setTag(i as isize);
            // The key already follows the user's layout.
            item.setAllowsAutomaticKeyEquivalentLocalization(false);
            self.ivars().captures.borrow_mut().push(item);
        }
        menu.addItem(&NSMenuItem::separatorItem(mtm()));
        add("Open Screenshots Folder", "folder", sel!(openFolder:), "");
        menu.addItem(&NSMenuItem::separatorItem(mtm()));
        add("Settings…", "gearshape", sel!(openSettings:), ",");
        let quit = menu_item("Quit Roshot", sel!(terminate:), "q");
        quit.setImage(Some(&symbol("power", "")));
        menu.addItem(&quit);

        let status = NSStatusBar::systemStatusBar().statusItemWithLength(NSSquareStatusItemLength);
        if let Some(b) = status.button(mtm()) {
            let icon = menu_bar_mark();
            icon.setTemplate(true);
            b.setImage(Some(&icon));
        }
        status.setMenu(Some(&menu));
        let _ = self.ivars().status.set(status);
    }
}

fn menu_item(title: &str, action: Sel, key: &str) -> Retained<NSMenuItem> {
    unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm()), &ns(title), Some(action), &ns(key))
    }
}

fn menu_mods(mods: keys::Mods) -> NSEventModifierFlags {
    [
        (keys::Mods::CONTROL, NSEventModifierFlags::Control),
        (keys::Mods::OPTION, NSEventModifierFlags::Option),
        (keys::Mods::SHIFT, NSEventModifierFlags::Shift),
        (keys::Mods::COMMAND, NSEventModifierFlags::Command),
    ]
    .into_iter()
    .filter(|m| mods.has(m.0))
    .fold(NSEventModifierFlags::empty(), |all, m| all | m.1)
}

/// Only visible while a regular window is open. Its items reach whichever view has focus.
fn build_main_menu() {
    let separator = ("", sel!(self), "");
    let bar = NSMenu::new(mtm());
    for (title, items) in [
        (
            "Roshot",
            &[
                ("About Roshot", sel!(openAbout:), ""),
                separator,
                ("Settings…", sel!(openSettings:), ","),
                separator,
                ("Hide Roshot", sel!(hide:), "h"),
                ("Quit Roshot", sel!(terminate:), "q"),
            ][..],
        ),
        (
            "File",
            &[
                ("Save", sel!(saveDocument:), "s"),
                ("Save As…", sel!(saveDocumentAs:), "S"),
                ("Close", sel!(performClose:), "w"),
            ][..],
        ),
        (
            "Edit",
            &[
                ("Undo", sel!(undo:), "z"),
                ("Redo", sel!(redo:), "Z"),
                ("Cut", sel!(cut:), "x"),
                ("Copy", sel!(copy:), "c"),
                ("Paste", sel!(paste:), "v"),
                ("Select All", sel!(selectAll:), "a"),
            ][..],
        ),
    ] {
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm()), &ns(title));
        for (t, a, k) in items {
            let item = if t.is_empty() { NSMenuItem::separatorItem(mtm()) } else { menu_item(t, *a, k) };
            menu.addItem(&item);
        }
        let holder = NSMenuItem::new(mtm());
        holder.setSubmenu(Some(&menu));
        bar.addItem(&holder);
    }
    NSApplication::sharedApplication(mtm()).setMainMenu(Some(&bar));
}

/// Shows the app in the Dock and brings it forward, for windows such as the editor and the settings.
pub fn activate() {
    let app = NSApplication::sharedApplication(mtm());
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

/// Whether a window with a title bar is open: the editor, the settings or the welcome window.
fn has_regular_window() -> bool {
    NSApplication::sharedApplication(mtm()).windows().iter().any(|w| {
        w.styleMask().contains(NSWindowStyleMask::Titled)
            && w.canBecomeMainWindow()
            && (w.isVisible() || w.isMiniaturized())
    })
}

/// Undoes [`activate`] once the last regular window is gone. Call it after a window has closed, not while it is
/// closing, for example through [`on_main`].
pub fn deactivate_if_idle() {
    if !has_regular_window() {
        NSApplication::sharedApplication(mtm()).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    }
}

/// The display under the mouse.
fn current_display() -> u32 {
    let m = NSEvent::mouseLocation();
    NSScreen::screens(mtm())
        .iter()
        .find(|s| {
            let f = s.frame();
            m.x >= f.origin.x
                && m.x < f.origin.x + f.size.width
                && m.y >= f.origin.y
                && m.y <= f.origin.y + f.size.height
        })
        .map_or(0, |s| capture::display_id(&s))
}

fn screen_with(id: u32) -> Option<Retained<NSScreen>> {
    NSScreen::screens(mtm()).iter().find(|s| capture::display_id(s) == id)
}

pub fn perform(action: Action) {
    // A second press while the first is still working would stack two overlays.
    if BUSY.get() || overlay::is_open() {
        return;
    }
    if !welcome::is_allowed() {
        return welcome::show();
    }
    // Trying the shortcut is what the welcome window asks for. Take it out of the picture first.
    if welcome::close() {
        return after(200, move || perform(action));
    }
    let here = current_display();
    let last = LAST_AREA.get();
    let only = match action {
        Action::Screen => Some(here),
        Action::Repeat => match last {
            Some((id, _)) => Some(id),
            None => return hud::toast("Capture an area first, then repeat it"),
        },
        _ => None,
    };
    BUSY.set(true);
    capture::freeze(only, move |frozen| {
        BUSY.set(false);
        match frozen {
            Ok(f) => captured(action, f, here, last),
            Err(e) => hud::toast(&e),
        }
    });
}

fn captured(action: Action, mut frozen: Vec<Frozen>, here: u32, last: Option<(u32, CGRect)>) {
    match action {
        Action::Screen => {
            let f = frozen.remove(0);
            deliver(Shot::new(f.image, f.scale), Some(f.screen));
        }
        Action::Repeat => {
            if let Some((_, r)) = last
                && let Some(shot) = overlay::crop(&frozen[0], r)
            {
                deliver(shot, Some(frozen.remove(0).screen));
            } else {
                hud::toast("That area is no longer on screen");
            }
        }
        Action::Area | Action::Window | Action::Text => {
            overlay::open(frozen, action == Action::Window, move |picked| match picked {
                Some(Picked::Area { shot, display, rect }) => {
                    if action == Action::Text {
                        hud::copy_text_from(&shot);
                    } else {
                        LAST_AREA.set(Some((display, rect)));
                        deliver(shot, screen_with(display));
                    }
                }
                Some(Picked::Window(w)) => capture::window(&w, move |r| match r {
                    Ok(shot) if action == Action::Text => hud::copy_text_from(&shot),
                    Ok(shot) => deliver(shot, screen_with(here)),
                    Err(e) => hud::toast(&e),
                }),
                None => {}
            });
        }
    }
}

fn deliver(shot: Rc<Shot>, screen: Option<Retained<NSScreen>>) {
    if prefs::get(prefs::SOUND) {
        let path = "/System/Library/Components/CoreAudio.component/Contents/SharedSupport/SystemSounds/system/Screen Capture.aif";
        if let Some(s) = NSSound::initWithContentsOfFile_byReference(objc2::AnyThread::alloc(), &ns(path), true) {
            s.play();
        }
    }
    if prefs::get(prefs::COPY) {
        shot.copy(|ok| {
            if !ok {
                hud::toast("Could not copy the image");
            }
        });
    }
    hud::preview(shot, screen);
}

pub fn run() {
    let app = NSApplication::sharedApplication(mtm());
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let delegate = Delegate::alloc(mtm()).set_ivars(Ivars { status: OnceCell::new(), captures: RefCell::default() });
    let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    DELEGATE.with(|d| d.set(delegate).ok());
    app.run();
}
