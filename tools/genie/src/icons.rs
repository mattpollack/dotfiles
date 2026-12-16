//! The icons macOS shows for apps, files and folders, as images gpui can draw.

use std::{cell::RefCell, collections::HashMap, ffi::c_void, path::Path, sync::Arc};

use gpui::{Image, ImageFormat};
use objc2::{
    class, msg_send,
    rc::{Allocated, Retained, autoreleasepool},
    runtime::AnyObject,
};
use objc2::encode::{Encoding, RefEncode};
use objc2_foundation::{NSData, NSDictionary, NSPoint, NSRect, NSSize, NSString};

/// Beyond this many, start over rather than grow for as long as genie runs.
const CACHE: usize = 1_000;
const PNG: usize = 4; // NSBitmapImageFileTypePNG

thread_local! {
    static ICONS: RefCell<HashMap<(String, u32), Option<Arc<Image>>>> = RefCell::default();
}

#[repr(C)]
struct CGImage(c_void);

// SAFETY: matches the encoding AppKit declares for CGImageRef.
unsafe impl RefEncode for CGImage {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("CGImage", &[]));
}

/// Ordinary files of one type share an icon; apps, folders and files without
/// an extension each have their own.
fn key(path: &str) -> String {
    let p = Path::new(path);
    match p.extension().and_then(|e| e.to_str()) {
        Some(ext) if !p.is_dir() => format!(".{}", ext.to_lowercase()),
        _ => path.to_string(),
    }
}

/// The icon for `path`, for drawing at `points` on a retina display. Call on
/// the main thread; only what is on screen should ask.
pub fn for_file(path: &str, points: f32) -> Option<Arc<Image>> {
    let pixels = if points <= 32. { 64 } else { 256 };
    let key = (key(path), pixels);
    if let Some(hit) = ICONS.with_borrow(|c| c.get(&key).cloned()) {
        return hit;
    }
    let icon = load(path, pixels).map(|b| Arc::new(Image::from_bytes(ImageFormat::Png, b)));
    ICONS.with_borrow_mut(|cache| {
        if cache.len() >= CACHE {
            cache.clear();
        }
        cache.insert(key, icon.clone());
    });
    icon
}

fn load(path: &str, pixels: u32) -> Option<Vec<u8>> {
    // SAFETY: plain AppKit calls with the argument and return types they
    // declare. The CGImage is only used while the NSImage that owns it lives.
    autoreleasepool(|_| unsafe {
        let workspace: Retained<AnyObject> = msg_send![class!(NSWorkspace), sharedWorkspace];
        let image: Option<Retained<AnyObject>> =
            msg_send![&workspace, iconForFile: &*NSString::from_str(path)];
        let image = image?;
        let side = pixels as f64;
        let mut rect = NSRect::new(NSPoint::new(0., 0.), NSSize::new(side, side));
        let nil: *const AnyObject = std::ptr::null();
        let bitmap: *mut CGImage = msg_send![
            &image,
            CGImageForProposedRect: &mut rect as *mut NSRect,
            context: nil,
            hints: nil
        ];
        if bitmap.is_null() {
            return None;
        }
        let rep: Allocated<AnyObject> = msg_send![class!(NSBitmapImageRep), alloc];
        let rep: Option<Retained<AnyObject>> = msg_send![rep, initWithCGImage: bitmap];
        let options = NSDictionary::<NSString, AnyObject>::new();
        let data: Option<Retained<NSData>> =
            msg_send![&rep?, representationUsingType: PNG, properties: &*options];
        Some(data?.to_vec())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_icons_quickly_and_shares_them_by_type() {
        let size = |png: &[u8]| {
            assert_eq!(&png[1..4], b"PNG");
            u32::from_be_bytes(png[16..20].try_into().unwrap())
        };
        let calculator = "/System/Applications/Calculator.app";
        let small = for_file(calculator, 20.).unwrap();
        assert!((32..=128).contains(&size(&small.bytes)), "{}", size(&small.bytes));
        assert!(size(&for_file(calculator, 64.).unwrap().bytes) >= 128);

        let started = std::time::Instant::now();
        for app in ["Calendar", "Preview", "Notes", "Music", "Maps", "Mail", "Photos", "Contacts"] {
            let icon = for_file(&format!("/System/Applications/{app}.app"), 20.).unwrap();
            assert_ne!(icon.bytes, small.bytes, "{app}");
        }
        println!("8 new icons: {:?}", started.elapsed());

        assert_eq!(key("/a/b.MD"), key("/c/d.md"));
        assert_ne!(key("/a/b.md"), key("/a/b.rs"));
        assert_ne!(key(calculator), key("/System/Applications/Mail.app"));
        assert!(for_file("/no/such/file.txt", 20.).is_some(), "falls back to a generic icon");
    }
}
