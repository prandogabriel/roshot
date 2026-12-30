//! The shared look: controls and measurements every OpenShot surface is built from.
//!
//! Rules, after Apple's Human Interface Guidelines: system font and SF Symbols, system semantic colours so
//! light, dark and increased contrast all work, one accent-coloured button per window, a tooltip and an
//! accessibility label on every icon, and no motion when Reduce Motion is on.

use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{AnyThread, DefinedClass, MainThreadOnly, Message, define_class, msg_send};
use objc2_app_kit::*;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSDictionary, NSEdgeInsets, NSObjectProtocol, NSRect, NSString};

use super::util::*;

/// Height of a control, and the space between neighbouring groups.
pub const CONTROL: f64 = 28.0;
pub const GAP: f64 = 8.0;
/// Corner radius of floating cards such as the capture preview.
pub const CARD_RADIUS: f64 = 14.0;

#[derive(Clone)]
pub enum Look {
    /// Icon that sits inside a [`Capsule`] with its siblings.
    Tool(&'static str),
    /// Icon on its own round background.
    Round(&'static str),
    /// Title on a pill. At most one per window has `accent`.
    Title { accent: bool },
    /// Title on a soft rounded rectangle, for panels.
    Row,
    /// A rounded picture with a selection ring.
    Picture(Retained<NSImage>),
    /// A dashed box with a plus, for adding one's own.
    Add,
    /// A round colour with a selection ring.
    Dot,
}

pub struct ButtonIvars {
    look: RefCell<Look>,
    on: Cell<bool>,
    hover: Cell<bool>,
    color: Cell<[f64; 3]>,
    title: RefCell<String>,
}

define_class!(
    #[unsafe(super(NSButton, NSControl, NSView, NSResponder, objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OpenShotButton"]
    #[ivars = ButtonIvars]
    pub struct Button;

    unsafe impl NSObjectProtocol for Button {}

    impl Button {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _r: NSRect) {
            self.paint();
        }

        // Works on the first click, even in a panel of an inactive app.
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _e: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _e: &NSEvent) {
            self.ivars().hover.set(true);
            self.redraw();
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _e: &NSEvent) {
            self.ivars().hover.set(false);
            self.redraw();
        }
    }
);

impl Button {
    /// `label` is the tooltip and what VoiceOver says. Text looks show it too, up to any " (" hint.
    pub fn new(look: Look, label: &str, frame: CGRect, target: &AnyObject, action: Sel, tag: isize) -> Retained<Self> {
        let title = label.split(" (").next().unwrap_or(label).to_string();
        let ivars = ButtonIvars {
            look: RefCell::new(look),
            on: Cell::new(false),
            hover: Cell::new(false),
            color: Cell::new([0.0; 3]),
            title: RefCell::new(title.clone()),
        };
        let this: Retained<Self> =
            unsafe { msg_send![super(Self::alloc(mtm()).set_ivars(ivars)), initWithFrame: frame] };
        this.setBordered(false);
        this.setTitle(&ns(""));
        this.setToolTip(Some(&ns(label)));
        this.setAccessibilityLabel(Some(&ns(&title)));
        this.setTag(tag);
        unsafe {
            this.setTarget(Some(target));
            this.setAction(Some(action));
        }
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                rect(0.0, 0.0, 0.0, 0.0),
                NSTrackingAreaOptions::MouseEnteredAndExited
                    | NSTrackingAreaOptions::ActiveAlways
                    | NSTrackingAreaOptions::InVisibleRect,
                Some(&this),
                None,
            )
        };
        this.addTrackingArea(&area);
        this
    }

    fn redraw(&self) {
        // NSControl has an older method of the same name.
        NSView::setNeedsDisplay(self, true);
    }

    pub fn set_on(&self, on: bool) {
        if self.ivars().on.replace(on) != on {
            unsafe { self.setAccessibilityValue(Some(&*ns(if on { "selected" } else { "" }))) };
            self.redraw();
        }
    }

    pub fn set_color(&self, c: [f64; 3]) {
        self.ivars().color.set(c);
        self.redraw();
    }

    pub fn set_picture(&self, image: Retained<NSImage>) {
        *self.ivars().look.borrow_mut() = Look::Picture(image);
        self.redraw();
    }

    pub fn set_text(&self, text: &str) {
        *self.ivars().title.borrow_mut() = text.into();
        self.redraw();
    }

    fn paint(&self) {
        let iv = self.ivars();
        let (on, hover, down) = (iv.on.get(), iv.hover.get(), self.isHighlighted());
        let b = self.bounds();
        let (w, h) = (b.size.width, b.size.height);
        let enabled = self.isEnabled();
        let faint = |a: f64| NSColor::labelColor().colorWithAlphaComponent(a);
        let press = if down { 0.08 } else { 0.0 };
        let ink = |c: Retained<NSColor>| if enabled { c } else { NSColor::tertiaryLabelColor() };
        match &*iv.look.borrow() {
            Look::Tool(icon) => {
                if on {
                    NSColor::controlAccentColor().set();
                    rounded(inset(b, 1.0), h / 2.0).fill();
                } else if hover && enabled {
                    faint(0.08 + press).set();
                    rounded(inset(b, 1.0), h / 2.0).fill();
                }
                let color = if on { NSColor::alternateSelectedControlTextColor() } else { NSColor::labelColor() };
                draw_symbol(icon, 13.5, &ink(color), b);
            }
            Look::Round(icon) => {
                let base = if on { NSColor::controlAccentColor() } else { surface() };
                base.set();
                rounded(b, h / 2.0).fill();
                if !on && enabled && (hover || down) {
                    faint(0.06 + press).set();
                    rounded(b, h / 2.0).fill();
                }
                let color = if on { NSColor::alternateSelectedControlTextColor() } else { NSColor::labelColor() };
                draw_symbol(icon, 13.0, &ink(color), b);
            }
            Look::Title { accent } => {
                (if *accent { NSColor::controlAccentColor() } else { surface() }).set();
                rounded(b, h / 2.0).fill();
                if hover || down {
                    let shade = if *accent { NSColor::blackColor().colorWithAlphaComponent(0.08) } else { faint(0.05) };
                    shade.set();
                    rounded(b, h / 2.0).fill();
                }
                let color = if *accent { NSColor::alternateSelectedControlTextColor() } else { NSColor::labelColor() };
                draw_text(&iv.title.borrow(), 13.0, &ink(color), b);
            }
            Look::Row => {
                faint(0.09 + if hover { 0.04 } else { 0.0 } + press).set();
                rounded(inset(b, 3.0), 7.0).fill();
                draw_text(&iv.title.borrow(), 12.5, &ink(NSColor::labelColor()), b);
                if on {
                    ring(inset(b, 1.0), 9.0);
                }
            }
            Look::Picture(image) => {
                NSGraphicsContext::saveGraphicsState_class();
                let r = inset(b, 3.0);
                rounded(r, 7.0).addClip();
                unsafe {
                    image.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
                        r,
                        rect(0.0, 0.0, 0.0, 0.0),
                        NSCompositingOperation::SourceOver,
                        if down { 0.8 } else { 1.0 },
                        true,
                        None,
                    )
                };
                NSGraphicsContext::restoreGraphicsState_class();
                faint(if hover { 0.35 } else { 0.12 }).set();
                rounded(inset(r, 0.5), 6.5).stroke();
                if on {
                    ring(inset(b, 1.0), 9.0);
                }
            }
            Look::Add => {
                let path = rounded(inset(b, 3.5), 7.0);
                let dash = [3.0, 3.0];
                unsafe { path.setLineDash_count_phase(dash.as_ptr(), 2, 0.0) };
                faint(if hover { 0.7 } else { 0.4 }).set();
                path.stroke();
                draw_symbol("plus", 12.0, &NSColor::labelColor(), b);
            }
            Look::Dot => {
                let d = h.min(w) - 6.0;
                let r = rect((w - d) / 2.0, (h - d) / 2.0, d, d);
                rgb(iv.color.get()).set();
                rounded(r, d / 2.0).fill();
                faint(if hover { 0.5 } else { 0.22 }).set();
                rounded(inset(r, 0.5), d / 2.0).stroke();
                if on {
                    ring(inset(r, -2.0), d / 2.0 + 2.0);
                }
            }
        }
    }
}

/// Raised background of pills: white in light mode, a light wash in dark mode.
pub fn surface() -> Retained<NSColor> {
    if is_dark() {
        NSColor::whiteColor().colorWithAlphaComponent(0.13)
    } else {
        NSColor::whiteColor().colorWithAlphaComponent(0.85)
    }
}

/// Only meaningful while drawing, when AppKit has set the appearance of the view.
pub fn is_dark() -> bool {
    let name = NSAppearance::currentDrawingAppearance().name().to_string();
    name.contains("Dark")
}

pub fn reduce_motion() -> bool {
    NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

pub fn inset(r: CGRect, d: f64) -> CGRect {
    rect(r.origin.x + d, r.origin.y + d, r.size.width - 2.0 * d, r.size.height - 2.0 * d)
}

pub fn rounded(r: CGRect, radius: f64) -> Retained<NSBezierPath> {
    let radius = radius.min(r.size.width / 2.0).min(r.size.height / 2.0).max(0.0);
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r, radius, radius)
}

fn ring(r: CGRect, radius: f64) {
    let path = rounded(r, radius);
    path.setLineWidth(2.0);
    NSColor::controlAccentColor().set();
    path.stroke();
}

/// Draws an SF Symbol centred in `r`.
pub fn draw_symbol(name: &str, size: f64, color: &NSColor, r: CGRect) {
    let config = NSImageSymbolConfiguration::configurationWithPointSize_weight(size, unsafe { NSFontWeightMedium });
    let tint =
        NSImageSymbolConfiguration::configurationWithPaletteColors(&NSArray::from_retained_slice(&[color.retain()]));
    let config = config.configurationByApplyingConfiguration(&tint);
    let Some(image) = symbol(name, "").imageWithSymbolConfiguration(&config) else { return };
    let s = image.size();
    let at = rect(
        r.origin.x + ((r.size.width - s.width) / 2.0).round(),
        r.origin.y + ((r.size.height - s.height) / 2.0).round(),
        s.width,
        s.height,
    );
    unsafe {
        image.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
            at,
            rect(0.0, 0.0, 0.0, 0.0),
            NSCompositingOperation::SourceOver,
            1.0,
            true,
            None,
        )
    };
}

/// Draws one line of medium-weight system text centred in `r`.
pub fn draw_text(text: &str, size: f64, color: &NSColor, r: CGRect) {
    let font = NSFont::systemFontOfSize_weight(size, unsafe { NSFontWeightMedium });
    let attributes: Retained<NSDictionary<NSString, AnyObject>> = unsafe {
        NSDictionary::from_slices(
            &[NSFontAttributeName, NSForegroundColorAttributeName],
            &[font.as_ref() as &AnyObject, color.as_ref() as &AnyObject],
        )
    };
    let s = unsafe { ns(text).sizeWithAttributes(Some(&attributes)) };
    let at = CGPoint::new(
        r.origin.x + ((r.size.width - s.width) / 2.0).round(),
        r.origin.y + ((r.size.height - s.height) / 2.0).round(),
    );
    unsafe { ns(text).drawAtPoint_withAttributes(at, Some(&attributes)) };
}

define_class!(
    /// The shared background behind a row of [`Look::Tool`] buttons.
    #[unsafe(super(NSView, NSResponder, objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OpenShotCapsule"]
    pub struct Capsule;

    impl Capsule {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _r: NSRect) {
            NSColor::labelColor().colorWithAlphaComponent(0.07).set();
            let b = self.bounds();
            rounded(b, b.size.height / 2.0).fill();
        }
    }
);

impl Capsule {
    pub fn new(frame: CGRect) -> Retained<Self> {
        unsafe { msg_send![super(Self::alloc(mtm()).set_ivars(())), initWithFrame: frame] }
    }
}

define_class!(
    /// A plain container that lays out from the top, for panels.
    #[unsafe(super(NSView, NSResponder, objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OpenShotStack"]
    pub struct TopDown;

    impl TopDown {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }
    }
);

impl TopDown {
    pub fn new(frame: CGRect) -> Retained<Self> {
        unsafe { msg_send![super(Self::alloc(mtm()).set_ivars(())), initWithFrame: frame] }
    }
}

/// A small secondary heading.
pub fn heading(text: &str, frame: CGRect) -> Retained<NSTextField> {
    let l = NSTextField::labelWithString(&ns(text), mtm());
    l.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, unsafe { NSFontWeightMedium })));
    l.setTextColor(Some(&NSColor::secondaryLabelColor()));
    l.setFrame(frame);
    l
}

/// A translucent view that lets the desktop shine through.
pub fn glass(frame: CGRect, material: NSVisualEffectMaterial) -> Retained<NSVisualEffectView> {
    let v = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm()), frame);
    v.setMaterial(material);
    v.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    v.setState(NSVisualEffectState::Active);
    v
}

/// [`glass`] with rounded corners. The mask also shapes the window's shadow, which a layer's corner radius
/// does not do for a view that blends with what is behind the window.
pub fn round_glass(frame: CGRect, material: NSVisualEffectMaterial, radius: f64) -> Retained<NSVisualEffectView> {
    let v = glass(frame, material);
    let side = radius * 2.0 + 1.0;
    let draw = block2::RcBlock::new(move |r: NSRect| {
        NSColor::blackColor().set();
        rounded(r, radius).fill();
        objc2::runtime::Bool::YES
    });
    let mask = NSImage::imageWithSize_flipped_drawingHandler(CGSize::new(side, side), false, &draw);
    mask.setCapInsets(NSEdgeInsets { top: radius, left: radius, bottom: radius, right: radius });
    // objc2-app-kit 0.3.2 has the values of `Stretch` and `Tile` swapped, and AppKit throws on a tiled mask.
    mask.setResizingMode(NSImageResizingMode(if cfg!(target_arch = "x86_64") { 0 } else { 1 }));
    v.setMaskImage(Some(&mask));
    v
}

/// Fixes the colours of a view and what is in it to light or dark, for controls that sit on a picture.
pub fn pin_appearance(view: &NSView, dark: bool) {
    let name = unsafe { if dark { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua } };
    view.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
}

/// Runs `step` with progress from 0 to 1 over about a fifth of a second, easing out. Jumps to the end when
/// Reduce Motion is on.
pub fn animate(step: impl Fn(f64) + 'static, done: impl FnOnce() + 'static) {
    const FRAMES: u32 = 12;
    fn tick(n: u32, step: Box<dyn Fn(f64)>, done: Box<dyn FnOnce()>) {
        let t = n as f64 / FRAMES as f64;
        step(1.0 - (1.0 - t).powi(3));
        if n < FRAMES { after(16, move || tick(n + 1, step, done)) } else { done() }
    }
    tick(if reduce_motion() { FRAMES } else { 1 }, Box::new(step), Box::new(done));
}
