//! Reading an app's accessibility tree and deciding what must be hidden
//! whole. Written against a `Tree` trait so the rules are tested on made-up
//! trees; the macOS reader plugs real accessibility calls into it.
//!
//! The rule throughout: what can't be fully read is hidden whole. A window
//! that fails to answer, is cut short by a limit, or has no matching fully
//! read accessibility surface is blacked out (R8, R12).

use std::time::Instant;

use pikko_agent::computer::redact::NOTIFICATION_CENTER;
use pikko_agent::computer::{Element, NeverShow, Rect};

use crate::logic::{element_id, intersects_a_screen, visible, window_id, worth_listing};

/// What one accessibility node says about itself.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NodeInfo {
    pub role: String,
    pub title: String,
    pub name: String,
    pub secure: bool,
    pub frame: Option<Rect>,
    pub enabled: bool,
}

/// An accessibility tree to read.
pub trait Tree {
    type Node: PartialEq;
    /// The node's details and children, or None if it didn't answer.
    fn read(&mut self, n: &Self::Node) -> Option<(NodeInfo, Vec<Self::Node>)>;
    /// The button Enter presses in this window, if any.
    fn default_button(&mut self, window: &Self::Node) -> Option<Self::Node>;
}

/// How much reading is left for one `elements` call.
#[derive(Debug, Clone)]
pub struct Budget {
    pub nodes_left: usize,
    pub deadline: Option<Instant>,
}

impl Budget {
    fn spent(&self) -> bool {
        self.nodes_left == 0 || self.deadline.is_some_and(|d| Instant::now() > d)
    }
}

/// What's known about the app being read.
pub struct AppCtx<'a> {
    pub pid: i32,
    pub bundle: &'a str,
    pub never_show: &'a NeverShow,
    pub screens: &'a [Rect],
    pub max_depth: usize,
    /// Web content was switched on for this app (R14): a web area with no
    /// children means it still isn't readable.
    pub strict_web: bool,
    /// False for trees whose ids can't be hit-tested (the status-item bar):
    /// only password boxes are listed from them.
    pub list: bool,
}

/// Something drawn as its own window: a window, sheet, popover, open menu or
/// status item. `complete` is true only if everything inside was read.
#[derive(Debug, Clone, PartialEq)]
pub struct Surface {
    pub frame: Option<Rect>,
    pub complete: bool,
}

/// Roles that are drawn in a window of their own.
pub const SURFACE_ROLES: &[&str] =
    &["AXWindow", "AXSheet", "AXDrawer", "AXPopover", "AXMenu", "AXMenuBarItem"];

#[derive(Debug, Default)]
pub struct AppRead {
    pub elements: Vec<Element>,
    pub surfaces: Vec<Surface>,
}

/// Reads every root (the app's top-level children) and the surfaces in them.
/// A root that isn't read completely contributes only its password boxes;
/// the window it draws is hidden whole by `hide_unread_windows`.
pub fn read_app<T: Tree>(tree: &mut T, roots: &[T::Node], ctx: &AppCtx, budget: &mut Budget) -> AppRead {
    let mut out = AppRead::default();
    for (i, root) in roots.iter().enumerate() {
        let mut w = Walker { tree: &mut *tree, ctx, budget: &mut *budget, found: Vec::new(), surfaces: Vec::new() };
        let mut path = vec![i];
        let (complete, frame) = w.node(root, &mut path, None);
        let (found, surfaces) = (w.found, w.surfaces);
        out.surfaces.push(Surface { frame, complete });
        out.surfaces.extend(surfaces);
        if complete {
            out.elements.extend(found.into_iter().filter(|e| ctx.list || e.secure));
        } else {
            out.elements.extend(found.into_iter().filter(|e| e.secure));
        }
    }
    out
}

struct WindowCtx<N> {
    title: String,
    default_button: Option<N>,
}

struct Walker<'a, 'c, T: Tree> {
    tree: &'a mut T,
    ctx: &'a AppCtx<'c>,
    budget: &'a mut Budget,
    found: Vec<Element>,
    surfaces: Vec<Surface>,
}

impl<T: Tree> Walker<'_, '_, T> {
    fn element(&self, n: &NodeInfo, path: &[usize], window_title: &str, default_button: bool) -> Element {
        Element {
            id: element_id(self.ctx.pid, path),
            role: n.role.clone(),
            name: n.name.clone(),
            frame: n.frame.unwrap_or(Rect { x: 0.0, y: 0.0, width: 0.0, height: 0.0 }),
            secure: n.secure,
            enabled: n.enabled,
            app_bundle: self.ctx.bundle.to_string(),
            window_title: window_title.to_string(),
            default_button,
        }
    }

    /// Reads `node` and everything under it. Returns whether all of it was
    /// read, and the node's frame.
    fn node(
        &mut self,
        node: &T::Node,
        path: &mut Vec<usize>,
        window: Option<&WindowCtx<T::Node>>,
    ) -> (bool, Option<Rect>) {
        if self.budget.spent() {
            return (false, None);
        }
        self.budget.nodes_left -= 1;
        let Some((info, kids)) = self.tree.read(node) else { return (false, None) };
        let frame = info.frame;

        let own;
        let mut window = window;
        if info.role == "AXWindow" {
            let probe = Element { window_title: info.title.clone(), ..self.element(&info, path, "", false) };
            if self.ctx.never_show.hides(&probe) {
                // A private window: listed whole so it is blacked out; nothing
                // inside is read. Without a frame it can't be covered.
                if frame.is_none() {
                    return (false, None);
                }
                self.found.push(Element { name: String::new(), secure: true, ..probe });
                return (true, frame);
            }
            own = WindowCtx { title: info.title.clone(), default_button: self.tree.default_button(node) };
            window = Some(&own);
        }
        if info.secure && frame.is_none() {
            return (false, None);
        }
        if self.ctx.strict_web && info.role == "AXWebArea" && kids.is_empty() {
            return (false, frame);
        }

        let seen = frame.is_some_and(|f| visible(&f, self.ctx.screens));
        if info.secure || (seen && worth_listing(&info.role, &info.name)) {
            let title = window.map(|w| w.title.as_str()).unwrap_or("");
            let default_button = window.and_then(|w| w.default_button.as_ref()).is_some_and(|b| b == node);
            let e = self.element(&info, path, title, default_button);
            self.found.push(e);
        }
        // Children of something wholly off screen are off screen too.
        if frame.is_some_and(|f| !intersects_a_screen(&f, self.ctx.screens)) {
            return (true, frame);
        }
        if !kids.is_empty() && path.len() >= self.ctx.max_depth {
            return (false, frame);
        }
        for (i, kid) in kids.iter().enumerate() {
            path.push(i);
            let (ok, _) = self.node(kid, path, window);
            path.pop();
            if !ok {
                // The rest isn't read: the window will be hidden whole anyway.
                return (false, frame);
            }
        }
        if path.len() > 1 && SURFACE_ROLES.contains(&info.role.as_str()) {
            self.surfaces.push(Surface { frame, complete: true });
        }
        (true, frame)
    }
}

/// One on-screen window from the window server's list.
#[derive(Debug, Clone, PartialEq)]
pub struct ListedWindow {
    pub pid: i32,
    pub number: u32,
    pub layer: i64,
    pub bounds: Rect,
    pub bundle: String,
}

/// What a window hidden because it couldn't be read is called in the list.
pub const UNANSWERED_NAME: &str = "window that didn't answer";
/// How far a window's frame may differ from its accessibility frame.
pub const FRAME_SLACK: f64 = 2.0;

/// Whole-window must-hide elements (secure, so redaction covers them).
pub fn hide_whole(windows: &[&ListedWindow], name: &str) -> Vec<Element> {
    windows
        .iter()
        .map(|w| Element {
            id: window_id(w.pid, w.number),
            role: "AXWindow".into(),
            name: name.into(),
            frame: w.bounds,
            secure: true,
            enabled: true,
            app_bundle: w.bundle.clone(),
            window_title: String::new(),
            default_button: false,
        })
        .collect()
}

fn close(a: &Rect, b: &Rect) -> bool {
    (a.x - b.x).abs() <= FRAME_SLACK
        && (a.y - b.y).abs() <= FRAME_SLACK
        && (a.width - b.width).abs() <= FRAME_SLACK
        && (a.height - b.height).abs() <= FRAME_SLACK
}

/// R12 and I-2: every on-screen window of an app that isn't matched (frame
/// within `FRAME_SLACK`) by a completely read surface is hidden whole. An
/// app that didn't answer at all has no surfaces, so all its windows go.
pub fn hide_unread_windows(windows: &[&ListedWindow], surfaces: &[Surface]) -> Vec<Element> {
    let unread: Vec<&ListedWindow> = windows
        .iter()
        .copied()
        .filter(|w| !surfaces.iter().any(|s| s.complete && s.frame.is_some_and(|f| close(&f, &w.bounds))))
        .collect();
    hide_whole(&unread, UNANSWERED_NAME)
}

/// Stage Manager draws live thumbnails of other windows.
pub const STAGE_MANAGER: &str = "com.apple.WindowManager";

/// Apps whose windows are always hidden whole and never read.
pub fn hidden_whole_app(bundle: &str, never_show: &NeverShow) -> bool {
    bundle.eq_ignore_ascii_case(NOTIFICATION_CENTER)
        || bundle.eq_ignore_ascii_case(STAGE_MANAGER)
        || never_show.bundle_ids.iter().any(|b| b.eq_ignore_ascii_case(bundle))
}

/// The window server's own drawing (menu bar backdrop, cursor) and the login
/// window's invisible full-screen overlays: not app content.
pub fn system_chrome(w: &ListedWindow) -> bool {
    w.bundle.is_empty() || w.bundle == "com.apple.loginwindow"
}

/// The windows to account for: every on-screen window at every level
/// (status items and popovers included), except system chrome and our own.
pub fn windows_to_check(all: &[ListedWindow], me: i32) -> Vec<&ListedWindow> {
    all.iter().filter(|w| w.pid != me && !system_chrome(w)).collect()
}

/// Chromium-based browsers, whose web content appears only after an
/// assistive app asks for it.
const CHROMIUM: &[&str] = &[
    "com.google.Chrome",
    "com.google.Chrome.beta",
    "com.google.Chrome.dev",
    "com.google.Chrome.canary",
    "org.chromium.Chromium",
    "com.brave.Browser",
    "com.microsoft.edgemac",
    "com.vivaldi.Vivaldi",
    "com.operasoftware.Opera",
    "company.thebrowser.Browser",
];

/// R14: which switches to set before reading: None for ordinary apps;
/// `Some(true)` for Chromium (AXManualAccessibility and
/// AXEnhancedUserInterface); `Some(false)` for Electron apps
/// (AXManualAccessibility only).
pub fn web_switch(bundle: &str, has_electron_framework: bool) -> Option<bool> {
    if CHROMIUM.iter().any(|c| c.eq_ignore_ascii_case(bundle)) {
        Some(true)
    } else if has_electron_framework {
        Some(false)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pikko_agent::computer::must_hide;

    /// A made-up tree: node i has `info[i]` and `kids[i]`; `None` info means
    /// the node doesn't answer.
    struct Fake {
        info: Vec<Option<NodeInfo>>,
        kids: Vec<Vec<usize>>,
        default_buttons: Vec<(usize, usize)>,
    }

    impl Tree for Fake {
        type Node = usize;
        fn read(&mut self, n: &usize) -> Option<(NodeInfo, Vec<usize>)> {
            Some((self.info[*n].clone()?, self.kids[*n].clone()))
        }
        fn default_button(&mut self, w: &usize) -> Option<usize> {
            self.default_buttons.iter().find(|(win, _)| win == w).map(|(_, b)| *b)
        }
    }

    fn r(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, width: w, height: h }
    }

    fn node(role: &str, name: &str, frame: Rect) -> Option<NodeInfo> {
        Some(NodeInfo {
            role: role.into(),
            title: name.into(),
            name: name.into(),
            secure: role == "AXSecureTextField",
            frame: Some(frame),
            enabled: true,
        })
    }

    const SCREENS: &[Rect] = &[Rect { x: 0.0, y: 0.0, width: 1000.0, height: 800.0 }];

    fn ctx(ns: &NeverShow) -> AppCtx<'_> {
        AppCtx {
            pid: 7,
            bundle: "com.example.app",
            never_show: ns,
            screens: SCREENS,
            max_depth: 64,
            strict_web: false,
            list: true,
        }
    }

    fn plenty() -> Budget {
        Budget { nodes_left: 10_000, deadline: None }
    }

    /// Window 0 (frame W) holding a button, a password box and a group with text.
    fn window_tree() -> Fake {
        Fake {
            info: vec![
                node("AXWindow", "Mail", r(100.0, 100.0, 400.0, 300.0)),
                node("AXButton", "Send", r(110.0, 110.0, 50.0, 20.0)),
                node("AXSecureTextField", "", r(110.0, 140.0, 100.0, 20.0)),
                node("AXGroup", "", r(110.0, 170.0, 200.0, 50.0)),
                node("AXStaticText", "Hello", r(115.0, 175.0, 50.0, 20.0)),
            ],
            kids: vec![vec![1, 2, 3], vec![], vec![], vec![4], vec![]],
            default_buttons: vec![(0, 1)],
        }
    }

    fn lw(pid: i32, number: u32, layer: i64, bounds: Rect) -> ListedWindow {
        ListedWindow { pid, number, layer, bounds, bundle: format!("com.example.app{pid}") }
    }

    #[test]
    fn a_fully_read_window_lists_its_elements_and_is_complete() {
        let ns = NeverShow::default();
        let read = read_app(&mut window_tree(), &[0], &ctx(&ns), &mut plenty());
        let ids: Vec<&str> = read.elements.iter().map(|e| e.id.0.as_str()).collect();
        assert_eq!(ids, ["7:0", "7:0.0", "7:0.1", "7:0.2.0"]);
        assert!(read.elements[1].default_button, "Send is the window's default button");
        assert!(read.elements[2].secure);
        assert!(read.elements.iter().all(|e| e.window_title == "Mail" && e.app_bundle == "com.example.app"));
        assert_eq!(read.surfaces, vec![Surface { frame: Some(r(100.0, 100.0, 400.0, 300.0)), complete: true }]);
    }

    #[test]
    fn subtree_failure_hides_window() {
        let ns = NeverShow::default();
        let mut t = window_tree();
        t.info[4] = None; // the text deep inside doesn't answer
        let read = read_app(&mut t, &[0], &ctx(&ns), &mut plenty());
        assert_eq!(read.surfaces.len(), 1);
        assert!(!read.surfaces[0].complete, "a failure anywhere inside marks the window");
        // Only password boxes survive from an unfinished window; it is hidden whole anyway.
        assert!(read.elements.iter().all(|e| e.secure), "{:?}", read.elements);
        let w = lw(7, 1, 0, r(100.0, 100.0, 400.0, 300.0));
        let hidden = hide_unread_windows(&[&w], &read.surfaces);
        assert_eq!(hidden.len(), 1);
        assert_eq!(hidden[0].frame, w.bounds);
        assert!(hidden[0].secure);
    }

    #[test]
    fn depth_cut_hides_window() {
        let ns = NeverShow::default();
        let mut c = ctx(&ns);
        c.max_depth = 2; // window -> group, but the group's text is deeper
        let read = read_app(&mut window_tree(), &[0], &c, &mut plenty());
        assert!(!read.surfaces[0].complete, "a cut tree is not a read tree");
        // A tree that fits the depth is fine.
        c.max_depth = 3;
        assert!(read_app(&mut window_tree(), &[0], &c, &mut plenty()).surfaces[0].complete);
    }

    #[test]
    fn running_out_of_budget_hides_what_was_not_read() {
        let ns = NeverShow::default();
        let mut tight = Budget { nodes_left: 3, deadline: None };
        let read = read_app(&mut window_tree(), &[0], &ctx(&ns), &mut tight);
        assert!(!read.surfaces[0].complete);
        let mut late = Budget { nodes_left: 10_000, deadline: Some(Instant::now() - std::time::Duration::from_secs(1)) };
        assert!(!read_app(&mut window_tree(), &[0], &ctx(&ns), &mut late).surfaces[0].complete);
    }

    #[test]
    fn a_password_box_without_a_place_hides_its_window() {
        let ns = NeverShow::default();
        let mut t = window_tree();
        t.info[2].as_mut().unwrap().frame = None;
        assert!(!read_app(&mut t, &[0], &ctx(&ns), &mut plenty()).surfaces[0].complete);
    }

    #[test]
    fn off_screen_parts_are_skipped_without_failing() {
        let ns = NeverShow::default();
        let mut t = window_tree();
        // The group scrolled far off screen; its child would not even answer.
        t.info[3].as_mut().unwrap().frame = Some(r(5000.0, 5000.0, 200.0, 50.0));
        t.info[4] = None;
        let read = read_app(&mut t, &[0], &ctx(&ns), &mut plenty());
        assert!(read.surfaces[0].complete);
    }

    #[test]
    fn empty_web_area_hides_window() {
        let ns = NeverShow::default();
        let mut t = window_tree();
        t.info[3] = node("AXWebArea", "", r(110.0, 170.0, 200.0, 50.0));
        t.kids[3] = vec![];
        let mut c = ctx(&ns);
        c.strict_web = true;
        assert!(!read_app(&mut t, &[0], &c, &mut plenty()).surfaces[0].complete, "web content still hidden");
        // With children it reads normally.
        t.kids[3] = vec![4];
        assert!(read_app(&mut t, &[0], &c, &mut plenty()).surfaces[0].complete);
        // Apps not switched on (Safari's blank tab) aren't held to this.
        t.kids[3] = vec![];
        c.strict_web = false;
        assert!(read_app(&mut t, &[0], &c, &mut plenty()).surfaces[0].complete);
    }

    #[test]
    fn a_private_window_is_listed_whole_and_not_read() {
        let ns = NeverShow::default();
        let mut t = window_tree();
        t.info[0].as_mut().unwrap().title = "Private Browsing".into();
        t.info[1] = None; // would fail if it were read
        let read = read_app(&mut t, &[0], &ctx(&ns), &mut plenty());
        assert_eq!(read.elements.len(), 1);
        assert!(must_hide(&read.elements[0], &ns));
        assert_eq!(read.elements[0].name, "");
        assert!(read.surfaces[0].complete, "covered by its own element");
        // Without a frame it can't be covered, so its window is hidden from the window list.
        t.info[0].as_mut().unwrap().frame = None;
        assert!(!read_app(&mut t, &[0], &ctx(&ns), &mut plenty()).surfaces[0].complete);
    }

    #[test]
    fn nested_surfaces_are_recorded_and_unlisted_trees_keep_only_secrets() {
        let ns = NeverShow::default();
        // Menu bar 0 -> item 1 -> open menu 2 -> item 3.
        let mut t = Fake {
            info: vec![
                node("AXMenuBar", "", r(0.0, 0.0, 1000.0, 24.0)),
                node("AXMenuBarItem", "File", r(10.0, 0.0, 40.0, 24.0)),
                node("AXMenu", "", r(10.0, 24.0, 200.0, 300.0)),
                node("AXMenuItem", "New", r(10.0, 30.0, 200.0, 20.0)),
            ],
            kids: vec![vec![1], vec![2], vec![3], vec![]],
            default_buttons: vec![],
        };
        let read = read_app(&mut t, &[0], &ctx(&ns), &mut plenty());
        assert!(read.surfaces.contains(&Surface { frame: Some(r(10.0, 24.0, 200.0, 300.0)), complete: true }));
        assert!(read.surfaces.contains(&Surface { frame: Some(r(10.0, 0.0, 40.0, 24.0)), complete: true }));
        let mut c = ctx(&ns);
        c.list = false;
        assert!(read_app(&mut t, &[0], &c, &mut plenty()).elements.is_empty());
    }

    #[test]
    fn unmatched_onscreen_window_hidden() {
        let read = vec![Surface { frame: Some(r(100.0, 100.0, 400.0, 300.0)), complete: true }];
        let matched = lw(7, 1, 0, r(101.5, 99.0, 400.0, 301.0)); // within the slack
        let stray = lw(7, 2, 0, r(600.0, 100.0, 300.0, 200.0)); // no accessibility window at all
        let hidden = hide_unread_windows(&[&matched, &stray], &read);
        assert_eq!(hidden.len(), 1);
        assert_eq!(hidden[0].id, window_id(7, 2));
        assert_eq!(hidden[0].frame, stray.bounds);
        assert_eq!(hidden[0].name, UNANSWERED_NAME);
        // An incomplete surface with the same frame doesn't count as a match.
        let unread = vec![Surface { frame: Some(r(100.0, 100.0, 400.0, 300.0)), complete: false }];
        assert_eq!(hide_unread_windows(&[&matched], &unread).len(), 1);
        // Nor does a surface without a frame.
        let no_frame = vec![Surface { frame: None, complete: true }];
        assert_eq!(hide_unread_windows(&[&matched], &no_frame).len(), 1);
    }

    #[test]
    fn status_level_popover_considered() {
        let me = 99;
        let all = vec![
            lw(7, 1, 0, r(100.0, 100.0, 400.0, 300.0)),
            lw(8, 2, 25, r(900.0, 0.0, 30.0, 24.0)),     // a status item of a background app
            lw(8, 3, 101, r(850.0, 24.0, 300.0, 400.0)), // the popover it opened
            lw(9, 4, 20, r(0.0, 760.0, 1000.0, 40.0)),   // the Dock
            lw(me, 5, 0, r(0.0, 0.0, 10.0, 10.0)),       // the helper itself
            ListedWindow { bundle: String::new(), ..lw(1, 6, 24, r(0.0, 0.0, 1000.0, 24.0)) },
        ];
        let check = windows_to_check(&all, me);
        let numbers: Vec<u32> = check.iter().map(|w| w.number).collect();
        assert_eq!(numbers, [1, 2, 3, 4], "every app and level, not ourselves or system chrome");
        // The status item matched, the popover not: only the popover is hidden.
        let app8: Vec<&ListedWindow> = check.iter().copied().filter(|w| w.pid == 8).collect();
        let surfaces = vec![Surface { frame: Some(r(900.0, 0.0, 30.0, 24.0)), complete: true }];
        let hidden = hide_unread_windows(&app8, &surfaces);
        assert_eq!(hidden.iter().map(|e| e.id.clone()).collect::<Vec<_>>(), vec![window_id(8, 3)]);
    }

    #[test]
    fn unresponsive_app_windows_are_hidden_whole() {
        let a = lw(10, 1, 0, r(0.0, 0.0, 300.0, 200.0));
        let b = lw(10, 3, 0, r(800.0, 20.0, 300.0, 200.0));
        let hidden = hide_unread_windows(&[&a, &b], &[]);
        assert_eq!(hidden.len(), 2, "both windows of the app that didn't answer");
        for (e, w) in hidden.iter().zip([&a, &b]) {
            assert_eq!(e.id, window_id(w.pid, w.number));
            assert_eq!(e.frame, w.bounds, "covers the whole window");
            assert!(e.secure, "hidden like a password box");
            assert_eq!(e.role, "AXWindow");
            assert_eq!(e.app_bundle, w.bundle);
            assert!(must_hide(e, &NeverShow::default()));
        }
    }

    #[test]
    fn responsive_apps_windows_are_not_added() {
        let a = lw(10, 1, 0, r(0.0, 0.0, 300.0, 200.0));
        let surfaces = vec![Surface { frame: Some(a.bounds), complete: true }];
        assert!(hide_unread_windows(&[&a], &surfaces).is_empty());
        assert!(hide_unread_windows(&[], &[]).is_empty());
    }

    #[test]
    fn stage_manager_notifications_and_never_show_are_hidden_whole() {
        let ns = NeverShow::from_toml("bundle_ids = [\"com.example.vault\"]").unwrap();
        for b in ["com.apple.WindowManager", "com.apple.notificationcenterui", "com.1password.1password", "com.example.vault"] {
            assert!(hidden_whole_app(b, &ns), "{b}");
        }
        assert!(!hidden_whole_app("com.apple.Safari", &ns));
        let thumb = lw(5, 1, 0, r(0.0, 200.0, 120.0, 90.0));
        let hidden = hide_whole(&[&thumb], "Stage Manager");
        assert!(hidden[0].secure && hidden[0].frame == thumb.bounds && hidden[0].name == "Stage Manager");
    }

    #[test]
    fn system_chrome_is_the_window_server_and_login_overlays() {
        let ws = ListedWindow { bundle: String::new(), ..lw(1, 1, 24, r(0.0, 0.0, 1000.0, 24.0)) };
        let login = ListedWindow { bundle: "com.apple.loginwindow".into(), ..lw(2, 2, 2001, r(-15000.0, -15000.0, 30000.0, 30000.0)) };
        assert!(system_chrome(&ws));
        assert!(system_chrome(&login));
        assert!(!system_chrome(&lw(3, 3, 25, r(0.0, 0.0, 30.0, 24.0))));
    }

    #[test]
    fn chromium_and_electron_get_web_content_switched_on() {
        assert_eq!(web_switch("com.google.Chrome", false), Some(true));
        assert_eq!(web_switch("com.brave.Browser", false), Some(true));
        assert_eq!(web_switch("com.hnc.Discord", true), Some(false), "Electron");
        assert_eq!(web_switch("com.apple.Safari", false), None);
    }
}
