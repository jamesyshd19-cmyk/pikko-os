//! Reading the accessibility tree: the element list, hit-testing and focus.
//!
//! Every call here only reads. The unsafe parts are the CoreFoundation
//! out-pointer calls in `attr`, `attrs` and `pid_of`; each is commented.

use std::ptr::NonNull;
use std::time::Instant;

use objc2_application_services::{
    AXCopyMultipleAttributeOptions, AXError, AXUIElement, AXValue, AXValueType,
};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect,
    CGSize,
};
use objc2_core_graphics::{
    CGWindowListCopyWindowInfo, CGWindowListOption, kCGNullWindowID, kCGWindowBounds,
    kCGWindowLayer, kCGWindowNumber, kCGWindowOwnerPID,
};
use pikko_agent::computer::redact::NOTIFICATION_CENTER;
use pikko_agent::computer::{Element, HelperError, NeverShow, Point, Rect};

use crate::logic::{
    NameParts, OUTLINE_CAP, element_id, element_name, hit_target, intersects_a_screen, is_secure,
    ListedWindow, must_hide_for_unresponsive, order_for_redaction, visible, window_id,
    worth_listing,
};

/// How long one app may take to answer one question.
const APP_TIMEOUT_SECS: f32 = 0.5;
/// Tree nodes read per `elements` call, and the time allowed for it. Past
/// either, the list could miss a password box, so the call fails instead.
const NODE_BUDGET: usize = 20_000;
const TIME_BUDGET_SECS: f64 = 6.0;
const MAX_DEPTH: usize = 64;
/// Window levels that are only the menu bar, status items and the Dock.
const SYSTEM_LAYERS: &[i64] = &[20, 24, 25];
const SKIPPED_BUNDLES: &[&str] = &["com.apple.dock", "com.apple.WindowManager"];

const TOO_MUCH: &str =
    "There's too much on screen for me to check it safely. Close some windows and try again.";
const UNPLACED_SECRET: &str = "I couldn't find where something private is on screen, so I stopped.";

// ---- CoreFoundation and AX plumbing ----------------------------------------

/// One attribute, or None if the element doesn't have it.
fn attr(el: &AXUIElement, name: &str) -> Option<CFRetained<CFType>> {
    let name = CFString::from_str(name);
    let mut out: *const CFType = std::ptr::null();
    // SAFETY: `out` is a valid place for the answer; it is only read on success.
    let err = unsafe { el.copy_attribute_value(&name, NonNull::from(&mut out)) };
    if err != AXError::Success {
        return None;
    }
    // SAFETY: on success AX hands back an owned (+1) reference, or null.
    NonNull::new(out.cast_mut()).map(|p| unsafe { CFRetained::from_raw(p) })
}

/// Several attributes in one round trip; a missing one is None.
fn attrs(el: &AXUIElement, names: &CFArray<CFString>) -> Option<Vec<Option<CFRetained<CFType>>>> {
    let mut out: *const CFArray = std::ptr::null();
    // SAFETY: `out` is a valid place for the answer. Without StopOnError, a
    // missing attribute comes back as an AXValue holding an error.
    let err = unsafe {
        el.copy_multiple_attribute_values(
            names.as_opaque(),
            AXCopyMultipleAttributeOptions::empty(),
            NonNull::from(&mut out),
        )
    };
    if err != AXError::Success {
        return None;
    }
    // SAFETY: on success the array is an owned (+1) reference, or null.
    let array = unsafe { CFRetained::from_raw(NonNull::new(out.cast_mut())?) };
    // SAFETY: every value AX returns is a CoreFoundation object.
    let values: &CFArray<CFType> = unsafe { array.cast_unchecked() };
    Some(
        (0..values.len())
            .map(|i| values.get(i).filter(|v| !is_ax_error(v)))
            .collect(),
    )
}

fn is_ax_error(v: &CFType) -> bool {
    // SAFETY: AXValueGetType only reads the value's type tag.
    v.downcast_ref::<AXValue>().is_some_and(|a| unsafe { a.r#type() } == AXValueType::AXError)
}

fn string(v: &Option<CFRetained<CFType>>) -> String {
    v.as_deref().and_then(|v| v.downcast_ref::<CFString>()).map(|s| s.to_string()).unwrap_or_default()
}

fn boolean(v: &Option<CFRetained<CFType>>) -> Option<bool> {
    v.as_deref().and_then(|v| v.downcast_ref::<CFBoolean>()).map(CFBoolean::as_bool)
}

fn ax_value<T: Default>(v: &Option<CFRetained<CFType>>, kind: AXValueType) -> Option<T> {
    let v = v.as_deref()?.downcast_ref::<AXValue>()?;
    let mut out = T::default();
    // SAFETY: `kind` names the C struct `T` is (CGRect, CGPoint or CGSize), and
    // `out` is a valid, writable place of that type.
    let ok = unsafe { v.value(kind, NonNull::from(&mut out).cast()) };
    ok.then_some(out)
}

fn children(v: &Option<CFRetained<CFType>>) -> Vec<CFRetained<AXUIElement>> {
    let Some(array) = v.as_deref().and_then(|v| v.downcast_ref::<CFArray>()) else {
        return Vec::new();
    };
    // SAFETY: AX child lists hold only CoreFoundation objects; each is checked below.
    let items: &CFArray<CFType> = unsafe { array.cast_unchecked() };
    (0..items.len())
        .filter_map(|i| items.get(i))
        .filter_map(|c| c.downcast::<AXUIElement>().ok())
        .collect()
}

fn pid_of(el: &AXUIElement) -> Option<i32> {
    let mut pid: libc::pid_t = 0;
    // SAFETY: `pid` is a valid place for the answer.
    let err = unsafe { el.pid(NonNull::from(&mut pid)) };
    (err == AXError::Success).then_some(pid)
}

fn rect(r: CGRect) -> Rect {
    Rect { x: r.origin.x, y: r.origin.y, width: r.size.width, height: r.size.height }
}

fn app_element(pid: i32) -> CFRetained<AXUIElement> {
    // SAFETY: creating an application element only records the pid.
    let app = unsafe { AXUIElement::new_application(pid) };
    // SAFETY: sets how long calls on this element wait; no memory involved.
    unsafe { app.set_messaging_timeout(APP_TIMEOUT_SECS) };
    app
}

fn system_wide() -> CFRetained<AXUIElement> {
    // SAFETY: the system-wide element takes no arguments.
    let sys = unsafe { AXUIElement::new_system_wide() };
    // SAFETY: as in `app_element`.
    unsafe { sys.set_messaging_timeout(APP_TIMEOUT_SECS) };
    sys
}

/// The attributes read for every node, in this order.
const NODE_ATTRS: &[&str] = &[
    "AXRole",
    "AXSubrole",
    "AXTitle",
    "AXDescription",
    "AXValue",
    "AXPlaceholderValue",
    "AXFrame",
    "AXPosition",
    "AXSize",
    "AXEnabled",
    "AXChildren",
];

struct Node {
    role: String,
    title: String,
    secure: bool,
    name: String,
    frame: Option<Rect>,
    enabled: bool,
    children: Vec<CFRetained<AXUIElement>>,
}

fn read_node(el: &AXUIElement, names: &CFArray<CFString>) -> Option<Node> {
    let v = attrs(el, names)?;
    let get = |name: &str| &v[NODE_ATTRS.iter().position(|n| *n == name).expect("listed attribute")];
    let role = string(get("AXRole"));
    let subrole = string(get("AXSubrole"));
    let secure = is_secure(&role, &subrole);
    let title = string(get("AXTitle"));
    // A password box's value is never read into a string at all.
    let value = if secure { String::new() } else { string(get("AXValue")) };
    let description = string(get("AXDescription"));
    let placeholder = string(get("AXPlaceholderValue"));
    let name = element_name(&NameParts {
        role: &role,
        title: &title,
        description: &description,
        value: &value,
        placeholder: &placeholder,
        secure,
    });
    let frame = ax_value::<CGRect>(get("AXFrame"), AXValueType::CGRect).map(rect).or_else(|| {
        let p = ax_value::<CGPoint>(get("AXPosition"), AXValueType::CGPoint)?;
        let s = ax_value::<CGSize>(get("AXSize"), AXValueType::CGSize)?;
        Some(rect(CGRect { origin: p, size: s }))
    });
    Some(Node {
        role,
        title,
        secure,
        name,
        frame,
        enabled: boolean(get("AXEnabled")).unwrap_or(true),
        children: children(get("AXChildren")),
    })
}

fn node_names() -> CFRetained<CFArray<CFString>> {
    let names: Vec<CFRetained<CFString>> = NODE_ATTRS.iter().map(|n| CFString::from_str(n)).collect();
    CFArray::from_retained_objects(&names)
}

/// The bundle id of a running app, or "" if it has none.
pub fn bundle_of(pid: i32) -> String {
    objc2::rc::autoreleasepool(|_| {
        objc2_app_kit::NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
            .and_then(|app| app.bundleIdentifier())
            .map(|b| b.to_string())
            .unwrap_or_default()
    })
}

/// The app with keyboard focus, read live (not from a cached notification).
/// If accessibility can't say, the owner of the frontmost ordinary window.
pub fn frontmost_pid() -> Option<i32> {
    let focused = attr(&system_wide(), "AXFocusedApplication")
        .and_then(|a| a.downcast::<AXUIElement>().ok())
        .and_then(|a| pid_of(&a));
    let me = std::process::id() as i32;
    focused.or_else(|| on_screen_windows().into_iter().find(|w| w.layer == 0 && w.pid != me).map(|w| w.pid))
}

// ---- The element list -------------------------------------------------------

struct WindowCtx {
    title: String,
    default_button: Option<CFRetained<AXUIElement>>,
}

struct Walk<'a> {
    pid: i32,
    bundle: String,
    never_show: &'a NeverShow,
    screens: &'a [Rect],
    names: &'a CFArray<CFString>,
    visited: &'a mut usize,
    started: Instant,
    out: &'a mut Vec<Element>,
    /// Set when a top-level child (a window) couldn't be read.
    unanswered: bool,
}

impl Walk<'_> {
    fn over_budget(&self) -> bool {
        *self.visited >= NODE_BUDGET || self.started.elapsed().as_secs_f64() > TIME_BUDGET_SECS
    }

    fn element(&self, n: &Node, path: &[usize], window: Option<&WindowCtx>, default_button: bool) -> Element {
        Element {
            id: element_id(self.pid, path),
            role: n.role.clone(),
            name: n.name.clone(),
            frame: n.frame.unwrap_or(Rect { x: 0.0, y: 0.0, width: 0.0, height: 0.0 }),
            secure: n.secure,
            enabled: n.enabled,
            app_bundle: self.bundle.clone(),
            window_title: window.map(|w| w.title.clone()).unwrap_or_default(),
            default_button,
        }
    }

    fn node(
        &mut self,
        el: &AXUIElement,
        path: &mut Vec<usize>,
        window: Option<&WindowCtx>,
    ) -> Result<(), HelperError> {
        if self.over_budget() {
            return Err(HelperError::Failed(TOO_MUCH.into()));
        }
        *self.visited += 1;
        let Some(n) = read_node(el, self.names) else {
            if path.len() == 1 {
                self.unanswered = true;
            }
            return Ok(());
        };

        let own_ctx;
        let mut window = window;
        if n.role == "AXWindow" {
            own_ctx = WindowCtx {
                title: n.title.clone(),
                default_button: attr(el, "AXDefaultButton").and_then(|b| b.downcast::<AXUIElement>().ok()),
            };
            let probe = Element { window_title: own_ctx.title.clone(), ..self.element(&n, path, None, false) };
            if self.never_show.hides(&probe) {
                // A private window: listed whole so it is blacked out; nothing inside is read.
                // Without a frame it can't be blacked out, so stop instead.
                if n.frame.is_none() {
                    return Err(HelperError::Failed(UNPLACED_SECRET.into()));
                }
                self.out.push(Element { name: String::new(), ..probe });
                return Ok(());
            }
            window = Some(&own_ctx);
        }

        if n.secure && n.frame.is_none() {
            return Err(HelperError::Failed(UNPLACED_SECRET.into()));
        }
        let on_screen = n.frame.is_some_and(|f| intersects_a_screen(&f, self.screens));
        let seen = n.frame.is_some_and(|f| visible(&f, self.screens));
        if n.secure || (seen && worth_listing(&n.role, &n.name)) {
            let default_button = window
                .and_then(|w| w.default_button.as_deref())
                .is_some_and(|b| b == el);
            self.out.push(self.element(&n, path, window, default_button));
        }
        // Children of something wholly off screen are off screen too.
        if n.frame.is_some() && !on_screen {
            return Ok(());
        }
        if path.len() >= MAX_DEPTH {
            return Ok(());
        }
        for (i, child) in n.children.iter().enumerate() {
            path.push(i);
            let r = self.node(child, path, window);
            path.pop();
            r?;
        }
        Ok(())
    }
}

fn number(d: &CFDictionary<CFString, CFType>, key: &CFString) -> Option<i64> {
    d.get(key)?.downcast_ref::<CFNumber>()?.as_i64()
}

fn on_screen_windows() -> Vec<ListedWindow> {
    let opts = CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let Some(list) = CGWindowListCopyWindowInfo(opts, kCGNullWindowID) else { return Vec::new() };
    // SAFETY: the window list is an array of dictionaries keyed by strings.
    let list: &CFArray<CFDictionary<CFString, CFType>> = unsafe { list.cast_unchecked() };
    // SAFETY: these are constant strings exported by CoreGraphics.
    let (k_pid, k_num, k_layer, k_bounds) =
        unsafe { (kCGWindowOwnerPID, kCGWindowNumber, kCGWindowLayer, kCGWindowBounds) };
    let mut bundles: std::collections::HashMap<i32, String> = std::collections::HashMap::new();
    (0..list.len())
        .filter_map(|i| list.get(i))
        .filter_map(|d| {
            let bounds = d.get(k_bounds)?;
            let bounds = bounds.downcast_ref::<CFDictionary>()?;
            let mut r = CGRect::default();
            // SAFETY: `bounds` is the window's bounds dictionary and `r` a valid place.
            let ok = unsafe {
                objc2_core_graphics::CGRectMakeWithDictionaryRepresentation(Some(bounds), &mut r)
            };
            ok.then_some(())?;
            let pid = i32::try_from(number(&d, k_pid)?).ok()?;
            Some(ListedWindow {
                pid,
                number: u32::try_from(number(&d, k_num)?).ok()?,
                layer: number(&d, k_layer).unwrap_or(0),
                bounds: rect(r),
                bundle: bundles.entry(pid).or_insert_with(|| bundle_of(pid)).clone(),
            })
        })
        .collect()
}

/// Every element that must be hidden, then up to 400 others (R8). The
/// frontmost app comes first, then other apps with windows on screen, front
/// to back. Never-show apps and notification banners are listed as whole
/// windows; nothing inside them is read.
pub fn elements(never_show: &NeverShow, screens: &[Rect]) -> Result<Vec<Element>, HelperError> {
    let me = std::process::id() as i32;
    let windows = on_screen_windows();
    let front = frontmost_pid();
    let mut out = Vec::new();

    // Apps in the order they are read: frontmost, then by window order.
    let mut order: Vec<i32> = front.into_iter().collect();
    for w in &windows {
        if w.pid != me && !order.contains(&w.pid) {
            order.push(w.pid);
        }
    }

    let names = node_names();
    let mut visited = 0;
    let started = Instant::now();
    // Windows of the apps read below, and which of those apps answered (R12).
    let mut tried: Vec<ListedWindow> = Vec::new();
    let mut responsive: Vec<i32> = Vec::new();
    for pid in order {
        let bundle = bundle_of(pid);
        let theirs: Vec<&ListedWindow> = windows.iter().filter(|w| w.pid == pid).collect();
        let hidden_app = never_show.bundle_ids.iter().any(|b| b.eq_ignore_ascii_case(&bundle))
            || bundle.eq_ignore_ascii_case(NOTIFICATION_CENTER);
        if hidden_app {
            for w in theirs {
                out.push(Element {
                    id: window_id(pid, w.number),
                    role: "AXWindow".into(),
                    name: String::new(),
                    frame: w.bounds,
                    secure: false,
                    enabled: true,
                    app_bundle: bundle.clone(),
                    window_title: String::new(),
                    default_button: false,
                });
            }
            continue;
        }
        let only_system = !theirs.is_empty() && theirs.iter().all(|w| SYSTEM_LAYERS.contains(&w.layer));
        if SKIPPED_BUNDLES.contains(&bundle.as_str()) || (only_system && Some(pid) != front) {
            continue;
        }
        tried.extend(theirs.iter().map(|w| (*w).clone()));
        let app = app_element(pid);
        // An app that doesn't answer can't be checked, so its windows are hidden whole (R12).
        let Some(kids) = attr(&app, "AXChildren") else { continue };
        let top = children(&Some(kids));
        let mut walk = Walk {
            pid,
            bundle,
            never_show,
            screens,
            names: &names,
            visited: &mut visited,
            started,
            out: &mut out,
            unanswered: false,
        };
        let mut path = Vec::new();
        for (i, child) in top.iter().enumerate() {
            path.push(i);
            let r = walk.node(child, &mut path, None);
            path.pop();
            r?;
        }
        if !walk.unanswered {
            responsive.push(pid);
        }
    }
    out.extend(must_hide_for_unresponsive(&tried, &responsive));
    Ok(order_for_redaction(out, never_show, OUTLINE_CAP))
}

// ---- One element: hit-test and focus ---------------------------------------

/// The element and its parents up to (not including) the application.
fn ancestry(el: CFRetained<AXUIElement>) -> Vec<CFRetained<AXUIElement>> {
    let mut chain = vec![el];
    while chain.len() < MAX_DEPTH * 2 {
        let last = chain.last().expect("never empty");
        let Some(parent) = attr(last, "AXParent").and_then(|p| p.downcast::<AXUIElement>().ok()) else {
            break;
        };
        if string(&attr(&parent, "AXRole")) == "AXApplication" {
            break;
        }
        chain.push(parent);
    }
    chain
}

/// Child indexes from the app down to `chain[0]`, matching `elements`.
fn path_of(app: &AXUIElement, chain: &[CFRetained<AXUIElement>]) -> Option<Vec<usize>> {
    let mut path = Vec::with_capacity(chain.len());
    let mut parent: &AXUIElement = app;
    for el in chain.iter().rev() {
        let kids = children(&attr(parent, "AXChildren"));
        path.push(kids.iter().position(|k| k == el)?);
        parent = el;
    }
    Some(path)
}

/// Describes `chain[index]`, the element the caller means.
fn describe(
    chain: &[CFRetained<AXUIElement>],
    index: usize,
    never_show: &NeverShow,
) -> Option<Element> {
    let el = chain.get(index)?;
    let pid = pid_of(el)?;
    let bundle = bundle_of(pid);
    let window = chain.iter().find(|e| string(&attr(e, "AXRole")) == "AXWindow");
    let window_title = window.map(|w| string(&attr(w, "AXTitle"))).unwrap_or_default();
    let blank = Element {
        id: element_id(pid, &[]),
        role: "AXWindow".into(),
        name: String::new(),
        frame: Rect { x: 0.0, y: 0.0, width: 0.0, height: 0.0 },
        secure: false,
        enabled: true,
        app_bundle: bundle.clone(),
        window_title: window_title.clone(),
        default_button: false,
    };
    if never_show.hides(&blank) {
        // Never read what's inside a never-show app or window; the app and
        // title are enough for the rules to refuse it.
        return Some(blank);
    }
    let names = node_names();
    let n = read_node(el, &names)?;
    let app = app_element(pid);
    // An element we can't place in the tree gets an id no list entry has, so a
    // click aimed at a listed element looks again rather than acting.
    let id = match path_of(&app, &chain[index..]) {
        Some(path) => element_id(pid, &path),
        None => pikko_agent::computer::ElementId(format!("{pid}:?")),
    };
    let default_button = window
        .and_then(|w| attr(w, "AXDefaultButton"))
        .and_then(|b| b.downcast::<AXUIElement>().ok())
        .is_some_and(|b| *b == **el);
    Some(Element {
        id,
        role: n.role,
        name: n.name,
        frame: n.frame.unwrap_or(Rect { x: 0.0, y: 0.0, width: 0.0, height: 0.0 }),
        secure: n.secure,
        enabled: n.enabled,
        app_bundle: bundle,
        window_title,
        default_button,
    })
}

/// What a click at `p` would land on: the nearest clickable element at or
/// above the one under the point.
pub fn element_at(p: Point, never_show: &NeverShow) -> Result<Option<Element>, HelperError> {
    let sys = system_wide();
    let mut out: *const AXUIElement = std::ptr::null();
    // SAFETY: `out` is a valid place for the answer; it is only read on success.
    let err = unsafe { sys.copy_element_at_position(p.x as f32, p.y as f32, NonNull::from(&mut out)) };
    if err != AXError::Success {
        return Ok(None);
    }
    // SAFETY: on success AX hands back an owned (+1) reference, or null.
    let Some(hit) = NonNull::new(out.cast_mut()).map(|p| unsafe { CFRetained::from_raw(p) }) else {
        return Ok(None);
    };
    let chain = ancestry(hit);
    let roles: Vec<String> = chain.iter().map(|e| string(&attr(e, "AXRole"))).collect();
    let roles: Vec<&str> = roles.iter().map(String::as_str).collect();
    Ok(describe(&chain, hit_target(&roles), never_show))
}

/// The element with keyboard focus.
pub fn focused(never_show: &NeverShow) -> Result<Option<Element>, HelperError> {
    let Some(el) = attr(&system_wide(), "AXFocusedUIElement").and_then(|e| e.downcast::<AXUIElement>().ok())
    else {
        return Ok(None);
    };
    Ok(describe(&ancestry(el), 0, never_show))
}

/// The first `n` listed elements of the frontmost app, as (role, name). Used
/// by the self-test; reads only.
pub fn frontmost_sample(n: usize, screens: &[Rect]) -> Result<(String, Vec<(String, String)>), HelperError> {
    let Some(pid) = frontmost_pid() else {
        return Err(HelperError::Failed("I couldn't find which app is in front.".into()));
    };
    let bundle = bundle_of(pid);
    let never_show = NeverShow::default();
    if never_show.bundle_ids.iter().any(|b| b.eq_ignore_ascii_case(&bundle)) {
        return Ok((bundle, Vec::new()));
    }
    let app = app_element(pid);
    let top = children(&attr(&app, "AXChildren"));
    let names = node_names();
    let mut visited = 0;
    let mut out = Vec::new();
    let mut walk = Walk {
        pid,
        bundle: bundle.clone(),
        never_show: &never_show,
        screens,
        names: &names,
        visited: &mut visited,
        started: Instant::now(),
        out: &mut out,
        unanswered: false,
    };
    let mut path = Vec::new();
    for (i, child) in top.iter().enumerate() {
        path.push(i);
        let r = walk.node(child, &mut path, None);
        path.pop();
        r?;
        if walk.out.len() >= n {
            break;
        }
    }
    Ok((bundle, out.into_iter().take(n).map(|e| (e.role, e.name)).collect()))
}
