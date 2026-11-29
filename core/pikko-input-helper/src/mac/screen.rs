//! Displays and screenshots. Screenshots stay in memory: nothing is written
//! to disk.

use std::io::Cursor;
use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGDirectDisplayID,
    CGDisplayBounds, CGDisplayCopyDisplayMode, CGDisplayMode, CGGetActiveDisplayList, CGImage,
    CGImageAlphaInfo, CGImageByteOrderInfo, CGMainDisplayID, kCGColorSpaceSRGB,
};
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCScreenshotManager, SCShareableContent, SCStreamConfiguration,
    SCWindow,
};
use pikko_agent::computer::{Capture, HelperError, Rect};

use crate::logic::CaptureFrame;

const WAIT: Duration = Duration::from_secs(5);
const NO_SCREEN: &str = "I couldn't take a picture of the screen.";
const NO_WINDOW: &str = "I can't find that window on screen.";

/// One display: its bounds in global points and its width in pixels.
#[derive(Debug, Clone, Copy)]
pub struct Display {
    pub id: CGDirectDisplayID,
    pub bounds: Rect,
    pub pixel_width: usize,
}

fn rect(r: CGRect) -> Rect {
    Rect { x: r.origin.x, y: r.origin.y, width: r.size.width, height: r.size.height }
}

/// Every active display. Needs no permission and shows nothing.
pub fn displays() -> Vec<Display> {
    let mut ids = [0 as CGDirectDisplayID; 16];
    let mut count = 0u32;
    // SAFETY: `ids` has room for 16 entries, the most we ask for, and `count`
    // is a valid place for how many were written.
    let err = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    if err.0 != 0 {
        return Vec::new();
    }
    ids[..count as usize]
        .iter()
        .map(|&id| {
            let bounds = rect(CGDisplayBounds(id));
            let mode = CGDisplayCopyDisplayMode(id);
            let pixel_width = CGDisplayMode::pixel_width(mode.as_deref());
            Display { id, bounds, pixel_width }
        })
        .collect()
}

/// Lets a value made on ScreenCaptureKit's queue be handed to the waiting
/// thread. Only one thread ever holds it at a time.
struct Handoff<T>(T);
// SAFETY: the value moves to exactly one other thread and is not shared;
// SCShareableContent and CGImage are immutable once delivered.
unsafe impl<T> Send for Handoff<T> {}

fn shareable_content() -> Result<Retained<SCShareableContent>, HelperError> {
    let (tx, rx) = mpsc::sync_channel(1);
    let done = RcBlock::new(move |content: *mut SCShareableContent, _err: *mut NSError| {
        // SAFETY: the pointer is valid for this call; retaining keeps it alive after.
        let content = unsafe { Retained::retain(content) };
        let _ = tx.try_send(Handoff(content));
    });
    // SAFETY: the block lives until ScreenCaptureKit has called it; it is
    // retained by the call.
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&done) };
    match rx.recv_timeout(WAIT) {
        Ok(Handoff(Some(c))) => Ok(c),
        _ => Err(HelperError::Failed(NO_SCREEN.into())),
    }
}

fn screenshot(filter: &SCContentFilter, frame: &CaptureFrame) -> Result<Retained<CGImage>, HelperError> {
    // SAFETY: plain object creation and setters on a configuration we own.
    let config = unsafe {
        let c = SCStreamConfiguration::new();
        c.setWidth(frame.width_px);
        c.setHeight(frame.height_px);
        c.setShowsCursor(false);
        c
    };
    let (tx, rx) = mpsc::sync_channel(1);
    let done = RcBlock::new(move |image: *mut CGImage, _err: *mut NSError| {
        // SAFETY: the pointer is valid for this call; retaining keeps it alive after.
        let image = unsafe { Retained::retain(image) };
        let _ = tx.try_send(Handoff(image));
    });
    // SAFETY: filter and config are valid objects; the block is retained by the call.
    unsafe {
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
            filter,
            &config,
            Some(&done),
        )
    };
    match rx.recv_timeout(WAIT) {
        Ok(Handoff(Some(img))) => Ok(img),
        _ => Err(HelperError::Failed(NO_SCREEN.into())),
    }
}

/// The image as PNG bytes, in memory.
fn png(image: &CGImage) -> Result<Vec<u8>, HelperError> {
    let fail = || HelperError::Failed(NO_SCREEN.into());
    let (w, h) = (CGImage::width(Some(image)), CGImage::height(Some(image)));
    if w == 0 || h == 0 {
        return Err(fail());
    }
    let mut buf = vec![0u8; w * h * 4];
    // SAFETY: reading a constant exported by CoreGraphics.
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).ok_or_else(fail)?;
    let info = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;
    // SAFETY: `buf` holds exactly h rows of w * 4 bytes and outlives `ctx`,
    // which is dropped before `buf` is read.
    let ctx = unsafe {
        CGBitmapContextCreate(buf.as_mut_ptr().cast(), w, h, 8, w * 4, Some(&space), info)
    }
    .ok_or_else(fail)?;
    let all = CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: CGSize { width: w as f64, height: h as f64 } };
    CGContext::draw_image(Some(&ctx), all, Some(image));
    drop(ctx);
    let img = image::RgbaImage::from_raw(w as u32, h as u32, buf).ok_or_else(fail)?;
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png).map_err(|_| fail())?;
    Ok(out)
}

fn display_for(displays: &[Display], r: &Rect) -> Option<Display> {
    let c = crate::logic::centre(r);
    displays.iter().find(|d| d.bounds.contains(c)).copied()
}

/// Takes one screenshot: the main display, or the on-screen window whose
/// title contains `window` (any capitals). Call only with Screen Recording
/// granted, or macOS would ask the person.
pub fn capture(window: Option<&str>) -> Result<Capture, HelperError> {
    let displays = displays();
    let content = shareable_content()?;
    let (filter, frame) = match window {
        None => {
            let main = CGMainDisplayID();
            let d = displays.iter().find(|d| d.id == main).ok_or_else(|| HelperError::Failed(NO_SCREEN.into()))?;
            // SAFETY: reading properties of objects ScreenCaptureKit gave us.
            let sc: Retained<SCDisplay> = unsafe { content.displays() }
                .iter()
                .find(|s| unsafe { s.displayID() } == main)
                .ok_or_else(|| HelperError::Failed(NO_SCREEN.into()))?;
            let frame = CaptureFrame::for_display(d.bounds, d.pixel_width)
                .ok_or_else(|| HelperError::Failed(NO_SCREEN.into()))?;
            let none: Retained<NSArray<SCWindow>> = NSArray::new();
            // SAFETY: a new filter over a display we were given, excluding nothing.
            let f = unsafe { SCContentFilter::initWithDisplay_excludingWindows(SCContentFilter::alloc(), &sc, &none) };
            (f, frame)
        }
        Some(title) => {
            let want = title.to_lowercase();
            // SAFETY: reading properties of objects ScreenCaptureKit gave us.
            let w: Retained<SCWindow> = unsafe { content.windows() }
                .iter()
                .find(|w| unsafe {
                    w.isOnScreen()
                        && w.windowLayer() == 0
                        && w.title().is_some_and(|t| t.to_string().to_lowercase().contains(&want))
                })
                .ok_or_else(|| HelperError::Failed(NO_WINDOW.into()))?;
            // SAFETY: as above.
            let bounds = rect(unsafe { w.frame() });
            let d = display_for(&displays, &bounds).ok_or_else(|| HelperError::Failed(NO_WINDOW.into()))?;
            let scale = d.pixel_width as f64 / d.bounds.width;
            let px = (bounds.width * scale).round();
            let frame = CaptureFrame::for_display(bounds, px.max(0.0) as usize)
                .ok_or_else(|| HelperError::Failed(NO_WINDOW.into()))?;
            // SAFETY: a new filter over one window we were given.
            let f = unsafe { SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), &w) };
            (f, frame)
        }
    };
    let image = screenshot(&filter, &frame)?;
    // The image may come back a different size than asked; the scale follows it.
    let got_w = CGImage::width(Some(&image));
    let frame = if got_w > 0 && got_w != frame.width_px {
        let bounds = Rect {
            x: frame.origin.x,
            y: frame.origin.y,
            width: frame.width_px as f64 / frame.scale,
            height: frame.height_px as f64 / frame.scale,
        };
        CaptureFrame::for_display(bounds, got_w).unwrap_or(frame)
    } else {
        frame
    };
    Ok(Capture { png: png(&image)?, origin: frame.origin, scale: frame.scale })
}
