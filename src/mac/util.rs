use std::time::Duration;

use dispatch2::{DispatchQueue, DispatchTime};
use objc2::rc::Retained;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{NSColor, NSImage};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::NSString;

use crate::model::Rect;

pub fn mtm() -> MainThreadMarker {
    MainThreadMarker::new().expect("UI code runs on the main thread")
}

/// Carries main-thread values through a background queue without touching them there.
pub struct Carry<T>(T);
// SAFETY: values are only created on, and unwrapped on, the thread they belong to. The type exists to pass
// through dispatch queues, whose closures must be `Send`.
unsafe impl<T> Send for Carry<T> {}
impl<T> Carry<T> {
    pub fn new(v: T) -> Self {
        Self(v)
    }
    pub fn take(self) -> T {
        self.0
    }
}

pub fn on_main(f: impl FnOnce() + 'static) {
    let f = Carry::new(f);
    DispatchQueue::main().exec_async(move || f.take()());
}

pub fn after(ms: u64, f: impl FnOnce() + 'static) {
    let f = Carry::new(f);
    let when = DispatchTime::try_from(Duration::from_millis(ms)).expect("short delay");
    let _ = DispatchQueue::main().after(when, move || f.take()());
}

pub fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

pub fn rect(x: f64, y: f64, w: f64, h: f64) -> CGRect {
    CGRect::new(CGPoint::new(x, y), CGSize::new(w, h))
}

pub fn cg(r: Rect) -> CGRect {
    rect(r.x, r.y, r.w, r.h)
}

pub fn rgb(c: [f64; 3]) -> Retained<NSColor> {
    rgba(c, 1.0)
}

pub fn rgba(c: [f64; 3], a: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(c[0], c[1], c[2], a)
}

pub fn symbol(name: &str, label: &str) -> Retained<NSImage> {
    NSImage::imageWithSystemSymbolName_accessibilityDescription(&ns(name), Some(&ns(label))).unwrap_or_default()
}

/// The Roshot mark for the menu bar, tinted by macOS.
pub fn menu_bar_mark() -> Retained<NSImage> {
    let data = objc2_foundation::NSData::with_bytes(include_bytes!("../../assets/menubar.pdf"));
    let image = NSImage::initWithData(NSImage::alloc(), &data).unwrap_or_default();
    image.setSize(CGSize::new(18.0, 18.0));
    image.setTemplate(true);
    image.setAccessibilityDescription(Some(&ns("Roshot")));
    image
}

pub fn open_url(url: &str) {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::NSURL;
    if let Some(u) = NSURL::URLWithString(&ns(url)) {
        NSWorkspace::sharedWorkspace().openURL(&u);
    }
}
