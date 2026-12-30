//! Everything around the canvas: toolbar, footer and the background panel.

use std::cell::{Cell, RefCell};
use std::path::Path;

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_core_foundation::{CGPoint, CGSize};
use objc2_foundation::{NSArray, NSObjectProtocol, NSRect, NSRectEdge, NSURL};

use super::super::hud::{self, Tone, toast_as};
use super::super::shot::ns_image;
use super::super::ui::{self, Button, CONTROL, Capsule, Look, TopDown};
use super::super::util::*;
use super::super::{prefs, render};
use super::{BAR, COLORS, Canvas, WIDTHS};
use crate::model::*;

pub const FOOT: f64 = 46.0;
pub const PANEL: f64 = 232.0;

pub const RATIOS: [(&str, Option<(u32, u32)>); 7] = [
    ("Auto", None),
    ("16:9", Some((16, 9))),
    ("3:2", Some((3, 2))),
    ("4:3", Some((4, 3))),
    ("1:1", Some((1, 1))),
    ("4:5", Some((4, 5))),
    ("9:16", Some((9, 16))),
];

/// Tags of the fill buttons. Gradients count from 1 and plain colours from 200.
const NONE: isize = 0;
const WALLPAPER: isize = 100;
const WALLPAPER_BLUR: isize = 101;
const SCREENSHOT: isize = 102;
const OWN: isize = 103;
const PLAIN_FROM: isize = 200;

fn fill_of(tag: isize) -> Fill {
    match tag {
        WALLPAPER => Fill::Wallpaper { blur: false },
        WALLPAPER_BLUR => Fill::Wallpaper { blur: true },
        SCREENSHOT => Fill::Screenshot,
        OWN => prefs::text(prefs::OWN_PICTURE).map_or(Fill::None, Fill::Image),
        t if t >= PLAIN_FROM => Fill::Color(hex(PLAIN[(t - PLAIN_FROM) as usize % PLAIN.len()])),
        t if t > NONE => Fill::Gradient(t as usize - 1),
        _ => Fill::None,
    }
}

/// The controls that follow the document.
pub struct Chrome {
    tools: Vec<Retained<Button>>,
    crop: Retained<Button>,
    background: Retained<Button>,
    style: Retained<Button>,
    undo: Retained<Button>,
    redo: Retained<Button>,
    zoom: Retained<NSPopUpButton>,
    panel: Retained<NSScrollView>,
    fills: Vec<Retained<Button>>,
    own: Retained<Button>,
    add: Retained<Button>,
    presets: Retained<NSPopUpButton>,
    delete: Retained<Button>,
    sliders: Vec<Retained<NSSlider>>,
    ratio: Retained<NSPopUpButton>,
    popover: RefCell<Option<Retained<NSPopover>>>,
    painted: Cell<bool>,
}

struct HandleIvars {
    canvas: Weak<Canvas>,
    down: Cell<Option<CGPoint>>,
}

define_class!(
    /// The pill in the footer that drags the finished picture into another app.
    #[unsafe(super(NSView, NSResponder, objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RoshotDragHandle"]
    #[ivars = HandleIvars]
    struct DragHandle;

    unsafe impl NSObjectProtocol for DragHandle {}

    unsafe impl NSDraggingSource for DragHandle {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn operations(&self, _s: &NSDraggingSession, _c: NSDraggingContext) -> NSDragOperation {
            NSDragOperation::Copy
        }
    }

    impl DragHandle {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _r: NSRect) {
            let b = self.bounds();
            let (w, h) = (b.size.width, b.size.height);
            ui::surface().set();
            ui::rounded(b, h / 2.0).fill();
            ui::draw_text("Drag Me", 12.5, &NSColor::labelColor(), b);
            NSColor::tertiaryLabelColor().set();
            for x in [12.0, w - 20.0] {
                for i in 0..3 {
                    ui::rounded(rect(x, h / 2.0 - 4.5 + i as f64 * 4.0, 8.0, 1.0), 0.5).fill();
                }
            }
        }

        #[unsafe(method(resetCursorRects))]
        fn reset_cursor_rects(&self) {
            self.addCursorRect_cursor(self.bounds(), &NSCursor::openHandCursor());
        }

        // The bar behind it would otherwise move the window.
        #[unsafe(method(mouseDownCanMoveWindow))]
        fn moves_window(&self) -> bool {
            false
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, e: &NSEvent) {
            self.ivars().down.set(Some(e.locationInWindow()));
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, e: &NSEvent) {
            let Some(from) = self.ivars().down.get() else { return };
            let p = e.locationInWindow();
            if (p.x - from.x).hypot(p.y - from.y) > 3.0 {
                self.ivars().down.set(None);
                self.drag_out(e);
            }
        }
    }
);

impl DragHandle {
    fn drag_out(&self, e: &NSEvent) {
        let Some(shot) = self.ivars().canvas.load().and_then(|c| c.flatten()) else { return };
        let path = match shot.temp_file() {
            Ok(p) => p,
            Err(err) => return toast_as(Tone::Problem, &err),
        };
        let url = NSURL::fileURLWithPath(&ns(&path.to_string_lossy()));
        let item = NSDraggingItem::initWithPasteboardWriter(NSDraggingItem::alloc(), ProtocolObject::from_ref(&*url));
        let (w, h) = shot.size_pt();
        let k = (200.0 / w).min(140.0 / h).min(1.0);
        let at = self.convertPoint_fromView(e.locationInWindow(), None);
        let frame = rect(at.x - w * k / 2.0, at.y - h * k / 2.0, w * k, h * k);
        unsafe { item.setDraggingFrame_contents(frame, Some(&ns_image(&shot.image, shot.scale))) };
        self.beginDraggingSessionWithItems_event_source(
            &NSArray::from_retained_slice(&[item]),
            e,
            ProtocolObject::from_ref(self),
        );
    }
}

/// A menu in a soft capsule, like the button groups next to it.
fn menu_button(pulls_down: bool, frame: NSRect, parent: &NSView) -> Retained<NSPopUpButton> {
    let back = Capsule::new(frame);
    parent.addSubview(&back);
    let inner = rect(4.0, 0.0, frame.size.width - 8.0, frame.size.height);
    let p = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm()), inner, pulls_down);
    p.setBordered(false);
    p.setFont(Some(&NSFont::systemFontOfSize(12.0)));
    back.addSubview(&p);
    p
}

impl Canvas {
    fn button(
        &self,
        look: Look,
        label: &str,
        frame: NSRect,
        action: objc2::runtime::Sel,
        tag: isize,
    ) -> Retained<Button> {
        Button::new(look, label, frame, self, action, tag)
    }

    pub fn build_chrome(&self, root: &NSView) {
        let size = root.bounds().size;
        let m = mtm();
        let bar = NSView::initWithFrame(NSView::alloc(m), rect(0.0, size.height - BAR, size.width, BAR));
        bar.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMinYMargin,
        );
        let y = (BAR - CONTROL) / 2.0;

        // Leaves room for the window's own buttons.
        let mut x = 86.0;
        let crop_tag = Tool::ALL.len() as isize - 1;
        let crop = self.button(Look::Round("crop"), "Crop (C)", rect(x, y, 34.0, CONTROL), sel!(pickTool:), crop_tag);
        bar.addSubview(&crop);
        x += 40.0;
        let background = self.button(
            Look::Round("photo.on.rectangle.angled"),
            "Background (G)",
            rect(x, y, 34.0, CONTROL),
            sel!(togglePanel:),
            0,
        );
        bar.addSubview(&background);
        x += 44.0;

        let step = 31.0;
        let count = Tool::ALL.len() - 1;
        let group = Capsule::new(rect(x, y, step * count as f64, CONTROL));
        let mut tools = vec![];
        for (i, t) in Tool::ALL.into_iter().take(count).enumerate() {
            let (icon, name, key) = t.info();
            let label = format!("{name} ({})", key.to_ascii_uppercase());
            let frame = rect(i as f64 * step, 0.0, step, CONTROL);
            let b = self.button(Look::Tool(icon), &label, frame, sel!(pickTool:), i as isize);
            group.addSubview(&b);
            tools.push(b);
        }
        bar.addSubview(&group);
        x += step * count as f64 + 10.0;
        let style = self.button(Look::Dot, "Color and size", rect(x, y, CONTROL, CONTROL), sel!(showStyle:), 0);
        bar.addSubview(&style);

        let right = |v: &NSView| v.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
        let mut x = size.width - 12.0 - 88.0;
        let save = self.button(
            Look::Title { accent: true },
            "Save as… (⇧⌘S)",
            rect(x, y, 88.0, CONTROL),
            sel!(saveDocumentAs:),
            0,
        );
        right(&save);
        bar.addSubview(&save);
        x -= 72.0;
        let history = Capsule::new(rect(x, y, 64.0, CONTROL));
        right(&history);
        let undo =
            self.button(Look::Tool("arrow.uturn.backward"), "Undo (⌘Z)", rect(0.0, 0.0, 32.0, CONTROL), sel!(undo:), 0);
        let redo = self.button(
            Look::Tool("arrow.uturn.forward"),
            "Redo (⇧⌘Z)",
            rect(32.0, 0.0, 32.0, CONTROL),
            sel!(redo:),
            0,
        );
        history.addSubview(&undo);
        history.addSubview(&redo);
        bar.addSubview(&history);
        root.addSubview(&bar);

        let zoom = self.build_footer(root, size.width);

        let panel =
            NSScrollView::initWithFrame(NSScrollView::alloc(m), rect(-PANEL, FOOT, PANEL, size.height - BAR - FOOT));
        panel.setDrawsBackground(false);
        // A permanent scroll bar, as with a mouse, would cover the last column. The cut edge shows there is more.
        panel.setHasVerticalScroller(false);
        panel.setAutoresizingMask(NSAutoresizingMaskOptions::ViewHeightSizable);
        panel.setHidden(true);
        root.addSubview(&panel);

        let body = TopDown::new(rect(0.0, 0.0, PANEL, 100.0));
        let (left, wide) = (14.0, PANEL - 28.0);
        let mut y = 12.0;
        let presets = menu_button(true, rect(left - 1.0, y, wide - 62.0, 26.0), &body);
        presets.addItemWithTitle(&ns("Presets"));
        let delete = self.button(
            Look::Tool("trash"),
            "Delete this preset",
            rect(left + wide - 58.0, y, 28.0, 26.0),
            sel!(deletePreset:),
            0,
        );
        body.addSubview(&delete);
        let plus = self.button(
            Look::Tool("plus"),
            "Save as preset",
            rect(left + wide - 28.0, y, 28.0, 26.0),
            sel!(savePreset:),
            0,
        );
        body.addSubview(&plus);
        y += 34.0;
        let mut fills = vec![];
        let none = self.button(Look::Row, "None", rect(left - 3.0, y, wide + 6.0, 34.0), sel!(pickFill:), NONE);
        body.addSubview(&none);
        fills.push(none);
        y += 44.0;

        let heading =
            |text: &str, x: f64, y: f64, w: f64| body.addSubview(&ui::heading(text, rect(x - 2.0, y, w, 16.0)));
        let cell = (wide + 6.0) / 5.0;
        let blank = || Look::Picture(NSImage::new());
        let at = |i: usize, y: f64| rect(left - 3.0 + i as f64 * cell, y, cell, cell);
        heading("Gradients", left, y, wide);
        y += 18.0;
        for i in 0..GRADIENTS.len() {
            let frame = at(i % 5, y + (i / 5) as f64 * cell);
            let b = self.button(blank(), &format!("Gradient {}", i + 1), frame, sel!(pickFill:), i as isize + 1);
            body.addSubview(&b);
            fills.push(b);
        }
        y += GRADIENTS.len().div_ceil(5) as f64 * cell + 10.0;

        heading("Pictures", left, y, wide);
        y += 18.0;
        for (i, (name, tag)) in [
            ("Desktop picture", WALLPAPER),
            ("Desktop picture, blurred", WALLPAPER_BLUR),
            ("This screenshot, blurred", SCREENSHOT),
        ]
        .into_iter()
        .enumerate()
        {
            let b = self.button(blank(), name, at(i, y), sel!(pickFill:), tag);
            body.addSubview(&b);
            fills.push(b);
        }
        let own = self.button(blank(), "Your picture", at(3, y), sel!(pickFill:), OWN);
        body.addSubview(&own);
        fills.push(own.clone());
        let add = self.button(Look::Add, "Choose a picture", at(4, y), sel!(addPicture:), 0);
        body.addSubview(&add);
        y += cell + 10.0;

        heading("Plain colors", left, y, wide);
        y += 17.0;
        let dot = (wide + 6.0) / 7.0;
        for (i, c) in PLAIN.into_iter().enumerate() {
            let frame = rect(left - 3.0 + (i % 7) as f64 * dot, y + (i / 7) as f64 * 27.0, dot, 27.0);
            let label = format!("Color #{c:06x}");
            let b = self.button(Look::Dot, &label, frame, sel!(pickFill:), PLAIN_FROM + i as isize);
            b.set_color(hex(c));
            body.addSubview(&b);
            fills.push(b);
        }
        y += 54.0 + 12.0;
        let line = NSBox::initWithFrame(NSBox::alloc(m), rect(left, y, wide, 1.0));
        line.setBoxType(NSBoxType::Separator);
        body.addSubview(&line);
        y += 12.0;

        let half = (wide - 14.0) / 2.0;
        let mut sliders = vec![];
        for (i, name) in ["Padding", "Inset", "Corners", "Shadow"].into_iter().enumerate() {
            let (x, y) = (left + (i % 2) as f64 * (half + 14.0), y + (i / 2) as f64 * 42.0);
            heading(name, x, y, half);
            let s = unsafe {
                NSSlider::sliderWithValue_minValue_maxValue_target_action(
                    0.0,
                    0.0,
                    1.0,
                    Some(self),
                    Some(sel!(slide:)),
                    m,
                )
            };
            s.setControlSize(NSControlSize::Small);
            s.setContinuous(true);
            s.setTag(i as isize);
            s.setAccessibilityLabel(Some(&ns(name)));
            s.setFrame(rect(x - 2.0, y + 16.0, half + 4.0, 20.0));
            body.addSubview(&s);
            sliders.push(s);
        }
        y += 84.0 + 4.0;
        heading("Ratio", left, y + 5.0, 60.0);
        let ratio = menu_button(false, rect(left + wide - 100.0, y, 100.0, 26.0), &body);
        for (name, _) in RATIOS {
            ratio.addItemWithTitle(&ns(name));
        }
        unsafe {
            ratio.setTarget(Some(self));
            ratio.setAction(Some(sel!(pickRatio:)));
        }
        y += 26.0 + 14.0;
        body.setFrameSize(CGSize::new(PANEL, y));
        panel.setDocumentView(Some(&body));

        let chrome = Chrome {
            tools,
            crop,
            background,
            style,
            undo,
            redo,
            zoom,
            panel,
            fills,
            own,
            add,
            presets,
            delete,
            sliders,
            ratio,
            popover: RefCell::new(None),
            painted: Cell::new(false),
        };
        let _ = self.ivars().chrome.set(chrome);
        self.sync();
    }

    fn build_footer(&self, root: &NSView, width: f64) -> Retained<NSPopUpButton> {
        let m = mtm();
        let foot = NSView::initWithFrame(NSView::alloc(m), rect(0.0, 0.0, width, FOOT));
        foot.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMaxYMargin,
        );
        let y = (FOOT - CONTROL) / 2.0;
        let zoom = menu_button(true, rect(12.0, y, 78.0, CONTROL), &foot);
        zoom.addItemWithTitle(&ns("100%"));
        zoom.setToolTip(Some(&ns("Zoom")));
        zoom.setAccessibilityLabel(Some(&ns("Zoom")));
        if let Some(menu) = zoom.menu() {
            for (title, tag, key) in
                [("Fit", 0, "0"), ("50%", 50, ""), ("100%", 100, "1"), ("200%", 200, "2"), ("400%", 400, "")]
            {
                menu.addItem(&self.item(title, sel!(pickZoom:), tag, key));
            }
        }

        let handle: Retained<DragHandle> = {
            let ivars = HandleIvars { canvas: Weak::from_retained(&self.retained()), down: Cell::new(None) };
            let frame = rect((width - 112.0) / 2.0, y, 112.0, CONTROL);
            unsafe { msg_send![super(DragHandle::alloc(m).set_ivars(ivars)), initWithFrame: frame] }
        };
        handle.setToolTip(Some(&ns("Drag the finished picture into another app")));
        handle
            .setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin | NSAutoresizingMaskOptions::ViewMaxXMargin);
        foot.addSubview(&handle);

        let mut x = width - 12.0;
        for (icon, label, action) in [
            ("doc.on.doc", "Copy (⌘C)", sel!(copy:)),
            ("pin", "Pin to screen", sel!(pinShot:)),
            ("square.and.arrow.up", "Share", sel!(shareShot:)),
            ("text.viewfinder", "Copy text", sel!(readText:)),
        ] {
            x -= 34.0;
            let b = self.button(Look::Round(icon), label, rect(x, y, 34.0, CONTROL), action, 0);
            b.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            foot.addSubview(&b);
            x -= 6.0;
        }
        root.addSubview(&foot);
        zoom
    }

    fn item(&self, title: &str, action: objc2::runtime::Sel, tag: isize, key: &str) -> Retained<NSMenuItem> {
        let i = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm()), &ns(title), Some(action), &ns(key))
        };
        i.setTag(tag);
        unsafe { i.setTarget(Some(self)) };
        i
    }

    fn retained(&self) -> Retained<Canvas> {
        objc2::Message::retain(self)
    }

    /// Brings every control in line with the document, then redraws.
    pub fn sync(&self) {
        let Some(c) = self.ivars().chrome.get() else { return };
        let s = self.ivars().state.borrow();
        for (b, t) in c.tools.iter().zip(Tool::ALL) {
            b.set_on(t == s.tool);
        }
        c.crop.set_on(s.tool == Tool::Crop);
        c.background.set_on(self.ivars().panel_open.get());
        c.style.set_color(COLORS[s.color].0);
        c.undo.setEnabled(s.history.can_undo());
        c.redo.setEnabled(s.history.can_redo());
        let frame = s.history.doc.frame.clone();
        drop(s);

        for b in &c.fills {
            b.set_on(fill_of(b.tag()) == frame.fill && !(b.tag() == OWN && frame.fill == Fill::None));
        }
        let own = prefs::text(prefs::OWN_PICTURE).is_some();
        c.own.setHidden(!own);
        // The add button closes the gap while there is no picture yet.
        let mut place = c.own.frame();
        place.origin.x += if own { place.size.width } else { 0.0 };
        c.add.setFrame(place);
        for (slider, v) in c.sliders.iter().zip([frame.padding, frame.inset, frame.corners, frame.shadow]) {
            slider.setEnabled(frame.fill != Fill::None);
            if (slider.doubleValue() - v).abs() > 1e-6 {
                slider.setDoubleValue(v);
            }
        }
        c.ratio.setEnabled(frame.fill != Fill::None);
        let place = RATIOS.iter().position(|(_, r)| *r == frame.ratio).unwrap_or(0);
        c.ratio.selectItemAtIndex(place as isize);
        self.sync_presets(c, &frame);
        self.sync_zoom();
        self.setNeedsDisplay(true);
    }

    pub fn sync_zoom(&self) {
        let Some(c) = self.ivars().chrome.get() else { return };
        // Called while the window resizes, possibly from code that holds the state.
        let Ok(s) = self.ivars().state.try_borrow() else { return };
        let percent = (self.fit(&s).k * self.ivars().shot.scale * 100.0).round();
        if let Some(i) = c.zoom.itemAtIndex(0) {
            i.setTitle(&ns(&format!("{percent}%")));
        }
    }

    fn sync_presets(&self, c: &Chrome, frame: &Frame) {
        let (all, look) = (prefs::presets(), frame.encode());
        let current = all.iter().position(|(_, f)| *f == look);
        c.delete.setHidden(current.is_none());
        let Some(menu) = c.presets.menu() else { return };
        while menu.numberOfItems() > 1 {
            menu.removeItemAtIndex(1);
        }
        if let Some(i) = menu.itemAtIndex(0) {
            i.setTitle(&ns(current.map_or("Presets", |i| &all[i].0)));
        }
        for (i, (name, _)) in all.iter().enumerate() {
            menu.addItem(&self.item(name, sel!(usePreset:), i as isize, ""));
        }
        if !all.is_empty() {
            menu.addItem(&NSMenuItem::separatorItem(mtm()));
            let start = prefs::text(prefs::START_PRESET);
            let sub = NSMenu::new(mtm());
            let names = std::iter::once((-1, "None")).chain(all.iter().enumerate().map(|(i, p)| (i as isize, &*p.0)));
            for (tag, name) in names {
                let i = self.item(name, sel!(startWith:), tag, "");
                let on = if tag < 0 { start.is_none() } else { start.as_deref() == Some(name) };
                i.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
                sub.addItem(&i);
            }
            let holder = NSMenuItem::new(mtm());
            holder.setTitle(&ns("Start New Screenshots With"));
            holder.setSubmenu(Some(&sub));
            menu.addItem(&holder);
        }
        if prefs::text(prefs::LAST_LOOK).is_some() {
            menu.addItem(&self.item("Use Previous Settings", sel!(usePrevious:), 0, ""));
        }
        menu.addItem(&self.item("Save as Preset…", sel!(savePreset:), 0, ""));
    }

    /// The samples need the desktop picture, so they wait until the panel is first opened.
    fn paint_swatches(&self, c: &Chrome) {
        if c.painted.replace(true) {
            return;
        }
        let iv = self.ivars();
        for b in c.fills.iter().filter(|b| b.tag() != NONE && b.tag() < PLAIN_FROM) {
            if let Some(i) = render::swatch(&fill_of(b.tag()), &iv.shot.image, &iv.art) {
                b.set_picture(ns_image(&i, 2.0));
            }
        }
    }

    pub fn show_panel(&self, open: bool, slide: bool) {
        let iv = self.ivars();
        let Some(c) = iv.chrome.get() else { return };
        if iv.panel_open.replace(open) == open || iv.sliding.get() {
            iv.panel_open.set(if iv.sliding.get() { !open } else { open });
            return;
        }
        self.commit_text();
        self.paint_swatches(c);
        c.panel.setHidden(false);
        iv.sliding.set(true);
        c.background.set_on(open);
        let me = self.retained();
        let place = move |t: f64| {
            let Some(c) = me.ivars().chrome.get() else { return };
            let Some(all) = (unsafe { me.superview() }).map(|v| v.bounds().size) else { return };
            let shown = (if open { t } else { 1.0 - t } * PANEL).round();
            let h = all.height - BAR - FOOT;
            c.panel.setFrame(rect(shown - PANEL, FOOT, PANEL, h));
            me.setFrame(rect(shown, FOOT, all.width - shown, h));
        };
        let me = self.retained();
        let done = move || {
            me.ivars().sliding.set(false);
            if let Some(c) = me.ivars().chrome.get() {
                c.panel.setHidden(!open);
            }
            me.sync();
        };
        if slide {
            ui::animate(place, done);
        } else {
            place(1.0);
            done();
        }
    }

    pub fn choose_fill(&self, tag: isize) {
        let fill = fill_of(tag);
        self.reframe(|f| f.choose(fill));
    }

    pub fn choose_picture(&self) {
        let panel = NSOpenPanel::openPanel(mtm());
        panel.setCanChooseDirectories(false);
        panel.setMessage(Some(&ns("Choose a picture for the background")));
        if panel.runModal() != NSModalResponseOK {
            return;
        }
        let Some(path) = panel.URL().and_then(|u| u.path()).map(|p| p.to_string()) else { return };
        let iv = self.ivars();
        let fill = Fill::Image(path.clone());
        if NSImage::initWithContentsOfFile(NSImage::alloc(), &ns(&path)).is_none() {
            return toast_as(Tone::Problem, "That file is not a picture");
        }
        prefs::set_text(prefs::OWN_PICTURE, &path);
        if let Some(c) = iv.chrome.get()
            && let Some(i) = render::swatch(&fill, &iv.shot.image, &iv.art)
        {
            c.own.set_picture(ns_image(&i, 2.0));
        }
        self.reframe(|f| f.choose(fill));
    }

    /// A slider sends many values. They become one undo step when the mouse is let go.
    pub fn slid(&self, slider: &NSSlider) {
        self.commit_text();
        let v = slider.doubleValue();
        let dragging = NSApplication::sharedApplication(mtm())
            .currentEvent()
            .is_some_and(|e| matches!(e.r#type(), NSEventType::LeftMouseDown | NSEventType::LeftMouseDragged));
        let mut s = self.ivars().state.borrow_mut();
        s.history.begin();
        let f = &mut s.history.doc.frame;
        *match slider.tag() {
            0 => &mut f.padding,
            1 => &mut f.inset,
            2 => &mut f.corners,
            _ => &mut f.shadow,
        } = v;
        if dragging {
            drop(s);
            self.sync_zoom();
            self.setNeedsDisplay(true);
        } else {
            s.dirty |= s.history.commit();
            prefs::set_text(prefs::LAST_LOOK, &s.history.doc.frame.encode());
            drop(s);
            self.sync();
        }
    }

    pub fn apply_look(&self, look: &str) {
        if let Some(frame) = Frame::decode(look) {
            self.reframe(|f| *f = frame);
        }
    }

    /// Applies the preset chosen for new screenshots. It is where the document starts, not a change to it.
    pub fn start_with_preset(&self) {
        let Some(name) = prefs::text(prefs::START_PRESET) else { return };
        let look = prefs::presets().into_iter().find(|(n, _)| *n == name).and_then(|(_, f)| Frame::decode(&f));
        if let Some(frame) = look {
            self.ivars().state.borrow_mut().history.doc.frame = frame;
            self.sync();
        }
    }

    pub fn name_preset(&self) {
        let alert = NSAlert::new(mtm());
        alert.setMessageText(&ns("Save this background as a preset"));
        alert.setInformativeText(&ns("Give it a name. An existing preset with the same name is replaced."));
        alert.addButtonWithTitle(&ns("Save"));
        alert.addButtonWithTitle(&ns("Cancel"));
        let field = NSTextField::new(mtm());
        field.setFrame(rect(0.0, 0.0, 230.0, 24.0));
        field.setPlaceholderString(Some(&ns("My brand")));
        alert.setAccessoryView(Some(&field));
        alert.window().setInitialFirstResponder(Some(&field));
        if alert.runModal() != NSAlertFirstButtonReturn {
            return;
        }
        let name = field.stringValue().to_string().replace(['\t', '\n'], " ").trim().to_string();
        if name.is_empty() {
            return;
        }
        let look = self.ivars().state.borrow().history.doc.frame.encode();
        let mut all = prefs::presets();
        match all.iter_mut().find(|(n, _)| *n == name) {
            Some(p) => p.1 = look,
            None => all.push((name, look)),
        }
        prefs::set_presets(&all);
        self.sync();
    }

    pub fn remove_preset(&self) {
        let look = self.ivars().state.borrow().history.doc.frame.encode();
        let mut all = prefs::presets();
        let Some(i) = all.iter().position(|(_, f)| *f == look) else { return };
        let (name, _) = all.remove(i);
        prefs::set_presets(&all);
        if prefs::text(prefs::START_PRESET).as_ref() == Some(&name) {
            prefs::set_text(prefs::START_PRESET, "");
        }
        self.sync();
        toast_as(Tone::Done, &format!("Deleted “{name}”"));
    }

    pub fn open_style(&self, from: &NSButton) {
        let Some(c) = self.ivars().chrome.get() else { return };
        self.commit_text();
        let (color, width) = {
            let s = self.ivars().state.borrow();
            (s.color, s.width)
        };
        let m = mtm();
        let body = TopDown::new(rect(0.0, 0.0, 226.0, 84.0));
        for (i, (rgb, name)) in COLORS.into_iter().enumerate() {
            let frame = rect(12.0 + i as f64 * 29.0, 10.0, 28.0, 28.0);
            let label = format!("{name} ({})", i + 1);
            let b = self.button(Look::Dot, &label, frame, sel!(pickColor:), i as isize);
            b.set_color(rgb);
            b.set_on(i == color);
            body.addSubview(&b);
        }
        let seg = NSSegmentedControl::initWithFrame(NSSegmentedControl::alloc(m), rect(12.0, 48.0, 202.0, 24.0));
        seg.setSegmentCount(WIDTHS.len() as isize);
        for (i, label) in ["Small", "Medium", "Large"].into_iter().enumerate() {
            seg.setLabel_forSegment(&ns(label), i as isize);
            seg.setWidth_forSegment(64.0, i as isize);
        }
        seg.setSelectedSegment(width as isize);
        seg.setAccessibilityLabel(Some(&ns("Line and text size")));
        unsafe {
            seg.setTarget(Some(self));
            seg.setAction(Some(sel!(pickWidth:)));
        }
        body.addSubview(&seg);
        let holder = NSViewController::new(m);
        holder.setView(&body);
        let popover = NSPopover::new(m);
        popover.setContentViewController(Some(&holder));
        popover.setContentSize(CGSize::new(226.0, 84.0));
        popover.setBehavior(NSPopoverBehavior::Transient);
        popover.setAnimates(!ui::reduce_motion());
        popover.showRelativeToRect_ofView_preferredEdge(from.bounds(), from, NSRectEdge::MinY);
        c.popover.replace(Some(popover));
    }

    pub fn demo_style(&self) {
        if let Some(c) = self.ivars().chrome.get() {
            self.open_style(&c.style.clone());
        }
    }

    pub fn close_style(&self) {
        if let Some(p) = self.ivars().chrome.get().and_then(|c| c.popover.take()) {
            p.close();
        }
    }

    pub fn ask_where_to_save(&self) {
        let (Some(shot), Some(window)) = (self.flatten(), self.window()) else { return };
        let panel = NSSavePanel::savePanel(mtm());
        panel.setNameFieldStringValue(&ns(&format!("{}.png", shot.name)));
        panel.setCanCreateDirectories(true);
        let dir = prefs::save_dir();
        let _ = std::fs::create_dir_all(&dir);
        panel.setDirectoryURL(Some(&NSURL::fileURLWithPath(&ns(&dir.to_string_lossy()))));
        let (from, me) = (panel.clone(), self.retained());
        let answered = RcBlock::new(move |r: NSModalResponse| {
            let path = from.URL().and_then(|u| u.path()).map(|p| p.to_string());
            let Some(path) = path.filter(|_| r == NSModalResponseOK) else {
                me.ivars().state.borrow_mut().dirty = true;
                return;
            };
            // The panel has already asked before replacing a file.
            shot.with_png(move |png| {
                let saved = std::fs::write(Path::new(&path), png).map(|_| path.into()).map_err(|e| e.to_string());
                hud::report_save(saved);
            });
        });
        panel.beginSheetModalForWindow_completionHandler(&window, &answered);
    }

    pub fn open_share(&self, from: &NSButton) {
        let Some(shot) = self.flatten() else { return };
        match shot.temp_file() {
            Ok(path) => {
                let url = NSURL::fileURLWithPath(&ns(&path.to_string_lossy()));
                let url: Retained<AnyObject> = Retained::into_super(Retained::into_super(url));
                let items = NSArray::from_retained_slice(&[url]);
                let picker = unsafe { NSSharingServicePicker::initWithItems(NSSharingServicePicker::alloc(), &items) };
                picker.showRelativeToRect_ofView_preferredEdge(from.bounds(), from, NSRectEdge::MaxY);
            }
            Err(e) => toast_as(Tone::Problem, &e),
        }
    }
}
