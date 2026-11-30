//! Installing (activating) the PearHID driver extension on macOS.
//!
//! macOS installs DriverKit extensions through the SystemExtensions
//! framework: the app (which must live in /Applications and embed the
//! extension in `Contents/Library/SystemExtensions`) submits an activation
//! request, and the user approves it once in System Settings. The request's
//! delegate is an Objective-C class created at run time, so this stays plain
//! Rust without bindings crates.

use std::ffi::{c_char, c_void, CStr};
use std::sync::mpsc::{channel, Sender};
use std::sync::Mutex;
use std::time::Duration;

pub const EXTENSION_ID: &str = "com.pearcontroller.PearHID";

type Id = *mut c_void;
type Sel = *mut c_void;

#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn objc_allocateClassPair(superclass: Id, name: *const c_char, extra: usize) -> Id;
    fn objc_registerClassPair(class: Id);
    fn objc_getProtocol(name: *const c_char) -> Id;
    fn class_addProtocol(class: Id, protocol: Id) -> bool;
    fn class_addMethod(class: Id, sel: Sel, imp: *const c_void, types: *const c_char) -> bool;
    fn sel_registerName(name: *const c_char) -> Sel;
    fn objc_msgSend();
}

#[link(name = "SystemExtensions", kind = "framework")]
extern "C" {}

#[link(name = "Foundation", kind = "framework")]
extern "C" {
    fn dispatch_get_global_queue(identifier: isize, flags: usize) -> Id;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFStringCreateWithCString(alloc: *const c_void, s: *const c_char, encoding: u32) -> Id;
}

/// Outcome of an activation request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Activation {
    Activated,
    /// The user must allow it in System Settings › General › Login Items & Extensions.
    NeedsApproval,
    NeedsReboot,
    Failed(String),
}

static EVENTS: Mutex<Option<Sender<Activation>>> = Mutex::new(None);

fn report(a: Activation) {
    if let Some(tx) = EVENTS.lock().unwrap().as_ref() {
        let _ = tx.send(a);
    }
}

unsafe fn sel(name: &CStr) -> Sel {
    unsafe { sel_registerName(name.as_ptr()) }
}

unsafe fn send0(obj: Id, name: &CStr) -> Id {
    let f: unsafe extern "C" fn(Id, Sel) -> Id = unsafe { std::mem::transmute(objc_msgSend as unsafe extern "C" fn()) };
    unsafe { f(obj, sel(name)) }
}

unsafe fn send1(obj: Id, name: &CStr, a: Id) -> Id {
    let f: unsafe extern "C" fn(Id, Sel, Id) -> Id =
        unsafe { std::mem::transmute(objc_msgSend as unsafe extern "C" fn()) };
    unsafe { f(obj, sel(name), a) }
}

unsafe fn send2(obj: Id, name: &CStr, a: Id, b: Id) -> Id {
    let f: unsafe extern "C" fn(Id, Sel, Id, Id) -> Id =
        unsafe { std::mem::transmute(objc_msgSend as unsafe extern "C" fn()) };
    unsafe { f(obj, sel(name), a, b) }
}

/// `-[NSError localizedDescription]` as a Rust string.
unsafe fn error_text(error: Id) -> String {
    unsafe {
        let desc = send0(error, c"localizedDescription");
        let utf8 = send0(desc, c"UTF8String") as *const c_char;
        let code: unsafe extern "C" fn(Id, Sel) -> isize = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        let code = code(error, sel(c"code"));
        let text = if utf8.is_null() { String::new() } else { CStr::from_ptr(utf8).to_string_lossy().into_owned() };
        match code {
            // OSSystemExtensionErrorUnsupportedParentBundleLocation
            3 => "move PearController.app to /Applications and try again".into(),
            // OSSystemExtensionErrorExtensionNotFound / codeSignatureInvalid
            4 | 8 => format!("{text} (the app bundle or its signature is incomplete)"),
            _ => text,
        }
    }
}

extern "C" fn replacing(_this: Id, _cmd: Sel, _req: Id, _old: Id, _new: Id) -> isize {
    1 // OSSystemExtensionReplacementActionReplace
}

extern "C" fn needs_approval(_this: Id, _cmd: Sel, _req: Id) {
    report(Activation::NeedsApproval);
}

extern "C" fn finished(_this: Id, _cmd: Sel, _req: Id, result: isize) {
    report(if result == 1 { Activation::NeedsReboot } else { Activation::Activated });
}

extern "C" fn failed(_this: Id, _cmd: Sel, _req: Id, error: Id) {
    report(Activation::Failed(unsafe { error_text(error) }));
}

/// The delegate class (created once).
fn delegate_class() -> Id {
    static CLASS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *CLASS.get_or_init(|| unsafe {
        let cls = objc_allocateClassPair(objc_getClass(c"NSObject".as_ptr()), c"PCExtensionDelegate".as_ptr(), 0);
        let proto = objc_getProtocol(c"OSSystemExtensionRequestDelegate".as_ptr());
        if !proto.is_null() {
            class_addProtocol(cls, proto);
        }
        class_addMethod(
            cls,
            sel(c"request:actionForReplacingExtension:withExtension:"),
            replacing as *const c_void,
            c"q@:@@@".as_ptr(),
        );
        class_addMethod(cls, sel(c"requestNeedsUserApproval:"), needs_approval as *const c_void, c"v@:@".as_ptr());
        class_addMethod(cls, sel(c"request:didFinishWithResult:"), finished as *const c_void, c"v@:@q".as_ptr());
        class_addMethod(cls, sel(c"request:didFailWithError:"), failed as *const c_void, c"v@:@@".as_ptr());
        objc_registerClassPair(cls);
        cls as usize
    }) as Id
}

/// Ask macOS to install or update the driver extension. Returns once the
/// request completes, fails, or waits for the user's approval.
pub fn activate() -> Activation {
    let (tx, rx) = channel();
    *EVENTS.lock().unwrap() = Some(tx);
    unsafe {
        let class = objc_getClass(c"OSSystemExtensionRequest".as_ptr());
        let manager_class = objc_getClass(c"OSSystemExtensionManager".as_ptr());
        if class.is_null() || manager_class.is_null() {
            return Activation::Failed("SystemExtensions is not available".into());
        }
        let id = std::ffi::CString::new(EXTENSION_ID).unwrap();
        let ident = CFStringCreateWithCString(std::ptr::null(), id.as_ptr(), 0x0800_0100);
        let queue = dispatch_get_global_queue(0, 0);
        let request = send2(class, c"activationRequestForExtension:queue:", ident, queue);
        // The delegate lives for the process (requests may outlive this call).
        let delegate = send0(send0(delegate_class(), c"alloc"), c"init");
        send1(request, c"setDelegate:", delegate);
        let manager = send0(manager_class, c"sharedManager");
        send1(manager, c"submitRequest:", request);
    }
    rx.recv_timeout(Duration::from_secs(120)).unwrap_or(Activation::Failed("no answer from macOS".into()))
}
