//! Windows input backend.
//!
//! * **HID** — Sony and Nintendo pads: SetupDi enumeration, one thread per
//!   device blocked on an overlapped `ReadFile` (event-driven, no polling).
//! * **XInput** — Xbox pads (XUSB/GIP drivers expose no raw HID reports):
//!   polled on a 1 ms high-resolution waitable timer; empty slots are probed
//!   only once per second because `XInputGetState` is slow for them.
//!
//! The Win32 declarations are written out here to keep the crate free of
//! external dependencies.

#![allow(non_snake_case, non_camel_case_types, clippy::upper_case_acronyms)]

use crate::decoder::{Decoder, InitStep};
use crate::feedback::FeedbackEncoder;
use crate::{Backend, Sink};
use pc_core::io::{DeviceInfo, Feedback, FeedbackSink, Transport};
use pc_core::{DeviceKind, PadState};
use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

type HANDLE = isize;
type BOOL = i32;
const INVALID_HANDLE_VALUE: HANDLE = -1;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct GUID {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[repr(C)]
struct SP_DEVICE_INTERFACE_DATA {
    cbSize: u32,
    InterfaceClassGuid: GUID,
    Flags: u32,
    Reserved: usize,
}

#[repr(C)]
#[derive(Default)]
struct HIDD_ATTRIBUTES {
    Size: u32,
    VendorID: u16,
    ProductID: u16,
    VersionNumber: u16,
}

#[repr(C)]
struct OVERLAPPED {
    Internal: usize,
    InternalHigh: usize,
    Offset: u32,
    OffsetHigh: u32,
    hEvent: HANDLE,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct XINPUT_GAMEPAD {
    wButtons: u16,
    bLeftTrigger: u8,
    bRightTrigger: u8,
    sThumbLX: i16,
    sThumbLY: i16,
    sThumbRX: i16,
    sThumbRY: i16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct XINPUT_STATE {
    dwPacketNumber: u32,
    Gamepad: XINPUT_GAMEPAD,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct XINPUT_CAPABILITIES_EX {
    Type: u8,
    SubType: u8,
    Flags: u16,
    Gamepad: XINPUT_GAMEPAD,
    Vibration: [u16; 2],
    VendorId: u16,
    ProductId: u16,
    ProductVersion: u16,
    unk1: u16,
    unk2: u32,
}

const DIGCF_PRESENT: u32 = 0x02;
const DIGCF_DEVICEINTERFACE: u32 = 0x10;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 0x1;
const FILE_SHARE_WRITE: u32 = 0x2;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const ERROR_IO_PENDING: u32 = 997;
const INFINITE: u32 = 0xFFFF_FFFF;
const HIDP_STATUS_SUCCESS: i32 = 0x0011_0000;
const CREATE_WAITABLE_TIMER_HIGH_RESOLUTION: u32 = 0x2;
const TIMER_ALL_ACCESS: u32 = 0x1F_0003;
const THREAD_PRIORITY_TIME_CRITICAL: i32 = 15;

#[link(name = "hid")]
extern "system" {
    fn HidD_GetHidGuid(guid: *mut GUID);
    fn HidD_GetAttributes(h: HANDLE, attr: *mut HIDD_ATTRIBUTES) -> u8;
    fn HidD_GetProductString(h: HANDLE, buf: *mut c_void, len: u32) -> u8;
    fn HidD_GetFeature(h: HANDLE, buf: *mut c_void, len: u32) -> u8;
    fn HidD_GetPreparsedData(h: HANDLE, data: *mut isize) -> u8;
    fn HidD_FreePreparsedData(data: isize) -> u8;
    fn HidP_GetCaps(data: isize, caps: *mut [u16; 32]) -> i32;
}

#[link(name = "setupapi")]
extern "system" {
    fn SetupDiGetClassDevsW(guid: *const GUID, enumerator: *const u16, hwnd: isize, flags: u32) -> HANDLE;
    fn SetupDiEnumDeviceInterfaces(
        set: HANDLE,
        info: *const c_void,
        guid: *const GUID,
        index: u32,
        data: *mut SP_DEVICE_INTERFACE_DATA,
    ) -> BOOL;
    fn SetupDiGetDeviceInterfaceDetailW(
        set: HANDLE,
        data: *mut SP_DEVICE_INTERFACE_DATA,
        detail: *mut u8,
        size: u32,
        required: *mut u32,
        info: *mut c_void,
    ) -> BOOL;
    fn SetupDiDestroyDeviceInfoList(set: HANDLE) -> BOOL;
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        sa: *const c_void,
        disposition: u32,
        flags: u32,
        template: HANDLE,
    ) -> HANDLE;
    fn ReadFile(h: HANDLE, buf: *mut c_void, n: u32, read: *mut u32, ov: *mut OVERLAPPED) -> BOOL;
    fn WriteFile(h: HANDLE, buf: *const c_void, n: u32, written: *mut u32, ov: *mut OVERLAPPED) -> BOOL;
    fn GetOverlappedResult(h: HANDLE, ov: *mut OVERLAPPED, n: *mut u32, wait: BOOL) -> BOOL;
    fn CancelIoEx(h: HANDLE, ov: *mut OVERLAPPED) -> BOOL;
    fn CreateEventW(sa: *const c_void, manual: BOOL, initial: BOOL, name: *const u16) -> HANDLE;
    fn WaitForSingleObject(h: HANDLE, ms: u32) -> u32;
    fn CloseHandle(h: HANDLE) -> BOOL;
    fn GetLastError() -> u32;
    fn LoadLibraryW(name: *const u16) -> HANDLE;
    fn GetProcAddress(module: HANDLE, name: *const u8) -> *const c_void;
    fn CreateWaitableTimerExW(sa: *const c_void, name: *const u16, flags: u32, access: u32) -> HANDLE;
    fn SetWaitableTimer(
        h: HANDLE,
        due: *const i64,
        period_ms: i32,
        routine: *const c_void,
        arg: *const c_void,
        resume: BOOL,
    ) -> BOOL;
    fn GetCurrentThread() -> HANDLE;
    fn SetThreadPriority(thread: HANDLE, priority: i32) -> BOOL;
    fn Sleep(ms: u32);
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct Shared {
    sink: Arc<dyn Sink>,
    running: AtomicBool,
    open: Mutex<HashSet<String>>,
}

/// HID interface paths of present devices.
fn hid_paths() -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let mut guid = GUID::default();
        HidD_GetHidGuid(&mut guid);
        let set = SetupDiGetClassDevsW(&guid, std::ptr::null(), 0, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE);
        if set == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut i = 0;
        loop {
            let mut data = SP_DEVICE_INTERFACE_DATA {
                cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                InterfaceClassGuid: GUID::default(),
                Flags: 0,
                Reserved: 0,
            };
            if SetupDiEnumDeviceInterfaces(set, std::ptr::null(), &guid, i, &mut data) == 0 {
                break;
            }
            i += 1;
            let mut required = 0u32;
            SetupDiGetDeviceInterfaceDetailW(
                set,
                &mut data,
                std::ptr::null_mut(),
                0,
                &mut required,
                std::ptr::null_mut(),
            );
            if required < 8 {
                continue;
            }
            let mut buf = vec![0u8; required as usize];
            // SP_DEVICE_INTERFACE_DETAIL_DATA_W.cbSize is 8 on 64-bit, 6 on 32-bit.
            let cb: u32 = if std::mem::size_of::<usize>() == 8 { 8 } else { 6 };
            buf[..4].copy_from_slice(&cb.to_le_bytes());
            if SetupDiGetDeviceInterfaceDetailW(
                set,
                &mut data,
                buf.as_mut_ptr(),
                required,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ) == 0
            {
                continue;
            }
            let units: Vec<u16> = buf[4..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|&c| c != 0)
                .collect();
            out.push(String::from_utf16_lossy(&units));
        }
        SetupDiDestroyDeviceInfoList(set);
    }
    out
}

/// Overlapped I/O on one HID handle.
struct HidHandle {
    h: HANDLE,
    event: HANDLE,
    output_len: usize,
}

impl Drop for HidHandle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.event);
            CloseHandle(self.h);
        }
    }
}

impl HidHandle {
    fn wait(&self, ov: &mut OVERLAPPED, ok: BOOL) -> Option<u32> {
        let mut n = 0u32;
        unsafe {
            if ok == 0 && GetLastError() != ERROR_IO_PENDING {
                return None;
            }
            if WaitForSingleObject(self.event, INFINITE) != 0 {
                CancelIoEx(self.h, ov);
                return None;
            }
            (GetOverlappedResult(self.h, ov, &mut n, 0) != 0).then_some(n)
        }
    }

    fn read(&self, buf: &mut [u8]) -> Option<usize> {
        let mut ov = OVERLAPPED { Internal: 0, InternalHigh: 0, Offset: 0, OffsetHigh: 0, hEvent: self.event };
        let ok = unsafe { ReadFile(self.h, buf.as_mut_ptr().cast(), buf.len() as u32, std::ptr::null_mut(), &mut ov) };
        self.wait(&mut ov, ok).map(|n| n as usize)
    }

    fn write(&self, report: &[u8]) -> bool {
        // Windows requires exactly OutputReportByteLength bytes.
        let mut buf = report.to_vec();
        if self.output_len > buf.len() {
            buf.resize(self.output_len, 0);
        }
        let mut ov = OVERLAPPED { Internal: 0, InternalHigh: 0, Offset: 0, OffsetHigh: 0, hEvent: self.event };
        let ok = unsafe { WriteFile(self.h, buf.as_ptr().cast(), buf.len() as u32, std::ptr::null_mut(), &mut ov) };
        self.wait(&mut ov, ok).is_some()
    }
}

/// Writes output reports to a HID device.
struct HidFeedback {
    handle: HidHandle,
    encoder: FeedbackEncoder,
}

// The handle is only used from the thread that owns this sink.
unsafe impl Send for HidFeedback {}

impl FeedbackSink for HidFeedback {
    fn send(&mut self, fb: Feedback) -> std::io::Result<()> {
        match self.encoder.encode(fb) {
            Some(r) if !self.handle.write(&r) => Err(std::io::Error::other("HID write failed")),
            _ => Ok(()),
        }
    }
}

#[repr(C)]
struct XINPUT_VIBRATION {
    wLeftMotorSpeed: u16,
    wRightMotorSpeed: u16,
}

type XInputSetStateFn = unsafe extern "system" fn(u32, *mut XINPUT_VIBRATION) -> u32;

/// Rumble through XInput.
struct XInputFeedback {
    slot: u32,
    set_state: XInputSetStateFn,
}

impl FeedbackSink for XInputFeedback {
    fn send(&mut self, fb: Feedback) -> std::io::Result<()> {
        if let Feedback::Rumble { strong, weak } = fb {
            let mut v = XINPUT_VIBRATION { wLeftMotorSpeed: strong as u16 * 257, wRightMotorSpeed: weak as u16 * 257 };
            unsafe { (self.set_state)(self.slot, &mut v) };
        }
        Ok(())
    }
}

fn open_hid(path: &str) -> Option<(HidHandle, u16, u16, String, usize)> {
    unsafe {
        let w = wide(path);
        let h = CreateFileW(
            w.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            0,
        );
        if h == INVALID_HANDLE_VALUE {
            return None;
        }
        let event = CreateEventW(std::ptr::null(), 1, 0, std::ptr::null());
        let mut attr = HIDD_ATTRIBUTES { Size: std::mem::size_of::<HIDD_ATTRIBUTES>() as u32, ..Default::default() };
        HidD_GetAttributes(h, &mut attr);
        let mut caps = [0u16; 32];
        let mut pre = 0isize;
        if HidD_GetPreparsedData(h, &mut pre) != 0 {
            if HidP_GetCaps(pre, &mut caps) != HIDP_STATUS_SUCCESS {
                caps = [0; 32];
            }
            HidD_FreePreparsedData(pre);
        }
        let mut name = [0u16; 128];
        let product = if HidD_GetProductString(h, name.as_mut_ptr().cast(), 256) != 0 {
            String::from_utf16_lossy(&name[..name.iter().position(|&c| c == 0).unwrap_or(0)])
        } else {
            String::new()
        };
        let input_len = caps[2] as usize;
        let handle = HidHandle { h, event, output_len: caps[3] as usize };
        Some((handle, attr.VendorID, attr.ProductID, product, input_len.max(64)))
    }
}

#[allow(clippy::too_many_arguments)]
fn run_hid(
    shared: Arc<Shared>,
    path: String,
    kind: DeviceKind,
    handle: HidHandle,
    vid: u16,
    pid: u16,
    name: String,
    input_len: usize,
) {
    // Bluetooth HID interface paths contain the BTHENUM/BTHLEDevice enumerators.
    let upper = path.to_ascii_uppercase();
    let transport = if upper.contains("BTH") || upper.contains("00001124-0000-1000-8000-00805F9B34FB") {
        Transport::Bluetooth
    } else {
        Transport::Usb
    };
    if crate::high_priority() {
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) };
    }
    let mut decoder = Decoder::new(kind, transport);
    for step in decoder.init_steps() {
        match step {
            InitStep::Output(r) => {
                handle.write(&r);
            }
            InitStep::GetFeature { id, len } => {
                let mut buf = vec![0u8; len];
                buf[0] = id;
                unsafe { HidD_GetFeature(handle.h, buf.as_mut_ptr().cast(), len as u32) };
            }
        }
    }
    let id = format!("hid:{}", path);
    let name = if name.is_empty() { kind.display_name().into() } else { name };
    // A second handle for writes keeps the reader's overlapped I/O separate.
    let fb = open_hid(&path).map(|(h, ..)| {
        Box::new(HidFeedback { handle: h, encoder: FeedbackEncoder::new(kind, transport) }) as Box<dyn FeedbackSink>
    });
    shared.sink.connected(&DeviceInfo { id: id.clone(), name, kind, transport, vendor_id: vid, product_id: pid }, fb);
    let mut buf = vec![0u8; input_len];
    while shared.running.load(Ordering::Relaxed) {
        let Some(n) = handle.read(&mut buf) else { break };
        if let Some(mut s) = decoder.decode(&buf[..n]) {
            s.timestamp_us = pc_core::time::now_us();
            shared.sink.state(&id, &s);
        }
    }
    shared.sink.disconnected(&id);
    shared.open.lock().unwrap().remove(&path);
}

fn scan_hid(shared: &Arc<Shared>) {
    for path in hid_paths() {
        if shared.open.lock().unwrap().contains(&path) {
            continue;
        }
        let Some((handle, vid, pid, name, input_len)) = open_hid(&path) else { continue };
        let Some(kind) = pc_protocols::devices::classify(vid, pid) else { continue };
        // Xbox pads are read through XInput.
        if kind.family() == pc_core::Family::Xbox {
            continue;
        }
        shared.open.lock().unwrap().insert(path.clone());
        let sh = Arc::clone(shared);
        let _ = std::thread::Builder::new()
            .name("pc-input-hid".into())
            .spawn(move || run_hid(sh, path, kind, handle, vid, pid, name, input_len));
    }
}

type XInputGetStateFn = unsafe extern "system" fn(u32, *mut XINPUT_STATE) -> u32;
type XInputGetCapsExFn = unsafe extern "system" fn(u32, u32, u32, *mut XINPUT_CAPABILITIES_EX) -> u32;

/// XInput polling loop for slots 0..4.
fn run_xinput(shared: Arc<Shared>) {
    let (get_state, caps_ex, set_state) = unsafe {
        let mut module = LoadLibraryW(wide("xinput1_4.dll").as_ptr());
        if module == 0 {
            module = LoadLibraryW(wide("xinput1_3.dll").as_ptr());
        }
        if module == 0 {
            return;
        }
        // Ordinal 100 = XInputGetStateEx (includes the guide button).
        let mut f = GetProcAddress(module, 100usize as *const u8);
        if f.is_null() {
            f = GetProcAddress(module, c"XInputGetState".as_ptr().cast());
        }
        if f.is_null() {
            return;
        }
        let caps = GetProcAddress(module, 108usize as *const u8);
        let set = GetProcAddress(module, c"XInputSetState".as_ptr().cast());
        (
            std::mem::transmute::<*const c_void, XInputGetStateFn>(f),
            (!caps.is_null()).then(|| std::mem::transmute::<*const c_void, XInputGetCapsExFn>(caps)),
            (!set.is_null()).then(|| std::mem::transmute::<*const c_void, XInputSetStateFn>(set)),
        )
    };
    if crate::high_priority() {
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) };
    }
    let timer = unsafe {
        CreateWaitableTimerExW(
            std::ptr::null(),
            std::ptr::null(),
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            TIMER_ALL_ACCESS,
        )
    };
    if timer != 0 {
        let due = -10_000i64; // 1 ms
        unsafe { SetWaitableTimer(timer, &due, 1, std::ptr::null(), std::ptr::null(), 0) };
    }
    let mut connected = [false; 4];
    let mut packet = [u32::MAX; 4];
    let mut next_probe = [Instant::now(); 4];
    while shared.running.load(Ordering::Relaxed) {
        for slot in 0..4u32 {
            let i = slot as usize;
            if !connected[i] && Instant::now() < next_probe[i] {
                continue;
            }
            let mut st = XINPUT_STATE::default();
            let rc = unsafe { get_state(slot, &mut st) };
            let id = format!("xinput:{slot}");
            if rc != 0 {
                if connected[i] {
                    connected[i] = false;
                    shared.sink.disconnected(&id);
                }
                next_probe[i] = Instant::now() + Duration::from_secs(1);
                continue;
            }
            if !connected[i] {
                connected[i] = true;
                packet[i] = u32::MAX;
                let (mut vid, mut pid) = (0x045Eu16, 0x028Eu16);
                if let Some(f) = caps_ex {
                    let mut c = XINPUT_CAPABILITIES_EX::default();
                    if unsafe { f(1, slot, 0, &mut c) } == 0 && c.VendorId != 0 {
                        vid = c.VendorId;
                        pid = c.ProductId;
                    }
                }
                let kind = pc_protocols::devices::classify(vid, pid)
                    .filter(|k| k.family() == pc_core::Family::Xbox)
                    .unwrap_or(DeviceKind::Xbox360);
                let fb = set_state.map(|f| Box::new(XInputFeedback { slot, set_state: f }) as Box<dyn FeedbackSink>);
                shared.sink.connected(
                    &DeviceInfo {
                        id: id.clone(),
                        name: format!("{} (XInput {})", kind.display_name(), slot + 1),
                        kind,
                        transport: Transport::Usb,
                        vendor_id: vid,
                        product_id: pid,
                    },
                    fb,
                );
            }
            if st.dwPacketNumber != packet[i] {
                packet[i] = st.dwPacketNumber;
                if let Some(mut s) = xinput_to_pad(&st.Gamepad) {
                    s.timestamp_us = pc_core::time::now_us();
                    shared.sink.state(&id, &s);
                }
            }
        }
        if timer != 0 {
            unsafe { WaitForSingleObject(timer, INFINITE) };
        } else {
            unsafe { Sleep(1) };
        }
    }
    if timer != 0 {
        unsafe { CloseHandle(timer) };
    }
}

/// XInput's gamepad struct matches the XUSB report layout.
fn xinput_to_pad(g: &XINPUT_GAMEPAD) -> Option<PadState> {
    let mut r = [0u8; 20];
    r[1] = 0x14;
    r[2..4].copy_from_slice(&g.wButtons.to_le_bytes());
    r[4] = g.bLeftTrigger;
    r[5] = g.bRightTrigger;
    r[6..8].copy_from_slice(&g.sThumbLX.to_le_bytes());
    r[8..10].copy_from_slice(&g.sThumbLY.to_le_bytes());
    r[10..12].copy_from_slice(&g.sThumbRX.to_le_bytes());
    r[12..14].copy_from_slice(&g.sThumbRY.to_le_bytes());
    pc_protocols::xbox::x360_parse(&r)
}

/// Running Windows backend.
pub struct WindowsBackend {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl WindowsBackend {
    pub fn start(sink: Arc<dyn Sink>) -> std::io::Result<Self> {
        let shared = Arc::new(Shared { sink, running: AtomicBool::new(true), open: Mutex::new(HashSet::new()) });
        scan_hid(&shared);
        let mut threads = Vec::new();
        let sh = Arc::clone(&shared);
        threads.push(std::thread::Builder::new().name("pc-input-xinput".into()).spawn(move || run_xinput(sh))?);
        let sh = Arc::clone(&shared);
        threads.push(std::thread::Builder::new().name("pc-input-hotplug".into()).spawn(move || {
            while sh.running.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_secs(2));
                scan_hid(&sh);
            }
        })?);
        Ok(Self { shared, threads })
    }
}

impl Backend for WindowsBackend {
    fn apis(&self) -> &'static [&'static str] {
        &["HID", "XInput"]
    }
}

impl Drop for WindowsBackend {
    fn drop(&mut self) {
        self.shared.running.store(false, Ordering::Release);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn struct_sizes_match_win32() {
        assert_eq!(std::mem::size_of::<XINPUT_STATE>(), 16);
        assert_eq!(std::mem::size_of::<HIDD_ATTRIBUTES>(), 12);
        assert_eq!(
            std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>(),
            if cfg!(target_pointer_width = "64") { 32 } else { 28 }
        );
    }

    #[test]
    fn xinput_state_maps_like_xusb() {
        let g = XINPUT_GAMEPAD { wButtons: 0x1000 | 0x0400, bRightTrigger: 255, sThumbLY: 32767, ..Default::default() };
        let s = xinput_to_pad(&g).unwrap();
        assert!(s.pressed(pc_core::Buttons::SOUTH | pc_core::Buttons::GUIDE));
        assert_eq!(s.rt, 65535);
        assert_eq!(s.ly, 32767);
    }

    #[test]
    fn hid_enumeration_runs() {
        // Smoke test: enumeration must not crash on a CI machine without pads.
        let _ = hid_paths();
    }
}
