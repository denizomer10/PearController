//! Linux input backend.
//!
//! * `hidraw` — raw reports for Sony, Nintendo and Bluetooth Xbox pads,
//!   decoded by the shared [`Decoder`].
//! * `evdev` — wired Xbox pads bound to the `xpad` driver (no hidraw node).
//!
//! One blocking reader thread per device (no polling); `inotify` on `/dev`
//! (and `/dev/input`) for hot-plug.

use crate::decoder::{Decoder, InitStep};
use crate::feedback::FeedbackEncoder;
use crate::{Backend, Sink};
use pc_core::io::{DeviceInfo, Feedback, FeedbackSink, Transport};
use pc_core::pad::{trigger_from, Buttons, PadState};
use pc_core::DeviceKind;
use std::collections::HashSet;
use std::ffi::{c_char, c_int, c_ulong, CString};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

extern "C" {
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    fn inotify_init1(flags: c_int) -> c_int;
    fn inotify_add_watch(fd: c_int, path: *const c_char, mask: u32) -> c_int;
    fn close(fd: c_int) -> c_int;
}

const IN_CREATE: u32 = 0x100;
const IN_ATTRIB: u32 = 0x004;
const IN_CLOEXEC: c_int = 0o2000000;

/// `_IOC(dir, type, nr, size)` as used by the generic Linux ioctl encoding.
const fn ioc(dir: u64, ty: u8, nr: u8, size: u64) -> c_ulong {
    ((dir << 30) | (size << 16) | ((ty as u64) << 8) | nr as u64) as c_ulong
}

/// `EVIOCGRAB` = `_IOW('E', 0x90, int)`.
const EVIOCGRAB: c_ulong = ioc(1, b'E', 0x90, 4);

/// Exclusively grab the evdev nodes the kernel created for a hidraw device,
/// so other applications stop seeing the physical pad. Released on drop.
fn grab_siblings(hidraw: &Path) -> Vec<File> {
    let mut grabbed = Vec::new();
    if !crate::hide_physical() {
        return grabbed;
    }
    let Some(name) = hidraw.file_name() else { return grabbed };
    let inputs = Path::new("/sys/class/hidraw").join(name).join("device/input");
    let Ok(dir) = std::fs::read_dir(inputs) else { return grabbed };
    for input in dir.flatten() {
        let Ok(nodes) = std::fs::read_dir(input.path()) else { continue };
        for n in nodes.flatten() {
            let fname = n.file_name().to_string_lossy().into_owned();
            if fname.starts_with("event") {
                if let Ok(f) = File::open(Path::new("/dev/input").join(&fname)) {
                    if unsafe { ioctl(f.as_raw_fd(), EVIOCGRAB, 1 as c_int) } == 0 {
                        grabbed.push(f);
                    }
                }
            }
        }
    }
    grabbed
}

fn hidiocgfeature(len: usize) -> c_ulong {
    ioc(3, b'H', 0x07, len as u64)
}

fn eviocgabs(axis: u16) -> c_ulong {
    ioc(2, b'E', 0x40 + axis as u8, 24)
}

/// `HID_ID=0003:0000054C:00000CE6` → (bus, vid, pid).
pub fn parse_hid_id(v: &str) -> Option<(u16, u16, u16)> {
    let mut it = v.split(':');
    let bus = u16::from_str_radix(it.next()?, 16).ok()?;
    let vid = u32::from_str_radix(it.next()?, 16).ok()? as u16;
    let pid = u32::from_str_radix(it.next()?, 16).ok()? as u16;
    Some((bus, vid, pid))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HidrawInfo {
    pub node: PathBuf,
    pub bus: u16,
    pub vid: u16,
    pub pid: u16,
    pub name: String,
    pub uniq: String,
}

/// Parse a hidraw device's `uevent` file.
pub fn parse_uevent(node: PathBuf, text: &str) -> Option<HidrawInfo> {
    let mut id = None;
    let (mut name, mut uniq) = (String::new(), String::new());
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("HID_ID=") {
            id = parse_hid_id(v);
        } else if let Some(v) = line.strip_prefix("HID_NAME=") {
            name = v.to_string();
        } else if let Some(v) = line.strip_prefix("HID_UNIQ=") {
            uniq = v.to_string();
        }
    }
    let (bus, vid, pid) = id?;
    Some(HidrawInfo { node, bus, vid, pid, name, uniq })
}

fn list_hidraw() -> Vec<HidrawInfo> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/sys/class/hidraw") else { return out };
    for e in dir.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let uevent = e.path().join("device/uevent");
        if let Ok(text) = std::fs::read_to_string(uevent) {
            if let Some(info) = parse_uevent(Path::new("/dev").join(&name), &text) {
                out.push(info);
            }
        }
    }
    out
}

struct Shared {
    sink: Arc<dyn Sink>,
    running: AtomicBool,
    open: Mutex<HashSet<PathBuf>>,
}

fn run_hidraw(shared: Arc<Shared>, info: HidrawInfo, kind: DeviceKind) {
    crate::boost_current_thread();
    let transport = if info.bus == 0x05 { Transport::Bluetooth } else { Transport::Usb };
    let file = OpenOptions::new().read(true).write(true).open(&info.node).or_else(|_| File::open(&info.node));
    let Ok(mut file) = file else {
        shared.open.lock().unwrap().remove(&info.node);
        return;
    };
    let mut decoder = Decoder::new(kind, transport);
    let _grabbed = grab_siblings(&info.node);
    for step in decoder.init_steps() {
        match step {
            InitStep::Output(r) => {
                let _ = file.write_all(&r);
            }
            InitStep::GetFeature { id, len } => {
                let mut buf = vec![0u8; len];
                buf[0] = id;
                unsafe { ioctl(file.as_raw_fd(), hidiocgfeature(len), buf.as_mut_ptr()) };
            }
        }
    }
    let id = if info.uniq.is_empty() {
        format!("hidraw:{}", info.node.display())
    } else {
        format!("{}:{}", if transport == Transport::Bluetooth { "bt" } else { "usb" }, info.uniq)
    };
    let name = if info.name.is_empty() { kind.display_name().to_string() } else { info.name.clone() };
    let fb: Option<Box<dyn FeedbackSink>> = file.try_clone().ok().map(|f| {
        Box::new(HidrawFeedback { file: f, encoder: FeedbackEncoder::new(kind, transport) }) as Box<dyn FeedbackSink>
    });
    shared.sink.connected(
        &DeviceInfo { id: id.clone(), name, kind, transport, vendor_id: info.vid, product_id: info.pid },
        fb,
    );
    let mut buf = [0u8; 512];
    while shared.running.load(Ordering::Relaxed) {
        match file.read(&mut buf) {
            Ok(n) if n > 0 => {
                if let Some(mut s) = decoder.decode(&buf[..n]) {
                    s.timestamp_us = pc_core::time::now_us();
                    shared.sink.state(&id, &s);
                }
            }
            _ => break,
        }
    }
    shared.sink.disconnected(&id);
    shared.open.lock().unwrap().remove(&info.node);
}

/// Writes output reports to a hidraw node.
struct HidrawFeedback {
    file: File,
    encoder: FeedbackEncoder,
}

impl FeedbackSink for HidrawFeedback {
    fn send(&mut self, fb: Feedback) -> std::io::Result<()> {
        match self.encoder.encode(fb) {
            Some(r) => self.file.write_all(&r),
            None => Ok(()),
        }
    }
}

// ---------------------------------------------------------------------------
// evdev (xpad)
// ---------------------------------------------------------------------------

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_ABS: u16 = 3;

const KEYS: [(u16, Buttons); 11] = [
    (0x130, Buttons::SOUTH),
    (0x131, Buttons::EAST),
    (0x133, Buttons::NORTH),
    (0x134, Buttons::WEST),
    (0x136, Buttons::L1),
    (0x137, Buttons::R1),
    (0x13A, Buttons::SELECT),
    (0x13B, Buttons::START),
    (0x13C, Buttons::GUIDE),
    (0x13D, Buttons::L3),
    (0x13E, Buttons::R3),
];

#[derive(Clone, Copy, Default)]
struct AbsRange {
    min: i32,
    max: i32,
}

impl AbsRange {
    fn axis(&self, v: i32) -> i16 {
        let span = (self.max - self.min).max(1) as i64;
        (((v - self.min) as i64 * 65535 / span) - 32768).clamp(-32768, 32767) as i16
    }
    fn trigger(&self, v: i32) -> u16 {
        trigger_from((v - self.min).max(0) as u32, (self.max - self.min).max(1) as u32)
    }
}

fn abs_range(fd: c_int, axis: u16) -> AbsRange {
    let mut info = [0i32; 6];
    let ok = unsafe { ioctl(fd, eviocgabs(axis), info.as_mut_ptr()) } == 0;
    if ok && info[2] > info[1] {
        AbsRange { min: info[1], max: info[2] }
    } else {
        AbsRange { min: -32768, max: 32767 }
    }
}

/// Apply one evdev event to `s`; returns true on `SYN_REPORT`.
fn apply_event(s: &mut PadState, ranges: &[AbsRange; 6], ty: u16, code: u16, value: i32) -> bool {
    match ty {
        EV_SYN if code == 0 => return true,
        EV_KEY => {
            if let Some((_, b)) = KEYS.iter().find(|(c, _)| *c == code) {
                s.buttons.set(*b, value != 0);
            }
        }
        EV_ABS => match code {
            0 => s.lx = ranges[0].axis(value),
            1 => s.ly = ranges[1].axis(value).saturating_neg(),
            2 => s.lt = ranges[2].trigger(value),
            3 => s.rx = ranges[3].axis(value),
            4 => s.ry = ranges[4].axis(value).saturating_neg(),
            5 => s.rt = ranges[5].trigger(value),
            0x10 => {
                s.buttons.set(Buttons::DPAD_LEFT, value < 0);
                s.buttons.set(Buttons::DPAD_RIGHT, value > 0);
            }
            0x11 => {
                s.buttons.set(Buttons::DPAD_UP, value < 0);
                s.buttons.set(Buttons::DPAD_DOWN, value > 0);
            }
            _ => {}
        },
        _ => {}
    }
    false
}

/// Force-feedback rumble on an evdev node (xpad).
struct EvdevRumble {
    file: File,
    effect: i16,
}

/// `EVIOCSFF` = `_IOW('E', 0x80, struct ff_effect)` (48 bytes on 64-bit).
const EVIOCSFF: c_ulong = ioc(1, b'E', 0x80, 48);
const EV_FF: u16 = 0x15;
const FF_RUMBLE: u16 = 0x50;

impl FeedbackSink for EvdevRumble {
    fn send(&mut self, fb: Feedback) -> std::io::Result<()> {
        let Feedback::Rumble { strong, weak } = fb else { return Ok(()) };
        // struct ff_effect: type, id, direction, trigger(4), replay(4), union at 16.
        let mut effect = [0u8; 48];
        effect[0..2].copy_from_slice(&FF_RUMBLE.to_ne_bytes());
        effect[2..4].copy_from_slice(&self.effect.to_ne_bytes());
        effect[10..12].copy_from_slice(&1000u16.to_ne_bytes()); // replay length (ms)
        effect[16..18].copy_from_slice(&(strong as u16 * 257).to_ne_bytes());
        effect[18..20].copy_from_slice(&(weak as u16 * 257).to_ne_bytes());
        if unsafe { ioctl(self.file.as_raw_fd(), EVIOCSFF, effect.as_mut_ptr()) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        self.effect = i16::from_ne_bytes([effect[2], effect[3]]);
        let mut ev = [0u8; 24];
        ev[16..18].copy_from_slice(&EV_FF.to_ne_bytes());
        ev[18..20].copy_from_slice(&(self.effect as u16).to_ne_bytes());
        ev[20..24].copy_from_slice(&i32::from(strong != 0 || weak != 0).to_ne_bytes());
        self.file.write_all(&ev)
    }
}

fn read_sys(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

fn run_evdev(shared: Arc<Shared>, node: PathBuf, kind: DeviceKind, vid: u16, pid: u16, name: String) {
    crate::boost_current_thread();
    let Ok(mut file) = File::open(&node) else {
        shared.open.lock().unwrap().remove(&node);
        return;
    };
    let fd = file.as_raw_fd();
    if crate::hide_physical() {
        // We keep receiving events on our grabbed descriptor; others do not.
        unsafe { ioctl(fd, EVIOCGRAB, 1 as c_int) };
    }
    let ranges = [0u16, 1, 2, 3, 4, 5].map(|a| abs_range(fd, a));
    let id = format!("evdev:{}", node.display());
    let fb: Option<Box<dyn FeedbackSink>> = OpenOptions::new()
        .write(true)
        .open(&node)
        .ok()
        .map(|f| Box::new(EvdevRumble { file: f, effect: -1 }) as Box<dyn FeedbackSink>);
    shared.sink.connected(
        &DeviceInfo { id: id.clone(), name, kind, transport: Transport::Usb, vendor_id: vid, product_id: pid },
        fb,
    );
    let mut state = PadState::default();
    // struct input_event on 64-bit: timeval (16) + type (2) + code (2) + value (4).
    let mut buf = [0u8; 24 * 64];
    'outer: while shared.running.load(Ordering::Relaxed) {
        match file.read(&mut buf) {
            Ok(n) if n >= 24 => {
                for ev in buf[..n - n % 24].as_chunks::<24>().0.iter() {
                    let ty = u16::from_ne_bytes([ev[16], ev[17]]);
                    let code = u16::from_ne_bytes([ev[18], ev[19]]);
                    let value = i32::from_ne_bytes([ev[20], ev[21], ev[22], ev[23]]);
                    if apply_event(&mut state, &ranges, ty, code, value) {
                        state.timestamp_us = pc_core::time::now_us();
                        shared.sink.state(&id, &state);
                    }
                }
            }
            _ => break 'outer,
        }
    }
    shared.sink.disconnected(&id);
    shared.open.lock().unwrap().remove(&node);
}

fn scan(shared: &Arc<Shared>) {
    for info in list_hidraw() {
        let Some(kind) = pc_protocols::devices::classify(info.vid, info.pid) else { continue };
        // Wired Xbox pads on hidraw (rare) still use GIP/XUSB, read via evdev instead.
        if info.bus == 0x03 && kind.family() == pc_core::Family::Xbox {
            continue;
        }
        if !shared.open.lock().unwrap().insert(info.node.clone()) {
            continue;
        }
        let sh = Arc::clone(shared);
        let _ = std::thread::Builder::new().name("pc-input-hidraw".into()).spawn(move || run_hidraw(sh, info, kind));
    }
    let Ok(dir) = std::fs::read_dir("/sys/class/input") else { return };
    for e in dir.flatten() {
        let fname = e.file_name().to_string_lossy().into_owned();
        if !fname.starts_with("event") {
            continue;
        }
        let dev = e.path().join("device");
        let hex = |f: &str| read_sys(&dev.join("id").join(f)).and_then(|v| u16::from_str_radix(&v, 16).ok());
        let (Some(vid), Some(pid), Some(bus)) = (hex("vendor"), hex("product"), hex("bustype")) else { continue };
        let Some(kind) = pc_protocols::devices::classify(vid, pid) else { continue };
        // Only wired Xbox pads (xpad) are read through evdev.
        if kind.family() != pc_core::Family::Xbox || bus != 0x03 {
            continue;
        }
        let node = Path::new("/dev/input").join(&fname);
        if !shared.open.lock().unwrap().insert(node.clone()) {
            continue;
        }
        let name = read_sys(&dev.join("name")).unwrap_or_else(|| kind.display_name().into());
        let sh = Arc::clone(shared);
        let _ = std::thread::Builder::new()
            .name("pc-input-evdev".into())
            .spawn(move || run_evdev(sh, node, kind, vid, pid, name));
    }
}

/// Running Linux backend.
pub struct LinuxBackend {
    shared: Arc<Shared>,
    watcher: Option<JoinHandle<()>>,
    inotify_fd: c_int,
}

impl LinuxBackend {
    pub fn start(sink: Arc<dyn Sink>) -> std::io::Result<Self> {
        let shared = Arc::new(Shared { sink, running: AtomicBool::new(true), open: Mutex::new(HashSet::new()) });
        scan(&shared);
        let fd = unsafe { inotify_init1(IN_CLOEXEC) };
        if fd >= 0 {
            for dir in ["/dev", "/dev/input"] {
                let c = CString::new(dir).unwrap();
                unsafe { inotify_add_watch(fd, c.as_ptr(), IN_CREATE | IN_ATTRIB) };
            }
        }
        let sh = Arc::clone(&shared);
        let watcher = std::thread::Builder::new().name("pc-input-hotplug".into()).spawn(move || {
            let mut buf = [0u8; 4096];
            while sh.running.load(Ordering::Relaxed) {
                if fd >= 0 {
                    // Blocks until something appears in /dev; permissions may
                    // be applied by udev just after creation, so settle briefly.
                    let n = unsafe { libc_read(fd, buf.as_mut_ptr().cast(), buf.len()) };
                    if n <= 0 {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(150));
                } else {
                    std::thread::sleep(Duration::from_secs(2));
                }
                if sh.running.load(Ordering::Relaxed) {
                    scan(&sh);
                }
            }
        })?;
        Ok(Self { shared, watcher: Some(watcher), inotify_fd: fd })
    }
}

extern "C" {
    #[link_name = "read"]
    fn libc_read(fd: c_int, buf: *mut std::ffi::c_void, len: usize) -> isize;
}

impl Backend for LinuxBackend {
    fn apis(&self) -> &'static [&'static str] {
        &["hidraw", "evdev", "inotify"]
    }
}

impl Drop for LinuxBackend {
    fn drop(&mut self) {
        self.shared.running.store(false, Ordering::Release);
        if self.inotify_fd >= 0 {
            unsafe { close(self.inotify_fd) };
        }
        // Device readers exit on their next report or on unplug.
        drop(self.watcher.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uevent_parsing() {
        let text = "DRIVER=playstation\nHID_ID=0005:0000054C:00000CE6\nHID_NAME=DualSense Wireless Controller\nHID_PHYS=aa\nHID_UNIQ=a0:b1:c2:d3:e4:f5\n";
        let info = parse_uevent(PathBuf::from("/dev/hidraw3"), text).unwrap();
        assert_eq!((info.bus, info.vid, info.pid), (5, 0x054C, 0x0CE6));
        assert_eq!(info.name, "DualSense Wireless Controller");
        assert_eq!(info.uniq, "a0:b1:c2:d3:e4:f5");
    }

    #[test]
    fn ioctl_numbers() {
        // HIDIOCGFEATURE(64) and EVIOCGABS(ABS_X) as defined by the kernel headers.
        assert_eq!(hidiocgfeature(64), 0xC040_4807);
        assert_eq!(eviocgabs(0), 0x8018_4540);
        assert_eq!(EVIOCGRAB, 0x4004_4590);
    }

    #[test]
    fn evdev_events_build_state() {
        let ranges = [
            AbsRange { min: -32768, max: 32767 },
            AbsRange { min: -32768, max: 32767 },
            AbsRange { min: 0, max: 255 },
            AbsRange { min: -32768, max: 32767 },
            AbsRange { min: -32768, max: 32767 },
            AbsRange { min: 0, max: 255 },
        ];
        let mut s = PadState::default();
        assert!(!apply_event(&mut s, &ranges, EV_KEY, 0x130, 1));
        apply_event(&mut s, &ranges, EV_ABS, 1, -32768); // stick up
        apply_event(&mut s, &ranges, EV_ABS, 5, 255);
        apply_event(&mut s, &ranges, EV_ABS, 0x11, -1);
        assert!(apply_event(&mut s, &ranges, EV_SYN, 0, 0));
        assert!(s.pressed(Buttons::SOUTH | Buttons::DPAD_UP));
        assert_eq!(s.ly, 32767);
        assert_eq!(s.rt, 65535);
    }
}
