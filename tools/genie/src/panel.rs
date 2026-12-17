//! Shows and hides the window itself, not the app. It is a non-activating
//! panel, so it can take the keyboard while another app stays active, and
//! that app has focus again the moment the panel goes. (Hiding and activating
//! the whole app can leave it active but still hidden, with no way back.)
//!
//! AppKit calls back into gpui from these, so never call them while gpui is
//! borrowed: go through `cx.spawn`, as `hide_soon` does.

use std::{cell::Cell, time::Duration};

use gpui::{App, Window, px, size};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2::{class, msg_send, runtime::AnyObject};
use crate::layout::{Rect, Screen};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

thread_local! {
    /// The one window, which lives as long as the app. Null in tests.
    static PANEL: Cell<*mut AnyObject> = const { Cell::new(std::ptr::null_mut()) };
}

/// Remember the window. Call once, on the main thread.
pub fn attach(window: &Window) {
    if let Ok(handle) = HasWindowHandle::window_handle(window)
        && let RawWindowHandle::AppKit(handle) = handle.as_raw()
    {
        let view = handle.ns_view.as_ptr() as *mut AnyObject;
        // SAFETY: gpui hands out its live NSView, and we are on the main thread.
        PANEL.set(unsafe { msg_send![view, window] });
    }
}

fn with_panel(f: impl FnOnce(&AnyObject, &AnyObject)) {
    // SAFETY: the window is never closed, and thread-locals keep this on the
    // main thread, where `attach` ran.
    unsafe {
        if let Some(panel) = PANEL.get().as_ref() {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            f(panel, &*app);
        }
    }
}

pub fn show() {
    with_panel(|panel, app| unsafe {
        let hidden: bool = msg_send![app, isHidden];
        if hidden {
            let _: () = msg_send![app, unhideWithoutActivation];
        }
        let nil: *const AnyObject = std::ptr::null();
        let _: () = msg_send![panel, makeKeyAndOrderFront: nil];
    });
}

pub fn hide() {
    with_panel(|panel, app| unsafe {
        let nil: *const AnyObject = std::ptr::null();
        let _: () = msg_send![panel, orderOut: nil];
        // Only when opened from the Dock: hand focus back to the last app.
        let active: bool = msg_send![app, isActive];
        if active {
            let _: () = msg_send![app, hide: nil];
        }
    });
}

/// Goes by visibility, which changes at once. Keyboard focus arrives a moment
/// after `show`, so a quick second press would not see it yet.
pub fn toggle() {
    if is_visible() { hide() } else { show() }
}

pub fn is_visible() -> bool {
    let mut visible = false;
    with_panel(|panel, _| visible = unsafe { msg_send![panel, isVisible] });
    visible
}

fn has_keyboard() -> bool {
    let mut key = false;
    with_panel(|panel, _| key = unsafe { msg_send![panel, isKeyWindow] });
    key
}

/// For a floating window: take clicks without taking the keyboard, which would
/// make the panel think the person had left.
pub fn keep_keyboard_elsewhere(window: &Window) {
    if let Ok(handle) = HasWindowHandle::window_handle(window)
        && let RawWindowHandle::AppKit(handle) = handle.as_raw()
    {
        let view = handle.ns_view.as_ptr() as *mut AnyObject;
        // SAFETY: gpui's live NSView; pop-up windows are NSPanels.
        unsafe {
            let window: *mut AnyObject = msg_send![view, window];
            if let Some(window) = window.as_ref() {
                let _: () = msg_send![window, setBecomesKeyOnlyIfNeeded: true];
                let _: () = msg_send![window, setMovableByWindowBackground: true];
            }
        }
    }
}

/// The screen the window is on, or a plausible one in tests.
pub fn screen() -> Screen {
    let plain = Rect { x: 0., y: 0., width: 1440., height: 900. };
    let mut found = Screen { frame: plain, visible: plain };
    let rect = |r: NSRect| Rect {
        x: r.origin.x as f32,
        y: r.origin.y as f32,
        width: r.size.width as f32,
        height: r.size.height as f32,
    };
    with_panel(|panel, _| unsafe {
        let mut screen: *const AnyObject = msg_send![panel, screen];
        if screen.is_null() {
            screen = msg_send![class!(NSScreen), mainScreen]; // it is hidden
        }
        if let Some(screen) = screen.as_ref() {
            let (frame, visible): (NSRect, NSRect) = (msg_send![screen, frame], msg_send![screen, visibleFrame]);
            found = Screen { frame: rect(frame), visible: rect(visible) };
        }
    });
    found
}

/// Where the window is, if it can be seen.
pub fn frame() -> Option<Rect> {
    let mut found = None;
    with_panel(|panel, _| unsafe {
        let visible: bool = msg_send![panel, isVisible];
        let frame: NSRect = msg_send![panel, frame];
        found = visible.then_some(Rect {
            x: frame.origin.x as f32,
            y: frame.origin.y as f32,
            width: frame.size.width as f32,
            height: frame.size.height as f32,
        });
    });
    found
}

/// Move and resize the window in one step.
pub fn place(to: Rect, window: &mut Window, cx: &App) {
    if PANEL.get().is_null() {
        return window.resize(size(px(to.width), px(to.height)));
    }
    cx.spawn(async move |_| {
        with_panel(|panel, _| unsafe {
            let frame = NSRect::new(
                NSPoint::new(to.x.into(), to.y.into()),
                NSSize::new(to.width.into(), to.height.into()),
            );
            let _: () = msg_send![panel, setFrame: frame, display: true];
        })
    })
    .detach();
}

pub fn hide_soon(cx: &App) {
    cx.spawn(async |_| hide()).detach();
}

/// Focus went elsewhere. Wait a moment before acting on it, in case the panel
/// was just brought back and its focus is still on the way.
pub fn hide_if_unfocused(cx: &App) {
    cx.spawn(async |cx| {
        cx.background_executor().timer(Duration::from_millis(120)).await;
        if !has_keyboard() {
            hide()
        }
    })
    .detach();
}
