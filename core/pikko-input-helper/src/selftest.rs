//! `pikko-input-helper --selftest`: reads permission state, screens and the
//! front app's first elements. It captures nothing, posts no input, opens
//! nothing and writes no files.

use crate::logic::{CaptureFrame, permission_report};
use crate::mac::{ax, permissions, screen};

pub fn run() -> std::process::ExitCode {
    println!("Pikko input helper self-test. This only reads: nothing is captured, moved, opened or saved.\n");
    let status = permissions();
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "pikko-input-helper".into());
    print!("{}", permission_report(&status, &exe));

    let displays = screen::displays();
    println!("\nScreens: {}", displays.len());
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
    let rects: Vec<_> = displays.iter().map(|d| d.bounds).collect();
    match ax::frontmost_sample(10, &rects) {
        Ok((bundle, items)) if items.is_empty() => {
            let app = if bundle.is_empty() { "an app without a bundle id" } else { &bundle };
            println!("Front app ({app}): nothing it shows could be read, or it is on the never-show list.");
        }
        Ok((bundle, items)) => {
            println!("Front app ({bundle}), first {} elements:", items.len());
            for (role, name) in items {
                println!("  {role} \"{name}\"");
            }
        }
        Err(e) => println!("Front app elements: {e}"),
    }
    std::process::ExitCode::SUCCESS
}
