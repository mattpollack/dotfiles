//! What genie asks of macOS: the app behind it, the text selected there,
//! notifications, the menu bar, and opening things without running them.

use std::{cell::RefCell, ffi::c_void, os::unix::fs::PermissionsExt, path::Path};

use objc2::{
    ClassType, class, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObject},
    sel,
};
use objc2_foundation::NSString;

use crate::{host, panel};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FrontApp {
    pub name: String,
    pub bundle: String,
    pub pid: i32,
}

/// The active app, unless that is genie itself. Main thread only.
pub fn front_app() -> Option<FrontApp> {
    // SAFETY: documented NSWorkspace and NSRunningApplication accessors.
    unsafe {
        let workspace: Retained<AnyObject> = msg_send![class!(NSWorkspace), sharedWorkspace];
        let app: Option<Retained<AnyObject>> = msg_send![&workspace, frontmostApplication];
        let app = app?;
        let pid: i32 = msg_send![&app, processIdentifier];
        if pid == std::process::id() as i32 {
            return None;
        }
        let name: Option<Retained<NSString>> = msg_send![&app, localizedName];
        let bundle: Option<Retained<NSString>> = msg_send![&app, bundleIdentifier];
        let text = |s: Option<Retained<NSString>>| s.map(|s| s.to_string()).unwrap_or_default();
        Some(FrontApp { name: text(name), bundle: text(bundle), pid })
    }
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementCreateApplication(pid: i32) -> *const c_void;
    fn AXUIElementSetMessagingTimeout(element: *const c_void, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(
        element: *const c_void,
        attribute: *const c_void,
        value: *mut *const c_void,
    ) -> i32;
    fn CFRelease(value: *const c_void);
    fn CFGetTypeID(value: *const c_void) -> usize;
    fn CFStringGetTypeID() -> usize;
}

/// The text selected in another app, if macOS lets us see it. Never asks for
/// permission. Blocks for up to half a second, so call it off the main thread.
pub fn selected_text(pid: i32) -> Option<String> {
    // SAFETY: values follow the Create/Copy rule and are released once; the
    // string is only read after checking its type. CFString is an NSString.
    unsafe {
        if !AXIsProcessTrusted() {
            return None;
        }
        let copy = |element: *const c_void, name: &str| {
            let name = NSString::from_str(name);
            let mut value = std::ptr::null();
            let name: *const NSString = &*name;
            let status = AXUIElementCopyAttributeValue(element, name.cast(), &mut value);
            (status == 0 && !value.is_null()).then_some(value)
        };
        let app = AXUIElementCreateApplication(pid);
        if app.is_null() {
            return None;
        }
        AXUIElementSetMessagingTimeout(app, 0.25);
        let focused = copy(app, "AXFocusedUIElement");
        CFRelease(app);
        let focused = focused?;
        AXUIElementSetMessagingTimeout(focused, 0.25);
        let value = copy(focused, "AXSelectedText");
        CFRelease(focused);
        let value = value?;
        let text = (CFGetTypeID(value) == CFStringGetTypeID())
            .then(|| (*value.cast::<NSString>()).to_string());
        CFRelease(value);
        text.filter(|t| !t.trim().is_empty())
    }
}

pub fn reduce_motion() -> bool {
    // SAFETY: a documented NSWorkspace property.
    unsafe {
        let workspace: Retained<AnyObject> = msg_send![class!(NSWorkspace), sharedWorkspace];
        msg_send![&workspace, accessibilityDisplayShouldReduceMotion]
    }
}

fn open_with(args: &[&str]) {
    if cfg!(test) {
        return;
    }
    let mut command = smol::process::Command::new("/usr/bin/open");
    command.args(args);
    smol::spawn(async move { command.status().await }).detach();
}

pub fn open(target: &str) {
    open_with(&[target]);
}

pub fn reveal(path: &str) {
    open_with(&["-R", path]);
}

/// Whether opening this would run it. Any extension can supply a file item
/// with any title, so these are shown in Finder instead.
fn would_run(path: &Path) -> bool {
    const RUNS: &[&str] = &[
        "app", "command", "tool", "terminal", "workflow", "action", "scpt", "scptd", "applescript",
        "pkg", "mpkg", "dmg", "jar", "prefpane", "shortcut", "fileloc", "inetloc", "webloc",
    ];
    let risky = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| RUNS.contains(&e.to_lowercase().as_str()));
    risky
        || std::fs::metadata(path)
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

pub fn open_file(path: &str) {
    // Resolve links first: what matters is where they lead.
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.into());
    let installed = real.to_str().is_some_and(host::may_open);
    if !path.starts_with('/') || (!installed && would_run(&real)) {
        reveal(path);
    } else {
        open(path);
    }
}

pub fn notify(title: &str, text: &str) {
    if cfg!(test) {
        return;
    }
    // Passed as arguments, so nothing in them is read as AppleScript.
    let mut command = smol::process::Command::new("/usr/bin/osascript");
    command
        .args(["-e", "on run argv", "-e"])
        .arg("display notification (item 2 of argv) with title (item 1 of argv)")
        .args(["-e", "end run", "--", title, text]);
    smol::spawn(async move { command.status().await }).detach();
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements.
    #[unsafe(super(NSObject))]
    #[name = "GenieStatusTarget"]
    struct StatusTarget;

    impl StatusTarget {
        #[unsafe(method(clicked:))]
        fn clicked(&self, _sender: *mut AnyObject) {
            panel::toggle();
        }
    }
);

struct StatusItem {
    item: Retained<AnyObject>,
    _target: Retained<StatusTarget>,
    text: String,
}

thread_local! {
    static STATUS: RefCell<Option<StatusItem>> = const { RefCell::new(None) };
}

/// Show `text` in the menu bar, or nothing. Clicking it toggles genie.
pub fn set_menu_bar(text: Option<String>) {
    STATUS.with_borrow_mut(|status| {
        if status.as_ref().map(|s| &s.text) == text.as_ref() {
            return;
        }
        // SAFETY: documented NSStatusBar calls, on the main thread. The button
        // does not retain its target, so we keep it beside the item.
        unsafe {
            let bar: Retained<AnyObject> = msg_send![class!(NSStatusBar), systemStatusBar];
            let Some(text) = text else {
                if let Some(old) = status.take() {
                    let _: () = msg_send![&bar, removeStatusItem: &*old.item];
                }
                return;
            };
            let current = status.get_or_insert_with(|| {
                let item: Retained<AnyObject> = msg_send![&bar, statusItemWithLength: -1.0f64];
                let target: Retained<StatusTarget> = msg_send![StatusTarget::class(), new];
                let button: Option<Retained<AnyObject>> = msg_send![&item, button];
                if let Some(button) = button {
                    let _: () = msg_send![&button, setTarget: &*target];
                    let _: () = msg_send![&button, setAction: sel!(clicked:)];
                }
                StatusItem { item, _target: target, text: String::new() }
            });
            let button: Option<Retained<AnyObject>> = msg_send![&current.item, button];
            if let Some(button) = button {
                let _: () = msg_send![&button, setTitle: &*NSString::from_str(&text)];
            }
            current.text = text;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_that_would_run_are_recognised() {
        let dir = std::env::temp_dir().join(format!("genie-open-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str, mode: u32| {
            let path = dir.join(name);
            std::fs::write(&path, "x").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            path
        };
        assert!(!would_run(&file("notes.md", 0o644)));
        assert!(would_run(&file("notes", 0o755)));
        assert!(would_run(&file("a.command", 0o644)) && would_run(&file("B.PKG", 0o644)));
        assert!(!would_run(&dir), "folders open normally");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
