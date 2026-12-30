//! Pieces of the settings and welcome windows: grouped cards with one row per setting, and key caps.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::*;
use objc2_core_foundation::{CGPoint, CGRect};
use objc2_foundation::{NSDictionary, NSObjectProtocol, NSRect, NSString};

use super::ui;
use super::util::*;

/// Space around the cards, and inside them on the left and right.
pub const MARGIN: f64 = 20.0;
pub const PAD: f64 = 14.0;

define_class!(
    /// Content of a window. Lays out from the top, and a click on its background ends any editing.
    #[unsafe(super(NSView, NSResponder, objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OpenShotPane"]
    pub struct Pane;

    unsafe impl NSObjectProtocol for Pane {}

    impl Pane {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _e: &NSEvent) {
            if let Some(w) = self.window() {
                w.makeFirstResponder(None);
            }
        }
    }
);

impl Pane {
    pub fn new(width: f64, height: f64) -> Retained<Self> {
        unsafe { msg_send![super(Self::alloc(mtm()).set_ivars(())), initWithFrame: rect(0.0, 0.0, width, height)] }
    }
}

define_class!(
    /// A rounded group of rows with a hairline between them. The rows have equal heights.
    #[unsafe(super(NSView, NSResponder, objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OpenShotCard"]
    #[ivars = usize]
    pub struct Card;

    unsafe impl NSObjectProtocol for Card {}

    impl Card {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _r: NSRect) {
            let b = self.bounds();
            NSColor::labelColor().colorWithAlphaComponent(0.04).set();
            ui::rounded(b, 10.0).fill();
            NSColor::separatorColor().set();
            ui::rounded(ui::inset(b, 0.5), 9.5).stroke();
            let rows = *self.ivars();
            for i in 1..rows {
                let y = (b.size.height * i as f64 / rows as f64).round();
                NSBezierPath::fillRect(rect(PAD, y, b.size.width - 2.0 * PAD, 1.0));
            }
        }
    }
);

impl Card {
    pub fn new(frame: CGRect, rows: usize) -> Retained<Self> {
        unsafe { msg_send![super(Self::alloc(mtm()).set_ivars(rows)), initWithFrame: frame] }
    }

    /// Adds `view` with its visible right edge at `right`, vertically centred in a row. Returns its left edge.
    pub fn trailing(&self, view: &NSView, row: usize, right: f64) -> f64 {
        let h = self.bounds().size.height / (*self.ivars()).max(1) as f64;
        let y = (h * row as f64 + (h - view.frame().size.height) / 2.0).round();
        let x = right - visible_width(view);
        place(view, x, y);
        self.addSubview(view);
        x
    }

    /// Adds the title of a row and the smaller line below it, `width` wide. An empty line leaves the title
    /// centred until [`Caption::set`] fills it.
    pub fn caption(&self, row: usize, x: f64, width: f64, title: &str, detail: &str) -> Caption {
        let h = self.bounds().size.height / (*self.ivars()).max(1) as f64;
        let c = Caption {
            // Labels draw their text a little to the right of their frame.
            title: label(title, 13.0, rect(x - 2.0, 0.0, width, 17.0)),
            detail: small(detail, rect(x - 2.0, 0.0, width, 14.0)),
            middle: h * (row as f64 + 0.5),
        };
        c.detail.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        self.addSubview(&c.title);
        self.addSubview(&c.detail);
        c.set(detail, None);
        c
    }
}

pub struct Caption {
    pub title: Retained<NSTextField>,
    pub detail: Retained<NSTextField>,
    middle: f64,
}

impl Caption {
    pub fn set(&self, detail: &str, color: Option<&NSColor>) {
        let x = self.title.frame().origin.x;
        self.detail.setStringValue(&ns(detail));
        self.detail.setTextColor(Some(color.unwrap_or(&NSColor::secondaryLabelColor())));
        self.detail.setHidden(detail.is_empty());
        let top = if detail.is_empty() { self.middle - 8.0 } else { self.middle - 16.0 };
        self.title.setFrameOrigin(CGPoint::new(x, top.round()));
        self.detail.setFrameOrigin(CGPoint::new(x, (self.middle + 2.0).round()));
    }
}

pub fn label(text: &str, size: f64, frame: CGRect) -> Retained<NSTextField> {
    let l = NSTextField::labelWithString(&ns(text), mtm());
    l.setFont(Some(&NSFont::systemFontOfSize(size)));
    l.setFrame(frame);
    l
}

/// Helper text, which may wrap.
pub fn small(text: &str, frame: CGRect) -> Retained<NSTextField> {
    let l = NSTextField::wrappingLabelWithString(&ns(text), mtm());
    l.setFont(Some(&NSFont::systemFontOfSize(11.0)));
    l.setTextColor(Some(&NSColor::secondaryLabelColor()));
    l.setSelectable(false);
    l.setFrame(frame);
    l
}

pub fn centered(l: Retained<NSTextField>) -> Retained<NSTextField> {
    l.setAlignment(NSTextAlignment::Center);
    l
}

/// A standard push button, sized to its title.
pub fn push(title: &str, target: &AnyObject, action: Sel) -> Retained<NSButton> {
    let b = unsafe { NSButton::buttonWithTitle_target_action(&ns(title), Some(target), Some(action), mtm()) };
    b.sizeToFit();
    b
}

/// Moves a view so that what it draws starts at `x`. The frame of a push button reaches further, for its shadow.
pub fn place(view: &NSView, x: f64, y: f64) {
    let f = view.frame();
    let shift = f.origin.x - view.alignmentRectForFrame(f).origin.x;
    view.setFrameOrigin(CGPoint::new((x + shift).round(), y));
}

pub fn visible_width(view: &NSView) -> f64 {
    view.alignmentRectForFrame(view.frame()).size.width
}

pub fn app_icon(frame: CGRect) -> Retained<NSImageView> {
    let icon = NSApplication::sharedApplication(mtm()).applicationIconImage().unwrap_or_default();
    let v = NSImageView::imageViewWithImage(&icon, mtm());
    v.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
    v.setAccessibilityElement(false);
    v.setFrame(frame);
    v
}

pub struct Line {
    before: String,
    caps: Vec<String>,
    after: String,
}

define_class!(
    /// One centred line of text with key caps in it.
    #[unsafe(super(NSView, NSResponder, objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OpenShotKeyLine"]
    #[ivars = Line]
    pub struct KeyLine;

    unsafe impl NSObjectProtocol for KeyLine {}

    impl KeyLine {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _r: NSRect) {
            self.paint();
        }
    }
);

impl KeyLine {
    pub fn new(before: &str, caps: Vec<String>, after: &str, frame: CGRect) -> Retained<Self> {
        let said = format!("{before} {} {after}", caps.concat());
        let line = Line { before: before.into(), caps, after: after.into() };
        let this: Retained<Self> =
            unsafe { msg_send![super(Self::alloc(mtm()).set_ivars(line)), initWithFrame: frame] };
        this.setAccessibilityElement(true);
        this.setAccessibilityRole(Some(unsafe { NSAccessibilityStaticTextRole }));
        unsafe { this.setAccessibilityValue(Some(&*ns(&said))) };
        this
    }

    fn paint(&self) {
        const SIZE: f64 = 13.0;
        const CAP: f64 = 26.0;
        const GAP: f64 = 4.0;
        let (line, b) = (self.ivars(), self.bounds().size);
        let cap = |s: &str| (text_width(s, SIZE) + 14.0).max(CAP);
        let (before, after) = (text_width(&line.before, SIZE) + 4.0, text_width(&line.after, SIZE) + 4.0);
        let caps: f64 = line.caps.iter().map(|c| cap(c) + GAP).sum();
        let mut x = ((b.width - before - after - caps) / 2.0).round();
        let ink = NSColor::labelColor();
        ui::draw_text(&line.before, SIZE, &ink, rect(x, 0.0, before, b.height));
        x += before + GAP;
        for c in &line.caps {
            let r = rect(x, ((b.height - CAP) / 2.0).round(), cap(c), CAP);
            ui::surface().set();
            ui::rounded(r, 6.0).fill();
            NSColor::labelColor().colorWithAlphaComponent(0.2).set();
            ui::rounded(ui::inset(r, 0.5), 5.5).stroke();
            ui::draw_text(c, SIZE, &ink, r);
            x += cap(c) + GAP;
        }
        ui::draw_text(&line.after, SIZE, &ink, rect(x, 0.0, after, b.height));
    }
}

/// Width of text drawn by [`ui::draw_text`].
fn text_width(text: &str, size: f64) -> f64 {
    let font = NSFont::systemFontOfSize_weight(size, unsafe { NSFontWeightMedium });
    let attributes: Retained<NSDictionary<NSString, AnyObject>> =
        unsafe { NSDictionary::from_slices(&[NSFontAttributeName], &[font.as_ref() as &AnyObject]) };
    unsafe { ns(text).sizeWithAttributes(Some(&attributes)) }.width.ceil()
}
