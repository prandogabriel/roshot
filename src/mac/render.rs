//! Draws annotation documents. The editor and the exporter share this, so what you see is what you get.

use std::cell::RefCell;

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::*;
use objc2_core_foundation::{CFRetained, CGPoint, CGSize};
use objc2_core_graphics::*;
use objc2_foundation::{NSArray, NSDictionary, NSString};

use super::shot::ns_image;
use super::util::*;
use crate::model::*;

fn p(p: Pt) -> CGPoint {
    CGPoint::new(p.x, p.y)
}

fn attributes(size: f64, color: &NSColor) -> Retained<NSDictionary<NSString, AnyObject>> {
    let font = NSFont::boldSystemFontOfSize(size);
    unsafe {
        NSDictionary::from_slices(
            &[NSFontAttributeName, NSForegroundColorAttributeName],
            &[font.as_ref() as &AnyObject, color.as_ref() as &AnyObject],
        )
    }
}

pub fn measure(text: &str, size: f64) -> CGSize {
    unsafe { ns(text).sizeWithAttributes(Some(&attributes(size, &NSColor::blackColor()))) }
}

/// Pictures a background may need, loaded once and kept.
#[derive(Default)]
pub struct Art {
    kept: RefCell<Vec<(Fill, Option<CFRetained<CGImage>>)>>,
}

impl Art {
    fn picture(&self, fill: &Fill, shot: &CGImage) -> Option<CFRetained<CGImage>> {
        if let Some((_, image)) = self.kept.borrow().iter().find(|(f, _)| f == fill) {
            return image.clone();
        }
        let image = match fill {
            Fill::Wallpaper { blur } => wallpaper().and_then(|i| if *blur { blurred(&i) } else { Some(i) }),
            Fill::Image(path) => load(path),
            Fill::Screenshot => blurred(shot),
            _ => None,
        };
        self.kept.borrow_mut().push((fill.clone(), image.clone()));
        image
    }
}

fn wallpaper() -> Option<CFRetained<CGImage>> {
    let url = NSWorkspace::sharedWorkspace().desktopImageURLForScreen(&*NSScreen::mainScreen(mtm())?)?;
    load(&url.path()?.to_string())
}

/// Loads a picture, no larger than a background needs.
fn load(path: &str) -> Option<CFRetained<CGImage>> {
    let image = NSImage::initWithContentsOfFile(NSImage::alloc(), &ns(path))?;
    let image = unsafe { image.CGImageForProposedRect_context_hints(std::ptr::null_mut(), None, None) }?;
    let (w, h) = (CGImage::width(Some(&image)) as f64, CGImage::height(Some(&image)) as f64);
    let k = (3000.0 / w.max(h)).min(1.0);
    resample(&image, (w * k).max(1.0) as usize, (h * k).max(1.0) as usize)
}

/// A strong blur. It works on a small copy, because no detail is left at the end anyway.
fn blurred(image: &CGImage) -> Option<CFRetained<CGImage>> {
    let (w, h) = (CGImage::width(Some(image)) as f64, CGImage::height(Some(image)) as f64);
    let k = 256.0 / w.max(h);
    let (w, h) = ((w * k).round().max(2.0) as usize, (h * k).round().max(2.0) as usize);
    let mut px = vec![0u8; w * h * 4];
    let info = CGImageAlphaInfo::NoneSkipLast.0;
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }));
    let ctx = unsafe { CGBitmapContextCreate(px.as_mut_ptr().cast(), w, h, 8, w * 4, space.as_deref(), info) }?;
    CGContext::draw_image(Some(&ctx), rect(0.0, 0.0, w as f64, h as f64), Some(image));
    blur(&mut px, w, h, 14);
    let small = CGBitmapContextCreateImage(Some(&ctx))?;
    resample(&small, w * 4, h * 4)
}

/// Fills `r` in the current flipped context.
fn draw_fill(fill: &Fill, r: Rect, art: &Art, shot: &CGImage) {
    match fill {
        Fill::None => {}
        Fill::Color(c) => {
            rgb(*c).set();
            NSBezierPath::fillRect(cg(r));
        }
        Fill::Gradient(i) => draw_gradient(&GRADIENTS[*i % GRADIENTS.len()], r),
        Fill::Wallpaper { .. } | Fill::Screenshot | Fill::Image(_) => match art.picture(fill, shot) {
            Some(image) => {
                let (w, h) = (CGImage::width(Some(&image)) as f64, CGImage::height(Some(&image)) as f64);
                let k = (r.w / w).max(r.h / h);
                let (w, h) = (w * k, h * k);
                NSGraphicsContext::saveGraphicsState_class();
                NSBezierPath::clipRect(cg(r));
                draw_image(&ns_image(&image, 1.0), Rect::new(r.x + (r.w - w) / 2.0, r.y + (r.h - h) / 2.0, w, h));
                NSGraphicsContext::restoreGraphicsState_class();
            }
            // The picture is gone or cannot be read.
            None => draw_gradient(&GRADIENTS[13], r),
        },
    }
}

fn draw_gradient(g: &Gradient, r: Rect) {
    NSGraphicsContext::saveGraphicsState_class();
    NSBezierPath::clipRect(cg(r));
    let (a, b, angle) = g.base;
    if let Some(base) = NSGradient::initWithStartingColor_endingColor(NSGradient::alloc(), &rgb(hex(a)), &rgb(hex(b))) {
        base.drawInRect_angle(cg(r), angle);
    }
    for (color, x, y, radius) in g.glows {
        let c = hex(color);
        // Fading in three steps hides the edge that a straight fade leaves.
        let colors = NSArray::from_retained_slice(&[rgba(c, 0.85), rgba(c, 0.32), rgba(c, 0.0)]);
        if let Some(glow) = NSGradient::initWithColors(NSGradient::alloc(), &colors) {
            let at = CGPoint::new(r.x + r.w * x, r.y + r.h * y);
            let radius = radius * (r.w + r.h) * 0.75;
            glow.drawFromCenter_radius_toCenter_radius_options(at, 0.0, at, radius, NSGradientDrawingOptions(0));
        }
    }
    NSGraphicsContext::restoreGraphicsState_class();
}

/// The most common colour in the corners of the screenshot, used to extend its edge.
fn edge_color(shot: &CGImage) -> [f64; 3] {
    let (w, h) = (CGImage::width(Some(shot)), CGImage::height(Some(shot)));
    let corners = [(0, 0), (w.saturating_sub(4), 0), (0, h.saturating_sub(4)), (w / 2, 0)];
    let mut found: Vec<([u8; 3], usize)> = vec![];
    for (x, y) in corners {
        let Some(part) = CGImage::with_image_in_rect(Some(shot), rect(x as f64, y as f64, 4.0, 4.0)) else { continue };
        let mut px = [0u8; 4];
        let info = CGImageAlphaInfo::PremultipliedLast.0;
        let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }));
        let ctx = unsafe { CGBitmapContextCreate(px.as_mut_ptr().cast(), 1, 1, 8, 4, space.as_deref(), info) };
        CGContext::draw_image(ctx.as_deref(), rect(0.0, 0.0, 1.0, 1.0), Some(&part));
        drop(ctx);
        // Transparent window corners say nothing about the edge.
        if px[3] < 250 {
            continue;
        }
        let c = [px[0], px[1], px[2]];
        match found.iter_mut().find(|(f, _)| f.iter().zip(c).all(|(a, b)| a.abs_diff(b) < 6)) {
            Some((_, n)) => *n += 1,
            None => found.push((c, 1)),
        }
    }
    found.iter().max_by_key(|(_, n)| *n).map_or([1.0; 3], |(c, _)| c.map(|v| v as f64 / 255.0))
}

/// Draws the background and the screenshot into the current flipped context, whose units are image pixels.
/// `picture` is the screenshot at whatever resolution suits the context.
fn draw_base(doc: &Doc, shot: &CGImage, picture: &NSImage, art: &Art, plain: bool) {
    let l = doc.frame.layout(doc.visible());
    if plain || doc.frame.fill == Fill::None {
        return draw_image(picture, doc.full());
    }
    draw_fill(&doc.frame.fill, l.canvas, art, shot);
    let Some(ctx) = NSGraphicsContext::currentContext() else { return };
    NSGraphicsContext::saveGraphicsState_class();
    let shadow = NSShadow::new();
    // Shadows are measured in device pixels, whatever the scale of the context.
    let device = ctx.CGContext();
    let k = CGContext::ctm(Some(&device)).a.abs();
    shadow.setShadowBlurRadius(l.blur * k);
    shadow.setShadowOffset(CGSize::new(0.0, -l.blur * 0.35 * k));
    shadow.setShadowColor(Some(&NSColor::colorWithWhite_alpha(0.0, if l.blur > 0.0 { 0.5 } else { 0.0 })));
    shadow.set();
    // One layer, so that the shadow follows the real outline, see-through window corners included.
    unsafe { CGContext::begin_transparency_layer(Some(&device), None) };
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(cg(l.card), l.radius, l.radius).addClip();
    if doc.frame.inset > 0.0 {
        rgb(edge_color(shot)).set();
        NSBezierPath::fillRect(cg(l.card));
    }
    NSBezierPath::clipRect(cg(doc.visible()));
    draw_image(picture, doc.full());
    CGContext::end_transparency_layer(Some(&device));
    NSGraphicsContext::restoreGraphicsState_class();
}

/// Draws the annotations. With a crop they stay inside it, otherwise they may reach into the background.
pub fn draw_items(doc: &Doc, shot: &CGImage, draft: Option<&Item>, skip: Option<usize>) {
    for (i, item) in doc.items.iter().enumerate() {
        if Some(i) != skip {
            draw_item(item, shot);
        }
    }
    if let Some(item) = draft {
        draw_item(item, shot);
    }
}

/// Everything below the annotations as one picture, at `k` pixels per image pixel. `plain` leaves out crop and
/// background, for the crop tool.
pub fn backdrop(doc: &Doc, shot: &CGImage, art: &Art, plain: bool, k: f64) -> Option<CFRetained<CGImage>> {
    let area = if plain { doc.full() } else { doc.frame.layout(doc.visible()).canvas };
    let full = doc.full();
    let small = if k < 1.0 {
        resample(shot, (full.w * k).ceil().max(1.0) as usize, (full.h * k).ceil().max(1.0) as usize)
    } else {
        None
    };
    let picture = ns_image(small.as_deref().unwrap_or(shot), 1.0);
    paint(shot, area, k, || draw_base(doc, shot, &picture, art, plain))
}

/// A small sample of a fill, for the background panel.
pub fn swatch(fill: &Fill, shot: &CGImage, art: &Art) -> Option<CFRetained<CGImage>> {
    let area = Rect::new(0.0, 0.0, 72.0, 72.0);
    paint(shot, area, 1.0, || draw_fill(fill, area, art, shot))
}

/// Runs drawing code on a new bitmap that shows `area` at `k` pixels per unit.
fn paint(like: &CGImage, area: Rect, k: f64, f: impl FnOnce()) -> Option<CFRetained<CGImage>> {
    let (w, h) = ((area.w * k).round().max(1.0), (area.h * k).round().max(1.0));
    let ctx = bitmap(like, w as usize, h as usize)?;
    CGContext::translate_ctm(Some(&ctx), 0.0, h);
    CGContext::scale_ctm(Some(&ctx), w / area.w, -h / area.h);
    CGContext::translate_ctm(Some(&ctx), -area.x, -area.y);
    let previous = NSGraphicsContext::currentContext();
    NSGraphicsContext::setCurrentContext(Some(&NSGraphicsContext::graphicsContextWithCGContext_flipped(&ctx, true)));
    f();
    NSGraphicsContext::setCurrentContext(previous.as_deref());
    CGBitmapContextCreateImage(Some(&ctx))
}

pub fn draw_image(image: &NSImage, to: Rect) {
    unsafe {
        image.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
            cg(to),
            rect(0.0, 0.0, 0.0, 0.0),
            NSCompositingOperation::SourceOver,
            1.0,
            true,
            None,
        )
    };
}

fn stroke_path(points: &[Pt], width: f64) {
    let path = NSBezierPath::new();
    path.setLineWidth(width);
    path.setLineCapStyle(NSLineCapStyle::Round);
    path.setLineJoinStyle(NSLineJoinStyle::Round);
    let Some(first) = points.first() else { return };
    path.moveToPoint(p(*first));
    // Curve through midpoints so that a fast stroke still looks smooth.
    for w in points.windows(2) {
        let mid = pt((w[0].x + w[1].x) / 2.0, (w[0].y + w[1].y) / 2.0);
        let from = path.currentPoint();
        let c = w[0];
        let toward = |a: f64, b: f64| a + (b - a) * 2.0 / 3.0;
        path.curveToPoint_controlPoint1_controlPoint2(
            p(mid),
            CGPoint::new(toward(from.x, c.x), toward(from.y, c.y)),
            CGPoint::new(toward(mid.x, c.x), toward(mid.y, c.y)),
        );
    }
    path.lineToPoint(p(points[points.len() - 1]));
    path.stroke();
}

fn draw_item(item: &Item, base: &CGImage) {
    let color = rgb(item.color);
    color.set();
    match &item.shape {
        Shape::Arrow(a, b) => {
            let outline = arrow_outline(*a, *b, item.width);
            let path = NSBezierPath::new();
            path.moveToPoint(p(outline[0]));
            outline[1..].iter().for_each(|q| path.lineToPoint(p(*q)));
            path.closePath();
            path.setLineJoinStyle(NSLineJoinStyle::Round);
            path.setLineWidth(item.width * 0.4);
            path.fill();
            path.stroke();
        }
        Shape::Line(a, b) => stroke_path(&[*a, *b], item.width),
        Shape::Pen(ps) => stroke_path(ps, item.width),
        Shape::Highlight(ps) => {
            NSGraphicsContext::saveGraphicsState_class();
            if let Some(ctx) = NSGraphicsContext::currentContext() {
                ctx.setCompositingOperation(NSCompositingOperation::Multiply);
            }
            rgba(item.color, 0.45).set();
            stroke_path(ps, item.width * 4.0);
            NSGraphicsContext::restoreGraphicsState_class();
        }
        Shape::Rect(r) => {
            let radius = item.width * 0.8;
            let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(cg(*r), radius, radius);
            path.setLineWidth(item.width);
            path.stroke();
        }
        Shape::Fill(r) => {
            let radius = item.width * 0.8;
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(cg(*r), radius, radius).fill();
        }
        Shape::Ellipse(r) => {
            let path = NSBezierPath::bezierPathWithOvalInRect(cg(*r));
            path.setLineWidth(item.width);
            path.stroke();
        }
        Shape::Text { bounds, text, size } => unsafe {
            ns(text).drawAtPoint_withAttributes(CGPoint::new(bounds.x, bounds.y), Some(&attributes(*size, &color)))
        },
        Shape::Counter { at, n } => {
            let r = item.counter_radius();
            NSBezierPath::bezierPathWithOvalInRect(cg(Rect::new(at.x, at.y, 0.0, 0.0).grow(r))).fill();
            // Dark digits on light colours, light digits on dark ones.
            let [red, green, blue] = item.color;
            let light = red * 0.3 + green * 0.59 + blue * 0.11 > 0.65;
            let ink = if light { NSColor::blackColor() } else { NSColor::whiteColor() };
            let (label, size) = (n.to_string(), r * 1.15);
            let m = measure(&label, size);
            unsafe {
                ns(&label).drawAtPoint_withAttributes(
                    CGPoint::new(at.x - m.width / 2.0, at.y - m.height / 2.0),
                    Some(&attributes(size, &ink)),
                )
            };
        }
        Shape::Blur(r) => pixelate(*r, base),
    }
}

/// Averages coarse blocks of the original image, so covered text is gone from the export.
fn pixelate(r: Rect, base: &CGImage) {
    let full = Rect::new(0.0, 0.0, CGImage::width(Some(base)) as f64, CGImage::height(Some(base)) as f64);
    let Some(r) = r.integral().intersect(&full) else { return };
    let block = (r.w.min(r.h) / 5.0).clamp(12.0, 40.0);
    let (cols, rows) = ((r.w / block).ceil().max(1.0), (r.h / block).ceil().max(1.0));
    let Some(part) = CGImage::with_image_in_rect(Some(base), cg(r)) else { return };
    let Some(small) = resample(&part, cols as usize, rows as usize) else { return };
    let Some(ctx) = NSGraphicsContext::currentContext() else { return };
    NSGraphicsContext::saveGraphicsState_class();
    ctx.setImageInterpolation(NSImageInterpolation::None);
    draw_image(&ns_image(&small, 1.0), r);
    NSGraphicsContext::restoreGraphicsState_class();
}

fn bitmap(like: &CGImage, w: usize, h: usize) -> Option<CFRetained<CGContext>> {
    let srgb = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }));
    let info = CGImageAlphaInfo::PremultipliedLast.0;
    // Some image colour spaces, such as grey or indexed ones, cannot back an RGBA bitmap.
    [CGImage::color_space(Some(like)), srgb]
        .into_iter()
        .flatten()
        .find_map(|space| unsafe { CGBitmapContextCreate(std::ptr::null_mut(), w, h, 8, 0, Some(&space), info) })
}

pub fn resample(image: &CGImage, w: usize, h: usize) -> Option<CFRetained<CGImage>> {
    let ctx = bitmap(image, w, h)?;
    CGContext::set_interpolation_quality(Some(&ctx), CGInterpolationQuality::High);
    CGContext::draw_image(Some(&ctx), rect(0.0, 0.0, w as f64, h as f64), Some(image));
    CGBitmapContextCreateImage(Some(&ctx))
}

/// Flatten to an image at full resolution, with crop and background.
pub fn export(doc: &Doc, shot: &CGImage, art: &Art) -> Option<CFRetained<CGImage>> {
    if doc.items.is_empty() && doc.frame.fill == Fill::None {
        return CGImage::with_image_in_rect(Some(shot), cg(doc.visible()));
    }
    let area = doc.frame.layout(doc.visible()).canvas;
    let picture = ns_image(shot, 1.0);
    paint(shot, area, 1.0, || {
        draw_base(doc, shot, &picture, art, false);
        if let Some(crop) = doc.crop {
            NSBezierPath::clipRect(cg(crop));
        }
        draw_items(doc, shot, None, None);
    })
}
