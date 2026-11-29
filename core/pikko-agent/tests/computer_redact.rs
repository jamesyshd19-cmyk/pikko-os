use image::{ImageFormat, Rgba, RgbaImage};
use pikko_agent::computer::*;
use std::io::Cursor;
use std::time::Instant;

const BG: Rgba<u8> = Rgba([200, 100, 50, 255]);

fn el(id: &str, bundle: &str, title: &str, secure: bool, frame: Rect) -> Element {
    Element {
        id: ElementId(id.into()),
        role: if secure { "AXSecureTextField".into() } else { "AXWindow".into() },
        name: String::new(),
        frame,
        secure,
        enabled: true,
        app_bundle: bundle.into(),
        window_title: title.into(),
        default_button: false,
        default_button_unknown: false,
    }
}

fn capture(w: u32, h: u32, origin: Point, scale: f64) -> Capture {
    let img = RgbaImage::from_pixel(w, h, BG);
    let mut png = Vec::new();
    img.write_to(&mut Cursor::new(&mut png), ImageFormat::Png).unwrap();
    Capture { png, origin, scale }
}

fn decode(png: &[u8]) -> RgbaImage {
    image::load_from_memory_with_format(png, ImageFormat::Png).unwrap().to_rgba8()
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect { x, y, width: w, height: h }
}

/// Every pixel is black inside `inside` (pixels) and BG outside.
fn check(img: &RgbaImage, inside: (u32, u32, u32, u32)) {
    let (x0, y0, x1, y1) = inside;
    for (x, y, p) in img.enumerate_pixels() {
        let want = if x >= x0 && x < x1 && y >= y0 && y < y1 { Rgba([0, 0, 0, 255]) } else { BG };
        assert_eq!(*p, want, "pixel {x},{y}");
    }
}

#[test]
fn secure_field_is_blacked_out() {
    let cap = capture(100, 80, Point { x: 0.0, y: 0.0 }, 1.0);
    let field = el("f", "com.apple.mail", "Login", true, rect(20.0, 10.0, 30.0, 15.0));
    let out = redact(&cap, &[field], &NeverShow::default());
    check(&decode(&out), (20, 10, 50, 25));
}

#[test]
fn never_show_window_blacked_out() {
    let cap = capture(100, 80, Point { x: 0.0, y: 0.0 }, 1.0);
    let win = el("w", "com.1password.1password", "Vault", false, rect(40.0, 40.0, 40.0, 20.0));
    let other = el("o", "com.apple.mail", "Inbox", false, rect(0.0, 0.0, 10.0, 10.0));
    let out = redact(&cap, &[win, other], &NeverShow::default());
    check(&decode(&out), (40, 40, 80, 60));
}

#[test]
fn notification_banner_blacked_out() {
    let cap = capture(100, 80, Point { x: 0.0, y: 0.0 }, 1.0);
    let b = el("n", "com.apple.notificationcenterui", "", false, rect(60.0, 0.0, 40.0, 20.0));
    let out = redact(&cap, &[b], &NeverShow::default());
    check(&decode(&out), (60, 0, 100, 20));
}

#[test]
fn redaction_handles_hidpi_scale_2() {
    // Capture starts at point (100, 50); 2 pixels per point.
    let cap = capture(200, 160, Point { x: 100.0, y: 50.0 }, 2.0);
    let field = el("f", "com.apple.mail", "Login", true, rect(110.0, 60.0, 20.0, 10.0));
    let out = redact(&cap, &[field], &NeverShow::default());
    // pixels: x (110-100)*2=20 .. 60, y (60-50)*2=20 .. 40
    check(&decode(&out), (20, 20, 60, 40));
}

#[test]
fn partly_offscreen_rect_is_clipped_and_untouched_capture_is_unchanged() {
    let cap = capture(100, 80, Point { x: 0.0, y: 0.0 }, 1.0);
    let field = el("f", "x", "t", true, rect(90.0, 70.0, 50.0, 50.0));
    let out = redact(&cap, &[field], &NeverShow::default());
    check(&decode(&out), (90, 70, 100, 80));
    let out = redact(&cap, &[], &NeverShow::default());
    check(&decode(&out), (0, 0, 0, 0));
}

#[tokio::test]
async fn fake_helper_scripts_and_records() {
    let e = el("a", "com.apple.mail", "Inbox", false, rect(0.0, 0.0, 5.0, 5.0));
    let cap = capture(4, 4, Point { x: 0.0, y: 0.0 }, 1.0);
    let fake = FakeHelper::new();
    fake.set_screens(vec![rect(0.0, 0.0, 1440.0, 900.0)]);
    fake.push_step(vec![e.clone()], cap.clone());
    fake.set_element_at(Some(e.clone()));
    fake.set_focused(Some(e.clone()));
    fake.set_user_active(true);
    fake.push_events(vec![HelperEvent::Stop]);

    assert_eq!(fake.screens().await.unwrap().len(), 1);
    assert_eq!(fake.elements().await.unwrap(), vec![e.clone()]);
    assert_eq!(fake.capture(None).await.unwrap().png, cap.png);
    assert_eq!(fake.element_at(Point { x: 1.0, y: 1.0 }).await.unwrap(), Some(e.clone()));
    assert_eq!(fake.focused().await.unwrap(), Some(e));
    assert!(fake.user_active_since(Instant::now()).await.unwrap());
    assert_eq!(fake.events().await.unwrap(), vec![HelperEvent::Stop]);
    assert!(fake.events().await.unwrap().is_empty());

    let act = ComputerAction::Press { combo: "enter".into() };
    fake.perform(&act).await.unwrap();
    fake.bar(BarState::Working).await.unwrap();
    assert_eq!(fake.performed(), vec![act]);
    assert_eq!(fake.bar_states(), vec![BarState::Working]);

    fake.fail_with_permission(Permission::Accessibility);
    assert!(matches!(
        fake.perform(&ComputerAction::Press { combo: "tab".into() }).await,
        Err(HelperError::PermissionMissing { which: Permission::Accessibility })
    ));
    assert!(matches!(fake.screens().await, Err(HelperError::PermissionMissing { .. })));
    assert_eq!(fake.performed().len(), 1);
}

#[tokio::test]
async fn fake_helper_elements_and_capture_share_one_step() {
    let a = el("a", "com.apple.mail", "A", false, rect(0.0, 0.0, 5.0, 5.0));
    let b = el("b", "com.apple.mail", "B", false, rect(0.0, 0.0, 5.0, 5.0));
    let c1 = capture(2, 2, Point { x: 0.0, y: 0.0 }, 1.0);
    let c2 = capture(3, 3, Point { x: 0.0, y: 0.0 }, 1.0);
    let fake = FakeHelper::new();
    fake.push_step(vec![a.clone()], c1.clone());
    fake.push_step(vec![b.clone()], c2.clone());

    // Either order gives the same step, any number of times.
    assert_eq!(fake.elements().await.unwrap(), vec![a.clone()]);
    assert_eq!(fake.capture(None).await.unwrap().png, c1.png);
    assert_eq!(fake.capture(None).await.unwrap().png, c1.png);
    assert_eq!(fake.elements().await.unwrap(), vec![a]);

    fake.advance();
    assert_eq!(fake.capture(None).await.unwrap().png, c2.png);
    assert_eq!(fake.elements().await.unwrap(), vec![b.clone()]);
    fake.advance(); // past the last step: it repeats
    assert_eq!(fake.elements().await.unwrap(), vec![b]);
    assert_eq!(fake.capture(None).await.unwrap().png, c2.png);
}

#[test]
fn negative_size_secure_field_still_blacked_out() {
    let cap = capture(100, 80, Point { x: 0.0, y: 0.0 }, 1.0);
    // Same box as (20,10)-(50,25), written from the far corner.
    let field = el("f", "x", "t", true, rect(50.0, 25.0, -30.0, -15.0));
    let out = redact(&cap, &[field], &NeverShow::default());
    check(&decode(&out), (20, 10, 50, 25));
}

#[test]
fn nan_frame_on_secure_field_fails_closed() {
    let cap = capture(100, 80, Point { x: 0.0, y: 0.0 }, 1.0);
    let field = el("f", "x", "t", true, rect(f64::NAN, 0.0, 10.0, 10.0));
    assert!(redact(&cap, &[field], &NeverShow::default()).is_empty());
    let field = el("f", "x", "t", true, rect(0.0, 0.0, f64::INFINITY, 10.0));
    assert!(redact(&cap, &[field], &NeverShow::default()).is_empty());
}

#[test]
fn undecodable_png_fails_closed() {
    let cap = Capture { png: vec![1, 2, 3, 4], origin: Point { x: 0.0, y: 0.0 }, scale: 1.0 };
    assert!(redact(&cap, &[], &NeverShow::default()).is_empty());
}
