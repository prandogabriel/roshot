//! Screen and window capture with ScreenCaptureKit. Every callback arrives on the main thread.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, Message};
use objc2_app_kit::{NSScreen, NSWindowLevel};
use objc2_core_foundation::{CFRetained, CGRect};
use objc2_core_graphics::{CGImage, CGWindowListCopyWindowInfo, CGWindowListOption};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSNumber, NSString};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCScreenshotManager, SCShareableContent, SCStreamConfiguration, SCWindow,
};

use super::shot::Shot;
use super::util::*;

/// Level of our previews and messages, which are left out of screenshots.
pub const HUD_LEVEL: NSWindowLevel = 26;

pub struct Target {
    pub window: Retained<SCWindow>,
    /// In points, relative to the screen, origin at the bottom left.
    pub rect: CGRect,
    pub title: String,
}

/// One display, frozen at the moment of the shortcut.
pub struct Frozen {
    pub image: CFRetained<CGImage>,
    pub screen: Retained<NSScreen>,
    pub scale: f64,
    /// Front to back.
    pub windows: Vec<Target>,
}

type Reply<T> = Box<dyn FnOnce(Result<T, String>)>;

pub fn message(e: *mut NSError) -> String {
    unsafe { e.as_ref() }.map_or("Screen capture failed".into(), |e| e.localizedDescription().to_string())
}

pub fn content(done: impl FnOnce(Result<Retained<SCShareableContent>, String>) + 'static) {
    let done = Cell::new(Some(Carry::new(done)));
    let block = RcBlock::new(move |c: *mut SCShareableContent, e: *mut NSError| {
        let Some(done) = done.take() else { return };
        let result = Carry::new(unsafe { Retained::retain(c) }.ok_or_else(|| message(e)));
        let both = Carry::new((done, result));
        on_main(move || {
            let (done, result) = both.take();
            done.take()(result.take())
        });
    });
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            true, true, &block,
        )
    };
}

fn grab(filter: &SCContentFilter, window: bool, done: Reply<(CFRetained<CGImage>, f64)>) {
    let config = unsafe { SCStreamConfiguration::new() };
    let scale = unsafe { filter.pointPixelScale() } as f64;
    let size = unsafe { filter.contentRect() }.size;
    unsafe {
        config.setWidth((size.width * scale).round() as usize);
        config.setHeight((size.height * scale).round() as usize);
        config.setShowsCursor(false);
        if window {
            config.setIgnoreShadowsSingleWindow(true);
            config.setIgnoreGlobalClipSingleWindow(true);
        }
    }
    let done = Cell::new(Some(Carry::new(done)));
    let block = RcBlock::new(move |image: *mut CGImage, e: *mut NSError| {
        let Some(done) = done.take() else { return };
        let image = std::ptr::NonNull::new(image).map(|p| unsafe { CFRetained::retain(p) });
        let both = Carry::new((done, image.map(|i| (i, scale)).ok_or_else(|| message(e))));
        on_main(move || {
            let (done, result) = both.take();
            done.take()(result)
        });
    });
    unsafe {
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(filter, &config, Some(&block))
    };
}

/// Window ids from front to back. ScreenCaptureKit does not promise an order.
fn stacking() -> Vec<u32> {
    let Some(list) = CGWindowListCopyWindowInfo(
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements,
        0,
    ) else {
        return vec![];
    };
    // SAFETY: CFArray and CFDictionary are toll-free bridged, and the function returns an array of
    // dictionaries with string keys.
    let list: &NSArray<NSDictionary<NSString, AnyObject>> =
        unsafe { &*(CFRetained::as_ptr(&list).as_ptr() as *const _) };
    let key = ns("kCGWindowNumber");
    list.iter().filter_map(|d| d.objectForKey(&key)?.downcast::<NSNumber>().ok().map(|n| n.as_u32())).collect()
}

pub fn display_id(screen: &NSScreen) -> u32 {
    screen
        .deviceDescription()
        .objectForKey(&*ns("NSScreenNumber"))
        .and_then(|n| n.downcast::<NSNumber>().ok())
        .map_or(0, |n| n.as_u32())
}

fn windows_on(display: &SCDisplay, content: &SCShareableContent, order: &[u32]) -> Vec<Target> {
    let area = unsafe { display.frame() };
    let mut found: Vec<(usize, Target)> = unsafe { content.windows() }
        .iter()
        .filter(|w| unsafe { w.windowLayer() == 0 && w.isOnScreen() })
        .filter_map(|w| {
            let f = unsafe { w.frame() };
            let (x, top) = (f.origin.x - area.origin.x, f.origin.y - area.origin.y);
            let visible = f.size.width >= 40.0
                && f.size.height >= 40.0
                && x < area.size.width
                && top < area.size.height
                && x + f.size.width > 0.0
                && top + f.size.height > 0.0;
            let place = order.iter().position(|id| *id == unsafe { w.windowID() })?;
            let title = unsafe { w.owningApplication().map(|a| a.applicationName().to_string()) }.unwrap_or_default();
            visible.then(|| {
                let y = area.size.height - top - f.size.height;
                (place, Target { rect: rect(x, y, f.size.width, f.size.height), window: w, title })
            })
        })
        .collect();
    found.sort_by_key(|(place, _)| *place);
    found.into_iter().map(|(_, t)| t).collect()
}

/// Captures every display, or only the one with the given id.
pub fn freeze(only: Option<u32>, done: impl FnOnce(Result<Vec<Frozen>, String>) + 'static) {
    content(move |content| {
        let content = match content {
            Ok(c) => c,
            Err(e) => return done(Err(e)),
        };
        let order = stacking();
        let me = std::process::id() as i32;
        let ours: Vec<_> = unsafe { content.windows() }
            .iter()
            .filter(|w| unsafe {
                w.windowLayer() == HUD_LEVEL && w.owningApplication().is_some_and(|a| a.processID() == me)
            })
            .collect();
        let ours = NSArray::from_retained_slice(&ours);

        let jobs: Vec<_> = NSScreen::screens(mtm())
            .iter()
            .filter_map(|screen| {
                let id = display_id(&screen);
                if only.is_some_and(|o| o != id) {
                    return None;
                }
                let display = unsafe { content.displays() }.iter().find(|d| unsafe { d.displayID() } == id)?;
                Some((screen, display))
            })
            .collect();
        if jobs.is_empty() {
            return done(Err("No display to capture".into()));
        }

        let left = Rc::new(Cell::new(jobs.len()));
        let results = Rc::new(RefCell::new(Vec::new()));
        let error = Rc::new(RefCell::new(None));
        let done = Rc::new(Cell::new(Some(done)));
        for (screen, display) in jobs {
            let filter =
                unsafe { SCContentFilter::initWithDisplay_excludingWindows(SCContentFilter::alloc(), &display, &ours) };
            let windows = windows_on(&display, &content, &order);
            let (left, results, error, done) = (left.clone(), results.clone(), error.clone(), done.clone());
            grab(
                &filter,
                false,
                Box::new(move |r| {
                    match r {
                        Ok((image, scale)) => results.borrow_mut().push(Frozen { image, screen, scale, windows }),
                        Err(e) => *error.borrow_mut() = Some(e),
                    }
                    left.set(left.get() - 1);
                    if left.get() == 0
                        && let Some(done) = done.take()
                    {
                        let ok = results.take();
                        done(if ok.is_empty() { Err(error.take().unwrap_or_default()) } else { Ok(ok) });
                    }
                }),
            );
        }
    });
}

/// Captures one window on its own, without its shadow or anything covering it.
pub fn window(target: &SCWindow, done: impl FnOnce(Result<Rc<Shot>, String>) + 'static) {
    let filter =
        unsafe { SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), &target.retain()) };
    grab(&filter, true, Box::new(move |r| done(r.map(|(image, scale)| Shot::new(image, scale)))));
}
