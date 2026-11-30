//! macOS input backend: IOKit `IOHIDManager` with raw input-report callbacks.
//!
//! All devices are served by one dedicated thread (QoS user-interactive)
//! running a CFRunLoop; each report is decoded inside its callback and
//! handed to the [`Sink`] without queuing.

use crate::decoder::{Decoder, InitStep};
use crate::feedback::FeedbackEncoder;
use crate::{Backend, Sink};
use pc_core::io::{DeviceInfo, Feedback, FeedbackSink, Transport};
use pc_core::DeviceKind;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

type CFTypeRef = *const c_void;
type CFIndex = isize;
type IOReturn = i32;
type IOHIDManagerRef = *mut c_void;
type IOHIDDeviceRef = *mut c_void;

const UTF8: u32 = 0x0800_0100;
const CF_NUMBER_SINT32: CFIndex = 3;
const REPORT_OUTPUT: u32 = 1;
const REPORT_FEATURE: u32 = 2;
const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;

type DeviceCallback = extern "C" fn(*mut c_void, IOReturn, *mut c_void, IOHIDDeviceRef);
type ReportCallback = extern "C" fn(*mut c_void, IOReturn, *mut c_void, u32, u32, *mut u8, CFIndex);

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFAllocatorDefault: CFTypeRef;
    static kCFRunLoopDefaultMode: CFTypeRef;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    static kCFTypeArrayCallBacks: c_void;
    fn CFStringCreateWithCString(alloc: CFTypeRef, s: *const c_char, enc: u32) -> CFTypeRef;
    fn CFStringGetCString(s: CFTypeRef, buf: *mut c_char, size: CFIndex, enc: u32) -> bool;
    fn CFNumberCreate(alloc: CFTypeRef, ty: CFIndex, value: *const c_void) -> CFTypeRef;
    fn CFNumberGetValue(n: CFTypeRef, ty: CFIndex, out: *mut c_void) -> bool;
    fn CFDictionaryCreate(
        alloc: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        n: CFIndex,
        kcb: *const c_void,
        vcb: *const c_void,
    ) -> CFTypeRef;
    fn CFArrayCreate(alloc: CFTypeRef, values: *const CFTypeRef, n: CFIndex, cb: *const c_void) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFRunLoopGetCurrent() -> CFTypeRef;
    fn CFRunLoopRunInMode(mode: CFTypeRef, seconds: f64, return_after_source: bool) -> i32;
    fn CFRunLoopStop(rl: CFTypeRef);
    fn CFRunLoopWakeUp(rl: CFTypeRef);
}

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IOHIDManagerCreate(alloc: CFTypeRef, options: u32) -> IOHIDManagerRef;
    fn IOHIDManagerSetDeviceMatchingMultiple(m: IOHIDManagerRef, multiple: CFTypeRef);
    fn IOHIDManagerRegisterDeviceMatchingCallback(m: IOHIDManagerRef, cb: DeviceCallback, ctx: *mut c_void);
    fn IOHIDManagerRegisterDeviceRemovalCallback(m: IOHIDManagerRef, cb: DeviceCallback, ctx: *mut c_void);
    fn IOHIDManagerScheduleWithRunLoop(m: IOHIDManagerRef, rl: CFTypeRef, mode: CFTypeRef);
    fn IOHIDManagerUnscheduleFromRunLoop(m: IOHIDManagerRef, rl: CFTypeRef, mode: CFTypeRef);
    fn IOHIDManagerOpen(m: IOHIDManagerRef, options: u32) -> IOReturn;
    fn IOHIDManagerClose(m: IOHIDManagerRef, options: u32) -> IOReturn;
    fn IOHIDDeviceGetProperty(d: IOHIDDeviceRef, key: CFTypeRef) -> CFTypeRef;
    fn IOHIDDeviceRegisterInputReportCallback(
        d: IOHIDDeviceRef,
        report: *mut u8,
        len: CFIndex,
        cb: ReportCallback,
        ctx: *mut c_void,
    );
    fn IOHIDDeviceSetReport(d: IOHIDDeviceRef, ty: u32, id: CFIndex, report: *const u8, len: CFIndex) -> IOReturn;
    fn IOHIDDeviceGetReport(d: IOHIDDeviceRef, ty: u32, id: CFIndex, report: *mut u8, len: *mut CFIndex) -> IOReturn;
}

extern "C" {
    fn pthread_set_qos_class_self_np(qos: u32, rel: c_int) -> c_int;
}

/// Owned CoreFoundation object.
struct Cf(CFTypeRef);
impl Drop for Cf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) }
        }
    }
}

fn cf_str(s: &str) -> Cf {
    let c = CString::new(s).unwrap_or_default();
    Cf(unsafe { CFStringCreateWithCString(kCFAllocatorDefault, c.as_ptr(), UTF8) })
}

fn cf_i32(v: i32) -> Cf {
    Cf(unsafe { CFNumberCreate(kCFAllocatorDefault, CF_NUMBER_SINT32, &v as *const i32 as *const c_void) })
}

unsafe fn prop(d: IOHIDDeviceRef, key: &str) -> CFTypeRef {
    let k = cf_str(key);
    IOHIDDeviceGetProperty(d, k.0)
}

unsafe fn prop_i32(d: IOHIDDeviceRef, key: &str) -> Option<i32> {
    let v = prop(d, key);
    let mut out = 0i32;
    (!v.is_null() && CFNumberGetValue(v, CF_NUMBER_SINT32, &mut out as *mut i32 as *mut c_void)).then_some(out)
}

unsafe fn prop_string(d: IOHIDDeviceRef, key: &str) -> Option<String> {
    let v = prop(d, key);
    if v.is_null() {
        return None;
    }
    let mut buf = [0 as c_char; 256];
    CFStringGetCString(v, buf.as_mut_ptr(), buf.len() as CFIndex, UTF8)
        .then(|| CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned())
}

fn matching(page: i32, usage: i32) -> Cf {
    let k1 = cf_str("DeviceUsagePage");
    let k2 = cf_str("DeviceUsage");
    let v1 = cf_i32(page);
    let v2 = cf_i32(usage);
    let keys = [k1.0, k2.0];
    let vals = [v1.0, v2.0];
    Cf(unsafe {
        CFDictionaryCreate(
            kCFAllocatorDefault,
            keys.as_ptr(),
            vals.as_ptr(),
            2,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        )
    })
}

/// Writes feedback to a physical pad with output reports.
struct MacFeedback {
    device: IOHIDDeviceRef,
    encoder: FeedbackEncoder,
}

// IOHIDDevice output calls are thread-safe; the device is retained.
unsafe impl Send for MacFeedback {}

impl FeedbackSink for MacFeedback {
    fn send(&mut self, fb: Feedback) -> std::io::Result<()> {
        let Some(r) = self.encoder.encode(fb) else { return Ok(()) };
        let rc = unsafe {
            IOHIDDeviceSetReport(self.device, REPORT_OUTPUT, r[0] as CFIndex, r.as_ptr(), r.len() as CFIndex)
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(std::io::Error::other(format!("IOHIDDeviceSetReport failed: {rc:#x}")))
        }
    }
}

impl Drop for MacFeedback {
    fn drop(&mut self) {
        unsafe { CFRelease(self.device as CFTypeRef) };
    }
}

/// Per-device state; its address is the input-report callback context.
struct DeviceCtx {
    id: String,
    decoder: Decoder,
    buf: Vec<u8>,
    sink: Arc<dyn Sink>,
}

/// Context of the manager callbacks (lives on the backend thread).
struct ManagerCtx {
    sink: Arc<dyn Sink>,
    devices: HashMap<usize, Box<DeviceCtx>>,
}

extern "C" fn on_report(
    ctx: *mut c_void,
    result: IOReturn,
    _s: *mut c_void,
    _t: u32,
    _id: u32,
    report: *mut u8,
    len: CFIndex,
) {
    if ctx.is_null() || result != 0 || report.is_null() || len <= 0 {
        return;
    }
    let dev = unsafe { &mut *(ctx as *mut DeviceCtx) };
    let data = unsafe { std::slice::from_raw_parts(report, len as usize) };
    if let Some(mut s) = dev.decoder.decode(data) {
        s.timestamp_us = pc_core::time::now_us();
        dev.sink.state(&dev.id, &s);
    }
}

fn transport_of(name: Option<&str>) -> Transport {
    match name {
        Some(t) if t.contains("Low Energy") => Transport::BluetoothLe,
        Some(t) if t.starts_with("Bluetooth") => Transport::Bluetooth,
        _ => Transport::Usb,
    }
}

extern "C" fn on_matched(ctx: *mut c_void, _r: IOReturn, _s: *mut c_void, device: IOHIDDeviceRef) {
    let mgr = unsafe { &mut *(ctx as *mut ManagerCtx) };
    let key = device as usize;
    if mgr.devices.contains_key(&key) {
        return;
    }
    let (vid, pid, name, transport, location, max_report) = unsafe {
        (
            prop_i32(device, "VendorID").unwrap_or(0) as u16,
            prop_i32(device, "ProductID").unwrap_or(0) as u16,
            prop_string(device, "Product").unwrap_or_else(|| "Gamepad".into()),
            transport_of(prop_string(device, "Transport").as_deref()),
            prop_i32(device, "LocationID").unwrap_or(0) as u32,
            prop_i32(device, "MaxInputReportSize").unwrap_or(64).clamp(16, 1024) as usize,
        )
    };
    let kind = pc_protocols::devices::classify(vid, pid).unwrap_or(DeviceKind::Generic);
    if !Decoder::supports(kind) {
        return;
    }
    let tag = match transport {
        Transport::Usb => "usb",
        Transport::Bluetooth => "bt",
        Transport::BluetoothLe => "ble",
        Transport::Combined => "pair",
    };
    let id = format!("{tag}:{vid:04x}:{pid:04x}:{location:08x}");
    let decoder = Decoder::new(kind, transport);
    let steps = decoder.init_steps();
    let mut dev = Box::new(DeviceCtx {
        id: id.clone(),
        decoder,
        buf: vec![0u8; max_report.max(64)],
        sink: Arc::clone(&mgr.sink),
    });
    unsafe {
        IOHIDDeviceRegisterInputReportCallback(
            device,
            dev.buf.as_mut_ptr(),
            dev.buf.len() as CFIndex,
            on_report,
            &mut *dev as *mut DeviceCtx as *mut c_void,
        );
        for step in steps {
            match step {
                InitStep::Output(r) => {
                    IOHIDDeviceSetReport(device, REPORT_OUTPUT, r[0] as CFIndex, r.as_ptr(), r.len() as CFIndex);
                }
                InitStep::GetFeature { id, len } => {
                    let mut buf = vec![0u8; len];
                    buf[0] = id;
                    let mut n = len as CFIndex;
                    IOHIDDeviceGetReport(device, REPORT_FEATURE, id as CFIndex, buf.as_mut_ptr(), &mut n);
                }
            }
        }
    }
    let feedback = MacFeedback {
        device: unsafe { CFRetain(device as CFTypeRef) as IOHIDDeviceRef },
        encoder: FeedbackEncoder::new(kind, transport),
    };
    mgr.sink.connected(
        &DeviceInfo { id, name, kind, transport, vendor_id: vid, product_id: pid },
        Some(Box::new(feedback)),
    );
    mgr.devices.insert(key, dev);
}

extern "C" fn on_removed(ctx: *mut c_void, _r: IOReturn, _s: *mut c_void, device: IOHIDDeviceRef) {
    let mgr = unsafe { &mut *(ctx as *mut ManagerCtx) };
    if let Some(dev) = mgr.devices.remove(&(device as usize)) {
        mgr.sink.disconnected(&dev.id);
    }
}

/// Running IOKit HID backend.
pub struct HidBackend {
    running: Arc<AtomicBool>,
    run_loop: Arc<AtomicUsize>,
    thread: Option<JoinHandle<()>>,
}

impl HidBackend {
    pub fn start(sink: Arc<dyn Sink>) -> std::io::Result<Self> {
        let running = Arc::new(AtomicBool::new(true));
        let run_loop = Arc::new(AtomicUsize::new(0));
        let (r, rl) = (Arc::clone(&running), Arc::clone(&run_loop));
        let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let thread = std::thread::Builder::new().name("pc-input-iokit".into()).spawn(move || unsafe {
            if crate::high_priority() {
                pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0);
            }
            let manager = IOHIDManagerCreate(kCFAllocatorDefault, 0);
            if manager.is_null() {
                let _ = tx.send(Err("IOHIDManagerCreate failed".into()));
                return;
            }
            // Joystick, Game Pad, Multi-axis Controller.
            let dicts = [matching(1, 4), matching(1, 5), matching(1, 8)];
            let raw: Vec<CFTypeRef> = dicts.iter().map(|d| d.0).collect();
            let array =
                Cf(CFArrayCreate(kCFAllocatorDefault, raw.as_ptr(), raw.len() as CFIndex, &kCFTypeArrayCallBacks));
            IOHIDManagerSetDeviceMatchingMultiple(manager, array.0);
            let mut ctx = Box::new(ManagerCtx { sink, devices: HashMap::new() });
            let ctx_ptr = &mut *ctx as *mut ManagerCtx as *mut c_void;
            IOHIDManagerRegisterDeviceMatchingCallback(manager, on_matched, ctx_ptr);
            IOHIDManagerRegisterDeviceRemovalCallback(manager, on_removed, ctx_ptr);
            let current = CFRunLoopGetCurrent();
            rl.store(current as usize, Ordering::Release);
            IOHIDManagerScheduleWithRunLoop(manager, current, kCFRunLoopDefaultMode);
            // Hiding: open every pad exclusively (seize), so games, Steam and
            // GameController see only PearController's virtual controller.
            const SEIZE: u32 = 0x01; // kIOHIDOptionsTypeSeizeDevice
            let mut rc = if crate::hide_physical() { IOHIDManagerOpen(manager, SEIZE) } else { -1 };
            if crate::hide_physical() && std::env::var_os("PEARCONTROLLER_DEBUG").is_some() {
                eprintln!("pc-input: IOHIDManagerOpen(seize) = {rc:#x}");
            }
            if rc != 0 {
                rc = IOHIDManagerOpen(manager, 0);
            }
            let _ = tx.send(if rc == 0 { Ok(()) } else { Err(format!("IOHIDManagerOpen failed: {rc:#x}")) });
            while r.load(Ordering::Acquire) {
                CFRunLoopRunInMode(kCFRunLoopDefaultMode, 1.0, false);
            }
            IOHIDManagerUnscheduleFromRunLoop(manager, current, kCFRunLoopDefaultMode);
            IOHIDManagerClose(manager, 0);
            CFRelease(manager as CFTypeRef);
            drop(ctx);
        })?;
        match rx.recv() {
            Ok(Ok(())) => Ok(Self { running, run_loop, thread: Some(thread) }),
            Ok(Err(e)) => Err(std::io::Error::other(e)),
            Err(_) => Err(std::io::Error::other("input thread exited")),
        }
    }
}

impl Backend for HidBackend {
    fn apis(&self) -> &'static [&'static str] {
        &["IOKit HID"]
    }
}

impl Drop for HidBackend {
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
