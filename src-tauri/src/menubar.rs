//! Mac menu bar icon and themed quick-act dropdown for blocked chats.
//!
//! The `~/` template icon stays in the menu bar and shows the count of chats
//! waiting on the user. When a chat blocks while Tilde is in the background, a
//! non-activating floating panel drops down beneath the icon so the user can
//! approve or answer without switching apps or losing keyboard focus.
//!
//! Non-Mac builds compile with no-op stubs so Windows stays green until tray
//! polish lands there.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
#[cfg(target_os = "macos")]
use std::sync::atomic::AtomicU64;

use tauri::AppHandle;
#[cfg(target_os = "macos")]
use tauri::Emitter;

/// Identifier of the menu bar tray icon and its dropdown window.
pub const WINDOW_LABEL: &str = "menubar";

#[cfg(target_os = "macos")]
const TRAY_ID: &str = "menubar";
#[cfg(target_os = "macos")]
const MIN_WIDTH: f64 = 180.0;
#[cfg(target_os = "macos")]
const MAX_WIDTH: f64 = 420.0;
#[cfg(target_os = "macos")]
const DEFAULT_WIDTH: f64 = 210.0;
#[cfg(target_os = "macos")]
const MIN_HEIGHT: f64 = 32.0;
#[cfg(target_os = "macos")]
const MAX_HEIGHT: f64 = 520.0;
#[cfg(target_os = "macos")]
const GAP_BELOW_BAR: f64 = 0.0;
#[cfg(target_os = "macos")]
const SCREEN_MARGIN: f64 = 8.0;

#[cfg(target_os = "macos")]
struct PendingOpen {
    seq: u64,
    mode: &'static str,
    /// Opens even while Tilde is the app in front.
    in_front: bool,
}

#[derive(Default)]
pub struct MenubarState {
    snapshot: Mutex<Option<serde_json::Value>>,
    visible: AtomicBool,
    width: Mutex<f64>,
    height: Mutex<f64>,
    count: AtomicUsize,
    #[cfg(target_os = "macos")]
    open_seq: AtomicU64,
    #[cfg(target_os = "macos")]
    pending_open: Mutex<Option<PendingOpen>>,
}

impl MenubarState {
    pub fn new() -> Self {
        Self {
            snapshot: Mutex::new(None),
            visible: AtomicBool::new(false),
            width: Mutex::new(210.0),
            height: Mutex::new(96.0),
            count: AtomicUsize::new(0),
            #[cfg(target_os = "macos")]
            open_seq: AtomicU64::new(0),
            #[cfg(target_os = "macos")]
            pending_open: Mutex::new(None),
        }
    }

    pub fn snapshot(&self) -> Option<serde_json::Value> {
        self.snapshot.lock().unwrap().clone()
    }

    pub fn set_snapshot(&self, snapshot: serde_json::Value) {
        *self.snapshot.lock().unwrap() = Some(snapshot);
    }

    #[cfg(target_os = "macos")]
    fn current_size(&self) -> (f64, f64) {
        let w = *self.width.lock().unwrap();
        let h = *self.height.lock().unwrap();
        (
            if w >= MIN_WIDTH { w } else { DEFAULT_WIDTH },
            if h >= MIN_HEIGHT { h } else { 96.0 },
        )
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::RefCell;
    use std::ptr::NonNull;
    use std::sync::atomic::Ordering;

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2::{ClassType, MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationOptions, NSBitmapImageRep, NSColor, NSEvent,
        NSEventMask, NSEventType, NSPanel, NSPopUpMenuWindowLevel, NSResponder, NSScreen,
        NSStatusItem, NSWindow, NSWindowAnimationBehavior, NSWindowCollectionBehavior,
        NSWindowStyleMask, NSWorkspace,
    };
    use objc2_foundation::{NSData, NSObject, NSPoint, NSRect, NSSize, NSString};
    use tauri::image::Image;
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
    use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

    use super::{
        DEFAULT_WIDTH, GAP_BELOW_BAR, MAX_HEIGHT, MAX_WIDTH, MIN_HEIGHT, MIN_WIDTH, PendingOpen,
        SCREEN_MARGIN, TRAY_ID, WINDOW_LABEL,
    };
    use crate::AppState;

    const TRAY_PNG: &[u8] = include_bytes!("../icons/tray-template.png");

    // Zero-ivar NSPanel subclass so Tauri's NSWindow can be promoted safely in place.
    define_class!(
        #[unsafe(super(NSPanel, NSWindow, NSResponder, NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "TildeMenubarPanel"]
        struct TildeMenubarPanel;

        impl TildeMenubarPanel {
            #[unsafe(method(canBecomeKeyWindow))]
            fn can_become_key_window(&self) -> bool {
                true
            }

            #[unsafe(method(canBecomeMainWindow))]
            fn can_become_main_window(&self) -> bool {
                false
            }
        }
    );

    thread_local! {
        /// Cached NSStatusItem so main-thread positioning and title updates never touch Tauri's blocking channel helper.
        static STATUS_ITEM: RefCell<Option<Retained<NSStatusItem>>> = const { RefCell::new(None) };
        /// Mouse monitors (other apps' events, and Tilde's own) installed only while the dropdown is on screen.
        static OUTSIDE_MONITORS: RefCell<Vec<Retained<AnyObject>>> = const { RefCell::new(Vec::new()) };
    }

    /// Decodes the embedded 8-bit RGBA template PNG via AppKit so we need no extra image crate.
    pub(super) fn decode_tray_icon() -> Option<Image<'static>> {
        let data = NSData::with_bytes(TRAY_PNG);
        let rep = NSBitmapImageRep::imageRepWithData(&data)?;
        let w = usize::try_from(rep.pixelsWide()).ok()?;
        let h = usize::try_from(rep.pixelsHigh()).ok()?;
        let spp = usize::try_from(rep.samplesPerPixel()).ok()?;
        let bpr = usize::try_from(rep.bytesPerRow()).ok()?;
        let ptr = rep.bitmapData();
        if w == 0 || h == 0 || spp < 4 || ptr.is_null() {
            return None;
        }
        let mut rgba = Vec::with_capacity(w * h * 4);
        unsafe {
            for row in 0..h {
                let row_ptr = ptr.add(row * bpr);
                for col in 0..w {
                    let px = row_ptr.add(col * spp);
                    rgba.push(*px);
                    rgba.push(*px.add(1));
                    rgba.push(*px.add(2));
                    rgba.push(*px.add(3));
                }
            }
        }
        Some(Image::new_owned(rgba, w as u32, h as u32))
    }

    pub fn setup(app: &AppHandle) -> tauri::Result<()> {
        let icon = decode_tray_icon().ok_or_else(|| {
            tauri::Error::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "could not decode tray template icon",
            ))
        })?;
        let tray = TrayIconBuilder::with_id(TRAY_ID)
            .icon(icon)
            .icon_as_template(true)
            .tooltip("Tilde")
            .show_menu_on_left_click(false)
            .on_tray_icon_event(|tray, event| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    toggle(tray.app_handle());
                }
            })
            .build(app)?;

        // Capture the underlying NSStatusItem once from a background task (with_inner_tray_icon
        // dispatches to the main thread and waits, so it must not be called from setup directly).
        let app_handle = app.clone();
        tauri::async_runtime::spawn(async move {
            let _ = tray.with_inner_tray_icon(move |inner| {
                if let Some(item) = inner.ns_status_item() {
                    let count = app_handle
                        .try_state::<AppState>()
                        .map(|s| s.menubar.count.load(Ordering::SeqCst))
                        .unwrap_or(0);
                    let mtm = unsafe { MainThreadMarker::new_unchecked() };
                    if count > 0 {
                        if let Some(button) = item.button(mtm) {
                            button.setTitle(&NSString::from_str(&format!(" {count}")));
                        }
                    }
                    STATUS_ITEM.with(|slot| *slot.borrow_mut() = Some(item));
                }
            });
        });

        let window = WebviewWindowBuilder::new(
            app,
            WINDOW_LABEL,
            WebviewUrl::App("index.html?window=menubar".into()),
        )
        .title("Tilde Menu")
        .inner_size(DEFAULT_WIDTH, 96.0)
        .decorations(false)
        .transparent(true)
        .shadow(true)
        .visible(false)
        .resizable(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .accept_first_mouse(true)
        .build()?;

        configure_panel(&window);
        Ok(())
    }

    fn configure_panel(window: &WebviewWindow) {
        let Ok(raw) = window.ns_window() else { return };
        unsafe {
            let obj = raw as *mut AnyObject;
            let current_cls = objc2::ffi::object_getClass(obj.cast()) as *const AnyClass;
            let panel_cls = TildeMenubarPanel::class() as *const AnyClass;
            if !current_cls.is_null()
                && objc2::ffi::class_getInstanceSize(panel_cls.cast())
                    <= objc2::ffi::class_getInstanceSize(current_cls.cast())
            {
                objc2::ffi::object_setClass(obj.cast(), panel_cls.cast());
            }

            let ns_win = &*(raw as *const NSWindow);
            let mask = ns_win.styleMask() | NSWindowStyleMask::NonactivatingPanel;
            ns_win.setStyleMask(mask);
            ns_win.setHidesOnDeactivate(false);
            ns_win.setMovable(false);
            ns_win.setOpaque(false);
            ns_win.setBackgroundColor(Some(&NSColor::clearColor()));
            ns_win.setHasShadow(true);
            ns_win.setAnimationBehavior(NSWindowAnimationBehavior::None);
            ns_win.setAcceptsMouseMovedEvents(true);
            // The page sets its own cursor. Left on, AppKit's cursor rects put the plain
            // arrow back at every resize, and the hand over a button blinks.
            ns_win.disableCursorRects();
            ns_win.setLevel(NSPopUpMenuWindowLevel);
            ns_win.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary
                    | NSWindowCollectionBehavior::IgnoresCycle
                    | NSWindowCollectionBehavior::Stationary,
            );

            // Configure NSPanel-specific flags if class promotion succeeded.
            let is_panel: bool = msg_send![ns_win, isKindOfClass: NSPanel::class()];
            if is_panel {
                let panel = &*(raw as *const NSPanel);
                panel.setFloatingPanel(true);
                panel.setBecomesKeyOnlyIfNeeded(false);
                // AppKit tells the window server "clicks here don't activate the app" only
                // when a panel is created with the non-activating style. This window got the
                // style afterwards, so say it directly, or a click in the dropdown brings
                // Tilde forward.
                let sel = objc2::sel!(_setPreventsActivation:);
                let responds: bool = msg_send![ns_win, respondsToSelector: sel];
                if responds {
                    let _: () = msg_send![ns_win, _setPreventsActivation: true];
                }
            }
        }
    }

    fn tray_frame_and_screen(mtm: MainThreadMarker) -> Option<(NSRect, Option<Retained<NSScreen>>)> {
        STATUS_ITEM.with(|slot| {
            let item = slot.borrow();
            let item = item.as_ref()?;
            let button = item.button(mtm)?;
            let win = button.window()?;
            Some((win.frame(), win.screen()))
        })
    }

    fn point_in_rect(p: NSPoint, r: NSRect) -> bool {
        p.x >= r.origin.x
            && p.x <= r.origin.x + r.size.width
            && p.y >= r.origin.y
            && p.y <= r.origin.y + r.size.height
    }

    fn screen_for_point(mtm: MainThreadMarker, pt: NSPoint) -> Option<Retained<NSScreen>> {
        let screens = NSScreen::screens(mtm);
        for screen in screens {
            if point_in_rect(pt, screen.frame()) {
                return Some(screen);
            }
        }
        NSScreen::mainScreen(mtm)
    }

    /// Sizes and positions the dropdown beneath the menu bar icon. Returns true
    /// if the window frame actually changed.
    fn position_under_tray(app: &AppHandle, mtm: MainThreadMarker, width: f64, height: f64) -> bool {
        let Some(window) = app.get_webview_window(WINDOW_LABEL) else { return false };
        let Ok(raw) = window.ns_window() else { return false };
        let width = width.clamp(MIN_WIDTH, MAX_WIDTH);
        let height = height.clamp(MIN_HEIGHT, MAX_HEIGHT);

        let (anchor_x, screen) = if let Some((tray_rect, tray_screen)) = tray_frame_and_screen(mtm) {
            let screen = tray_screen.or_else(|| screen_for_point(mtm, tray_rect.origin));
            (tray_rect.origin.x + tray_rect.size.width / 2.0, screen)
        } else {
            let mouse = NSEvent::mouseLocation();
            let screen = screen_for_point(mtm, mouse);
            let vf = screen.as_ref().map(|s| s.visibleFrame()).unwrap_or(NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(1440.0, 900.0),
            ));
            (vf.origin.x + vf.size.width - width / 2.0 - SCREEN_MARGIN, screen)
        };

        let mut x = anchor_x - width / 2.0;
        let mut y = 0.0;

        if let Some(screen) = screen {
            let vf = screen.visibleFrame();
            let min_x = vf.origin.x + SCREEN_MARGIN;
            let max_x = (vf.origin.x + vf.size.width - width - SCREEN_MARGIN).max(min_x);
            x = x.clamp(min_x, max_x).round();

            // Sit flush against the bottom border of the menu bar (where app windows begin).
            let anchor_top = vf.origin.y + vf.size.height - GAP_BELOW_BAR;
            y = (anchor_top - height).max(vf.origin.y + SCREEN_MARGIN).round();
        }

        let frame = NSRect::new(NSPoint::new(x, y), NSSize::new(width, height));
        unsafe {
            let ns_win = &*(raw as *const NSWindow);
            let cur = ns_win.frame();
            let same = (cur.origin.x - frame.origin.x).abs() < 0.5
                && (cur.origin.y - frame.origin.y).abs() < 0.5
                && (cur.size.width - frame.size.width).abs() < 0.5
                && (cur.size.height - frame.size.height).abs() < 0.5;
            if same {
                return false;
            }
            ns_win.setFrame_display(frame, true);
            // The shadow follows the card's shape, which just changed.
            ns_win.invalidateShadow();
            true
        }
    }

    /// Tells the page where the pointer is, as if it had just moved. A resize
    /// puts the plain arrow back, and the page sets its own cursor (the hand
    /// over a button) only on a move, so a still pointer would keep the arrow.
    fn nudge_pointer(app: &AppHandle) {
        let Some(window) = app.get_webview_window(WINDOW_LABEL) else { return };
        let Ok(raw) = window.ns_window() else { return };
        unsafe {
            let ns_win = &*(raw as *const NSWindow);
            if !ns_win.isVisible() {
                return;
            }
            let at = ns_win.mouseLocationOutsideOfEventStream();
            let size = ns_win.frame().size;
            if at.x < 0.0 || at.y < 0.0 || at.x > size.width || at.y > size.height {
                return;
            }
            let uptime = objc2_foundation::NSProcessInfo::processInfo().systemUptime();
            let no_context: *const AnyObject = std::ptr::null();
            let event: Option<Retained<NSEvent>> = msg_send![
                NSEvent::class(),
                mouseEventWithType: NSEventType::MouseMoved,
                location: at,
                modifierFlags: 0usize,
                timestamp: uptime,
                windowNumber: ns_win.windowNumber(),
                context: no_context,
                eventNumber: 0isize,
                clickCount: 0isize,
                pressure: 0.0f32,
            ];
            if let Some(event) = event {
                ns_win.sendEvent(&event);
            }
        }
    }

    fn install_outside_monitor(app: &AppHandle, watch_hover: bool) {
        remove_outside_monitor();
        let mut mask = NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown;
        if watch_hover {
            mask |= NSEventMask::MouseMoved;
        }
        // Each works on its own copy of the handle: closing the dropdown
        // removes the monitors, and with them what their blocks hold.
        let handle = app.clone();
        let elsewhere = RcBlock::new(move |event: NonNull<NSEvent>| {
            on_mouse(&handle.clone(), unsafe { event.as_ref() });
        });
        let handle = app.clone();
        let in_tilde = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            on_mouse(&handle.clone(), unsafe { event.as_ref() });
            event.as_ptr()
        });
        let monitors = [
            NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &elsewhere),
            // The one above doesn't hear Tilde's own windows, which the dropdown may open over.
            unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &in_tilde) },
        ];
        OUTSIDE_MONITORS.with(|slot| *slot.borrow_mut() = monitors.into_iter().flatten().collect());
    }

    /// While the dropdown is on screen: a click outside it closes it, and the pointer over it makes it key.
    fn on_mouse(app: &AppHandle, event: &NSEvent) {
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let loc = NSEvent::mouseLocation();
        if event.r#type() == NSEventType::MouseMoved {
            if let Some(win) = app.get_webview_window(WINDOW_LABEL) {
                if let Ok(raw) = win.ns_window() {
                    let ns_win = unsafe { &*(raw as *const NSWindow) };
                    if !ns_win.isKeyWindow() && point_in_rect(loc, ns_win.frame()) {
                        // Promote to key on hover (without activating Tilde) so cursor & :hover work at once.
                        ns_win.makeKeyAndOrderFront(None);
                    }
                }
            }
            return;
        }
        if let Some(win) = app.get_webview_window(WINDOW_LABEL) {
            if let Ok(raw) = win.ns_window() {
                let frame = unsafe { (&*(raw as *const NSWindow)).frame() };
                if point_in_rect(loc, frame) {
                    return;
                }
            }
        }
        if let Some((tray_rect, _)) = tray_frame_and_screen(mtm) {
            if point_in_rect(loc, tray_rect) {
                return;
            }
        }
        hide_on_main_thread(app, true);
    }

    fn remove_outside_monitor() {
        for monitor in OUTSIDE_MONITORS.with(|slot| std::mem::take(&mut *slot.borrow_mut())) {
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
    }

    fn set_button_highlight(mtm: MainThreadMarker, highlighted: bool) {
        STATUS_ITEM.with(|slot| {
            if let Some(item) = slot.borrow().as_ref() {
                if let Some(button) = item.button(mtm) {
                    button.highlight(highlighted);
                }
            }
        });
    }

    /// Prepares the dropdown to open: when hidden, asks the page to render and
    /// report its exact size first so the window appears at its final size with
    /// no post-open jump. When already visible, notifies the page directly.
    fn request_open_on_main_thread(
        app: &AppHandle,
        mode: &'static str,
        focus_request_id: Option<String>,
        in_front: bool,
    ) {
        let Some(state) = app.try_state::<AppState>() else { return };
        if state.menubar.visible.load(Ordering::SeqCst) {
            let _ = app.emit_to(
                WINDOW_LABEL,
                "menubar:opened",
                serde_json::json!({
                    "mode": mode,
                    "focusRequestId": focus_request_id,
                    "seq": serde_json::Value::Null,
                }),
            );
            return;
        }

        let seq = state.menubar.open_seq.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let mut slot = state.menubar.pending_open.lock().unwrap();
            let effective_mode = match slot.as_ref() {
                Some(prev) if prev.mode == "manual" => "manual",
                _ => mode,
            };
            *slot = Some(PendingOpen {
                seq,
                mode: effective_mode,
                in_front,
            });
        }

        let _ = app.emit_to(
            WINDOW_LABEL,
            "menubar:opened",
            serde_json::json!({
                "mode": mode,
                "focusRequestId": focus_request_id,
                "seq": seq,
            }),
        );

        // Fallback if the webview is still booting and misses the first event.
        let app_handle = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(150));
            let inner = app_handle.clone();
            let _ = app_handle.run_on_main_thread(move || {
                reveal_if_pending(&inner, seq, None);
            });
        });
    }

    fn reveal_if_pending(app: &AppHandle, seq: u64, size: Option<(f64, f64)>) {
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let Some(state) = app.try_state::<AppState>() else { return };
        let PendingOpen { mode, in_front, .. } = {
            let mut slot = state.menubar.pending_open.lock().unwrap();
            match slot.as_ref() {
                Some(pending) if pending.seq == seq => slot.take().unwrap(),
                _ => return,
            }
        };

        // Re-check activation for auto-pop in case Tilde came forward mid-prepare.
        if mode == "auto" && !in_front && NSApplication::sharedApplication(mtm).isActive() {
            return;
        }

        if let Some((w, h)) = size {
            if w >= MIN_WIDTH && h >= MIN_HEIGHT {
                *state.menubar.width.lock().unwrap() = w.clamp(MIN_WIDTH, MAX_WIDTH);
                *state.menubar.height.lock().unwrap() = h.clamp(MIN_HEIGHT, MAX_HEIGHT);
            }
        }

        let Some(window) = app.get_webview_window(WINDOW_LABEL) else { return };
        let Ok(raw) = window.ns_window() else { return };

        let (width, height) = state.menubar.current_size();
        position_under_tray(app, mtm, width, height);

        unsafe {
            let ns_win = &*(raw as *const NSWindow);
            if mode == "manual" {
                // NonactivatingPanel lets the dropdown take key focus (for hover, cursor, Escape)
                // without activating Tilde or raising the main window.
                ns_win.makeKeyAndOrderFront(None);
            } else {
                ns_win.orderFrontRegardless();
            }
        }
        state.menubar.visible.store(true, Ordering::SeqCst);
        set_button_highlight(mtm, true);
        install_outside_monitor(app, mode == "auto");
    }

    /// `hand_back`: the user is done in the dropdown and stays in the app they were in.
    /// Ordering the key window out makes AppKit pass the keyboard to Tilde's main window,
    /// so the app in front is given it back. Off when the dropdown closes to open Tilde.
    fn hide_on_main_thread(app: &AppHandle, hand_back: bool) {
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        remove_outside_monitor();
        set_button_highlight(mtm, false);
        let Some(state) = app.try_state::<AppState>() else { return };
        // Cancel any in-flight open so a late reply never pops the window back up.
        state.menubar.open_seq.fetch_add(1, Ordering::SeqCst);
        *state.menubar.pending_open.lock().unwrap() = None;
        let was_visible = state.menubar.visible.swap(false, Ordering::SeqCst);
        if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
            if let Ok(raw) = window.ns_window() {
                unsafe {
                    let ns_win = &*(raw as *const NSWindow);
                    let in_front = if hand_back
                        && ns_win.isKeyWindow()
                        && !NSApplication::sharedApplication(mtm).isActive()
                    {
                        NSWorkspace::sharedWorkspace().frontmostApplication()
                    } else {
                        None
                    };
                    ns_win.orderOut(None);
                    if let Some(other) = in_front {
                        let pid: i32 = msg_send![&*other, processIdentifier];
                        if pid as u32 != std::process::id() {
                            other.activateWithOptions(NSApplicationActivationOptions(0));
                        }
                    }
                }
            }
        }
        if was_visible {
            let _ = app.emit_to(WINDOW_LABEL, "menubar:closed", ());
        }
    }

    pub fn toggle(app: &AppHandle) {
        let app_handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            let is_open = app_handle
                .try_state::<AppState>()
                .map(|s| {
                    s.menubar.visible.load(Ordering::SeqCst)
                        || s.menubar.pending_open.lock().unwrap().is_some()
                })
                .unwrap_or(false);
            if is_open {
                hide_on_main_thread(&app_handle, true);
            } else {
                request_open_on_main_thread(&app_handle, "manual", None, true);
            }
        });
    }

    pub fn pop(app: &AppHandle, request_id: String, in_front: bool) {
        let app_handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            let mtm = unsafe { MainThreadMarker::new_unchecked() };
            if !in_front && NSApplication::sharedApplication(mtm).isActive() {
                return;
            }
            request_open_on_main_thread(&app_handle, "auto", Some(request_id), in_front);
        });
    }

    pub fn show(app: &AppHandle, seq: u64, width: f64, height: f64) {
        let app_handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            reveal_if_pending(&app_handle, seq, Some((width, height)));
        });
    }

    pub fn hide(app: &AppHandle) {
        let app_handle = app.clone();
        let _ = app.run_on_main_thread(move || hide_on_main_thread(&app_handle, true));
    }

    pub fn set_count(app: &AppHandle, count: usize) {
        let title = if count > 0 { format!(" {count}") } else { String::new() };
        let _ = app.run_on_main_thread(move || {
            let mtm = unsafe { MainThreadMarker::new_unchecked() };
            STATUS_ITEM.with(|slot| {
                if let Some(item) = slot.borrow().as_ref() {
                    if let Some(button) = item.button(mtm) {
                        button.setTitle(&NSString::from_str(&title));
                    }
                }
            });
        });
    }

    pub fn resize(app: &AppHandle, width: f64, height: f64) {
        let clamped_w = width.clamp(MIN_WIDTH, MAX_WIDTH);
        let clamped_h = height.clamp(MIN_HEIGHT, MAX_HEIGHT);
        if let Some(state) = app.try_state::<AppState>() {
            *state.menubar.width.lock().unwrap() = clamped_w;
            *state.menubar.height.lock().unwrap() = clamped_h;
        }
        let app_handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            let mtm = unsafe { MainThreadMarker::new_unchecked() };
            let changed = position_under_tray(&app_handle, mtm, clamped_w, clamped_h);
            let is_visible = app_handle
                .try_state::<AppState>()
                .map(|s| s.menubar.visible.load(Ordering::SeqCst))
                .unwrap_or(false);
            if changed && is_visible {
                nudge_pointer(&app_handle);
                // Once more when the page has drawn at its new size.
                let inner = app_handle.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(120));
                    let inner2 = inner.clone();
                    let _ = inner.run_on_main_thread(move || nudge_pointer(&inner2));
                });
            }
        });
    }

    pub fn activate_main(app: &AppHandle) {
        let app_handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            hide_on_main_thread(&app_handle, false);
            let mtm = unsafe { MainThreadMarker::new_unchecked() };
            #[allow(deprecated)]
            NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
            if let Some(main) = app_handle.get_webview_window("main") {
                let _ = main.unminimize();
                let _ = main.show();
                let _ = main.set_focus();
            }
        });
    }
}

pub fn setup(app: &AppHandle) -> tauri::Result<()> {
    #[cfg(target_os = "macos")]
    {
        macos::setup(app)?;
    }
    #[cfg(not(target_os = "macos"))]
    let _ = app;
    Ok(())
}

pub fn hide(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    macos::hide(app);
    #[cfg(not(target_os = "macos"))]
    let _ = app;
}

pub fn sync(app: &AppHandle, state: &MenubarState, snapshot: serde_json::Value, count: usize) {
    state.set_snapshot(snapshot.clone());
    state.count.store(count, Ordering::SeqCst);
    #[cfg(target_os = "macos")]
    {
        macos::set_count(app, count);
        let _ = app.emit_to(WINDOW_LABEL, "menubar:state", snapshot);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (app, count);
}

/// Drops the card down for a new ask. `in_front`: even while Tilde is the app in front.
pub fn pop(app: &AppHandle, request_id: String, in_front: bool) {
    #[cfg(target_os = "macos")]
    macos::pop(app, request_id, in_front);
    #[cfg(not(target_os = "macos"))]
    let _ = (app, request_id, in_front);
}

pub fn show(app: &AppHandle, seq: u64, width: f64, height: f64) {
    #[cfg(target_os = "macos")]
    macos::show(app, seq, width, height);
    #[cfg(not(target_os = "macos"))]
    let _ = (app, seq, width, height);
}

pub fn resize(app: &AppHandle, width: f64, height: f64) {
    #[cfg(target_os = "macos")]
    macos::resize(app, width, height);
    #[cfg(not(target_os = "macos"))]
    let _ = (app, width, height);
}

pub fn action(app: &AppHandle, action: serde_json::Value) {
    #[cfg(target_os = "macos")]
    {
        let should_activate = matches!(
            action.get("kind").and_then(|v| v.as_str()),
            Some("open_chat" | "open_plan" | "open_doc" | "open_image" | "open_tilde")
        );
        let _ = app.emit_to("main", "menubar:action", action);
        if should_activate {
            macos::activate_main(app);
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (app, action);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_stores_and_replaces_snapshot() {
        let state = MenubarState::new();
        assert_eq!(state.snapshot(), None);
        let snap = serde_json::json!({ "items": [], "paused": false });
        state.set_snapshot(snap.clone());
        assert_eq!(state.snapshot(), Some(snap));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn tray_template_icon_decodes_at_expected_size() {
        let icon = macos::decode_tray_icon().expect("embedded tray PNG decodes");
        assert_eq!(icon.width(), 42);
        assert_eq!(icon.height(), 36);
        assert_eq!(icon.rgba().len(), 42 * 36 * 4);
        // Template glyph has opaque black pixels and transparent background pixels.
        let alpha_pixels = icon.rgba().chunks_exact(4).filter(|px| px[3] > 0).count();
        let clear_pixels = icon.rgba().chunks_exact(4).filter(|px| px[3] == 0).count();
        assert!(alpha_pixels > 0);
        assert!(clear_pixels > 0);
    }
}
