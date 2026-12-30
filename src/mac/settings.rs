//! The settings window: General, Shortcuts and About.

use std::cell::{Cell, OnceCell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_core_foundation::CGSize;
use objc2_foundation::{
    NSArray, NSBundle, NSHomeDirectory, NSNotification, NSObject, NSObjectProtocol, NSString, NSURL,
};
use objc2_service_management::{SMAppService, SMAppServiceStatus};

use super::form::{self, Caption, Card, MARGIN, PAD, Pane};
use super::recorder::Recorder;
use super::util::*;
use super::{app, hotkeys, hud, prefs};
use crate::keys::{self, ACTIONS, Action, Shortcut};

const WIDTH: f64 = 540.0;
const INNER: f64 = WIDTH - 2.0 * MARGIN;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tab {
    General,
    Shortcuts,
    About,
}

/// Tab, title, SF Symbol.
const TABS: [(Tab, &str, &str); 3] = [
    (Tab::General, "General", "gearshape"),
    (Tab::Shortcuts, "Shortcuts", "keyboard"),
    (Tab::About, "About", "info.circle"),
];

/// The switches, by tag.
#[derive(Clone, Copy)]
enum Switch {
    Login,
    Copy,
    Sound,
}
const SWITCHES: [Switch; 3] = [Switch::Login, Switch::Copy, Switch::Sound];

struct Row {
    recorder: Retained<Recorder>,
    caption: Caption,
}

struct Ivars {
    window: OnceCell<Retained<NSWindow>>,
    tab: Cell<Tab>,
    switches: RefCell<Vec<Retained<NSSwitch>>>,
    folder: RefCell<Option<Caption>>,
    rows: RefCell<Vec<Row>>,
}

thread_local!(static OPEN: RefCell<Option<Retained<Settings>>> = const { RefCell::new(None) });

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OpenShotSettings"]
    #[ivars = Ivars]
    struct Settings;

    unsafe impl NSObjectProtocol for Settings {}

    unsafe impl NSWindowDelegate for Settings {
        // Open at login and the macOS shortcuts can change in System Settings meanwhile.
        #[unsafe(method(windowDidBecomeKey:))]
        fn became_key(&self, _n: &NSNotification) {
            self.refresh();
        }

        #[unsafe(method(windowDidResignKey:))]
        fn resigned_key(&self, _n: &NSNotification) {
            self.stop_recording();
        }

        #[unsafe(method(windowWillClose:))]
        fn will_close(&self, _n: &NSNotification) {
            self.stop_recording();
            on_main(|| {
                drop(OPEN.take());
                app::deactivate_if_idle();
            });
        }
    }

    unsafe impl NSToolbarDelegate for Settings {
        #[unsafe(method_id(toolbar:itemForItemIdentifier:willBeInsertedIntoToolbar:))]
        fn toolbar_item(&self, _t: &NSToolbar, id: &NSString, _insert: bool) -> Option<Retained<NSToolbarItem>> {
            self.item(id)
        }

        #[unsafe(method_id(toolbarDefaultItemIdentifiers:))]
        fn default_items(&self, _t: &NSToolbar) -> Retained<NSArray<NSString>> {
            tab_names()
        }

        #[unsafe(method_id(toolbarAllowedItemIdentifiers:))]
        fn allowed_items(&self, _t: &NSToolbar) -> Retained<NSArray<NSString>> {
            tab_names()
        }

        #[unsafe(method_id(toolbarSelectableItemIdentifiers:))]
        fn selectable_items(&self, _t: &NSToolbar) -> Retained<NSArray<NSString>> {
            tab_names()
        }
    }

    impl Settings {
        #[unsafe(method(selectTab:))]
        fn select_tab(&self, item: &NSToolbarItem) {
            if let Some(t) = TABS.get(item.tag() as usize)
                && t.0 != self.ivars().tab.get()
            {
                self.select(t.0, true);
            }
        }

        #[unsafe(method(flip:))]
        fn flip(&self, s: &NSSwitch) {
            let on = s.state() == NSControlStateValueOn;
            match SWITCHES[s.tag() as usize] {
                Switch::Login => set_login(on),
                Switch::Copy => prefs::set(prefs::COPY, on),
                Switch::Sound => prefs::set(prefs::SOUND, on),
            }
            self.refresh();
        }

        #[unsafe(method(chooseFolder:))]
        fn choose_folder(&self, _s: Option<&AnyObject>) {
            let Some(window) = self.ivars().window.get() else { return };
            let panel = NSOpenPanel::openPanel(mtm());
            panel.setCanChooseFiles(false);
            panel.setCanChooseDirectories(true);
            panel.setCanCreateDirectories(true);
            panel.setPrompt(Some(&ns("Choose")));
            panel.setMessage(Some(&ns("Choose where OpenShot saves screenshots")));
            let chosen = panel.clone();
            let done = block2::RcBlock::new(move |answer: NSModalResponse| {
                if answer == NSModalResponseOK
                    && let Some(path) = chosen.URL().and_then(|u| u.path())
                {
                    prefs::set_save_dir(&path.to_string());
                    if let Some(s) = OPEN.with_borrow(Clone::clone) {
                        s.refresh();
                    }
                }
            });
            panel.beginSheetModalForWindow_completionHandler(window, &done);
        }

        #[unsafe(method(showFolder:))]
        fn show_folder(&self, _s: Option<&AnyObject>) {
            let dir = prefs::save_dir();
            let _ = std::fs::create_dir_all(&dir);
            let url = NSURL::fileURLWithPath(&ns(&dir.to_string_lossy()));
            NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
        }

        #[unsafe(method(restoreShortcuts:))]
        fn restore(&self, _s: Option<&AnyObject>) {
            self.stop_recording();
            prefs::restore_shortcuts();
            hotkeys::apply();
            self.refresh();
        }

        #[unsafe(method(openKeyboardSettings:))]
        fn open_keyboard_settings(&self, _s: Option<&AnyObject>) {
            open_url("x-apple.systempreferences:com.apple.Keyboard-Settings.extension");
        }
    }
);

fn tab_names() -> Retained<NSArray<NSString>> {
    NSArray::from_retained_slice(&TABS.map(|t| ns(t.1)))
}

/// Opens the window, or brings it forward. Without a tab it stays on the one it shows.
pub fn show(tab: Option<Tab>) {
    app::activate();
    if let Some(s) = OPEN.with_borrow(Clone::clone) {
        if let Some(tab) = tab.filter(|t| *t != s.ivars().tab.get()) {
            s.select(tab, true);
        }
        if let Some(w) = s.ivars().window.get() {
            w.makeKeyAndOrderFront(None);
        }
        return;
    }
    let tab = tab.unwrap_or(Tab::General);
    let s = Settings::alloc(mtm()).set_ivars(Ivars {
        window: OnceCell::new(),
        tab: Cell::new(tab),
        switches: RefCell::default(),
        folder: RefCell::default(),
        rows: RefCell::default(),
    });
    let s: Retained<Settings> = unsafe { msg_send![super(s), init] };
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm()),
            rect(0.0, 0.0, WIDTH, 300.0),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setCollectionBehavior(NSWindowCollectionBehavior::MoveToActiveSpace);
    window.setDelegate(Some(ProtocolObject::from_ref(&*s)));
    let bar = NSToolbar::initWithIdentifier(NSToolbar::alloc(mtm()), &ns("settings"));
    bar.setDelegate(Some(ProtocolObject::from_ref(&*s)));
    bar.setAllowsUserCustomization(false);
    bar.setDisplayMode(NSToolbarDisplayMode::IconAndLabel);
    window.setToolbarStyle(NSWindowToolbarStyle::Preference);
    window.setToolbar(Some(&bar));
    let _ = s.ivars().window.set(window.clone());
    s.select(tab, false);
    window.center();
    OPEN.set(Some(s));
    window.makeKeyAndOrderFront(None);
}

impl Settings {
    fn item(&self, id: &NSString) -> Option<Retained<NSToolbarItem>> {
        let name = id.to_string();
        let i = TABS.iter().position(|t| t.1 == name)?;
        let item = NSToolbarItem::initWithItemIdentifier(NSToolbarItem::alloc(mtm()), id);
        item.setLabel(id);
        item.setImage(Some(&symbol(TABS[i].2, TABS[i].1)));
        item.setTag(i as isize);
        unsafe {
            item.setTarget(Some(self));
            item.setAction(Some(sel!(selectTab:)));
        }
        Some(item)
    }

    fn select(&self, tab: Tab, animate: bool) {
        let Some(window) = self.ivars().window.get() else { return };
        self.stop_recording();
        self.ivars().tab.set(tab);
        let (pane, height) = match tab {
            Tab::General => self.general(),
            Tab::Shortcuts => self.shortcuts(),
            Tab::About => about(),
        };
        let title = TABS.iter().find(|t| t.0 == tab).map_or("", |t| t.1);
        window.setTitle(&ns(title));
        if let Some(bar) = window.toolbar() {
            bar.setSelectedItemIdentifier(Some(&ns(title)));
        }
        // The top edge stays where it is and the old content does not stretch along.
        window.setContentView(Some(&Pane::new(WIDTH, 10.0)));
        let old = window.frame();
        let chrome = old.size.height - window.contentLayoutRect().size.height;
        let h = height + chrome;
        let new = rect(old.origin.x, old.origin.y + old.size.height - h, old.size.width, h);
        window.setFrame_display_animate(new, true, animate && !super::ui::reduce_motion());
        window.setContentView(Some(&pane));
        self.refresh();
    }

    fn switch(&self, card: &Card, row: usize, which: Switch, title: &str, detail: &str) {
        let s = NSSwitch::new(mtm());
        s.setControlSize(NSControlSize::Small);
        s.setFrameSize(s.intrinsicContentSize());
        s.setTag(which as isize);
        unsafe {
            s.setTarget(Some(self));
            s.setAction(Some(sel!(flip:)));
        }
        s.setAccessibilityLabel(Some(&ns(title)));
        let left = card.trailing(&s, row, INNER - PAD);
        card.caption(row, PAD, left - PAD - 12.0, title, detail);
        self.ivars().switches.borrow_mut().push(s);
    }

    fn general(&self) -> (Retained<Pane>, f64) {
        const ROW: f64 = 52.0;
        self.ivars().switches.borrow_mut().clear();
        let height = MARGIN + ROW + 16.0 + 2.0 * ROW + 16.0 + ROW + MARGIN;
        let pane = Pane::new(WIDTH, height);
        let start = Card::new(rect(MARGIN, MARGIN, INNER, ROW), 1);
        self.switch(&start, 0, Switch::Login, "Open at login", "Keeps the shortcuts ready after you restart your Mac.");
        let capture = Card::new(rect(MARGIN, MARGIN + ROW + 16.0, INNER, 2.0 * ROW), 2);
        self.switch(
            &capture,
            0,
            Switch::Copy,
            "Copy after capture",
            "Every screenshot goes to the clipboard, ready to paste.",
        );
        self.switch(&capture, 1, Switch::Sound, "Play sound", "Plays the camera sound when you take a screenshot.");
        let save = Card::new(rect(MARGIN, MARGIN + 3.0 * ROW + 32.0, INNER, ROW), 1);
        let show = form::push("Show in Finder", self, sel!(showFolder:));
        let left = save.trailing(&show, 0, INNER - PAD);
        let choose = form::push("Choose…", self, sel!(chooseFolder:));
        let left = save.trailing(&choose, 0, left - 8.0);
        let folder = save.caption(0, PAD, left - PAD - 12.0, "Save screenshots in", "");
        folder.detail.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
        *self.ivars().folder.borrow_mut() = Some(folder);
        for card in [&start, &capture, &save] {
            pane.addSubview(card);
        }
        (pane, height)
    }

    fn shortcuts(&self) -> (Retained<Pane>, f64) {
        const ROW: f64 = 44.0;
        let list = ROW * ACTIONS.len() as f64;
        let height = MARGIN + 14.0 + 10.0 + list + 14.0 + 28.0 + 14.0 + 24.0 + MARGIN;
        let pane = Pane::new(WIDTH, height);
        pane.addSubview(&form::small(
            "Click a shortcut and press the new keys. Press Delete to remove it, or Escape to cancel.",
            rect(MARGIN + 2.0, MARGIN, INNER - 4.0, 14.0),
        ));
        let card = Card::new(rect(MARGIN, MARGIN + 24.0, INNER, list), ACTIONS.len());
        let mut rows = vec![];
        for (i, info) in ACTIONS.iter().enumerate() {
            let icon = NSImageView::imageViewWithImage(&symbol(info.icon, ""), mtm());
            icon.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
            icon.setAccessibilityElement(false);
            icon.setFrameSize(CGSize::new(22.0, 20.0));
            card.trailing(&icon, i, PAD + 22.0);
            let save = Box::new(|action, s| OPEN.with_borrow(Clone::clone).is_some_and(|w| w.record(action, s)));
            let recorder = Recorder::new(info.action, rect(0.0, 0.0, 154.0, 26.0), save);
            let left = card.trailing(&recorder, i, INNER - PAD);
            let x = PAD + 32.0;
            let caption = card.caption(i, x, left - x - 12.0, info.title, "");
            rows.push(Row { recorder, caption });
        }
        *self.ivars().rows.borrow_mut() = rows;
        pane.addSubview(&card);
        let y = MARGIN + 24.0 + list + 14.0;
        pane.addSubview(&form::small(
            "To use the macOS shortcuts ⇧⌘3, ⇧⌘4 or ⇧⌘5 here, turn them off for macOS first: \
             in Keyboard settings, choose Keyboard Shortcuts, then Screenshots.",
            rect(MARGIN + 2.0, y, INNER - 4.0, 28.0),
        ));
        let keyboard = form::push("Open Keyboard Settings", self, sel!(openKeyboardSettings:));
        keyboard.setFrameOrigin(rect(MARGIN, y + 42.0, 0.0, 0.0).origin);
        let restore = form::push("Restore Defaults", self, sel!(restoreShortcuts:));
        restore.setFrameOrigin(rect(WIDTH - MARGIN - restore.frame().size.width, y + 42.0, 0.0, 0.0).origin);
        pane.addSubview(&keyboard);
        pane.addSubview(&restore);
        (pane, height)
    }

    /// Shows what is stored, and drops messages about refused shortcuts.
    fn refresh(&self) {
        let iv = self.ivars();
        match iv.tab.get() {
            Tab::General => {
                for (s, which) in iv.switches.borrow().iter().zip(SWITCHES) {
                    let on = match which {
                        Switch::Login => login_enabled(),
                        Switch::Copy => prefs::get(prefs::COPY),
                        Switch::Sound => prefs::get(prefs::SOUND),
                    };
                    s.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
                }
                if let Some(f) = &*iv.folder.borrow() {
                    let path = prefs::save_dir().to_string_lossy().into_owned();
                    f.set(&short_path(&path, &NSHomeDirectory().to_string()), None);
                    f.detail.setToolTip(Some(&ns(&path)));
                }
            }
            Tab::Shortcuts => {
                for (row, info) in iv.rows.borrow().iter().zip(ACTIONS) {
                    let clash = prefs::shortcut(info.action).is_some_and(hotkeys::used_by_system);
                    let text = if clash { "macOS uses this too. Turn it off there first." } else { "" };
                    row.caption.set(text, Some(&NSColor::systemOrangeColor()));
                    row.recorder.refresh();
                }
            }
            Tab::About => {}
        }
    }

    fn stop_recording(&self) {
        // Copied out, because stopping redraws and could come back here.
        let all: Vec<_> = self.ivars().rows.borrow().iter().map(|r| r.recorder.clone()).collect();
        all.iter().for_each(|r| r.stop());
    }

    /// Stores a recorded shortcut, or explains next to it why not.
    fn record(&self, action: Action, s: Option<Shortcut>) -> bool {
        let problem = s.and_then(|s| {
            if !s.is_safe() {
                Some("Add Command, Control or Option.".to_string())
            } else if let Some(other) = keys::taken_by(s, action, prefs::shortcut) {
                Some(format!("{} is already used by {}.", hotkeys::label(s), other.info().title))
            } else if hotkeys::used_by_system(s) {
                Some(format!("macOS uses {}. Turn it off there first.", hotkeys::label(s)))
            } else if !hotkeys::accepted(s) {
                Some(format!("macOS did not accept {}.", hotkeys::label(s)))
            } else {
                None
            }
        });
        if let Some(text) = problem {
            if let Some(i) = ACTIONS.iter().position(|i| i.action == action)
                && let Some(row) = self.ivars().rows.borrow().get(i)
            {
                row.caption.set(&text, Some(&NSColor::systemRedColor()));
            }
            return false;
        }
        prefs::set_shortcut(action, s);
        hotkeys::apply();
        self.refresh();
        true
    }
}

fn about() -> (Retained<Pane>, f64) {
    const HEIGHT: f64 = 236.0;
    let pane = Pane::new(WIDTH, HEIGHT);
    pane.addSubview(&form::app_icon(rect((WIDTH - 96.0) / 2.0, 24.0, 96.0, 96.0)));
    let name = form::centered(form::label("OpenShot", 22.0, rect(0.0, 130.0, WIDTH, 28.0)));
    name.setFont(Some(&NSFont::systemFontOfSize_weight(22.0, unsafe { NSFontWeightSemibold })));
    pane.addSubview(&name);
    let version = NSBundle::mainBundle()
        .objectForInfoDictionaryKey(&ns("CFBundleShortVersionString"))
        .and_then(|v| v.downcast::<NSString>().ok())
        .map_or(env!("CARGO_PKG_VERSION").into(), |v| v.to_string());
    let version = form::centered(form::label(&format!("Version {version}"), 13.0, rect(0.0, 160.0, WIDTH, 17.0)));
    version.setTextColor(Some(&NSColor::secondaryLabelColor()));
    version.setSelectable(true);
    pane.addSubview(&version);
    pane.addSubview(&form::centered(form::label(
        "Your screenshots stay on this Mac.",
        13.0,
        rect(0.0, 192.0, WIDTH, 17.0),
    )));
    (pane, HEIGHT)
}

/// `~/Pictures` rather than `/Users/name/Pictures`.
fn short_path(path: &str, home: &str) -> String {
    match path.strip_prefix(home) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("~{rest}"),
        _ => path.into(),
    }
}

fn login_enabled() -> bool {
    unsafe { SMAppService::mainAppService().status() == SMAppServiceStatus::Enabled }
}

fn set_login(on: bool) {
    let service = unsafe { SMAppService::mainAppService() };
    let result = unsafe { if on { service.registerAndReturnError() } else { service.unregisterAndReturnError() } };
    if on && unsafe { service.status() } == SMAppServiceStatus::RequiresApproval {
        hud::toast("Allow OpenShot under Login Items to open it at login");
        unsafe { SMAppService::openSystemSettingsLoginItems() };
    } else if let Err(e) = result {
        hud::toast(&e.localizedDescription().to_string());
    }
}

pub fn close() {
    let window = OPEN.with_borrow(|s| s.as_ref().and_then(|s| s.ivars().window.get().cloned()));
    if let Some(w) = window {
        w.close();
    }
}

/// Makes the first shortcut listen, for a picture.
pub fn demo_listen() {
    let first = OPEN.with_borrow(|s| s.as_ref().and_then(|s| Some(s.ivars().rows.borrow().first()?.recorder.clone())));
    if let Some(r) = first {
        r.listen();
    }
}
