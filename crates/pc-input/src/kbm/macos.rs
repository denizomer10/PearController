//! macOS keyboard & mouse capture with a HID-level `CGEventTap`.

use super::{KbmEvent, KbmSink};
use crate::Backend;
use pc_core::kbm::{from_mac_keycode, keys};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

type CFTypeRef = *const c_void;
type CGEventRef = *mut c_void;
type TapCallback = extern "C" fn(*mut c_void, u32, CGEventRef, *mut c_void) -> CGEventRef;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFAllocatorDefault: CFTypeRef;
    static kCFRunLoopCommonModes: CFTypeRef;
    static kCFRunLoopDefaultMode: CFTypeRef;
    static kCFBooleanTrue: CFTypeRef;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFMachPortCreateRunLoopSource(alloc: CFTypeRef, port: CFTypeRef, order: isize) -> CFTypeRef;
    fn CFMachPortInvalidate(port: CFTypeRef);
    fn CFRunLoopGetCurrent() -> CFTypeRef;
    fn CFRunLoopAddSource(rl: CFTypeRef, src: CFTypeRef, mode: CFTypeRef);
    fn CFRunLoopRunInMode(mode: CFTypeRef, seconds: f64, return_after_source: bool) -> i32;
    fn CFRunLoopStop(rl: CFTypeRef);
    fn CFRunLoopWakeUp(rl: CFTypeRef);
    fn CFRelease(cf: CFTypeRef);
    fn CFDictionaryCreate(
        alloc: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        n: isize,
        kcb: *const c_void,
        vcb: *const c_void,
    ) -> CFTypeRef;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventTapCreate(tap: u32, place: u32, options: u32, mask: u64, cb: TapCallback, user: *mut c_void)
        -> CFTypeRef;
    fn CGEventTapEnable(tap: CFTypeRef, enable: bool);
    fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
    fn CGEventGetFlags(event: CGEventRef) -> u64;
    fn CGEventGetLocation(event: CGEventRef) -> CGPoint;
    fn CGWarpMouseCursorPosition(p: CGPoint) -> i32;
    fn CGAssociateMouseAndMouseCursorPosition(connected: u32) -> i32;
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    static kAXTrustedCheckOptionPrompt: CFTypeRef;
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: CFTypeRef) -> bool;
}

const HID_EVENT_TAP: u32 = 0;
const HEAD_INSERT: u32 = 0;
const TAP_DEFAULT: u32 = 0;

const LEFT_DOWN: u32 = 1;
const LEFT_UP: u32 = 2;
const RIGHT_DOWN: u32 = 3;
const RIGHT_UP: u32 = 4;
const MOVED: u32 = 5;
const LEFT_DRAGGED: u32 = 6;
const RIGHT_DRAGGED: u32 = 7;
const KEY_DOWN: u32 = 10;
const KEY_UP: u32 = 11;
const FLAGS_CHANGED: u32 = 12;
const SCROLL: u32 = 22;
const OTHER_DOWN: u32 = 25;
const OTHER_UP: u32 = 26;
const OTHER_DRAGGED: u32 = 27;
const TAP_DISABLED_TIMEOUT: u32 = 0xFFFF_FFFE;
const TAP_DISABLED_USER: u32 = 0xFFFF_FFFF;

const FIELD_BUTTON_NUMBER: u32 = 3;
const FIELD_DELTA_X: u32 = 4;
const FIELD_DELTA_Y: u32 = 5;
const FIELD_AUTOREPEAT: u32 = 8;
const FIELD_KEYCODE: u32 = 9;
const FIELD_SCROLL_AXIS1: u32 = 11;

pub fn permission(prompt: bool) -> Result<(), String> {
    let trusted = unsafe {
        if prompt {
            let keys = [kAXTrustedCheckOptionPrompt];
            let values = [kCFBooleanTrue];
            let dict = CFDictionaryCreate(
                kCFAllocatorDefault,
                keys.as_ptr(),
                values.as_ptr(),
                1,
                &kCFTypeDictionaryKeyCallBacks,
                &kCFTypeDictionaryValueCallBacks,
            );
            let ok = AXIsProcessTrustedWithOptions(dict);
            CFRelease(dict);
            ok
        } else {
            AXIsProcessTrusted()
        }
    };
    if trusted {
        Ok(())
    } else {
        Err("Allow PearController in System Settings › Privacy & Security › Accessibility".into())
    }
}

/// Device-specific modifier flag for a modifier key code (`NX_DEVICE*KEYMASK`).
fn modifier_mask(kc: u16) -> Option<u64> {
    Some(match kc {
        0x38 => 0x02,     // left shift
        0x3C => 0x04,     // right shift
        0x3B => 0x01,     // left control
        0x3E => 0x2000,   // right control
        0x3A => 0x20,     // left option
        0x3D => 0x40,     // right option
        0x37 => 0x08,     // left command
        0x36 => 0x10,     // right command
        0x39 => 0x1_0000, // caps lock
        _ => return None,
    })
}

struct Ctx {
    sink: Arc<dyn KbmSink>,
    tap: AtomicUsize,
    /// Cursor position pinned while capturing.
    anchor: Mutex<Option<CGPoint>>,
}

extern "C" fn on_event(_proxy: *mut c_void, ty: u32, event: CGEventRef, user: *mut c_void) -> CGEventRef {
    let ctx = unsafe { &*(user as *const Ctx) };
    if ty == TAP_DISABLED_TIMEOUT || ty == TAP_DISABLED_USER {
        let tap = ctx.tap.load(Ordering::Acquire);
        if tap != 0 {
            unsafe { CGEventTapEnable(tap as CFTypeRef, true) };
        }
        return event;
    }
    let field = |f: u32| unsafe { CGEventGetIntegerValueField(event, f) };
    let key = |code: u8, down: bool| Some(KbmEvent::Key { code, down });
    let ev = match ty {
        KEY_DOWN | KEY_UP => {
            let Some(code) = from_mac_keycode(field(FIELD_KEYCODE) as u16) else {
                return if ctx.sink.capturing() { std::ptr::null_mut() } else { event };
            };
            if ty == KEY_DOWN && field(FIELD_AUTOREPEAT) != 0 {
                // Repeats carry no new state but must stay hidden while capturing.
                return if ctx.sink.capturing() { std::ptr::null_mut() } else { event };
            }
            key(code, ty == KEY_DOWN)
        }
        FLAGS_CHANGED => {
            let kc = field(FIELD_KEYCODE) as u16;
            match (from_mac_keycode(kc), modifier_mask(kc)) {
                (Some(code), Some(mask)) => key(code, unsafe { CGEventGetFlags(event) } & mask != 0),
                _ => None,
            }
        }
        LEFT_DOWN | LEFT_UP => key(keys::MOUSE_LEFT, ty == LEFT_DOWN),
        RIGHT_DOWN | RIGHT_UP => key(keys::MOUSE_RIGHT, ty == RIGHT_DOWN),
        OTHER_DOWN | OTHER_UP => {
            let code = match field(FIELD_BUTTON_NUMBER) {
                2 => keys::MOUSE_MIDDLE,
                3 => keys::MOUSE_BACK,
                4 => keys::MOUSE_FORWARD,
                _ => return event,
            };
            key(code, ty == OTHER_DOWN)
        }
        MOVED | LEFT_DRAGGED | RIGHT_DRAGGED | OTHER_DRAGGED => {
            Some(KbmEvent::MouseMove { dx: field(FIELD_DELTA_X) as i32, dy: field(FIELD_DELTA_Y) as i32 })
        }
        SCROLL => {
            let d = field(FIELD_SCROLL_AXIS1) as i32;
            (d != 0).then_some(KbmEvent::Wheel { delta: d.signum() })
        }
        _ => None,
    };
    let Some(ev) = ev else { return event };
    let hide = ctx.sink.event(ev);
    // Pin the cursor while capturing so the desktop does not move under the game.
    let mut anchor = ctx.anchor.lock().unwrap();
    if ctx.sink.capturing() {
        if matches!(ev, KbmEvent::MouseMove { .. }) {
            let pin = *anchor.get_or_insert_with(|| unsafe { CGEventGetLocation(event) });
            unsafe {
                CGWarpMouseCursorPosition(pin);
                // Re-associating cancels the post-warp event suppression delay.
                CGAssociateMouseAndMouseCursorPosition(1);
            }
        }
    } else {
        *anchor = None;
    }
    if hide {
        std::ptr::null_mut()
    } else {
        event
    }
}

pub struct KbmTap {
    running: Arc<AtomicBool>,
    run_loop: Arc<AtomicUsize>,
    thread: Option<JoinHandle<()>>,
}

impl KbmTap {
    pub fn start(sink: Arc<dyn KbmSink>) -> std::io::Result<Self> {
        let running = Arc::new(AtomicBool::new(true));
        let run_loop = Arc::new(AtomicUsize::new(0));
        let (r, rl) = (Arc::clone(&running), Arc::clone(&run_loop));
        let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let thread = std::thread::Builder::new().name("pc-input-kbm".into()).spawn(move || unsafe {
            let ctx = Box::new(Ctx { sink, tap: AtomicUsize::new(0), anchor: Mutex::new(None) });
            let ctx_ptr = &*ctx as *const Ctx as *mut c_void;
            let mask = [
                LEFT_DOWN,
                LEFT_UP,
                RIGHT_DOWN,
                RIGHT_UP,
                MOVED,
                LEFT_DRAGGED,
                RIGHT_DRAGGED,
                KEY_DOWN,
                KEY_UP,
                FLAGS_CHANGED,
                SCROLL,
                OTHER_DOWN,
                OTHER_UP,
                OTHER_DRAGGED,
            ]
            .iter()
            .fold(0u64, |m, t| m | (1u64 << t));
            let tap = CGEventTapCreate(HID_EVENT_TAP, HEAD_INSERT, TAP_DEFAULT, mask, on_event, ctx_ptr);
            if tap.is_null() {
                let _ = tx.send(Err(permission(false).err().unwrap_or_else(|| {
                    "CGEventTapCreate failed (Accessibility / Input Monitoring permission)".into()
                })));
                return;
            }
            ctx.tap.store(tap as usize, Ordering::Release);
            let source = CFMachPortCreateRunLoopSource(kCFAllocatorDefault, tap, 0);
            let current = CFRunLoopGetCurrent();
            rl.store(current as usize, Ordering::Release);
            CFRunLoopAddSource(current, source, kCFRunLoopCommonModes);
            CGEventTapEnable(tap, true);
            let _ = tx.send(Ok(()));
            while r.load(Ordering::Acquire) {
                CFRunLoopRunInMode(kCFRunLoopDefaultMode, 1.0, false);
            }
            CGEventTapEnable(tap, false);
            CFMachPortInvalidate(tap);
            CFRelease(source);
            CFRelease(tap);
            drop(ctx);
        })?;
        match rx.recv() {
            Ok(Ok(())) => Ok(Self { running, run_loop, thread: Some(thread) }),
            Ok(Err(e)) => Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, e)),
            Err(_) => Err(std::io::Error::other("keyboard & mouse thread exited")),
        }
    }
}

impl Backend for KbmTap {
    fn apis(&self) -> &'static [&'static str] {
        &["CGEventTap"]
    }
}

impl Drop for KbmTap {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Release);
        let rl = self.run_loop.load(Ordering::Acquire);
        if rl != 0 {
            unsafe {
                CFRunLoopStop(rl as CFTypeRef);
                CFRunLoopWakeUp(rl as CFTypeRef);
            }
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
