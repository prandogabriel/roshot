//! Menu bar item, permissions and the flow from shortcut to preview.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_core_foundation::CGRect;
use objc2_core_graphics::{CGDisplayBounds, CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess};
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol, NSURL};
use objc2_screen_capture_kit::SCWindow;
use objc2_service_management::{SMAppService, SMAppServiceStatus};

use super::capture::{self, Frozen};
use super::overlay::{self, Picked};
use super::shot::Shot;
use super::util::*;
use super::{demo, hotkeys, hud, prefs, recbar};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action {
    Area,
    Window,
    Screen,
    Text,
    Repeat,
    RecordArea,
    RecordScreen,
}

thread_local! {
    static BUSY: Cell<bool> = const { Cell::new(false) };
    static LAST_AREA: Cell<Option<(u32, CGRect)>> = const { Cell::new(None) };
    static DELEGATE: OnceCell<Retained<Delegate>> = const { OnceCell::new() };
}

struct Ivars {
    status: OnceCell<Retained<NSStatusItem>>,
    menu: OnceCell<Retained<NSMenu>>,
    toggles: RefCell<Vec<(&'static str, Retained<NSMenuItem>)>>,
    shortcuts: RefCell<Vec<(char, Retained<NSMenuItem>)>>,
}

const LOGIN: &str = "login";

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OpenShotDelegate"]
    #[ivars = Ivars]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSApplicationDelegate for Delegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn launched(&self, _n: &NSNotification) {
            self.start();
        }

        // Quitting must not lose the recording that is running.
        #[unsafe(method(applicationShouldTerminate:))]
        fn should_terminate(&self, _a: &NSApplication) -> NSApplicationTerminateReply {
            let wait = recbar::finish_then(|| {
                NSApplication::sharedApplication(mtm()).replyToApplicationShouldTerminate(true);
            });
            if wait { NSApplicationTerminateReply::TerminateLater } else { NSApplicationTerminateReply::TerminateNow }
        }

        // Opening the app again while it runs, for example from Spotlight, should visibly do something.
        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn reopen(&self, _a: &NSApplication, windows: bool) -> bool {
            if !windows && ensure_permission() {
                welcome();
            }
            true
        }
    }

    unsafe impl NSMenuDelegate for Delegate {
        #[unsafe(method(menuNeedsUpdate:))]
        fn refresh(&self, _m: &NSMenu) {
            for (key, item) in self.ivars().toggles.borrow().iter() {
                let on = if *key == LOGIN { login_enabled() } else { prefs::get(key) };
                item.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
            }
        }
    }

    impl Delegate {
        #[unsafe(method(capture:))]
        fn capture(&self, item: &NSMenuItem) {
            let action = match item.tag() {
                0 => Action::Area,
                1 => Action::Window,
                2 => Action::Screen,
                3 => Action::Text,
                4 => Action::Repeat,
                5 => Action::RecordArea,
                _ => Action::RecordScreen,
            };
            // Give the menu time to fade out of the picture.
            after(220, move || perform(action));
        }

        #[unsafe(method(stopRecording:))]
        fn stop_recording(&self, _s: Option<&AnyObject>) {
            recbar::stop();
        }

        #[unsafe(method(toggle:))]
        fn toggle(&self, item: &NSMenuItem) {
            let key = self.ivars().toggles.borrow().iter().find(|(_, i)| **i == *item).map(|(k, _)| *k);
            match key {
                Some(LOGIN) => toggle_login(),
                Some(prefs::SYSTEM_KEYS) => {
                    let on = !prefs::get(prefs::SYSTEM_KEYS);
                    prefs::set(prefs::SYSTEM_KEYS, on);
                    self.apply_shortcuts();
                    if on {
                        explain_system_keys();
                    }
                }
                Some(k) => prefs::set(k, !prefs::get(k)),
                None => {}
            }
        }

        #[unsafe(method(chooseFolder:))]
        fn choose_folder(&self, _s: Option<&AnyObject>) {
            let panel = NSOpenPanel::openPanel(mtm());
            panel.setCanChooseFiles(false);
            panel.setCanChooseDirectories(true);
            panel.setCanCreateDirectories(true);
            panel.setPrompt(Some(&ns("Save Here")));
            #[allow(deprecated)]
            NSApplication::sharedApplication(mtm()).activateIgnoringOtherApps(true);
            if panel.runModal() == NSModalResponseOK
                && let Some(path) = panel.URL().and_then(|u| u.path())
            {
                prefs::set_save_dir(&path.to_string());
                hud::toast(&format!("Screenshots will be saved to {path}"));
            }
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
        hotkeys::install();
        self.apply_shortcuts();
        if demo::requested() {
            return demo::run();
        }
        if ensure_permission() && !prefs::get(prefs::WELCOMED) {
            prefs::set(prefs::WELCOMED, true);
            welcome();
        }
    }

    fn apply_shortcuts(&self) {
        let command = prefs::get(prefs::SYSTEM_KEYS);
        let ok = hotkeys::register(command);
        let mods = NSEventModifierFlags::Shift
            | if command { NSEventModifierFlags::Command } else { NSEventModifierFlags::Option };
        for (key, item) in self.ivars().shortcuts.borrow().iter() {
            item.setKeyEquivalent(&ns(&key.to_string()));
            item.setKeyEquivalentModifierMask(mods);
        }
        if !ok {
            hud::toast("Another app is using one of the OpenShot shortcuts");
        }
    }

    fn build_status_menu(&self) {
        let menu = NSMenu::new(mtm());
        menu.setDelegate(Some(ProtocolObject::from_ref(self)));
        let add = |title: &str, icon: Option<&str>, action: Sel| {
            let item = menu_item(title, action, "");
            unsafe { item.setTarget(Some(self)) };
            if let Some(icon) = icon {
                item.setImage(Some(&symbol(icon, title)));
            }
            menu.addItem(&item);
            item
        };
        for (i, (title, icon, action)) in [
            ("Capture Area", "rectangle.dashed", Action::Area),
            ("Capture Window", "macwindow", Action::Window),
            ("Capture Screen", "display", Action::Screen),
            ("Copy Text from Screen", "text.viewfinder", Action::Text),
            ("Repeat Last Area", "arrow.clockwise", Action::Repeat),
            ("Record Area", "record.circle", Action::RecordArea),
            ("Record Screen", "menubar.dock.rectangle.badge.record", Action::RecordScreen),
        ]
        .into_iter()
        .enumerate()
        {
            if action == Action::RecordArea {
                menu.addItem(&NSMenuItem::separatorItem(mtm()));
            }
            let item = add(title, Some(icon), sel!(capture:));
            item.setTag(i as isize);
            if let Some((_, key, _)) = hotkeys::KEYS.iter().find(|(a, ..)| *a == action) {
                self.ivars().shortcuts.borrow_mut().push((*key, item));
            }
        }
        menu.addItem(&NSMenuItem::separatorItem(mtm()));
        for (key, title) in [
            (prefs::COPY, "Copy After Capture"),
            (prefs::SOUND, "Play Sound"),
            (LOGIN, "Open at Login"),
            (prefs::SYSTEM_KEYS, "Use ⇧⌘ Shortcuts"),
        ] {
            let item = add(title, None, sel!(toggle:));
            self.ivars().toggles.borrow_mut().push((key, item));
        }
        menu.addItem(&NSMenuItem::separatorItem(mtm()));
        add("Open Captures Folder", None, sel!(openFolder:));
        add("Change Folder…", None, sel!(chooseFolder:));
        menu.addItem(&NSMenuItem::separatorItem(mtm()));
        menu.addItem(&menu_item("Quit OpenShot", sel!(terminate:), "q"));

        let status = NSStatusBar::systemStatusBar().statusItemWithLength(NSSquareStatusItemLength);
        let _ = self.ivars().status.set(status);
        let _ = self.ivars().menu.set(menu);
        self.show_recording(None);
    }

    fn show_recording(&self, time: Option<&str>) {
        let Some(status) = self.ivars().status.get() else { return };
        let Some(b) = status.button(mtm()) else { return };
        let (icon, text) = match time {
            Some(_) => ("stop.circle.fill", "Stop Recording"),
            None => ("camera.viewfinder", "OpenShot"),
        };
        // Without a menu, a click goes to the button's action.
        let menu = if time.is_some() { None } else { self.ivars().menu.get() };
        status.setMenu(menu.map(|m| &**m));
        unsafe {
            b.setTarget(Some(self));
            b.setAction(Some(sel!(stopRecording:)));
        }
        let image = symbol(icon, text);
        image.setTemplate(true);
        b.setImage(Some(&image));
        b.setImagePosition(NSCellImagePosition::ImageLeading);
        b.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(12.0, unsafe { NSFontWeightRegular })));
        b.setTitle(&ns(&time.map(|t| format!(" {t}")).unwrap_or_default()));
        b.setToolTip(Some(&ns(text)));
        status.setLength(if time.is_some() { NSVariableStatusItemLength } else { NSSquareStatusItemLength });
    }
}

fn menu_item(title: &str, action: Sel, key: &str) -> Retained<NSMenuItem> {
    unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm()), &ns(title), Some(action), &ns(key))
    }
}

/// Only visible while the editor is open. Its items reach whichever view has focus.
fn build_main_menu() {
    let bar = NSMenu::new(mtm());
    for (title, items) in [
        ("OpenShot", &[("Hide OpenShot", sel!(hide:), "h"), ("Quit OpenShot", sel!(terminate:), "q")][..]),
        ("File", &[("Save", sel!(saveDocument:), "s"), ("Close", sel!(performClose:), "w")][..]),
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
            menu.addItem(&menu_item(t, *a, k));
        }
        let holder = NSMenuItem::new(mtm());
        holder.setSubmenu(Some(&menu));
        bar.addItem(&holder);
    }
    NSApplication::sharedApplication(mtm()).setMainMenu(Some(&bar));
}

/// Turns the menu bar item into a stop button with the time, and back.
pub fn show_recording(time: Option<&str>) {
    DELEGATE.with(|d| {
        if let Some(d) = d.get() {
            d.show_recording(time);
        }
    });
}

/// Shows the app in the Dock and brings it forward, for the editor.
pub fn activate() {
    let app = NSApplication::sharedApplication(mtm());
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

pub fn alert(title: &str, text: &str, buttons: &[&str]) -> bool {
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

fn welcome() {
    let k = if prefs::get(prefs::SYSTEM_KEYS) { "⇧⌘" } else { "⌥⇧" };
    hud::toast(&format!("OpenShot is in your menu bar. Press {k}4 to capture an area"));
}

fn ensure_permission() -> bool {
    if CGPreflightScreenCaptureAccess() {
        return true;
    }
    // Adds OpenShot to the list in System Settings, and the first time shows the system's own prompt.
    CGRequestScreenCaptureAccess();
    if alert(
        "Allow OpenShot to see your screen",
        "Turn on OpenShot under Privacy & Security, Screen & System Audio Recording. \
         Then quit and open OpenShot again. Screenshots never leave your Mac.",
        &["Open System Settings", "Later"],
    ) {
        open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture");
    }
    false
}

fn explain_system_keys() {
    if alert(
        "Turn off the macOS shortcuts first",
        "macOS already uses ⇧⌘3, ⇧⌘4 and ⇧⌘5. In Keyboard settings, choose Keyboard Shortcuts, \
         then Screenshots, and untick them so that OpenShot receives the keys.",
        &["Open Keyboard Settings", "OK"],
    ) {
        open_url("x-apple.systempreferences:com.apple.Keyboard-Settings.extension");
    }
}

fn login_enabled() -> bool {
    unsafe { SMAppService::mainAppService().status() == SMAppServiceStatus::Enabled }
}

fn toggle_login() {
    let service = unsafe { SMAppService::mainAppService() };
    let result =
        unsafe { if login_enabled() { service.unregisterAndReturnError() } else { service.registerAndReturnError() } };
    if let Err(e) = result {
        hud::toast(&e.localizedDescription().to_string());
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
    if matches!(action, Action::RecordArea | Action::RecordScreen) && recbar::advance() {
        return;
    }
    if !ensure_permission() {
        return;
    }
    let here = current_display();
    if action == Action::RecordScreen {
        if let Some(screen) = screen_with(here) {
            recbar::open(screen, None);
        }
        return;
    }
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
        Action::RecordScreen => {}
        Action::RecordArea => {
            let screens: Vec<_> = frozen.iter().map(|f| f.screen.clone()).collect();
            overlay::open(frozen, false, move |picked| {
                let (id, area) = match picked {
                    Some(Picked::Area { display, rect, .. }) => (display, rect),
                    Some(Picked::Window(w)) => match window_area(&w, &screens) {
                        Some(found) => found,
                        None => return,
                    },
                    None => return,
                };
                if let Some(screen) = screen_with(id) {
                    recbar::open(screen, Some(area));
                }
            });
        }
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

/// The display that shows most of a window, and the window's place on it from the bottom left.
fn window_area(w: &SCWindow, screens: &[Retained<NSScreen>]) -> Option<(u32, CGRect)> {
    let f = unsafe { w.frame() };
    let overlap = |a: CGRect| {
        let side = |a0: f64, al: f64, b0: f64, bl: f64| ((a0 + al).min(b0 + bl) - a0.max(b0)).max(0.0);
        side(a.origin.x, a.size.width, f.origin.x, f.size.width)
            * side(a.origin.y, a.size.height, f.origin.y, f.size.height)
    };
    let displays = screens.iter().map(|s| capture::display_id(s)).map(|id| (id, CGDisplayBounds(id)));
    let (id, d) = displays.max_by(|a, b| overlap(a.1).total_cmp(&overlap(b.1)))?;
    let y = d.size.height - (f.origin.y - d.origin.y) - f.size.height;
    Some((id, rect(f.origin.x - d.origin.x, y, f.size.width, f.size.height)))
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
    let delegate = Delegate::alloc(mtm()).set_ivars(Ivars {
        status: OnceCell::new(),
        menu: OnceCell::new(),
        toggles: RefCell::default(),
        shortcuts: RefCell::default(),
    });
    let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    DELEGATE.with(|d| d.set(delegate).ok());
    app.run();
}
