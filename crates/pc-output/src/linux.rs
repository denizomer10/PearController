//! Linux virtual controllers.
//!
//! * Xbox 360 / Xbox One identities: `uinput` evdev devices with the xpad
//!   button/axis layout and force-feedback rumble.
//! * DualShock 4, DualSense, Switch Pro: `uhid` HID devices with our report
//!   descriptors; kernel drivers (`hid-playstation`, `hid-nintendo`) bind to
//!   them like to real pads. A responder thread answers GET_REPORT requests
//!   and output reports (Switch handshake) immediately.

use pc_core::io::Feedback;
use pc_core::{Buttons, OutputKind, PadState};
use pc_protocols::descriptors;
use pc_protocols::nintendo::pro_emu::SwitchProEmu;
use pc_protocols::sony::{self, SonyEncoder, SonyModel};
use std::ffi::{c_int, c_ulong};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

extern "C" {
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    fn poll(fds: *mut PollFd, n: u64, timeout_ms: c_int) -> c_int;
}

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

const O_NONBLOCK: i32 = 0o4000;
const POLLIN: i16 = 1;

const fn ioc(dir: u64, ty: u8, nr: u8, size: u64) -> c_ulong {
    ((dir << 30) | (size << 16) | ((ty as u64) << 8) | nr as u64) as c_ulong
}

// uinput ioctls.
const UI_DEV_CREATE: c_ulong = ioc(0, b'U', 1, 0);
const UI_DEV_DESTROY: c_ulong = ioc(0, b'U', 2, 0);
const UI_DEV_SETUP: c_ulong = ioc(1, b'U', 3, 92);
const UI_ABS_SETUP: c_ulong = ioc(1, b'U', 4, 28);
const UI_SET_EVBIT: c_ulong = ioc(1, b'U', 100, 4);
const UI_SET_KEYBIT: c_ulong = ioc(1, b'U', 101, 4);
const UI_SET_ABSBIT: c_ulong = ioc(1, b'U', 103, 4);
const UI_SET_FFBIT: c_ulong = ioc(1, b'U', 107, 4);
const UI_BEGIN_FF_UPLOAD: c_ulong = ioc(3, b'U', 200, 104);
const UI_END_FF_UPLOAD: c_ulong = ioc(1, b'U', 201, 104);
const UI_BEGIN_FF_ERASE: c_ulong = ioc(3, b'U', 202, 12);
const UI_END_FF_ERASE: c_ulong = ioc(1, b'U', 203, 12);

const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_ABS: u16 = 0x03;
const EV_FF: u16 = 0x15;
const EV_UINPUT: u16 = 0x0101;
const UI_FF_UPLOAD: u16 = 1;
const UI_FF_ERASE: u16 = 2;
const FF_RUMBLE: u16 = 0x50;

const XPAD_KEYS: [(u16, Buttons); 11] = [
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

fn event(ty: u16, code: u16, value: i32) -> [u8; 24] {
    let mut e = [0u8; 24];
    e[16..18].copy_from_slice(&ty.to_ne_bytes());
    e[18..20].copy_from_slice(&code.to_ne_bytes());
    e[20..24].copy_from_slice(&value.to_ne_bytes());
    e
}

fn check(rc: c_int) -> std::io::Result<()> {
    if rc < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// `uinput` Xbox 360 / Xbox One pad.
pub struct UinputPad {
    file: File,
    kind: OutputKind,
    trigger_max: i32,
    last: Option<PadState>,
    /// Uploaded rumble effects: id → (strong, weak).
    effects: Vec<(i16, u16, u16)>,
    feedback: Vec<Feedback>,
}

impl UinputPad {
    pub fn create(kind: OutputKind, index: u8) -> std::io::Result<Self> {
        let file = OpenOptions::new().read(true).write(true).custom_flags(O_NONBLOCK).open("/dev/uinput")?;
        let fd = file.as_raw_fd();
        let (vid, pid) = kind.usb_ids().unwrap_or((0x045E, 0x028E));
        let (name, trigger_max) = match kind {
            OutputKind::XboxOne => ("Microsoft X-Box One S pad", 1023),
            _ => ("Microsoft X-Box 360 pad", 255),
        };
        unsafe {
            for ev in [EV_KEY, EV_ABS, EV_FF] {
                check(ioctl(fd, UI_SET_EVBIT, ev as c_int))?;
            }
            for (code, _) in XPAD_KEYS {
                check(ioctl(fd, UI_SET_KEYBIT, code as c_int))?;
            }
            check(ioctl(fd, UI_SET_FFBIT, FF_RUMBLE as c_int))?;
            for (code, min, max, fuzz, flat) in [
                (0u16, -32768, 32767, 16, 128),
                (1, -32768, 32767, 16, 128),
                (3, -32768, 32767, 16, 128),
                (4, -32768, 32767, 16, 128),
                (2, 0, trigger_max, 0, 0),
                (5, 0, trigger_max, 0, 0),
                (0x10, -1, 1, 0, 0),
                (0x11, -1, 1, 0, 0),
            ] {
                check(ioctl(fd, UI_SET_ABSBIT, code as c_int))?;
                // struct uinput_abs_setup { u16 code; (pad); struct input_absinfo { value, min, max, fuzz, flat, res } }
                let mut s = [0u8; 28];
                s[0..2].copy_from_slice(&code.to_ne_bytes());
                for (i, v) in [0i32, min, max, fuzz, flat, 0].iter().enumerate() {
                    s[4 + i * 4..8 + i * 4].copy_from_slice(&v.to_ne_bytes());
                }
                check(ioctl(fd, UI_ABS_SETUP, s.as_ptr()))?;
            }
            // struct uinput_setup { input_id { bustype, vendor, product, version }; name[80]; ff_effects_max }
            let mut setup = [0u8; 92];
            for (i, v) in [0x03u16, vid, pid, 0x0114].iter().enumerate() {
                setup[i * 2..i * 2 + 2].copy_from_slice(&v.to_ne_bytes());
            }
            let _ = index;
            let n = name.len().min(79);
            setup[8..8 + n].copy_from_slice(&name.as_bytes()[..n]);
            setup[88..92].copy_from_slice(&16u32.to_ne_bytes());
            check(ioctl(fd, UI_DEV_SETUP, setup.as_ptr()))?;
            check(ioctl(fd, UI_DEV_CREATE))?;
        }
        Ok(Self { file, kind, trigger_max, last: None, effects: Vec::new(), feedback: Vec::new() })
    }

    fn events_for(&self, s: &PadState) -> Vec<[u8; 24]> {
        let mut out = Vec::with_capacity(20);
        let prev = self.last;
        for (code, b) in XPAD_KEYS {
            let now = s.buttons.contains(b);
            if prev.is_none_or(|p| p.buttons.contains(b) != now) {
                out.push(event(EV_KEY, code, now as i32));
            }
        }
        let trig = |v: u16| pc_core::pad::trigger_to(v, self.trigger_max as u32) as i32;
        let hat_x = s.buttons.contains(Buttons::DPAD_RIGHT) as i32 - s.buttons.contains(Buttons::DPAD_LEFT) as i32;
        let hat_y = s.buttons.contains(Buttons::DPAD_DOWN) as i32 - s.buttons.contains(Buttons::DPAD_UP) as i32;
        let axes = [
            (0u16, s.lx as i32),
            (1, -(s.ly as i32).max(-32767)),
            (3, s.rx as i32),
            (4, -(s.ry as i32).max(-32767)),
            (2, trig(s.lt)),
            (5, trig(s.rt)),
            (0x10, hat_x),
            (0x11, hat_y),
        ];
        let prev_axes = prev.map(|p| {
            let px = p.buttons.contains(Buttons::DPAD_RIGHT) as i32 - p.buttons.contains(Buttons::DPAD_LEFT) as i32;
            let py = p.buttons.contains(Buttons::DPAD_DOWN) as i32 - p.buttons.contains(Buttons::DPAD_UP) as i32;
            [
                p.lx as i32,
                -(p.ly as i32).max(-32767),
                p.rx as i32,
                -(p.ry as i32).max(-32767),
                trig(p.lt),
                trig(p.rt),
                px,
                py,
            ]
        });
        for (i, (code, v)) in axes.iter().enumerate() {
            if prev_axes.is_none_or(|pa| pa[i] != *v) {
                out.push(event(EV_ABS, *code, *v));
            }
        }
        if !out.is_empty() {
            out.push(event(EV_SYN, 0, 0));
        }
        out
    }

    /// Handle force-feedback requests and play events from the kernel.
    fn pump_ff(&mut self) {
        let fd = self.file.as_raw_fd();
        let mut buf = [0u8; 24 * 16];
        while let Ok(n) = self.file.read(&mut buf) {
            if n < 24 {
                break;
            }
            for ev in buf[..n - n % 24].as_chunks::<24>().0.iter() {
                let ty = u16::from_ne_bytes([ev[16], ev[17]]);
                let code = u16::from_ne_bytes([ev[18], ev[19]]);
                let value = i32::from_ne_bytes([ev[20], ev[21], ev[22], ev[23]]);
                match (ty, code) {
                    (EV_UINPUT, UI_FF_UPLOAD) => {
                        // struct uinput_ff_upload { request_id, retval, effect(48), old(48) }
                        let mut up = [0u8; 104];
                        up[0..4].copy_from_slice(&(value as u32).to_ne_bytes());
                        if unsafe { ioctl(fd, UI_BEGIN_FF_UPLOAD, up.as_mut_ptr()) } == 0 {
                            let e = &up[8..56];
                            let ety = u16::from_ne_bytes([e[0], e[1]]);
                            let id = i16::from_ne_bytes([e[2], e[3]]);
                            if ety == FF_RUMBLE {
                                let strong = u16::from_ne_bytes([e[16], e[17]]);
                                let weak = u16::from_ne_bytes([e[18], e[19]]);
                                self.effects.retain(|x| x.0 != id);
                                self.effects.push((id, strong, weak));
                            }
                            up[4..8].copy_from_slice(&0i32.to_ne_bytes());
                            unsafe { ioctl(fd, UI_END_FF_UPLOAD, up.as_ptr()) };
                        }
                    }
                    (EV_UINPUT, UI_FF_ERASE) => {
                        let mut er = [0u8; 12];
                        er[0..4].copy_from_slice(&(value as u32).to_ne_bytes());
                        if unsafe { ioctl(fd, UI_BEGIN_FF_ERASE, er.as_mut_ptr()) } == 0 {
                            let id = u32::from_ne_bytes([er[8], er[9], er[10], er[11]]) as i16;
                            self.effects.retain(|x| x.0 != id);
                            unsafe { ioctl(fd, UI_END_FF_ERASE, er.as_ptr()) };
                        }
                    }
                    (EV_FF, id) => {
                        let (strong, weak) = if value > 0 {
                            self.effects.iter().find(|x| x.0 == id as i16).map_or((0, 0), |x| (x.1, x.2))
                        } else {
                            (0, 0)
                        };
                        self.feedback.push(Feedback::Rumble { strong: (strong >> 8) as u8, weak: (weak >> 8) as u8 });
                    }
                    _ => {}
                }
            }
        }
    }
}

impl pc_core::io::VirtualPad for UinputPad {
    fn kind(&self) -> OutputKind {
        self.kind
    }

    fn submit(&mut self, s: &PadState) -> std::io::Result<()> {
        let events = self.events_for(s);
        if !events.is_empty() {
            let bytes: Vec<u8> = events.concat();
            self.file.write_all(&bytes)?;
        }
        self.last = Some(*s);
        Ok(())
    }

    fn take_feedback(&mut self) -> Option<Feedback> {
        if self.feedback.is_empty() {
            self.pump_ff();
        }
        if self.feedback.is_empty() {
            None
        } else {
            Some(self.feedback.remove(0))
        }
    }
}

impl Drop for UinputPad {
    fn drop(&mut self) {
        unsafe { ioctl(self.file.as_raw_fd(), UI_DEV_DESTROY) };
    }
}

// ---------------------------------------------------------------------------
// uhid
// ---------------------------------------------------------------------------

const UHID_DESTROY: u32 = 1;
const UHID_OUTPUT: u32 = 6;
const UHID_GET_REPORT: u32 = 9;
const UHID_GET_REPORT_REPLY: u32 = 10;
const UHID_CREATE2: u32 = 11;
const UHID_INPUT2: u32 = 12;
const UHID_SET_REPORT: u32 = 13;
const UHID_SET_REPORT_REPLY: u32 = 14;
/// `sizeof(struct uhid_event)` (packed; the create2 request is the largest member).
const UHID_EVENT_SIZE: usize = 4 + 4372;
const HID_FEATURE_REPORT: u8 = 2;

/// Emulation state shared between the input thread and the responder.
enum Emu {
    Sony { model: SonyModel, encoder: SonyEncoder },
    Switch(SwitchProEmu),
}

struct UhidShared {
    file: File,
    emu: Mutex<Emu>,
    last: Mutex<(PadState, Instant)>,
    feedback: Mutex<Vec<Feedback>>,
    running: AtomicBool,
    mac: [u8; 6],
}

impl UhidShared {
    fn send_input(&self, report: &[u8]) -> std::io::Result<()> {
        let mut ev = vec![0u8; 4 + 2 + report.len()];
        ev[0..4].copy_from_slice(&UHID_INPUT2.to_ne_bytes());
        ev[4..6].copy_from_slice(&(report.len() as u16).to_ne_bytes());
        ev[6..].copy_from_slice(report);
        (&self.file).write_all(&ev)
    }

    fn encode(&self, s: &PadState) -> Vec<u8> {
        match &mut *self.emu.lock().unwrap() {
            Emu::Sony { model: SonyModel::DualSense, encoder } => encoder.dualsense_usb(s).to_vec(),
            Emu::Sony { encoder, .. } => encoder.ds4_usb(s).to_vec(),
            Emu::Switch(emu) => {
                if emu.streaming {
                    emu.input_report(s).to_vec()
                } else {
                    Vec::new()
                }
            }
        }
    }

    /// Answer one kernel request.
    fn handle(&self, ev: &[u8]) {
        let ty = u32::from_ne_bytes([ev[0], ev[1], ev[2], ev[3]]);
        let p = &ev[4..];
        match ty {
            UHID_GET_REPORT => {
                let id = u32::from_ne_bytes([p[0], p[1], p[2], p[3]]);
                let (rnum, rtype) = (p[4], p[5]);
                let data = match &*self.emu.lock().unwrap() {
                    Emu::Sony { model, .. } if rtype == HID_FEATURE_REPORT => {
                        sony::feature_report(*model, rnum, self.mac)
                    }
                    _ => None,
                };
                let mut reply = vec![0u8; UHID_EVENT_SIZE];
                reply[0..4].copy_from_slice(&UHID_GET_REPORT_REPLY.to_ne_bytes());
                reply[4..8].copy_from_slice(&id.to_ne_bytes());
                match data {
                    Some(d) => {
                        reply[10..12].copy_from_slice(&(d.len() as u16).to_ne_bytes());
                        reply[12..12 + d.len()].copy_from_slice(&d);
                    }
                    None => reply[8..10].copy_from_slice(&5u16.to_ne_bytes()), // EIO
                }
                let _ = (&self.file).write_all(&reply);
            }
            UHID_SET_REPORT => {
                let id = u32::from_ne_bytes([p[0], p[1], p[2], p[3]]);
                let mut reply = vec![0u8; UHID_EVENT_SIZE];
                reply[0..4].copy_from_slice(&UHID_SET_REPORT_REPLY.to_ne_bytes());
                reply[4..8].copy_from_slice(&id.to_ne_bytes());
                let _ = (&self.file).write_all(&reply);
            }
            UHID_OUTPUT => {
                // struct uhid_output_req { data[4096]; u16 size; u8 rtype }
                let size = u16::from_ne_bytes([p[4096], p[4097]]) as usize;
                let data = &p[..size.min(4096)];
                let state = self.last.lock().unwrap().0;
                let (replies, fb) = match &mut *self.emu.lock().unwrap() {
                    Emu::Sony { model, .. } => (Vec::new(), sony::parse_output(*model, data)),
                    Emu::Switch(emu) => emu.handle_output(data, &state),
                };
                for r in replies {
                    let _ = self.send_input(&r);
                }
                if !fb.is_empty() {
                    self.feedback.lock().unwrap().extend(fb);
                }
            }
            _ => {}
        }
    }
}

/// `uhid` DualShock 4 / DualSense / Switch Pro pad.
pub struct UhidPad {
    kind: OutputKind,
    shared: Arc<UhidShared>,
    responder: Option<std::thread::JoinHandle<()>>,
}

impl UhidPad {
    pub fn create(kind: OutputKind, index: u8) -> std::io::Result<Self> {
        let file = OpenOptions::new().read(true).write(true).open("/dev/uhid")?;
        let (vid, pid) = kind.usb_ids().ok_or_else(|| std::io::Error::other("no identity"))?;
        let (name, desc, emu) = match kind {
            OutputKind::DualSense => (
                "Sony Interactive Entertainment DualSense Wireless Controller",
                descriptors::DUALSENSE,
                Emu::Sony { model: SonyModel::DualSense, encoder: SonyEncoder::default() },
            ),
            OutputKind::DualShock4 => (
                "Sony Interactive Entertainment Wireless Controller",
                descriptors::DUALSHOCK4,
                Emu::Sony { model: SonyModel::DualShock4, encoder: SonyEncoder::default() },
            ),
            OutputKind::SwitchPro => (
                "Nintendo Co., Ltd. Pro Controller",
                descriptors::SWITCH_PRO,
                Emu::Switch(SwitchProEmu::new([0x50, 0x43, 0x00, 0x00, 0x00, index])),
            ),
            _ => return Err(std::io::Error::other("not a uhid identity")),
        };
        let mac = [0x50, 0x43, 0x00, 0x00, 0x00, index]; // "PC" locally administered
                                                         // struct uhid_create2_req { name[128]; phys[64]; uniq[64]; u16 rd_size; u16 bus; u32 vendor; u32 product; u32 version; u32 country; u8 rd_data[4096] }
        let mut ev = vec![0u8; UHID_EVENT_SIZE];
        ev[0..4].copy_from_slice(&UHID_CREATE2.to_ne_bytes());
        let r = &mut ev[4..];
        r[..name.len()].copy_from_slice(name.as_bytes());
        let phys = format!("pearcontroller/{index}");
        r[128..128 + phys.len()].copy_from_slice(phys.as_bytes());
        let uniq = mac.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":");
        r[192..192 + uniq.len()].copy_from_slice(uniq.as_bytes());
        r[256..258].copy_from_slice(&(desc.len() as u16).to_ne_bytes());
        r[258..260].copy_from_slice(&0x03u16.to_ne_bytes()); // BUS_USB
        r[260..264].copy_from_slice(&(vid as u32).to_ne_bytes());
        r[264..268].copy_from_slice(&(pid as u32).to_ne_bytes());
        r[268..272].copy_from_slice(&0x0100u32.to_ne_bytes());
        r[276..276 + desc.len()].copy_from_slice(desc);
        (&file).write_all(&ev)?;
        let shared = Arc::new(UhidShared {
            file,
            emu: Mutex::new(emu),
            last: Mutex::new((PadState::default(), Instant::now())),
            feedback: Mutex::new(Vec::new()),
            running: AtomicBool::new(true),
            mac,
        });
        let sh = Arc::clone(&shared);
        let responder = std::thread::Builder::new().name("pc-output-uhid".into()).spawn(move || responder_loop(sh))?;
        Ok(Self { kind, shared, responder: Some(responder) })
    }
}

fn responder_loop(sh: Arc<UhidShared>) {
    let mut buf = vec![0u8; UHID_EVENT_SIZE];
    while sh.running.load(Ordering::Relaxed) {
        let mut pfd = PollFd { fd: sh.file.as_raw_fd(), events: POLLIN, revents: 0 };
        let rc = unsafe { poll(&mut pfd, 1, 8) };
        if rc > 0 && pfd.revents & POLLIN != 0 {
            match (&sh.file).read(&mut buf) {
                Ok(n) if n >= 4 => sh.handle(&buf[..n]),
                _ => {}
            }
        }
        // Keep-alive: some drivers expect a steady report stream even when
        // the physical pad only reports changes (XInput, xpad).
        let (state, at) = *sh.last.lock().unwrap();
        if at.elapsed() >= Duration::from_millis(8) {
            let r = sh.encode(&state);
            if !r.is_empty() {
                let _ = sh.send_input(&r);
            }
            sh.last.lock().unwrap().1 = Instant::now();
        }
    }
}

impl pc_core::io::VirtualPad for UhidPad {
    fn kind(&self) -> OutputKind {
        self.kind
    }

    fn submit(&mut self, s: &PadState) -> std::io::Result<()> {
        *self.shared.last.lock().unwrap() = (*s, Instant::now());
        let r = self.shared.encode(s);
        if r.is_empty() {
            return Ok(());
        }
        self.shared.send_input(&r)
    }

    fn take_feedback(&mut self) -> Option<Feedback> {
        let mut fb = self.shared.feedback.lock().unwrap();
        if fb.is_empty() {
            None
        } else {
            Some(fb.remove(0))
        }
    }
}

impl Drop for UhidPad {
    fn drop(&mut self) {
        self.shared.running.store(false, Ordering::Release);
        if let Some(t) = self.responder.take() {
            let _ = t.join();
        }
        let mut ev = vec![0u8; UHID_EVENT_SIZE];
        ev[0..4].copy_from_slice(&UHID_DESTROY.to_ne_bytes());
        let _ = (&self.shared.file).write_all(&ev);
    }
}

/// Create a Linux virtual pad for `kind`.
pub fn create(kind: OutputKind, index: u8) -> std::io::Result<Box<dyn pc_core::io::VirtualPad>> {
    Ok(match kind {
        OutputKind::Xbox360 | OutputKind::XboxOne => Box::new(UinputPad::create(kind, index)?),
        OutputKind::DualShock4 | OutputKind::DualSense | OutputKind::SwitchPro => {
            Box::new(UhidPad::create(kind, index)?)
        }
        OutputKind::Off => return Err(std::io::Error::other("emulation is off")),
    })
}

/// udev rule granting the logged-in user access to uinput/uhid.
pub const UDEV_RULE: &str = "# PearController: virtual controllers\n\
KERNEL==\"uinput\", SUBSYSTEM==\"misc\", TAG+=\"uaccess\", OPTIONS+=\"static_node=uinput\"\n\
KERNEL==\"uhid\", SUBSYSTEM==\"misc\", TAG+=\"uaccess\", OPTIONS+=\"static_node=uhid\"\n\
# Physical controllers (raw HID access)\n\
KERNEL==\"hidraw*\", SUBSYSTEM==\"hidraw\", ATTRS{idVendor}==\"054c\", TAG+=\"uaccess\"\n\
KERNEL==\"hidraw*\", SUBSYSTEM==\"hidraw\", ATTRS{idVendor}==\"057e\", TAG+=\"uaccess\"\n\
KERNEL==\"hidraw*\", SUBSYSTEM==\"hidraw\", ATTRS{idVendor}==\"045e\", TAG+=\"uaccess\"\n\
KERNEL==\"hidraw*\", SUBSYSTEM==\"hidraw\", KERNELS==\"*054C:*\", TAG+=\"uaccess\"\n\
KERNEL==\"hidraw*\", SUBSYSTEM==\"hidraw\", KERNELS==\"*057E:*\", TAG+=\"uaccess\"\n\
KERNEL==\"hidraw*\", SUBSYSTEM==\"hidraw\", KERNELS==\"*045E:*\", TAG+=\"uaccess\"\n";

pub const UDEV_RULE_PATH: &str = "/etc/udev/rules.d/60-pearcontroller.rules";

/// Install the udev rule through `pkexec` (one authentication prompt).
pub fn install_udev_rule() -> std::io::Result<()> {
    let tmp = std::env::temp_dir().join("60-pearcontroller.rules");
    std::fs::write(&tmp, UDEV_RULE)?;
    let script = format!(
        "install -m 0644 '{}' {UDEV_RULE_PATH} && modprobe uinput; modprobe uhid; udevadm control --reload-rules && udevadm trigger",
        tmp.display()
    );
    let status = std::process::Command::new("pkexec").args(["sh", "-c", &script]).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!("pkexec exited with {status}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioctl_numbers_match_kernel_headers() {
        assert_eq!(UI_DEV_CREATE, 0x5501);
        assert_eq!(UI_DEV_SETUP, 0x405C_5503);
        assert_eq!(UI_ABS_SETUP, 0x401C_5504);
        assert_eq!(UI_SET_EVBIT, 0x4004_5564);
        assert_eq!(UI_BEGIN_FF_UPLOAD, 0xC068_55C8);
        assert_eq!(UI_END_FF_ERASE, 0x400C_55CB);
    }

    #[test]
    fn uinput_events_only_for_changes() {
        // Exercise the event builder without a device.
        let pad = UinputPad {
            file: File::open("/dev/null").unwrap(),
            kind: OutputKind::Xbox360,
            trigger_max: 255,
            last: None,
            effects: Vec::new(),
            feedback: Vec::new(),
        };
        let s = PadState { buttons: Buttons::SOUTH | Buttons::DPAD_UP, ly: 32767, rt: 65535, ..Default::default() };
        let ev = pad.events_for(&s);
        let find = |ty: u16, code: u16| {
            ev.iter()
                .find(|e| u16::from_ne_bytes([e[16], e[17]]) == ty && u16::from_ne_bytes([e[18], e[19]]) == code)
                .map(|e| i32::from_ne_bytes([e[20], e[21], e[22], e[23]]))
        };
        assert_eq!(find(EV_KEY, 0x130), Some(1));
        assert_eq!(find(EV_ABS, 1), Some(-32767), "evdev Y is down-positive");
        assert_eq!(find(EV_ABS, 5), Some(255));
        assert_eq!(find(EV_ABS, 0x11), Some(-1));
        assert_eq!(u16::from_ne_bytes([ev.last().unwrap()[16], ev.last().unwrap()[17]]), EV_SYN);
        let mut pad = pad;
        pad.last = Some(s);
        assert!(pad.events_for(&s).is_empty());
    }

    #[test]
    fn uhid_event_layout() {
        assert_eq!(UHID_EVENT_SIZE, 4376);
        assert!(descriptors::DUALSENSE.len() < 4096);
    }
}
