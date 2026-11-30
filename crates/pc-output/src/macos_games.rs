//! Apple's per-game controller compatibility mode (macOS 14+).
//!
//! macOS can present any supported controller to a chosen game as an
//! Xbox 360 controller: gamecontrollerd publishes a synthetic HID device
//! (`AppleGCSyntheticDevice`, Microsoft 045E:028E) for that game. It is the
//! "Increase controller compatibility" switch of System Settings › Game
//! Controllers, and needs no entitlement or driver.
//!
//! The settings file must not be edited directly (gamecontrollerd(8)), so
//! this module drives the same API System Settings uses:
//! `GCSPreferencesStoreWrapper` (`GameControllerSettingsUI`) with `GCSGame`
//! objects (`GameControllerSettings`), through the Objective-C runtime.

use std::ffi::{c_char, c_void, CStr, CString};
use std::path::Path;
use std::sync::OnceLock;

type Id = *mut c_void;
type Sel = *mut c_void;

#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> Sel;
    fn objc_msgSend();
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFStringCreateWithCString(alloc: *const c_void, s: *const c_char, encoding: u32) -> *const c_void;
    fn CFDictionaryCreateMutable(alloc: *const c_void, capacity: isize, k: *const c_void, v: *const c_void) -> Id;
    fn CFDictionarySetValue(d: Id, key: Id, value: Id);
    fn CFRelease(cf: *const c_void);
    fn CFRunLoopRunInMode(mode: *const c_void, seconds: f64, return_after_source: bool) -> i32;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    static kCFRunLoopDefaultMode: *const c_void;
}

#[link(name = "Foundation", kind = "framework")]
extern "C" {}

extern "C" {
    fn dlopen(path: *const c_char, mode: i32) -> *mut c_void;
}

/// Compatibility mode value for Xbox 360 (`GCSCompatibilityModeXbox360`).
const MODE_XBOX360: &str = "xbox360";
const MODE_DISABLED: &str = "disabled";

/// A game with its compatibility setting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Game {
    pub bundle_id: String,
    pub title: String,
    /// The game sees every known controller as an Xbox 360 controller.
    pub xbox360: bool,
}

/// An installed application that can be configured.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    pub bundle_id: String,
    pub name: String,
}

fn frameworks_loaded() -> bool {
    static LOADED: OnceLock<bool> = OnceLock::new();
    *LOADED.get_or_init(|| unsafe {
        let paths = [
            c"/System/Library/Frameworks/GameController.framework/GameController",
            c"/System/Library/PrivateFrameworks/GameControllerSettings.framework/GameControllerSettings",
            c"/System/Library/PrivateFrameworks/GameControllerSettingsUI.framework/GameControllerSettingsUI",
        ];
        paths.iter().all(|p| !dlopen(p.as_ptr(), 2).is_null())
            && !objc_getClass(c"GCSPreferencesStoreWrapper".as_ptr()).is_null()
            && !objc_getClass(c"GCSGame".as_ptr()).is_null()
    })
}

/// Whether this macOS offers the compatibility mode API.
pub fn available() -> bool {
    frameworks_loaded()
}

unsafe fn sel(name: &CStr) -> Sel {
    unsafe { sel_registerName(name.as_ptr()) }
}

macro_rules! msg {
    ($ret:ty; $obj:expr, $sel:expr $(, $arg:expr => $t:ty)*) => {{
        let f: unsafe extern "C" fn(Id, Sel $(, $t)*) -> $ret =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        f($obj, sel($sel) $(, $arg)*)
    }};
}

unsafe fn nsstring(s: &str) -> Id {
    let c = CString::new(s.replace('\0', "")).unwrap_or_default();
    unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), 0x0800_0100) as Id }
}

unsafe fn to_string(s: Id) -> String {
    if s.is_null() {
        return String::new();
    }
    let p = unsafe { msg!(*const c_char; s, c"UTF8String") };
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

/// Items of an `NSArray`.
unsafe fn array(a: Id) -> Vec<Id> {
    if a.is_null() {
        return Vec::new();
    }
    let n = unsafe { msg!(usize; a, c"count") };
    (0..n).map(|i| unsafe { msg!(Id; a, c"objectAtIndex:", i => usize) }).collect()
}

/// Key/value pairs of an `NSDictionary` with string values.
unsafe fn dict_strings(d: Id) -> Vec<(String, String)> {
    if d.is_null() {
        return Vec::new();
    }
    let keys = unsafe { array(msg!(Id; d, c"allKeys")) };
    keys.into_iter()
        .map(|k| unsafe {
            let v = msg!(Id; d, c"objectForKey:", k => Id);
            (to_string(k), to_string(msg!(Id; v, c"description")))
        })
        .collect()
}

/// Run work against a fresh store on the calling thread.
///
/// Apple's store saves through the **main** run loop: changes made with
/// [`set_xbox360`] must be made on the main thread (the UI thread), and are
/// on disk shortly after control returns to the run loop (see [`pump`]).
fn with_store<T>(f: impl FnOnce(Id) -> T) -> std::io::Result<T> {
    if !frameworks_loaded() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "controller compatibility mode needs macOS 14 or newer",
        ));
    }
    unsafe {
        let pool = msg!(Id; msg!(Id; objc_getClass(c"NSAutoreleasePool".as_ptr()), c"alloc"), c"init");
        let store = msg!(Id; msg!(Id; objc_getClass(c"GCSPreferencesStoreWrapper".as_ptr()), c"alloc"), c"init");
        let out = f(store);
        msg!((); store, c"release");
        msg!((); pool, c"drain");
        Ok(out)
    }
}

/// Run the current thread's run loop for `seconds` so pending saves finish
/// (for command-line use and tests on the main thread; the UI's run loop
/// does this by itself).
pub fn pump(seconds: f64) {
    unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, seconds, false) };
}

/// Persistent identifiers of the controllers macOS knows.
pub fn controllers() -> std::io::Result<Vec<String>> {
    with_store(|store| unsafe {
        array(msg!(Id; store, c"allControllers"))
            .into_iter()
            .map(|c| to_string(msg!(Id; c, c"persistentIdentifier")))
            .filter(|s| !s.is_empty())
            .collect()
    })
}

/// Games with their own controller settings (the default entry excluded).
pub fn games() -> std::io::Result<Vec<Game>> {
    with_store(|store| unsafe {
        let mut out: Vec<Game> = array(msg!(Id; store, c"games"))
            .into_iter()
            .filter(|g| !msg!(bool; *g, c"isDefaultGame"))
            .map(|g| {
                let modes = dict_strings(msg!(Id; g, c"controllerToCompatibilityModeMappings"));
                Game {
                    bundle_id: to_string(msg!(Id; g, c"bundleIdentifier")),
                    title: to_string(msg!(Id; g, c"title")),
                    xbox360: modes.iter().any(|(_, m)| m == MODE_XBOX360),
                }
            })
            .collect();
        out.sort_by_key(|g| g.title.to_lowercase());
        out
    })
}

/// Turn Xbox 360 mode on or off for `bundle_id`, for every known controller.
/// Call on the main thread; the change is saved when the run loop next runs.
pub fn set_xbox360(bundle_id: &str, title: &str, on: bool) -> std::io::Result<()> {
    let (bundle_id, title) = (bundle_id.to_string(), title.to_string());
    let saved = with_store(move |store| unsafe {
        let ids: Vec<Id> = array(msg!(Id; store, c"allControllers"))
            .into_iter()
            .map(|c| msg!(Id; c, c"persistentIdentifier"))
            .filter(|s| !s.is_null())
            .collect();
        if ids.is_empty() {
            return Err("connect the controller once so macOS knows it, then try again".to_string());
        }
        let bundle = nsstring(&bundle_id);
        let existing = msg!(Id; store, c"gameWithBundleIdentifier:", bundle => Id);
        // Keep the game's other settings (profiles, shortcut permissions).
        let modes = CFDictionaryCreateMutable(
            std::ptr::null(),
            0,
            &kCFTypeDictionaryKeyCallBacks as *const c_void,
            &kCFTypeDictionaryValueCallBacks as *const c_void,
        );
        if !existing.is_null() {
            let old = msg!(Id; existing, c"controllerToCompatibilityModeMappings");
            for k in array(if old.is_null() { std::ptr::null_mut() } else { msg!(Id; old, c"allKeys") }) {
                CFDictionarySetValue(modes, k, msg!(Id; old, c"objectForKey:", k => Id));
            }
        }
        let mode = nsstring(if on { MODE_XBOX360 } else { MODE_DISABLED });
        for id in &ids {
            CFDictionarySetValue(modes, *id, mode);
        }
        let profiles = if existing.is_null() {
            msg!(Id; objc_getClass(c"NSDictionary".as_ptr()), c"dictionary")
        } else {
            msg!(Id; existing, c"controllerToProfileMappings")
        };
        let grants = if existing.is_null() { 0 } else { msg!(isize; existing, c"controllerShortcutGrants") };
        let title_s = nsstring(&title);
        let game = msg!(Id; msg!(Id; objc_getClass(c"GCSGame".as_ptr()), c"alloc"),
            c"initWithBundleIdentifier:title:controllerToProfileMappings:controllerToCompatibilityModeMappings:controllerShortcutGrants:",
            bundle => Id, title_s => Id, profiles => Id, modes => Id, grants => isize);
        if existing.is_null() {
            msg!((); store, c"addGame:saveToDisk:", game => Id, true => bool);
        } else {
            msg!((); store, c"updateGameFrom:to:saveToDisk:", existing => Id, game => Id, true => bool);
        }
        CFRelease(mode);
        CFRelease(modes);
        CFRelease(title_s);
        CFRelease(bundle);
        msg!((); game, c"release");
        Ok(())
    })?;
    saved.map_err(std::io::Error::other)
}

/// Set the mode and run the main run loop until macOS has saved it (up to
/// `timeout`). For the command line; must be called on the main thread.
pub fn set_xbox360_and_wait(bundle_id: &str, title: &str, on: bool, timeout: f64) -> std::io::Result<()> {
    set_xbox360(bundle_id, title, on)?;
    let mut waited = 0.0;
    while waited < timeout {
        pump(0.1);
        waited += 0.1;
        if is_xbox360(bundle_id)? == on {
            return Ok(());
        }
    }
    Err(std::io::Error::other("macOS did not save the controller setting (is this the main thread?)"))
}

/// Whether `bundle_id` currently has Xbox 360 mode saved.
pub fn is_xbox360(bundle_id: &str) -> std::io::Result<bool> {
    Ok(games()?.iter().any(|g| g.bundle_id == bundle_id && g.xbox360))
}

/// Installed applications (/Applications and ~/Applications), by name.
pub fn installed_apps() -> Vec<App> {
    let mut dirs = vec![std::path::PathBuf::from("/Applications")];
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(Path::new(&home).join("Applications"));
    }
    let mut apps = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let path = e.path();
            let hidden = path.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'));
            if hidden || path.extension().and_then(|x| x.to_str()) != Some("app") {
                continue;
            }
            if let Some(app) = read_app(&path) {
                apps.push(app);
            }
        }
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps.dedup_by(|a, b| a.bundle_id == b.bundle_id);
    apps
}

/// Bundle id and display name from an app's Info.plist (XML or binary).
fn read_app(path: &Path) -> Option<App> {
    let plist = path.join("Contents/Info.plist");
    let out = std::process::Command::new("/usr/bin/plutil")
        .args(["-extract", "CFBundleIdentifier", "raw", "-o", "-"])
        .arg(&plist)
        .output()
        .ok()?;
    let bundle_id = String::from_utf8(out.stdout).ok()?.trim().to_string();
    if bundle_id.is_empty() || !out.status.success() {
        return None;
    }
    let name = path.file_stem()?.to_string_lossy().into_owned();
    Some(App { bundle_id, name })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_installed_apps() {
        // /Applications always holds at least Safari on macOS.
        assert!(installed_apps().iter().any(|a| a.bundle_id == "com.apple.Safari"));
    }
}
