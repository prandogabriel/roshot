//! A finished screenshot: the image plus its PNG, encoded once in the background.

use std::cell::{OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use dispatch2::{DispatchQoS, DispatchQueue, GlobalQueueIdentifier};
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardTypePNG, NSPasteboardTypeString,
};
use objc2_core_foundation::{CFRetained, CGSize};
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSDate, NSDateFormatter, NSDictionary};

use super::prefs;
use super::util::*;

type PngCallback = Box<dyn FnOnce(&[u8])>;

pub struct Shot {
    pub image: CFRetained<CGImage>,
    /// Pixels per point on the display it came from.
    pub scale: f64,
    pub name: String,
    png: OnceCell<Vec<u8>>,
    waiting: RefCell<Vec<PngCallback>>,
}

impl Shot {
    pub fn new(image: CFRetained<CGImage>, scale: f64) -> Rc<Self> {
        let fmt = NSDateFormatter::new();
        fmt.setDateFormat(Some(&ns("yyyy-MM-dd 'at' HH.mm.ss")));
        let name = format!("OpenShot {}", fmt.stringFromDate(&NSDate::now()));
        let shot = Rc::new(Self { image, scale, name, png: OnceCell::new(), waiting: RefCell::default() });

        let job = Carry::new((shot.image.clone(), Rc::downgrade(&shot)));
        DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(DispatchQoS::UserInitiated)).exec_async(
            move || {
                // CGImage is immutable and thread safe. The weak pointer is only passed along.
                let (image, weak) = job.take();
                let png = encode(&image, scale);
                on_main(move || {
                    if let Some(shot) = weak.upgrade() {
                        shot.finish(png);
                    }
                });
            },
        );
        shot
    }

    pub fn size_px(&self) -> (f64, f64) {
        (CGImage::width(Some(&self.image)) as f64, CGImage::height(Some(&self.image)) as f64)
    }

    pub fn size_pt(&self) -> (f64, f64) {
        let (w, h) = self.size_px();
        (w / self.scale, h / self.scale)
    }

    fn finish(&self, png: Vec<u8>) {
        let png = self.png.get_or_init(|| png);
        for cb in self.waiting.take() {
            cb(png);
        }
    }

    /// Runs `f` with the PNG, now if it is ready or as soon as it is. Keeps the shot alive until then.
    pub fn with_png(self: &Rc<Self>, f: impl FnOnce(&[u8]) + 'static) {
        match self.png.get() {
            Some(png) => f(png),
            None => {
                let keep = self.clone();
                self.waiting.borrow_mut().push(Box::new(move |png| {
                    f(png);
                    drop(keep);
                }));
            }
        }
    }

    fn png_now(&self) -> &[u8] {
        self.png.get_or_init(|| encode(&self.image, self.scale))
    }

    pub fn copy(self: &Rc<Self>, done: impl FnOnce(bool) + 'static) {
        self.with_png(move |png| {
            let pb = NSPasteboard::generalPasteboard();
            pb.clearContents();
            let data = objc2_foundation::NSData::with_bytes(png);
            done(pb.setData_forType(Some(&data), unsafe { NSPasteboardTypePNG }));
        });
    }

    pub fn save(self: &Rc<Self>, done: impl FnOnce(Result<PathBuf, String>) + 'static) {
        let name = self.name.clone();
        self.with_png(move |png| done(write_unique(&prefs::save_dir(), &name, png)));
    }

    /// A file for drag and drop. Blocks until encoded, which is normally long done by then.
    pub fn temp_file(&self) -> Result<PathBuf, String> {
        write_unique(&std::env::temp_dir().join("OpenShot"), &self.name, self.png_now())
    }
}

pub fn encode(image: &CGImage, scale: f64) -> Vec<u8> {
    let rep = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), image);
    let (w, h) = (CGImage::width(Some(image)) as f64, CGImage::height(Some(image)) as f64);
    // Size in points records the DPI, so Retina shots open at their natural size.
    rep.setSize(CGSize::new(w / scale, h / scale));
    unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) }
        .map(|d| d.to_vec())
        .unwrap_or_default()
}

/// Never overwrites: adds " 2", " 3" and so on when the name is taken.
fn write_unique(dir: &Path, name: &str, png: &[u8]) -> Result<PathBuf, String> {
    use std::io::Write;
    if png.is_empty() {
        return Err("The image could not be encoded".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    for n in 1.. {
        let file = if n == 1 { format!("{name}.png") } else { format!("{name} {n}.png") };
        let path = dir.join(file);
        match std::fs::File::create_new(&path) {
            Ok(mut f) => return f.write_all(png).map(|_| path).map_err(|e| e.to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    unreachable!()
}

pub fn copy_text(text: &str) {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    pb.setString_forType(&ns(text), unsafe { NSPasteboardTypeString });
}

pub fn ns_image(image: &CGImage, scale: f64) -> Retained<objc2_app_kit::NSImage> {
    let (w, h) = (CGImage::width(Some(image)) as f64, CGImage::height(Some(image)) as f64);
    objc2_app_kit::NSImage::initWithCGImage_size(
        objc2_app_kit::NSImage::alloc(),
        image,
        CGSize::new(w / scale, h / scale),
    )
}
