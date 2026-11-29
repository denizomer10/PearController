//! Linux keyboard & mouse capture from evdev.
//!
//! Every keyboard and mouse gets a reader thread. While the sink is
//! capturing, devices are grabbed exclusively (`EVIOCGRAB`), so the desktop
//! and games see nothing but the virtual controller; the toggle key still
//! arrives because the grab is ours.

use super::{KbmEvent, KbmSink};
use crate::Backend;
use pc_core::kbm::from_linux_key;
use std::collections::HashSet;
use std::ffi::{c_int, c_ulong, c_void};
use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

extern "C" {
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    fn poll(fds: *mut PollFd, n: c_ulong, timeout: c_int) -> c_int;
    #[link_name = "read"]
    fn libc_read(fd: c_int, buf: *mut c_void, len: usize) -> isize;
}

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

const fn ioc(dir: u64, nr: u8, size: u64) -> c_ulong {
    ((dir << 30) | (size << 16) | ((b'E' as u64) << 8) | nr as u64) as c_ulong
}
const fn eviocgbit(ev: u8, len: u64) -> c_ulong {
    ioc(2, 0x20 + ev, len)
}
const EVIOCGRAB: c_ulong = ioc(1, 0x90, 4);

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_REL: u16 = 2;
const REL_X: u16 = 0;
const REL_Y: u16 = 1;
const REL_WHEEL: u16 = 8;
const KEY_A: usize = 30;
const BTN_LEFT: usize = 0x110;

struct Shared {
    sink: Arc<dyn KbmSink>,
    running: AtomicBool,
    open: Mutex<HashSet<PathBuf>>,
}

fn bit(bits: &[u8], n: usize) -> bool {
    bits.get(n / 8).is_some_and(|b| b & (1 << (n % 8)) != 0)
}

/// Whether the device is a keyboard (has letter keys) or a mouse (relative X + left button).
fn is_kbm(file: &File) -> bool {
    let fd = file.as_raw_fd();
    let mut keys = [0u8; 96];
    let mut rel = [0u8; 2];
    unsafe {
        ioctl(fd, eviocgbit(EV_KEY as u8, keys.len() as u64), keys.as_mut_ptr());
        ioctl(fd, eviocgbit(EV_REL as u8, rel.len() as u64), rel.as_mut_ptr());
    }
    bit(&keys, KEY_A) || (bit(&rel, REL_X as usize) && bit(&keys, BTN_LEFT))
}

fn scan(shared: &Arc<Shared>) {
    let Ok(dir) = std::fs::read_dir("/dev/input") else { return };
    for e in dir.flatten() {
        let path = e.path();
        if !path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("event")) {
            continue;
        }
        if shared.open.lock().unwrap().contains(&path) {
            continue;
        }
        let Ok(file) = File::open(&path) else { continue };
        if !is_kbm(&file) {
            continue;
        }
        shared.open.lock().unwrap().insert(path.clone());
        let sh = Arc::clone(shared);
        let _ = std::thread::Builder::new().name("pc-input-kbm".into()).spawn(move || run(sh, path, file));
    }
}

fn run(shared: Arc<Shared>, path: PathBuf, file: File) {
    let fd = file.as_raw_fd();
    let mut grabbed = false;
    let (mut dx, mut dy) = (0i32, 0i32);
    let mut buf = [0u8; 24 * 64];
    while shared.running.load(Ordering::Acquire) {
        let want = shared.sink.capturing();
        if want != grabbed && unsafe { ioctl(fd, EVIOCGRAB, c_int::from(want)) } == 0 {
            grabbed = want;
        }
        let mut p = PollFd { fd, events: 1, revents: 0 };
        if unsafe { poll(&mut p, 1, 50) } <= 0 {
            continue;
        }
        let n = unsafe { libc_read(fd, buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            break; // unplugged
        }
        for ev in buf[..n as usize].as_chunks::<24>().0.iter() {
            let ty = u16::from_ne_bytes([ev[16], ev[17]]);
            let code = u16::from_ne_bytes([ev[18], ev[19]]);
            let value = i32::from_ne_bytes([ev[20], ev[21], ev[22], ev[23]]);
            match (ty, code) {
                (EV_KEY, _) if value != 2 => {
                    if let Some(key) = from_linux_key(code) {
                        shared.sink.event(KbmEvent::Key { code: key, down: value != 0 });
                    }
                }
                (EV_REL, REL_X) => dx += value,
                (EV_REL, REL_Y) => dy += value,
                (EV_REL, REL_WHEEL) if value != 0 => {
                    shared.sink.event(KbmEvent::Wheel { delta: value.signum() });
                }
                (EV_SYN, _) if dx != 0 || dy != 0 => {
                    shared.sink.event(KbmEvent::MouseMove { dx, dy });
                    (dx, dy) = (0, 0);
                }
                _ => {}
            }
        }
    }
    if grabbed {
        unsafe { ioctl(fd, EVIOCGRAB, 0 as c_int) };
    }
    shared.open.lock().unwrap().remove(&path);
}

pub struct KbmEvdev {
    shared: Arc<Shared>,
    watcher: Option<JoinHandle<()>>,
}

impl KbmEvdev {
    pub fn start(sink: Arc<dyn KbmSink>) -> std::io::Result<Self> {
        let shared = Arc::new(Shared { sink, running: AtomicBool::new(true), open: Mutex::new(HashSet::new()) });
        scan(&shared);
        if shared.open.lock().unwrap().is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "no readable keyboard or mouse in /dev/input (add your user to the `input` group)",
            ));
        }
        let sh = Arc::clone(&shared);
        let watcher = std::thread::Builder::new().name("pc-input-kbm-hotplug".into()).spawn(move || {
            while sh.running.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_secs(2));
                scan(&sh);
            }
        })?;
        Ok(Self { shared, watcher: Some(watcher) })
    }
}

impl Backend for KbmEvdev {
    fn apis(&self) -> &'static [&'static str] {
        &["evdev"]
    }
}

impl Drop for KbmEvdev {
    fn drop(&mut self) {
        self.shared.running.store(false, Ordering::Release);
        if let Some(t) = self.watcher.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioctl_numbers() {
        assert_eq!(EVIOCGRAB, 0x4004_4590);
        assert_eq!(eviocgbit(1, 96), 0x8060_4521);
    }
}
