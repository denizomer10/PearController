//! User-mode client of the PearBus Windows driver.
//!
//! PearBus is a generic virtual USB bus: each virtual controller is plugged
//! in with its complete USB identity ([`crate::usb::UsbDevice`]), input
//! reports are pushed with one `DeviceIoControl` per state, and a waiter
//! thread receives host output (rumble, LEDs, HID output reports) and turns
//! it into [`Feedback`] — or, for the Switch Pro handshake, into replies.
//!
//! Devices belong to the handle that plugged them in: if PearController
//! exits or crashes, Windows closes the handle and the driver unplugs them.

#![allow(non_camel_case_types, clippy::upper_case_acronyms)]

use crate::usb::UsbDevice;
use pc_core::io::{Feedback, VirtualPad};
use pc_core::{OutputKind, PadState};
use pearbus_proto as proto;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

type HANDLE = isize;
type BOOL = i32;
const INVALID_HANDLE_VALUE: HANDLE = -1;
const DIGCF_PRESENT: u32 = 0x02;
const DIGCF_DEVICEINTERFACE: u32 = 0x10;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ_WRITE: u32 = 3;
const OPEN_EXISTING: u32 = 3;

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
    cb_size: u32,
    guid: GUID,
    flags: u32,
    reserved: usize,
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
    fn DeviceIoControl(
        h: HANDLE,
        code: u32,
        input: *const c_void,
        in_len: u32,
        output: *mut c_void,
        out_len: u32,
        returned: *mut u32,
        overlapped: *mut c_void,
    ) -> BOOL;
    fn CloseHandle(h: HANDLE) -> BOOL;
    fn GetCurrentProcessId() -> u32;
}

fn interface_guid() -> GUID {
    let (data1, data2, data3, data4) = proto::INTERFACE_GUID;
    GUID { data1, data2, data3, data4 }
}

/// Path of the first PearBus control interface.
fn device_path() -> Option<Vec<u16>> {
    unsafe {
        let guid = interface_guid();
        let set = SetupDiGetClassDevsW(&guid, std::ptr::null(), 0, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE);
        if set == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut data = SP_DEVICE_INTERFACE_DATA {
            cb_size: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            guid: GUID::default(),
            flags: 0,
            reserved: 0,
        };
        let mut path = None;
        if SetupDiEnumDeviceInterfaces(set, std::ptr::null(), &guid, 0, &mut data) != 0 {
            let mut required = 0u32;
            SetupDiGetDeviceInterfaceDetailW(
                set,
                &mut data,
                std::ptr::null_mut(),
                0,
                &mut required,
                std::ptr::null_mut(),
            );
            if required >= 8 {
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
                ) != 0
                {
                    let mut units: Vec<u16> = buf[4..]
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .take_while(|&c| c != 0)
                        .collect();
                    units.push(0);
                    path = Some(units);
                }
            }
        }
        SetupDiDestroyDeviceInfoList(set);
        path
    }
}

/// An open handle to the PearBus control device.
struct Bus(HANDLE);

// The handle is a kernel object usable from any thread.
unsafe impl Send for Bus {}
unsafe impl Sync for Bus {}

impl Bus {
    fn open() -> std::io::Result<Self> {
        let path = device_path()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "PearBus driver is not installed"))?;
        let h = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                0,
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Self(h))
    }

    fn ioctl(&self, code: u32, input: &[u8], output: &mut [u8]) -> std::io::Result<usize> {
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                self.0,
                code,
                input.as_ptr().cast(),
                input.len() as u32,
                output.as_mut_ptr().cast(),
                output.len() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(returned as usize)
    }

    fn version(&self) -> std::io::Result<u32> {
        let mut out = [0u8; 4];
        self.ioctl(proto::IOCTL_VERSION, &[], &mut out)?;
        Ok(u32::from_le_bytes(out))
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

/// Whether the PearBus control device can be opened.
pub fn available() -> bool {
    Bus::open().and_then(|b| b.version()).is_ok_and(|v| v == proto::PROTOCOL_VERSION)
}

static NEXT_SERIAL: AtomicU32 = AtomicU32::new(1);

struct Shared {
    bus: Bus,
    serial: u32,
    device: Mutex<UsbDevice>,
    last: Mutex<PadState>,
    feedback: Mutex<VecDeque<Feedback>>,
    running: AtomicBool,
}

impl Shared {
    fn submit(&self, endpoint: u8, report: &[u8]) -> std::io::Result<()> {
        let packet = proto::SubmitHeader { serial: self.serial, endpoint, len: report.len() as u16 }.encode(report);
        self.bus.ioctl(proto::IOCTL_SUBMIT, &packet, &mut []).map(|_| ())
    }
}

/// Receives host output for one device on its own handle (a blocking
/// request on the shared handle would serialize the input path behind it).
fn waiter(shared: Arc<Shared>, bus: Bus) {
    let serial = shared.serial.to_le_bytes();
    let mut buf = vec![0u8; proto::OutputHeader::SIZE + proto::MAX_REPORT];
    while shared.running.load(Ordering::Acquire) {
        let Ok(n) = bus.ioctl(proto::IOCTL_WAIT_OUTPUT, &serial, &mut buf) else { break };
        let Some((h, data)) = proto::OutputHeader::decode(&buf[..n]) else { continue };
        let kind = match h.kind {
            1 => proto::OutputKind::Interrupt,
            2 => proto::OutputKind::SetReport,
            _ => proto::OutputKind::Control,
        };
        let out = proto::Output { kind, target: h.target, data: data.to_vec() };
        let state = *shared.last.lock().unwrap();
        let (replies, fb, endpoint) = {
            let mut d = shared.device.lock().unwrap();
            let (r, f) = d.handle_output(&out, &state);
            (r, f, d.in_endpoint)
        };
        for r in replies {
            let _ = shared.submit(endpoint, &r);
        }
        if !fb.is_empty() {
            let mut q = shared.feedback.lock().unwrap();
            q.extend(fb);
            while q.len() > 64 {
                q.pop_front();
            }
        }
    }
}

/// A controller on the PearBus virtual USB bus.
pub struct PearBusPad {
    kind: OutputKind,
    shared: Arc<Shared>,
    waiter: Option<JoinHandle<()>>,
}

impl PearBusPad {
    pub fn create(kind: OutputKind, _index: u8) -> std::io::Result<Self> {
        let bus = Bus::open()?;
        let version = bus.version()?;
        if version != proto::PROTOCOL_VERSION {
            return Err(std::io::Error::other(format!(
                "PearBus driver speaks protocol {version}, PearController needs {} — reinstall the driver",
                proto::PROTOCOL_VERSION
            )));
        }
        // Unique across processes: process id in the high half.
        let pid = unsafe { GetCurrentProcessId() } & 0xFFFF;
        let mut attempt = 0;
        let (serial, device) = loop {
            let serial = (pid << 16) | (NEXT_SERIAL.fetch_add(1, Ordering::Relaxed) & 0xFFFF);
            let device = UsbDevice::new(kind, serial).ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::Unsupported, "no USB identity for this output")
            })?;
            match bus.ioctl(proto::IOCTL_PLUGIN, &device.identity.encode(), &mut []) {
                Ok(_) => break (serial, device),
                // ERROR_ALREADY_EXISTS / name collision: try the next serial.
                Err(e) if attempt < 8 && e.raw_os_error() == Some(183) => attempt += 1,
                Err(e) => return Err(e),
            }
        };
        let shared = Arc::new(Shared {
            bus,
            serial,
            device: Mutex::new(device),
            last: Mutex::new(PadState::default()),
            feedback: Mutex::new(VecDeque::new()),
            running: AtomicBool::new(true),
        });
        let waiter_bus = Bus::open()?;
        let sh = Arc::clone(&shared);
        let waiter =
            std::thread::Builder::new().name("pc-output-pearbus".into()).spawn(move || waiter(sh, waiter_bus))?;
        Ok(Self { kind, shared, waiter: Some(waiter) })
    }
}

impl VirtualPad for PearBusPad {
    fn kind(&self) -> OutputKind {
        self.kind
    }

    fn submit(&mut self, s: &PadState) -> std::io::Result<()> {
        *self.shared.last.lock().unwrap() = *s;
        let (report, endpoint) = {
            let mut d = self.shared.device.lock().unwrap();
            (d.input_report(s), d.in_endpoint)
        };
        match report {
            Some(r) => self.shared.submit(endpoint, &r),
            None => Ok(()),
        }
    }

    fn take_feedback(&mut self) -> Option<Feedback> {
        self.shared.feedback.lock().unwrap().pop_front()
    }
}

impl Drop for PearBusPad {
    fn drop(&mut self) {
        self.shared.running.store(false, Ordering::Release);
        // Unplugging also completes the waiter's pending request.
        let _ = self.shared.bus.ioctl(proto::IOCTL_UNPLUG, &self.shared.serial.to_le_bytes(), &mut []);
        if let Some(t) = self.waiter.take() {
            let _ = t.join();
        }
    }
}

/// Create a virtual controller on PearBus.
pub fn create(kind: OutputKind, index: u8) -> std::io::Result<Box<dyn VirtualPad>> {
    Ok(Box::new(PearBusPad::create(kind, index)?))
}

/// Install the PearBus driver (elevates once). See [`crate::install`].
pub fn install() -> std::io::Result<()> {
    crate::install::install_pearbus()
}
