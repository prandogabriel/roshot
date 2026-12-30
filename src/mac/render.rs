//! Draws annotation documents. The editor and the exporter share this, so what you see is what you get.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::*;
use objc2_core_foundation::{CFRetained, CGPoint, CGSize};
use objc2_core_graphics::*;
use objc2_foundation::{NSDictionary, NSString};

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

/// Draw into the current flipped context, whose units are image pixels.
pub fn draw(doc: &Doc, base: &CGImage, backdrop: &NSImage, draft: Option<&Item>, skip: Option<usize>) {
    draw_image(backdrop, doc.full());
    for (i, item) in doc.items.iter().enumerate() {
        if Some(i) != skip {
            draw_item(item, base);
        }
    }
    if let Some(item) = draft {
        draw_item(item, base);
    }
}

fn draw_image(image: &NSImage, to: Rect) {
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

/// Flatten to an image at full resolution, cropped.
pub fn export(doc: &Doc, base: &CGImage) -> Option<CFRetained<CGImage>> {
    let v = doc.visible();
    if doc.items.is_empty() {
        return CGImage::with_image_in_rect(Some(base), cg(v));
    }
    let ctx = bitmap(base, v.w as usize, v.h as usize)?;
    CGContext::translate_ctm(Some(&ctx), 0.0, v.h);
    CGContext::scale_ctm(Some(&ctx), 1.0, -1.0);
    CGContext::translate_ctm(Some(&ctx), -v.x, -v.y);
    let previous = NSGraphicsContext::currentContext();
    NSGraphicsContext::setCurrentContext(Some(&NSGraphicsContext::graphicsContextWithCGContext_flipped(&ctx, true)));
    draw(doc, base, &ns_image(base, 1.0), None, None);
    NSGraphicsContext::setCurrentContext(previous.as_deref());
    CGBitmapContextCreateImage(Some(&ctx))
}
