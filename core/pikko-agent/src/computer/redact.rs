//! Hides secrets in a screen image before it leaves the computer.

use std::io::Cursor;

use image::{ImageFormat, Rgba};

use super::action::{Element, Rect};
use super::helper::Capture;
use super::rules::NeverShow;

pub const NOTIFICATION_CENTER: &str = "com.apple.notificationcenterui";

/// True for what is always blacked out: password boxes, never-show windows
/// and notification banners.
pub fn must_hide(e: &Element, never_show: &NeverShow) -> bool {
    e.secure
        || e.role == "AXSecureTextField"
        || e.app_bundle.eq_ignore_ascii_case(NOTIFICATION_CENTER)
        || never_show.hides(e)
}

/// Pixel corners with the smaller one first, or None if they aren't finite.
fn to_pixels(r: &Rect, cap: &Capture) -> Option<(f64, f64, f64, f64)> {
    let ax = (r.x - cap.origin.x) * cap.scale;
    let ay = (r.y - cap.origin.y) * cap.scale;
    let bx = (r.x + r.width - cap.origin.x) * cap.scale;
    let by = (r.y + r.height - cap.origin.y) * cap.scale;
    [ax, ay, bx, by]
        .iter()
        .all(|v| v.is_finite())
        .then(|| (ax.min(bx), ay.min(by), ax.max(bx), ay.max(by)))
}

/// Returns the image as PNG with black boxes over password boxes, never-show
/// windows and notification banners.
///
/// An empty result means it failed, so send nothing: the image couldn't be
/// read, or a box that must be hidden has a frame that can't be placed.
pub fn redact(capture: &Capture, elements: &[Element], never_show: &NeverShow) -> Vec<u8> {
    let Ok(img) = image::load_from_memory_with_format(&capture.png, ImageFormat::Png) else {
        return Vec::new();
    };
    let mut img = img.to_rgba8();
    let (w, h) = (img.width() as f64, img.height() as f64);
    for e in elements.iter().filter(|e| must_hide(e, never_show)) {
        let Some((x0, y0, x1, y1)) = to_pixels(&e.frame, capture) else {
            return Vec::new();
        };
        // Round outward so the box never leaves an edge uncovered.
        let (x0, y0) = (x0.floor().clamp(0.0, w) as u32, y0.floor().clamp(0.0, h) as u32);
        let (x1, y1) = (x1.ceil().clamp(0.0, w) as u32, y1.ceil().clamp(0.0, h) as u32);
        for y in y0..y1 {
            for x in x0..x1 {
                img.put_pixel(x, y, Rgba([0, 0, 0, 255]));
            }
        }
    }
    let mut out = Vec::new();
    match img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png) {
        Ok(()) => out,
        Err(_) => Vec::new(),
    }
}
