//! Windows keyboard & mouse capture with low-level hooks.
//!
//! The hooks run on a dedicated thread with its own message loop. A
//! swallowed event (hook returns 1) never reaches any application —
//! neither window messages nor Raw Input — so games only see the virtual
//! controller. While capturing, the cursor is pinned at the screen centre
//! and mouse motion is measured relative to it.

#![allow(non_camel_case_types, clippy::upper_case_acronyms)]

use super::{KbmEvent, KbmSink};
use crate::Backend;
use pc_core::kbm::{from_windows_vk, keys};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;

type HHOOK = *mut c_void;
type HMODULE = *mut c_void;
type LRESULT = isize;
type HookProc = unsafe extern "system" fn(i32, usize, isize) -> LRESULT;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct POINT {
    x: i32,
    y: i32,
}

#[repr(C)]
struct KBDLLHOOKSTRUCT {
    vk_code: u32,
    scan_code: u32,
    flags: u32,
    time: u32,
    extra: usize,
}

#[repr(C)]
struct MSLLHOOKSTRUCT {
    pt: POINT,
    mouse_data: u32,
    flags: u32,
    time: u32,
    extra: usize,
}

#[repr(C)]
struct MSG {
    hwnd: *mut c_void,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    pt: POINT,
    private: u32,
}

#[link(name = "user32")]
extern "system" {
    fn SetWindowsHookExW(id: i32, proc_: HookProc, module: HMODULE, thread: u32) -> HHOOK;
    fn UnhookWindowsHookEx(hook: HHOOK) -> i32;
    fn CallNextHookEx(hook: HHOOK, code: i32, wparam: usize, lparam: isize) -> LRESULT;
    fn GetMessageW(msg: *mut MSG, hwnd: *mut c_void, min: u32, max: u32) -> i32;
    fn PostThreadMessageW(thread: u32, msg: u32, wparam: usize, lparam: isize) -> i32;
    fn SetCursorPos(x: i32, y: i32) -> i32;
    fn GetSystemMetrics(index: i32) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(name: *const u16) -> HMODULE;
    fn GetCurrentThreadId() -> u32;
}

const WH_KEYBOARD_LL: i32 = 13;
const WH_MOUSE_LL: i32 = 14;
const WM_QUIT: u32 = 0x0012;
const LLKHF_INJECTED: u32 = 0x10;
const LLKHF_UP: u32 = 0x80;
const LLMHF_INJECTED: u32 = 0x01;
const WM_MOUSEMOVE: usize = 0x200;
const WM_LBUTTONDOWN: usize = 0x201;
const WM_LBUTTONUP: usize = 0x202;
const WM_RBUTTONDOWN: usize = 0x204;
const WM_RBUTTONUP: usize = 0x205;
const WM_MBUTTONDOWN: usize = 0x207;
const WM_MBUTTONUP: usize = 0x208;
const WM_MOUSEWHEEL: usize = 0x20A;
const WM_XBUTTONDOWN: usize = 0x20B;
const WM_XBUTTONUP: usize = 0x20C;

/// Hook procedures are plain functions, so their context is global (one
/// capture backend per process).
static SINK: RwLock<Option<Arc<dyn KbmSink>>> = RwLock::new(None);
static ANCHOR: Mutex<Option<POINT>> = Mutex::new(None);

fn sink() -> Option<Arc<dyn KbmSink>> {
    SINK.read().ok().and_then(|s| s.clone())
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: usize, lparam: isize) -> LRESULT {
    if code >= 0 {
        let k = &*(lparam as *const KBDLLHOOKSTRUCT);
        if k.flags & LLKHF_INJECTED == 0 {
            if let (Some(sink), Some(key)) = (sink(), from_windows_vk(k.vk_code)) {
                if sink.event(KbmEvent::Key { code: key, down: k.flags & LLKHF_UP == 0 }) {
                    return 1;
                }
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: usize, lparam: isize) -> LRESULT {
    if code < 0 {
        return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
    }
    let m = &*(lparam as *const MSLLHOOKSTRUCT);
    let Some(sink) = sink() else { return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) };
    if m.flags & LLMHF_INJECTED != 0 {
        return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
    }
    let key = |code: u8, down: bool| Some(KbmEvent::Key { code, down });
    let ev = match wparam {
        WM_MOUSEMOVE => {
            let mut anchor = ANCHOR.lock().unwrap();
            if sink.capturing() {
                match *anchor {
                    Some(a) => Some(KbmEvent::MouseMove { dx: m.pt.x - a.x, dy: m.pt.y - a.y }),
                    None => {
                        // Capture just started: pin the cursor at the screen centre.
                        let c = POINT { x: GetSystemMetrics(0) / 2, y: GetSystemMetrics(1) / 2 };
                        SetCursorPos(c.x, c.y);
                        *anchor = Some(c);
                        Some(KbmEvent::MouseMove { dx: 0, dy: 0 })
                    }
                }
            } else {
                *anchor = None;
                None
            }
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP => key(keys::MOUSE_LEFT, wparam == WM_LBUTTONDOWN),
        WM_RBUTTONDOWN | WM_RBUTTONUP => key(keys::MOUSE_RIGHT, wparam == WM_RBUTTONDOWN),
        WM_MBUTTONDOWN | WM_MBUTTONUP => key(keys::MOUSE_MIDDLE, wparam == WM_MBUTTONDOWN),
        WM_XBUTTONDOWN | WM_XBUTTONUP => {
            let code = if (m.mouse_data >> 16) & 0xFFFF == 1 { keys::MOUSE_BACK } else { keys::MOUSE_FORWARD };
            key(code, wparam == WM_XBUTTONDOWN)
        }
        WM_MOUSEWHEEL => {
            let d = ((m.mouse_data >> 16) as u16 as i16) as i32;
            (d != 0).then_some(KbmEvent::Wheel { delta: d.signum() })
        }
        _ => None,
    };
    if let Some(ev) = ev {
        if sink.event(ev) {
            return 1;
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}

pub struct KbmHooks {
    thread_id: Arc<AtomicU32>,
    thread: Option<JoinHandle<()>>,
}

impl KbmHooks {
    pub fn start(sink: Arc<dyn KbmSink>) -> std::io::Result<Self> {
        *SINK.write().unwrap() = Some(sink);
        let thread_id = Arc::new(AtomicU32::new(0));
        let tid = Arc::clone(&thread_id);
        let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let thread = std::thread::Builder::new().name("pc-input-kbm".into()).spawn(move || unsafe {
            tid.store(GetCurrentThreadId(), Ordering::Release);
            let module = GetModuleHandleW(std::ptr::null());
            let kb = SetWindowsHookExW(WH_KEYBOARD_LL, keyboard_proc, module, 0);
            let mouse = SetWindowsHookExW(WH_MOUSE_LL, mouse_proc, module, 0);
            if kb.is_null() || mouse.is_null() {
                let _ = tx.send(Err("SetWindowsHookEx failed".into()));
                if !kb.is_null() {
                    UnhookWindowsHookEx(kb);
                }
                if !mouse.is_null() {
                    UnhookWindowsHookEx(mouse);
                }
                return;
            }
            let _ = tx.send(Ok(()));
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {}
            UnhookWindowsHookEx(kb);
            UnhookWindowsHookEx(mouse);
        })?;
        match rx.recv() {
            Ok(Ok(())) => Ok(Self { thread_id, thread: Some(thread) }),
            Ok(Err(e)) => {
                *SINK.write().unwrap() = None;
                Err(std::io::Error::other(e))
            }
            Err(_) => Err(std::io::Error::other("keyboard & mouse thread exited")),
        }
    }
}

impl Backend for KbmHooks {
    fn apis(&self) -> &'static [&'static str] {
        &["Low-level hooks"]
    }
}

impl Drop for KbmHooks {
    fn drop(&mut self) {
        let tid = self.thread_id.load(Ordering::Acquire);
        if tid != 0 {
            unsafe { PostThreadMessageW(tid, WM_QUIT, 0, 0) };
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        *SINK.write().unwrap() = None;
        *ANCHOR.lock().unwrap() = None;
    }
}
