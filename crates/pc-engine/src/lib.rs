//! # pc-engine
//!
//! Connects everything: input backends deliver [`PadState`]s to the engine
//! (as a [`pc_input::Sink`]), which maps them with the device's profile,
//! writes them to the device's virtual controller, measures latency, routes
//! game feedback back to the physical pad, and publishes a lock-free view
//! for the user interface — all on the thread that received the report.

mod kbm;
pub use kbm::KbmController;

use pc_core::config::Settings;
use pc_core::io::{DeviceInfo, Feedback, FeedbackSink, Transport, VirtualPad};
use pc_core::latency::{LatencyStats, LatencySummary, RateMeter};
use pc_core::sync::{triple_buffer, Reader, Writer};
use pc_core::{DeviceKind, Mapper, OutputKind, PadState, Profile};
use pc_input::Sink;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, RwLock};

/// Live view of one device, published for the UI.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct View {
    pub input: PadState,
    pub output: PadState,
    pub rate_hz: u32,
}

/// Snapshot of one device for the UI.
#[derive(Clone, Debug)]
pub struct DeviceSummary {
    pub info: DeviceInfo,
    pub profile: String,
    pub output: OutputKind,
    pub output_active: bool,
    pub error: Option<String>,
    pub enabled: bool,
    /// Device is part of a combined Joy-Con pair (its own output is off).
    pub paired: bool,
    pub latency: LatencySummary,
    pub view: View,
}

struct Slot {
    info: DeviceInfo,
    profile: Profile,
    enabled: bool,
    paired: bool,
    mapper: Mapper,
    output: Option<Box<dyn VirtualPad>>,
    error: Option<String>,
    feedback: Option<Box<dyn FeedbackSink>>,
    writer: Writer<View>,
    rate: RateMeter,
    latency: Arc<LatencyStats>,
}

#[derive(Default)]
struct Pairing {
    left: Option<(String, PadState)>,
    right: Option<(String, PadState)>,
    pair_id: Option<String>,
}

struct Inner {
    settings: RwLock<Settings>,
    slots: RwLock<HashMap<String, Arc<Mutex<Slot>>>>,
    views: Mutex<HashMap<String, Reader<View>>>,
    pairing: Mutex<Pairing>,
    next_index: AtomicU8,
    emulation: AtomicBool,
}

/// The PearController engine.
#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

impl Engine {
    pub fn new(mut settings: Settings) -> Self {
        settings.ensure_kbm_profile();
        Self {
            inner: Arc::new(Inner {
                settings: RwLock::new(settings),
                slots: RwLock::new(HashMap::new()),
                views: Mutex::new(HashMap::new()),
                pairing: Mutex::new(Pairing::default()),
                next_index: AtomicU8::new(0),
                emulation: AtomicBool::new(true),
            }),
        }
    }

    /// The sink to hand to [`pc_input::start`].
    pub fn sink(&self) -> Arc<dyn Sink> {
        Arc::new(EngineSink(Arc::clone(&self.inner)))
    }

    pub fn settings(&self) -> Settings {
        self.inner.settings.read().unwrap().clone()
    }

    /// Replace the settings and re-apply profiles to every device.
    pub fn set_settings(&self, mut settings: Settings) {
        settings.ensure_kbm_profile();
        *self.inner.settings.write().unwrap() = settings;
        let slots: Vec<Arc<Mutex<Slot>>> = self.inner.slots.read().unwrap().values().cloned().collect();
        for slot in slots {
            let mut s = slot.lock().unwrap();
            self.inner.configure(&mut s);
        }
    }

    /// Turn all emulation on or off (virtual pads are destroyed when off).
    pub fn set_emulation(&self, on: bool) {
        self.inner.emulation.store(on, Ordering::Release);
        self.set_settings(self.settings());
    }

    pub fn emulation(&self) -> bool {
        self.inner.emulation.load(Ordering::Acquire)
    }

    /// Current state of every device (UI thread).
    pub fn devices(&self) -> Vec<DeviceSummary> {
        let slots = self.inner.slots.read().unwrap();
        let mut views = self.inner.views.lock().unwrap();
        let mut out: Vec<DeviceSummary> = slots
            .iter()
            .map(|(id, slot)| {
                let view = views.get_mut(id).map(|r| r.latest()).unwrap_or_default();
                let s = slot.lock().unwrap();
                DeviceSummary {
                    info: s.info.clone(),
                    profile: s.profile.name.clone(),
                    output: s.profile.output,
                    output_active: s.output.is_some(),
                    error: s.error.clone(),
                    enabled: s.enabled,
                    paired: s.paired,
                    latency: s.latency.summary(),
                    view,
                }
            })
            .collect();
        out.sort_by(|a, b| a.info.id.cmp(&b.info.id));
        out
    }

    /// Send feedback to a physical device (e.g. "test rumble" in the UI).
    pub fn send_feedback(&self, id: &str, fb: Feedback) {
        if let Some(slot) = self.inner.slots.read().unwrap().get(id).cloned() {
            if let Some(f) = slot.lock().unwrap().feedback.as_mut() {
                let _ = f.send(fb);
            }
        }
    }
}

impl Inner {
    fn next_index(&self) -> u8 {
        self.next_index.fetch_add(1, Ordering::Relaxed)
    }

    /// Resolve the profile and (re)create the virtual pad of a slot.
    fn configure(&self, s: &mut Slot) {
        let settings = self.settings.read().unwrap();
        let (profile, enabled) = settings.profile_for(s.info.vendor_id, s.info.product_id, &s.info.id);
        let profile = profile.clone();
        drop(settings);
        let wanted = if enabled && !s.paired && self.emulation.load(Ordering::Acquire) {
            profile.output
        } else {
            OutputKind::Off
        };
        let have = s.output.as_ref().map(|o| o.kind());
        if have != Some(wanted) {
            s.output = None;
            s.error = None;
            if wanted != OutputKind::Off {
                match pc_output::create(wanted, self.next_index()) {
                    Ok(o) => s.output = Some(o),
                    Err(e) => s.error = Some(e.to_string()),
                }
            }
        }
        s.mapper = Mapper::new(profile.clone(), s.info.kind.family());
        s.profile = profile;
        s.enabled = enabled;
    }

    fn insert(&self, info: DeviceInfo, feedback: Option<Box<dyn FeedbackSink>>, paired: bool) {
        let (writer, reader) = triple_buffer(View::default());
        let latency = Arc::new(LatencyStats::new());
        let profile = Profile::default();
        let mut slot = Slot {
            mapper: Mapper::new(profile.clone(), info.kind.family()),
            info,
            profile,
            enabled: true,
            paired,
            output: None,
            error: None,
            feedback,
            writer,
            rate: RateMeter::default(),
            latency,
        };
        self.configure(&mut slot);
        let id = slot.info.id.clone();
        self.views.lock().unwrap().insert(id.clone(), reader);
        self.slots.write().unwrap().insert(id, Arc::new(Mutex::new(slot)));
    }

    fn remove(&self, id: &str) {
        self.slots.write().unwrap().remove(id);
        self.views.lock().unwrap().remove(id);
    }

    fn set_paired(&self, id: &str, paired: bool) {
        if let Some(slot) = self.slots.read().unwrap().get(id).cloned() {
            let mut s = slot.lock().unwrap();
            if s.paired != paired {
                s.paired = paired;
                self.configure(&mut s);
            }
        }
    }

    /// Map, emit and publish one state for a slot.
    fn process(&self, slot: &Arc<Mutex<Slot>>, state: &PadState) {
        let mut guard = slot.lock().unwrap();
        let s = &mut *guard;
        let out = s.mapper.apply(state);
        let mut sent = false;
        if let Some(o) = s.output.as_mut() {
            if o.submit(&out).is_ok() {
                sent = true;
            }
            let scale = s.profile.rumble_scale;
            let mut pending = Vec::new();
            while let Some(fb) = o.take_feedback() {
                pending.push(fb);
            }
            if let Some(f) = s.feedback.as_mut() {
                for fb in pending {
                    let fb = match fb {
                        Feedback::Rumble { strong, weak } => Feedback::Rumble {
                            strong: (strong as f32 * scale).min(255.0) as u8,
                            weak: (weak as f32 * scale).min(255.0) as u8,
                        },
                        other => other,
                    };
                    let _ = f.send(fb);
                }
            }
        }
        if sent && state.timestamp_us != 0 {
            s.latency.record(pc_core::time::now_us().saturating_sub(state.timestamp_us));
        }
        let rate_hz = s.rate.tick();
        s.writer.write(View { input: *state, output: out, rate_hz });
    }

    fn joycon_side(kind: DeviceKind) -> Option<bool> {
        match kind {
            DeviceKind::JoyConLeft | DeviceKind::Switch2JoyConLeft => Some(false),
            DeviceKind::JoyConRight | DeviceKind::Switch2JoyConRight => Some(true),
            _ => None,
        }
    }
}

struct EngineSink(Arc<Inner>);

impl Sink for EngineSink {
    fn connected(&self, info: &DeviceInfo, feedback: Option<Box<dyn FeedbackSink>>) {
        let inner = &self.0;
        let side = Inner::joycon_side(info.kind);
        inner.insert(info.clone(), feedback, false);
        let Some(right) = side else { return };
        // Pair a left and a right Joy-Con into one controller.
        let mut p = inner.pairing.lock().unwrap();
        let entry = Some((info.id.clone(), PadState::default()));
        if right {
            p.right = entry;
        } else {
            p.left = entry;
        }
        if let (Some((l, _)), Some((r, _)), None) = (&p.left, &p.right, &p.pair_id) {
            let switch2 = matches!(info.kind, DeviceKind::Switch2JoyConLeft | DeviceKind::Switch2JoyConRight);
            let pair_id = format!("pair:{l}+{r}");
            let (l, r) = (l.clone(), r.clone());
            p.pair_id = Some(pair_id.clone());
            drop(p);
            inner.set_paired(&l, true);
            inner.set_paired(&r, true);
            let kind = if switch2 { DeviceKind::Switch2JoyConPair } else { DeviceKind::JoyConPair };
            inner.insert(
                DeviceInfo {
                    id: pair_id,
                    name: kind.display_name().into(),
                    kind,
                    transport: Transport::Combined,
                    vendor_id: info.vendor_id,
                    product_id: info.product_id,
                },
                None,
                false,
            );
        }
    }

    fn disconnected(&self, id: &str) {
        let inner = &self.0;
        inner.remove(id);
        let mut p = inner.pairing.lock().unwrap();
        let was_left = p.left.as_ref().is_some_and(|(x, _)| x == id);
        let was_right = p.right.as_ref().is_some_and(|(x, _)| x == id);
        if !(was_left || was_right) {
            return;
        }
        if was_left {
            p.left = None;
        } else {
            p.right = None;
        }
        if let Some(pair) = p.pair_id.take() {
            let survivor = p.left.as_ref().or(p.right.as_ref()).map(|(x, _)| x.clone());
            drop(p);
            inner.remove(&pair);
            if let Some(s) = survivor {
                inner.set_paired(&s, false);
            }
        }
    }

    fn state(&self, id: &str, state: &PadState) {
        let inner = &self.0;
        let Some(slot) = inner.slots.read().unwrap().get(id).cloned() else { return };
        inner.process(&slot, state);
        // Feed combined Joy-Con pairs.
        let kind = slot.lock().unwrap().info.kind;
        if let Some(right) = Inner::joycon_side(kind) {
            let mut p = inner.pairing.lock().unwrap();
            let side = if right { &mut p.right } else { &mut p.left };
            if let Some((_, st)) = side.as_mut() {
                *st = *state;
            }
            if let (Some((_, l)), Some((_, r)), Some(pair)) = (&p.left, &p.right, &p.pair_id) {
                let merged = pc_protocols::combine::merge_pair(l, r);
                let pair = pair.clone();
                drop(p);
                if let Some(ps) = inner.slots.read().unwrap().get(&pair).cloned() {
                    inner.process(&ps, &merged);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pc_core::Buttons;

    fn info(id: &str, kind: DeviceKind) -> DeviceInfo {
        DeviceInfo {
            id: id.into(),
            name: id.into(),
            kind,
            transport: Transport::Usb,
            vendor_id: 0x057E,
            product_id: 0x2006,
        }
    }

    #[test]
    fn maps_and_publishes_views() {
        let mut settings = Settings::default();
        settings.profiles[0].output = OutputKind::Off; // no OS virtual device in tests
        settings.profiles[0].layout = pc_core::profile::LayoutMode::Labels;
        let engine = Engine::new(settings);
        let sink = engine.sink();
        sink.connected(&info("pro", DeviceKind::SwitchPro), None);
        let s = PadState { buttons: Buttons::EAST, timestamp_us: pc_core::time::now_us(), ..Default::default() };
        sink.state("pro", &s);
        let d = engine.devices();
        assert_eq!(d.len(), 1);
        assert!(d[0].view.input.pressed(Buttons::EAST));
        // Output is "Off", so no label swap and no virtual pad.
        assert!(!d[0].output_active);
        sink.disconnected("pro");
        assert!(engine.devices().is_empty());
    }

    #[test]
    fn joycons_pair_and_unpair() {
        let mut settings = Settings::default();
        settings.profiles[0].output = OutputKind::Off;
        let engine = Engine::new(settings);
        let sink = engine.sink();
        sink.connected(&info("L", DeviceKind::JoyConLeft), None);
        sink.connected(&info("R", DeviceKind::JoyConRight), None);
        let ids: Vec<String> = engine.devices().iter().map(|d| d.info.id.clone()).collect();
        assert!(ids.iter().any(|i| i.starts_with("pair:")), "{ids:?}");
        sink.state("L", &PadState { buttons: Buttons::DPAD_UP, ..Default::default() });
        sink.state("R", &PadState { buttons: Buttons::EAST, ..Default::default() });
        let pair = engine.devices().into_iter().find(|d| d.info.id.starts_with("pair:")).unwrap();
        assert_eq!(pair.view.input.buttons, Buttons::DPAD_UP | Buttons::EAST);
        assert!(engine.devices().iter().filter(|d| !d.info.id.starts_with("pair:")).all(|d| d.paired));
        sink.disconnected("R");
        let rest = engine.devices();
        assert_eq!(rest.len(), 1);
        assert!(!rest[0].paired);
    }
}
