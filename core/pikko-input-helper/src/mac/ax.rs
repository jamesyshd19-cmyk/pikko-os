//! Reading the accessibility tree: the element list, hit-testing and focus.
//!
//! Reading never changes anything, with one exception taken on purpose
//! (R14): before reading a Chromium or Electron app, its web content is
//! switched on the way assistive apps do. The unsafe parts are the
//! CoreFoundation calls in `attr`, `attrs`, `set_true` and `pid_of`; each is
//! commented.

use std::ptr::NonNull;
use std::time::{Duration, Instant};

use objc2_application_services::{
    AXCopyMultipleAttributeOptions, AXError, AXUIElement, AXValue, AXValueType,
};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect,
    CGSize,
};
use objc2_core_graphics::{
    CGWindowListCopyWindowInfo, CGWindowListOption, kCGNullWindowID, kCGWindowAlpha,
    kCGWindowBounds, kCGWindowLayer, kCGWindowNumber, kCGWindowOwnerPID,
};
use pikko_agent::computer::{Element, ElementId, HelperError, NeverShow, Point, Rect};

use crate::logic::{
    NameParts, OUTLINE_CAP, element_id, element_name, hit_target, is_secure, order_for_redaction,
};
use crate::logic::{Got, frame_state, got_from_error, node_answered, window_title_known};
use crate::walk::{
    AppCtx, AppRead, Budget, DefaultButton, ListedWindow, NodeInfo, Tree, describe_private,
    embedded_web_framework, hidden_whole_app, hide_unread_windows, hide_whole, read_app, reconcile,
    web_switch, windows_to_check,
};

/// How long one app may take to answer one question.
const APP_TIMEOUT_SECS: f32 = 0.5;
/// Tree nodes read per `elements` call, and the time allowed for it. What
/// isn't read in time is hidden whole.
const NODE_BUDGET: usize = 20_000;
const TIME_BUDGET: Duration = Duration::from_secs(6);
const MAX_DEPTH: usize = 64;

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

/// One attribute, telling a read that failed apart from one the element
/// doesn't have (N3, I2, O2).
fn attr_checked(el: &AXUIElement, name: &str) -> Attr {
    let name = CFString::from_str(name);
    let mut out: *const CFType = std::ptr::null();
    // SAFETY: `out` is a valid place for the answer; it is only read on success.
    let err = unsafe { el.copy_attribute_value(&name, NonNull::from(&mut out)) };
    if err != AXError::Success {
        return match got_from_error(err.0) {
            Got::Absent => Attr::Absent,
            _ => Attr::Failed,
        };
    }
    // SAFETY: on success AX hands back an owned (+1) reference, or null.
    match NonNull::new(out.cast_mut()).map(|p| unsafe { CFRetained::from_raw(p) }) {
        Some(v) => Attr::Value(v),
        None => Attr::Absent,
    }
}

/// A window's default button, telling "none" from "couldn't read" (O2).
fn default_button_of(window: &AXUIElement) -> DefaultButton<CFRetained<AXUIElement>> {
    match attr_checked(window, "AXDefaultButton") {
        Attr::Value(v) => match v.downcast::<AXUIElement>() {
            Ok(b) => DefaultButton::Known(Some(b)),
            Err(_) => DefaultButton::Unknown,
        },
        Attr::Absent => DefaultButton::Known(None),
        Attr::Failed => DefaultButton::Unknown,
    }
}

/// One attribute from a multi-attribute read.
enum Attr {
    Value(CFRetained<CFType>),
    Absent,
    Failed,
}

impl Attr {
    fn got(&self) -> Got {
        match self {
            Attr::Value(_) => Got::Value,
            Attr::Absent => Got::Absent,
            Attr::Failed => Got::Failed,
        }
    }
    fn value(&self) -> Option<CFRetained<CFType>> {
        match self {
            Attr::Value(v) => Some(v.clone()),
            _ => None,
        }
    }
}

/// Several attributes in one round trip. Each comes back as a value, absent
/// (unsupported or no value) or failed (any other error, N3).
fn attrs(el: &AXUIElement, names: &CFArray<CFString>) -> Option<Vec<Attr>> {
    let mut out: *const CFArray = std::ptr::null();
    // SAFETY: `out` is a valid place for the answer. Without StopOnError, a
    // missing attribute comes back as an AXValue holding its error.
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
            .map(|i| match values.get(i) {
                None => Attr::Failed,
                Some(v) => match ax_error_code(&v) {
                    Some(code) if got_from_error(code) == Got::Absent => Attr::Absent,
                    Some(_) => Attr::Failed,
                    None => Attr::Value(v),
                },
            })
            .collect(),
    )
}

/// The AX error a value carries, if it is an error value.
fn ax_error_code(v: &CFType) -> Option<i32> {
    let a = v.downcast_ref::<AXValue>()?;
    // SAFETY: AXValueGetType only reads the value's type tag.
    if unsafe { a.r#type() } != AXValueType::AXError {
        return None;
    }
    let mut code: i32 = 0;
    // SAFETY: an AXError value holds one 32-bit AXError; `code` is a valid place for it.
    let ok = unsafe { a.value(AXValueType::AXError, NonNull::from(&mut code).cast()) };
    Some(if ok { code } else { AXError::Failure.0 })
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


/// Sets a true/false attribute to true on another app's element.
fn set_true(el: &AXUIElement, name: &str) {
    let name = CFString::from_str(name);
    let yes: &CFType = CFBoolean::new(true);
    // SAFETY: both arguments are valid CoreFoundation objects for the call.
    let _ = unsafe { el.set_attribute_value(&name, yes) };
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

fn node_names() -> CFRetained<CFArray<CFString>> {
    let names: Vec<CFRetained<CFString>> = NODE_ATTRS.iter().map(|n| CFString::from_str(n)).collect();
    CFArray::from_retained_objects(&names)
}

/// One node's details and children, or None if it didn't answer: no role,
/// or a failed read of its subrole, children or frame (N3).
fn read_node(
    el: &AXUIElement,
    names: &CFArray<CFString>,
) -> Option<(NodeInfo, Vec<CFRetained<AXUIElement>>)> {
    let v = attrs(el, names)?;
    if v.len() != NODE_ATTRS.len() {
        return None;
    }
    let get = |name: &str| &v[NODE_ATTRS.iter().position(|n| *n == name).expect("listed attribute")];
    let s = |name: &str| string(&get(name).value());
    let role = s("AXRole");
    let frame_got = frame_state(get("AXFrame").got(), get("AXPosition").got(), get("AXSize").got());
    let answered = node_answered(
        &role,
        get("AXRole").got(),
        get("AXSubrole").got(),
        get("AXChildren").got(),
        frame_got,
        get("AXTitle").got(),
    );
    if !answered {
        return None;
    }
    if role.is_empty() {
        return None;
    }
    let subrole = s("AXSubrole");
    let secure = is_secure(&role, &subrole);
    let title = s("AXTitle");
    // A password box's value is never read into a string at all.
    let value = if secure { String::new() } else { s("AXValue") };
    let description = s("AXDescription");
    let placeholder = s("AXPlaceholderValue");
    let name = element_name(&NameParts {
        role: &role,
        title: &title,
        description: &description,
        value: &value,
        placeholder: &placeholder,
        secure,
    });
    let frame = ax_value::<CGRect>(&get("AXFrame").value(), AXValueType::CGRect).map(rect).or_else(|| {
        let p = ax_value::<CGPoint>(&get("AXPosition").value(), AXValueType::CGPoint)?;
        let s = ax_value::<CGSize>(&get("AXSize").value(), AXValueType::CGSize)?;
        Some(rect(CGRect { origin: p, size: s }))
    });
    let enabled = boolean(&get("AXEnabled").value()).unwrap_or(true);
    let info = NodeInfo { role, title, name, secure, frame, enabled };
    Some((info, children(&get("AXChildren").value())))
}

unsafe extern "C" {
    /// The window-server number of the window an element is in. Private but
    /// long-standing; assistive apps rely on it to tie elements to windows.
    fn _AXUIElementGetWindow(element: &AXUIElement, window: *mut u32) -> i32;
}

fn window_number_of(el: &AXUIElement) -> Option<u32> {
    let mut id: u32 = 0;
    // SAFETY: `el` is a valid element and `id` a valid place for the answer.
    let err = unsafe { _AXUIElementGetWindow(el, &mut id) };
    (err == AXError::Success.0 && id != 0).then_some(id)
}

/// The live accessibility tree, for `walk::read_app`.
struct AxTree {
    names: CFRetained<CFArray<CFString>>,
}

impl AxTree {
    fn new() -> Self {
        Self { names: node_names() }
    }
}

impl Tree for AxTree {
    type Node = CFRetained<AXUIElement>;
    fn read(&mut self, n: &Self::Node) -> Option<(NodeInfo, Vec<Self::Node>)> {
        read_node(n, &self.names)
    }
    fn default_button(&mut self, window: &Self::Node) -> DefaultButton<Self::Node> {
        default_button_of(window)
    }
    fn window_number(&mut self, n: &Self::Node) -> Option<u32> {
        window_number_of(n)
    }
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

fn number(d: &CFDictionary<CFString, CFType>, key: &CFString) -> Option<i64> {
    d.get(key)?.downcast_ref::<CFNumber>()?.as_i64()
}

/// The executable path of process `pid`, or "" if it can't be read.
fn exe_of(pid: i32) -> String {
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: `buf` is writable for the length passed.
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 {
        return String::new();
    }
    buf.truncate(n as usize);
    String::from_utf8(buf).unwrap_or_default()
}

/// Every on-screen window, as the window server lists it right now.
pub fn on_screen_windows() -> Vec<ListedWindow> {
    let opts = CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let Some(list) = CGWindowListCopyWindowInfo(opts, kCGNullWindowID) else { return Vec::new() };
    // SAFETY: the window list is an array of dictionaries keyed by strings.
    let list: &CFArray<CFDictionary<CFString, CFType>> = unsafe { list.cast_unchecked() };
    // SAFETY: these are constant strings exported by CoreGraphics.
    let (k_pid, k_num, k_layer, k_bounds, k_alpha) =
        unsafe { (kCGWindowOwnerPID, kCGWindowNumber, kCGWindowLayer, kCGWindowBounds, kCGWindowAlpha) };
    let mut bundles: std::collections::HashMap<i32, String> = std::collections::HashMap::new();
    let mut exes: std::collections::HashMap<i32, String> = std::collections::HashMap::new();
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
                exe: exes.entry(pid).or_insert_with(|| exe_of(pid)).clone(),
                alpha: d.get(k_alpha).and_then(|a| a.downcast_ref::<CFNumber>()?.as_f64()).unwrap_or(1.0),
            })
        })
        .collect()
}

/// True if the app at `pid` embeds Chromium (Electron or CEF).
fn embeds_chromium(pid: i32) -> bool {
    let Some(bundle) = objc2::rc::autoreleasepool(|_| {
        objc2_app_kit::NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
            .and_then(|app| app.bundleURL())
            .and_then(|url| url.path())
            .map(|path| std::path::PathBuf::from(path.to_string()))
    }) else {
        return false;
    };
    let frameworks = bundle.join("Contents/Frameworks");
    embedded_web_framework(&|name| frameworks.join(name).exists())
}

/// Reads one app: its windows and menus, plus its status items (for
/// matching only). With `switch_web`, Chromium and Electron web content is
/// switched on first (R14).
fn read_one_app(
    pid: i32,
    bundle: &str,
    never_show: &NeverShow,
    screens: &[Rect],
    budget: &mut Budget,
    switch_web: bool,
) -> AppRead {
    let app = app_element(pid);
    if switch_web && let Some(enhanced) = web_switch(bundle, embeds_chromium(pid)) {
        set_true(&app, "AXManualAccessibility");
        if enhanced {
            set_true(&app, "AXEnhancedUserInterface");
        }
    }
    let mut tree = AxTree::new();
    let ctx = AppCtx { pid, bundle, never_show, screens, max_depth: MAX_DEPTH, list: true };
    // No answer at all leaves no roots, so every window of the app is hidden.
    let roots = children(&attr(&app, "AXChildren"));
    let mut read = read_app(&mut tree, &roots, &ctx, budget);
    // Status items live outside the app's children; they are matched, not listed.
    if let Some(extras) = attr(&app, "AXExtrasMenuBar").and_then(|e| e.downcast::<AXUIElement>().ok()) {
        let ctx = AppCtx { list: false, ..ctx };
        let more = read_app(&mut tree, &[extras], &ctx, budget);
        read.elements.extend(more.elements);
        read.surfaces.extend(more.surfaces);
    }
    read
}

/// Every element that must be hidden, then up to 400 others (R8).
///
/// Every window visible now or in the last picture (`seen_at_capture`), at
/// every level, must be matched by a completely read accessibility surface,
/// or it is hidden whole: apps that don't answer, windows cut short by a
/// limit, windows accessibility doesn't know about (R12), and windows that
/// closed, moved or faded since the picture (I1). Never-show apps,
/// notification banners and Stage Manager are hidden whole without being
/// read. The frontmost app comes first, then the rest front to back.
pub fn elements(
    never_show: &NeverShow,
    screens: &[Rect],
    seen_at_capture: &[ListedWindow],
) -> Result<Vec<Element>, HelperError> {
    let me = std::process::id() as i32;
    let all = on_screen_windows();
    let on_screen: Vec<u32> = all.iter().map(|w| w.number).collect();
    let now = windows_to_check(&all, me);
    let seen = windows_to_check(seen_at_capture, me);
    let acc = reconcile(&seen, &now, never_show);
    let front = frontmost_pid().filter(|p| *p != me);

    let mut order: Vec<i32> = Vec::new();
    if let Some(pid) = front
        && !hidden_whole_app(&bundle_of(pid), never_show)
    {
        order.push(pid);
    }
    for w in &acc.must_match {
        if !order.contains(&w.pid) {
            order.push(w.pid);
        }
    }

    let mut budget = Budget { nodes_left: NODE_BUDGET, deadline: Some(Instant::now() + TIME_BUDGET) };
    let mut out = Vec::new();
    for pid in order {
        let theirs: Vec<&ListedWindow> = acc.must_match.iter().filter(|w| w.pid == pid).collect();
        let bundle = theirs.first().map(|w| w.bundle.clone()).unwrap_or_else(|| bundle_of(pid));
        let read = read_one_app(pid, &bundle, never_show, screens, &mut budget, true);
        out.extend(read.elements);
        out.extend(hide_unread_windows(&theirs, &read.surfaces, &on_screen));
    }
    let hidden: Vec<&ListedWindow> = acc.hide.iter().collect();
    out.extend(hide_whole(&hidden, ""));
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
    // Never-show apps, notification banners and Stage Manager are private:
    // the app is enough for the rules, and nothing inside is read (M4).
    if let Some(private) = describe_private(pid, &bundle, "", never_show) {
        return Some(private);
    }
    let title = window.map(|w| attr_checked(w, "AXTitle"));
    // I2: a window whose title can't be read might be a private one: answer
    // "unknown" (None), which the rules never act on blindly.
    if title.as_ref().is_some_and(|t| !window_title_known(t.got())) {
        return None;
    }
    let window_title = title.and_then(|t| t.value()).map(|v| string(&Some(v))).unwrap_or_default();
    if let Some(private) = describe_private(pid, &bundle, &window_title, never_show) {
        return Some(private);
    }
    let names = node_names();
    let (n, _) = read_node(el, &names)?;
    let app = app_element(pid);
    // An element we can't place in the tree gets an id no list entry has, so a
    // click aimed at a listed element looks again rather than acting.
    let id = match path_of(&app, &chain[index..]) {
        Some(path) => element_id(pid, &path),
        None => ElementId(format!("{pid}:?")),
    };
    let defaults = window.map(|w| default_button_of(w)).unwrap_or(DefaultButton::Known(None));
    let default_button = matches!(&defaults, DefaultButton::Known(Some(b)) if **b == **el);
    let default_button_unknown = matches!(defaults, DefaultButton::Unknown);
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
        default_button_unknown,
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

/// An element as the self-test shows it.
pub type RoleAndName = (String, String);

/// For the self-test: the front app's bundle id and its first `n` listed
/// elements as (role, name). Reads only: web content is not switched on,
/// and apps on the never-show list are not read (M5).
pub fn frontmost_sample(
    n: usize,
    screens: &[Rect],
    never_show: &NeverShow,
) -> Result<(String, Option<Vec<RoleAndName>>), HelperError> {
    let Some(pid) = frontmost_pid() else {
        return Err(HelperError::Failed("I couldn't find which app is in front.".into()));
    };
    let bundle = bundle_of(pid);
    if hidden_whole_app(&bundle, never_show) {
        return Ok((bundle, None));
    }
    let mut budget = Budget { nodes_left: 2_000, deadline: Some(Instant::now() + TIME_BUDGET) };
    let read = read_one_app(pid, &bundle, never_show, screens, &mut budget, false);
    let items = read.elements.into_iter().filter(|e| !e.secure).take(n).map(|e| (e.role, e.name)).collect();
    Ok((bundle, Some(items)))
}
