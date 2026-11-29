//! `pikko-input-helper --selftest`: reads permission state, screens and the
//! front app's first elements. It captures nothing, posts no input, opens
//! nothing, switches nothing on and writes no files.

use crate::logic::{CaptureFrame, permission_report};
use crate::mac::{ax, permissions, screen};

pub fn run() -> std::process::ExitCode {
    println!("Pikko input helper self-test. This only reads: nothing is captured, moved, opened or saved.\n");
    let status = permissions();
    print!("{}", permission_report(&status));

    let displays = screen::displays();
    println!("\nScreens: {}", displays.len());
    if displays.is_empty() {
        println!("  None is awake right now (the display may be asleep or off), so nothing on screen can be listed.");
    }
    for (i, d) in displays.iter().enumerate() {
        let scale = CaptureFrame::for_display(d.bounds, d.pixel_width).map(|f| f.scale).unwrap_or(1.0);
        println!(
            "  {}: {:.0} x {:.0} points at ({:.0}, {:.0}), {:.2}x scale",
            i + 1,
            d.bounds.width,
            d.bounds.height,
            d.bounds.x,
            d.bounds.y,
            scale
        );
    }

    println!();
    if !status.accessibility {
        println!("Front app elements: skipped, because Accessibility is switched off.");
        return std::process::ExitCode::SUCCESS;
    }
    // The person's own never-show list counts here too (M5).
    let never_show = match crate::load_never_show() {
        Ok(n) => n,
        Err(e) => {
            println!("Front app elements: skipped. {e} Fix ~/.config/pikko/never-show.toml.");
            return std::process::ExitCode::SUCCESS;
        }
    };
    let rects: Vec<_> = displays.iter().map(|d| d.bounds).collect();
    match ax::frontmost_sample(10, &rects, &never_show) {
        Ok((bundle, None)) => println!("Front app ({bundle}): on the never-show list, so not read."),
        Ok((bundle, Some(items))) if items.is_empty() => {
            let app = if bundle.is_empty() { "an app without a bundle id" } else { &bundle };
            println!("Front app ({app}): nothing it shows could be read.");
        }
        Ok((bundle, Some(items))) => {
            println!("Front app ({bundle}), first {} elements:", items.len());
            for (role, name) in items {
                println!("  {role} \"{name}\"");
            }
        }
        Err(e) => println!("Front app elements: {e}"),
    }
    std::process::ExitCode::SUCCESS
}
