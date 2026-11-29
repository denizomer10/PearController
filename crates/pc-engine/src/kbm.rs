//! Keyboard & mouse controller: capture → [`KbmMapper`] → engine device.
//!
//! While enabled, the keyboard and mouse appear to the engine as one device
//! (`kbm`), translated with the "Keyboard & Mouse" profile into the chosen
//! virtual controller — so games that only support gamepads can be played
//! with keyboard and mouse. The toggle key (F8 by default) starts and stops
//! capturing; while capturing, input reaches only the virtual controller.

use pc_core::config::{KBM_DEVICE_ID, KBM_PROFILE};
use pc_core::io::{DeviceInfo, Transport};
use pc_core::kbm::{KbmEvent, KbmMapper, KbmProfile};
use pc_core::{DeviceKind, PadState};
use pc_input::{Backend, KbmSink, Sink};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// Mouse model tick while capturing.
const TICK: Duration = Duration::from_millis(1);

struct Shared {
    engine: Arc<dyn Sink>,
    mapper: Mutex<KbmMapper>,
    enabled: AtomicBool,
    capturing: AtomicBool,
    toggle_key: AtomicU8,
    running: AtomicBool,
}

impl Shared {
    fn info() -> DeviceInfo {
        DeviceInfo {
            id: KBM_DEVICE_ID.into(),
            name: KBM_PROFILE.into(),
            kind: DeviceKind::KeyboardMouse,
            transport: Transport::Combined,
            vendor_id: 0,
            product_id: 0,
        }
    }

    fn emit(&self, mapper: &mut KbmMapper) {
        let state = mapper.tick(pc_core::time::now_us());
        self.engine.state(KBM_DEVICE_ID, &state);
    }

    fn set_capturing(&self, on: bool) {
        if self.capturing.swap(on, Ordering::AcqRel) != on && !on {
            let mut m = self.mapper.lock().unwrap();
            m.reset();
            self.engine
                .state(KBM_DEVICE_ID, &PadState { timestamp_us: pc_core::time::now_us(), ..PadState::default() });
        }
    }
}

impl KbmSink for Shared {
    fn event(&self, ev: KbmEvent) -> bool {
        if !self.enabled.load(Ordering::Acquire) {
            return false;
        }
        if let KbmEvent::Key { code, down } = ev {
            if code == self.toggle_key.load(Ordering::Relaxed) {
                if down {
                    self.set_capturing(!self.capturing.load(Ordering::Acquire));
                }
                return true;
            }
        }
        if !self.capturing.load(Ordering::Acquire) {
            return false;
        }
        let mut m = self.mapper.lock().unwrap();
        m.event(ev, pc_core::time::now_us());
        // Buttons go out immediately; motion is integrated by the ticker.
        if !matches!(ev, KbmEvent::MouseMove { .. }) {
            self.emit(&mut m);
        }
        true
    }

    fn capturing(&self) -> bool {
        self.enabled.load(Ordering::Acquire) && self.capturing.load(Ordering::Acquire)
    }
}

/// Running keyboard & mouse controller; dropping it stops capture.
pub struct KbmController {
    shared: Arc<Shared>,
    backend: Option<Box<dyn Backend>>,
    ticker: Option<JoinHandle<()>>,
}

impl KbmController {
    /// Start capture (disabled until [`set_enabled`](Self::set_enabled)).
    pub fn start(engine: Arc<dyn Sink>, profile: KbmProfile) -> std::io::Result<Self> {
        let enabled = profile.enabled;
        let shared = Arc::new(Shared {
            engine,
            toggle_key: AtomicU8::new(profile.toggle_key),
            mapper: Mutex::new(KbmMapper::new(profile)),
            enabled: AtomicBool::new(false),
            capturing: AtomicBool::new(false),
            running: AtomicBool::new(true),
        });
        let backend = pc_input::start_kbm(Arc::clone(&shared) as Arc<dyn KbmSink>)?;
        let sh = Arc::clone(&shared);
        let ticker = std::thread::Builder::new().name("pc-kbm-tick".into()).spawn(move || {
            while sh.running.load(Ordering::Acquire) {
                if sh.capturing() {
                    let mut m = sh.mapper.lock().unwrap();
                    sh.emit(&mut m);
                    drop(m);
                    std::thread::sleep(TICK);
                } else {
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        })?;
        let c = Self { shared, backend: Some(backend), ticker: Some(ticker) };
        c.set_enabled(enabled);
        Ok(c)
    }

    /// Show/hide the keyboard & mouse device (and its virtual controller).
    pub fn set_enabled(&self, on: bool) {
        let s = &self.shared;
        if s.enabled.swap(on, Ordering::AcqRel) == on {
            return;
        }
        if on {
            s.engine.connected(&Shared::info(), None);
            s.engine.state(KBM_DEVICE_ID, &PadState { timestamp_us: pc_core::time::now_us(), ..PadState::default() });
        } else {
            s.set_capturing(false);
            s.engine.disconnected(KBM_DEVICE_ID);
        }
    }

    pub fn enabled(&self) -> bool {
        self.shared.enabled.load(Ordering::Acquire)
    }

    pub fn capturing(&self) -> bool {
        self.shared.capturing()
    }

    /// Start/stop capturing (same as pressing the toggle key).
    pub fn set_capturing(&self, on: bool) {
        if self.enabled() {
            self.shared.set_capturing(on);
        }
    }

    pub fn set_profile(&self, profile: KbmProfile) {
        self.shared.toggle_key.store(profile.toggle_key, Ordering::Relaxed);
        *self.shared.mapper.lock().unwrap() = KbmMapper::new(profile);
    }
}

impl Drop for KbmController {
    fn drop(&mut self) {
        self.set_enabled(false);
        self.shared.running.store(false, Ordering::Release);
        self.backend.take();
        if let Some(t) = self.ticker.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pc_core::kbm::keys;

    #[derive(Default)]
    struct Rec(Mutex<Vec<(String, PadState)>>, Mutex<Vec<String>>);
    impl Sink for Rec {
        fn connected(&self, info: &DeviceInfo, _f: Option<Box<dyn pc_core::io::FeedbackSink>>) {
            self.1.lock().unwrap().push(format!("+{}", info.id));
        }
        fn disconnected(&self, id: &str) {
            self.1.lock().unwrap().push(format!("-{id}"));
        }
        fn state(&self, id: &str, s: &PadState) {
            self.0.lock().unwrap().push((id.into(), *s));
        }
    }

    #[test]
    fn toggle_key_gates_capture() {
        let rec = Arc::new(Rec::default());
        let shared = Shared {
            engine: rec.clone(),
            mapper: Mutex::new(KbmMapper::new(KbmProfile::default())),
            enabled: AtomicBool::new(true),
            capturing: AtomicBool::new(false),
            toggle_key: AtomicU8::new(keys::F8),
            running: AtomicBool::new(true),
        };
        let space = KbmEvent::Key { code: keys::SPACE, down: true };
        assert!(!shared.event(space), "not capturing: passes through");
        assert!(shared.event(KbmEvent::Key { code: keys::F8, down: true }));
        assert!(shared.event(KbmEvent::Key { code: keys::F8, down: false }));
        assert!(shared.capturing());
        assert!(shared.event(space));
        let last = rec.0.lock().unwrap().last().unwrap().1;
        assert!(last.buttons.contains(pc_core::Buttons::SOUTH));
        shared.event(KbmEvent::Key { code: keys::F8, down: true });
        assert!(!shared.capturing());
        assert_eq!(rec.0.lock().unwrap().last().unwrap().1.buttons, pc_core::Buttons::NONE);
    }
}
