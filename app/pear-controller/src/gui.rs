//! Slint user interface on top of [`pc_engine::Engine`].
//!
//! The engine runs on the input threads; the UI only polls lock-free views
//! at `ui_refresh_hz` and touches rows whose content changed, so an idle
//! window costs (almost) nothing.

use pc_core::config::{DeviceRule, Settings};
use pc_core::io::{Feedback, Transport};
use pc_core::kbm::{key_name, BindTarget, Dir, KbmProfile};
use pc_core::profile::{GyroStick, LayoutMode, StickTarget};
use pc_core::DeviceKind;
use pc_core::{Buttons, OutputKind, Profile};
use pc_engine::{DeviceSummary, Engine, KbmController};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

slint::include_modules!();

/// Short Xbox-style labels for the positional buttons, in bit order.
const BUTTON_LABELS: [&str; Buttons::COUNT] = [
    "A", "B", "X", "Y", "LB", "RB", "LS", "RS", "↑", "↓", "←", "→", "Start", "Back", "Guide", "Capture", "Touchpad",
    "LT", "RT", "P1", "P2", "P3", "P4", "Extra",
];

/// Output choices offered in the UI (index = combo-box index).
fn output_choices() -> Vec<OutputKind> {
    let mut v = vec![OutputKind::Off];
    v.extend_from_slice(pc_output::supported_outputs());
    v
}

fn transport_name(t: Transport) -> &'static str {
    match t {
        Transport::Usb => "USB",
        Transport::Bluetooth => "Bluetooth",
        Transport::BluetoothLe => "Bluetooth LE",
        Transport::Combined => "Combined",
    }
}

fn backend_status() -> (bool, String) {
    if pc_output::backend_available() {
        return (true, "Virtual controllers ready".into());
    }
    let s = if cfg!(target_os = "linux") {
        "udev rule needed"
    } else if cfg!(target_os = "windows") {
        "PearBus driver not installed"
    } else if cfg!(target_os = "macos") {
        return (true, "Xbox mode per game: Games tab".into());
    } else {
        "Virtual controllers unavailable"
    };
    (false, s.into())
}

/// Whether this build can install its virtual-controller backend.
fn can_install() -> bool {
    cfg!(any(target_os = "linux", target_os = "windows"))
}

/// Plain-Rust copy of a row, compared to skip redundant model updates.
#[derive(Clone, PartialEq)]
struct RowKey {
    summary_bits: (String, String, String, String, i32, i32, i32, i32, String, String, bool, bool),
    axes: [i16; 4],
    triggers: [u16; 2],
    buttons: u32,
    has_gyro: bool,
    profile: (i32, bool, [u32; 3], bool, u32),
}

fn row_key(d: &DeviceSummary, profile: &Profile, emulation: bool, outputs: &[OutputKind], show_output: bool) -> RowKey {
    let input = if show_output { &d.view.output } else { &d.view.input };
    let status = if d.paired {
        "Paired".to_string()
    } else if !d.enabled {
        "Disabled".into()
    } else if d.error.is_some() {
        "Not emulating".into()
    } else if !emulation || d.output == OutputKind::Off {
        "Passthrough".into()
    } else if d.output_active {
        format!("As {}", d.output.display_name().trim_end_matches(" Controller"))
    } else {
        "Starting".into()
    };
    let output_index = outputs.iter().position(|o| *o == profile.output).unwrap_or(0) as i32;
    RowKey {
        summary_bits: (
            d.info.id.clone(),
            d.info.name.clone(),
            d.info.kind.display_name().into(),
            if d.info.kind == DeviceKind::KeyboardMouse {
                "Keyboard + mouse".into()
            } else {
                transport_name(d.info.transport).into()
            },
            input.battery.percent.map_or(-1, i32::from),
            d.view.rate_hz as i32,
            d.latency.p50_us.min(i32::MAX as u64) as i32,
            d.latency.p99_us.min(i32::MAX as u64) as i32,
            status,
            d.error.clone().unwrap_or_default(),
            emulation && d.output_active,
            d.paired,
        ),
        axes: [input.lx, input.ly, input.rx, input.ry],
        triggers: [input.lt, input.rt],
        buttons: input.buttons.0,
        has_gyro: input.motion.is_some(),
        profile: (
            output_index,
            profile.layout == LayoutMode::Labels,
            [profile.left.deadzone.to_bits(), profile.right.deadzone.to_bits(), profile.trigger_deadzone.to_bits()],
            profile.gyro_stick.is_some(),
            profile.rumble_scale.to_bits(),
        ),
    }
}

fn row_from_key(k: &RowKey) -> DeviceRow {
    let (id, name, kind, transport, battery, rate, p50, p99, status, error, emulating, paired) = k.summary_bits.clone();
    let axis = |v: i16| (v as f32 / 32767.0).clamp(-1.0, 1.0);
    let pressed: Vec<bool> = (0..Buttons::COUNT).map(|i| k.buttons & (1 << i) != 0).collect();
    let (output_index, labels, dz, gyro, rumble) = k.profile;
    DeviceRow {
        id: id.into(),
        name: name.into(),
        kind: kind.into(),
        transport: transport.into(),
        battery,
        rate,
        p50,
        p99,
        status: status.into(),
        error: error.into(),
        emulating,
        paired,
        lx: axis(k.axes[0]),
        ly: axis(k.axes[1]),
        rx: axis(k.axes[2]),
        ry: axis(k.axes[3]),
        lt: k.triggers[0] as f32 / 65535.0,
        rt: k.triggers[1] as f32 / 65535.0,
        pressed: ModelRc::new(VecModel::from(pressed)),
        has_gyro: k.has_gyro,
        output_index,
        labels_layout: labels,
        left_dz: f32::from_bits(dz[0]),
        right_dz: f32::from_bits(dz[1]),
        trigger_dz: f32::from_bits(dz[2]),
        gyro,
        rumble_scale: f32::from_bits(rumble),
    }
}

/// Shared UI state on the UI thread.
struct State {
    engine: Engine,
    settings: RefCell<Settings>,
    dirty_since: Cell<Option<Instant>>,
    keys: RefCell<Vec<RowKey>>,
    rows: Rc<VecModel<DeviceRow>>,
    outputs: Vec<OutputKind>,
    kbm: RefCell<Option<KbmController>>,
    kbm_targets: Vec<BindTarget>,
}

/// Bind targets offered in the UI, with labels.
fn kbm_targets() -> Vec<(BindTarget, String)> {
    let mut v = Vec::new();
    for (i, label) in BUTTON_LABELS.iter().enumerate() {
        let b = Buttons(1 << i);
        if b == Buttons::L2 || b == Buttons::R2 {
            continue;
        }
        v.push((BindTarget::Buttons(b), (*label).to_string()));
    }
    v.push((BindTarget::LeftTrigger, "LT (trigger)".into()));
    v.push((BindTarget::RightTrigger, "RT (trigger)".into()));
    for (stick, sname) in [(StickTarget::Left, "Left stick"), (StickTarget::Right, "Right stick")] {
        for (d, dname) in [(Dir::Up, "up"), (Dir::Down, "down"), (Dir::Left, "left"), (Dir::Right, "right")] {
            v.push((BindTarget::Stick(stick, d), format!("{sname} {dname}")));
        }
    }
    v.push((BindTarget::Walk, "Walk (slow left stick)".into()));
    v
}

fn key_label(code: u8) -> String {
    let n = key_name(code).unwrap_or_else(|| format!("key {code:#x}"));
    let n = n.replace('_', " ");
    let mut c = n.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => n,
    }
}

impl State {
    fn edit_kbm(&self, ui: &AppWindow, f: impl FnOnce(&mut KbmProfile)) {
        let mut s = self.settings.borrow_mut();
        f(&mut s.kbm);
        if let Some(c) = self.kbm.borrow().as_ref() {
            c.set_profile(s.kbm.clone());
        }
        drop(s);
        self.mark_dirty();
        self.show_kbm(ui);
    }

    fn show_kbm(&self, ui: &AppWindow) {
        let s = self.settings.borrow();
        let k = &s.kbm;
        ui.set_kbm_toggle_key(key_label(k.toggle_key).into());
        ui.set_kbm_sensitivity(k.mouse_sensitivity);
        ui.set_kbm_anti_deadzone(k.mouse_anti_deadzone);
        ui.set_kbm_smoothing(k.mouse_smoothing_ms);
        ui.set_kbm_curve(k.mouse_curve);
        ui.set_kbm_mouse_stick(match k.mouse_stick {
            Some(StickTarget::Right) => 0,
            Some(StickTarget::Left) => 1,
            None => 2,
        });
        let binds: Vec<KbmBind> = k
            .binds
            .iter()
            .map(|(code, t)| KbmBind {
                key: key_label(*code).into(),
                target: self.kbm_targets.iter().position(|x| x == t).map_or(-1, |i| i as i32),
            })
            .collect();
        ui.set_kbm_binds(ModelRc::new(VecModel::from(binds)));
    }

    /// Start or stop the keyboard & mouse controller.
    fn set_kbm_enabled(&self, ui: &AppWindow, on: bool) {
        self.settings.borrow_mut().kbm.enabled = on;
        self.mark_dirty();
        if !on {
            self.kbm.borrow_mut().take();
            ui.set_kbm_status("".into());
            return;
        }
        if self.kbm.borrow().is_some() {
            return;
        }
        if let Err(e) = pc_input::kbm_permission(true) {
            ui.set_kbm_status(e.into());
        }
        match KbmController::start(self.engine.sink(), self.settings.borrow().kbm.clone()) {
            Ok(c) => {
                *self.kbm.borrow_mut() = Some(c);
                ui.set_kbm_status("".into());
            }
            Err(e) => {
                ui.set_kbm_status(format!("Keyboard & mouse capture unavailable: {e}").into());
                ui.set_kbm_enabled(false);
                self.settings.borrow_mut().kbm.enabled = false;
            }
        }
    }

    /// Edit the profile used by device `id`. Devices on the shared default
    /// profile get their own copy first (matched by `vid:pid`).
    fn edit_profile(&self, id: &str, f: impl FnOnce(&mut Profile)) {
        let Some(dev) = self.engine.devices().into_iter().find(|d| d.info.id == id) else { return };
        let mut s = self.settings.borrow_mut();
        let key = format!("{:04x}:{:04x}", dev.info.vendor_id, dev.info.product_id);
        let default_name = s.profiles.first().map(|p| p.name.clone()).unwrap_or_default();
        let (current, _) = s.profile_for(dev.info.vendor_id, dev.info.product_id, id);
        let mut current = current.clone();
        let name = if current.name == default_name {
            let name = format!("{} ({key})", dev.info.kind.display_name());
            current.name = name.clone();
            match s.profiles.iter_mut().find(|p| p.name == name) {
                Some(p) => *p = current,
                None => s.profiles.push(current),
            }
            s.devices.retain(|r| r.matcher != key);
            s.devices.push(DeviceRule { matcher: key, profile: name.clone(), enabled: true });
            name
        } else {
            current.name
        };
        if let Some(p) = s.profiles.iter_mut().find(|p| p.name == name) {
            f(p);
        }
        self.engine.set_settings(s.clone());
        drop(s);
        self.mark_dirty();
    }

    fn mark_dirty(&self) {
        if self.dirty_since.get().is_none() {
            self.dirty_since.set(Some(Instant::now()));
        }
    }

    /// Save at most twice a second while sliders are being dragged.
    fn flush(&self, force: bool) {
        if let Some(t) = self.dirty_since.get() {
            if force || t.elapsed() >= Duration::from_millis(500) {
                self.dirty_since.set(None);
                if let Err(e) = pc_platform::save_settings(&self.settings.borrow()) {
                    eprintln!("could not save settings: {e}");
                }
            }
        }
    }

    fn refresh(&self, ui: &AppWindow) {
        let devices = self.engine.devices();
        let emulation = self.engine.emulation();
        let show_output = ui.get_show_output();
        let settings = self.settings.borrow();
        let new: Vec<RowKey> = devices
            .iter()
            .map(|d| {
                let (p, _) = settings.profile_for(d.info.vendor_id, d.info.product_id, &d.info.id);
                row_key(d, p, emulation, &self.outputs, show_output)
            })
            .collect();
        drop(settings);
        let mut keys = self.keys.borrow_mut();
        if keys.len() != new.len() || keys.iter().zip(&new).any(|(a, b)| a.summary_bits.0 != b.summary_bits.0) {
            self.rows.set_vec(new.iter().map(row_from_key).collect::<Vec<_>>());
            let sel = ui.get_selected();
            if sel < 0 || sel as usize >= new.len() {
                ui.set_selected(0);
            }
        } else {
            for (i, (old, k)) in keys.iter().zip(&new).enumerate() {
                if old != k {
                    self.rows.set_row_data(i, row_from_key(k));
                }
            }
        }
        *keys = new;
        drop(keys);
        let capturing = self.kbm.borrow().as_ref().is_some_and(|c| c.capturing());
        if ui.get_kbm_capturing() != capturing {
            ui.set_kbm_capturing(capturing);
        }
        let (ready, status) = backend_status();
        if ui.get_backend_ready() != ready {
            ui.set_backend_ready(ready);
            ui.set_backend_status(status.into());
        }
        self.flush(false);
    }
}

pub fn run(demo: bool) -> Result<(), slint::PlatformError> {
    let (mut settings, warnings) = pc_platform::load_settings();
    for w in &warnings {
        eprintln!("settings: {w}");
    }
    settings.ensure_kbm_profile();
    pc_input::set_hide_physical(crate::effective_hide(settings.general.hide_physical));
    pc_input::set_high_priority(settings.general.high_priority);
    let refresh_hz = settings.general.ui_refresh_hz.clamp(10, 240);
    let start_minimized = settings.general.start_minimized;

    let engine = Engine::new(settings.clone());
    let backend = pc_input::start(engine.sink());
    if demo {
        spawn_demo(engine.sink());
    }

    let ui = AppWindow::new()?;
    let outputs = output_choices();
    let state = Rc::new(State {
        engine: engine.clone(),
        settings: RefCell::new(settings.clone()),
        dirty_since: Cell::new(None),
        keys: RefCell::new(Vec::new()),
        rows: Rc::new(VecModel::default()),
        outputs: outputs.clone(),
        kbm: RefCell::new(None),
        kbm_targets: kbm_targets().into_iter().map(|(t, _)| t).collect(),
    });

    ui.set_version(env!("CARGO_PKG_VERSION").into());
    ui.set_platform(pc_platform::PLATFORM.into());
    ui.set_devices(ModelRc::from(Rc::clone(&state.rows)));
    let output_names: Vec<SharedString> = outputs.iter().map(|o| o.display_name().into()).collect();
    ui.set_outputs(ModelRc::new(VecModel::from(output_names)));
    let names: Vec<SharedString> = BUTTON_LABELS.iter().map(|s| (*s).into()).collect();
    ui.set_button_names(ModelRc::new(VecModel::from(names)));
    ui.set_emulation(engine.emulation());
    let (ready, mut status) = backend_status();
    if let Err(e) = &backend {
        status = format!("Input unavailable: {e}");
    }
    ui.set_backend_ready(ready);
    ui.set_backend_status(status.into());
    ui.set_can_install(can_install());
    ui.set_start_minimized(settings.general.start_minimized);
    ui.set_hide_physical(settings.general.hide_physical);
    ui.set_high_priority(settings.general.high_priority);
    ui.set_settings_path(pc_platform::settings_path().map(|p| p.display().to_string()).unwrap_or_default().into());
    let target_names: Vec<SharedString> = kbm_targets().into_iter().map(|(_, n)| n.into()).collect();
    ui.set_kbm_targets(ModelRc::new(VecModel::from(target_names)));
    state.show_kbm(&ui);
    // Developer aid (screenshots): open a given tab at start.
    if let Some(tab) = std::env::var("PEARCONTROLLER_TAB").ok().and_then(|t| t.parse().ok()) {
        ui.set_tab(tab);
    }
    ui.set_kbm_enabled(settings.kbm.enabled);
    if settings.kbm.enabled {
        state.set_kbm_enabled(&ui, true);
    }
    {
        let (st, weak) = (Rc::clone(&state), ui.as_weak());
        ui.on_kbm_set_enabled(move |on| {
            if let Some(ui) = weak.upgrade() {
                st.set_kbm_enabled(&ui, on);
            }
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_kbm_set_capturing(move |on| {
            if let Some(c) = st.kbm.borrow().as_ref() {
                c.set_capturing(on);
            }
        });
    }
    {
        let (st, weak) = (Rc::clone(&state), ui.as_weak());
        ui.on_kbm_set_mouse(move |which, v| {
            let Some(ui) = weak.upgrade() else { return };
            st.edit_kbm(&ui, |k| match which {
                0 => k.mouse_sensitivity = v.clamp(0.05, 20.0),
                1 => k.mouse_anti_deadzone = v.clamp(0.0, 0.9),
                2 => k.mouse_smoothing_ms = v.clamp(0.0, 100.0),
                _ => k.mouse_curve = v.clamp(0.2, 4.0),
            });
        });
    }
    {
        let (st, weak) = (Rc::clone(&state), ui.as_weak());
        ui.on_kbm_set_mouse_stick(move |i| {
            let Some(ui) = weak.upgrade() else { return };
            st.edit_kbm(&ui, |k| {
                k.mouse_stick = match i {
                    0 => Some(StickTarget::Right),
                    1 => Some(StickTarget::Left),
                    _ => None,
                }
            });
        });
    }
    {
        let (st, weak) = (Rc::clone(&state), ui.as_weak());
        ui.on_kbm_set_bind(move |row, target| {
            let Some(ui) = weak.upgrade() else { return };
            let Some(t) = st.kbm_targets.get(target as usize).copied() else { return };
            st.edit_kbm(&ui, |k| {
                if let Some(b) = k.binds.get_mut(row as usize) {
                    b.1 = t;
                }
            });
        });
    }
    {
        let (st, weak) = (Rc::clone(&state), ui.as_weak());
        ui.on_kbm_reset(move || {
            let Some(ui) = weak.upgrade() else { return };
            st.edit_kbm(&ui, |k| {
                let enabled = k.enabled;
                *k = KbmProfile { enabled, ..KbmProfile::default() };
            });
        });
    }

    {
        let e = engine.clone();
        ui.on_set_emulation(move |on| e.set_emulation(on));
    }
    {
        let weak = ui.as_weak();
        ui.on_install_backend(move || {
            let weak = weak.clone();
            std::thread::spawn(move || {
                let result = install_backend();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    let (ready, status) = backend_status();
                    ui.set_backend_ready(ready);
                    ui.set_backend_status(match result {
                        Ok(()) if ready => status.into(),
                        Ok(()) => "Installed — reconnect controllers".into(),
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => e.to_string().into(),
                        Err(e) => format!("Install failed: {e}").into(),
                    });
                });
            });
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_set_output(move |id, index| {
            let kind = st.outputs.get(index as usize).copied().unwrap_or(OutputKind::Off);
            st.edit_profile(&id, |p| p.output = kind);
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_set_labels(move |id, labels| {
            st.edit_profile(&id, |p| p.layout = if labels { LayoutMode::Labels } else { LayoutMode::Positional });
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_set_deadzone(move |id, which, v| {
            st.edit_profile(&id, |p| match which {
                0 => p.left.deadzone = v.clamp(0.0, 0.45),
                1 => p.right.deadzone = v.clamp(0.0, 0.45),
                _ => p.trigger_deadzone = v.clamp(0.0, 0.35),
            });
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_set_gyro(move |id, on| {
            st.edit_profile(&id, |p| {
                p.gyro_stick =
                    on.then_some(GyroStick { target: StickTarget::Right, sensitivity: 0.01, hold: Buttons::NONE });
            });
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_set_rumble_scale(move |id, v| st.edit_profile(&id, |p| p.rumble_scale = v.clamp(0.0, 2.0)));
    }
    {
        let e = engine.clone();
        ui.on_test_rumble(move |id| {
            let (e, id) = (e.clone(), id.to_string());
            std::thread::spawn(move || {
                e.send_feedback(&id, Feedback::Rumble { strong: 200, weak: 160 });
                std::thread::sleep(Duration::from_millis(350));
                e.send_feedback(&id, Feedback::Rumble { strong: 0, weak: 0 });
            });
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_set_general(move |minimized, hide, high| {
            pc_input::set_hide_physical(crate::effective_hide(hide));
            pc_input::set_high_priority(high);
            let mut s = st.settings.borrow_mut();
            s.general.start_minimized = minimized;
            s.general.hide_physical = hide;
            s.general.high_priority = high;
            drop(s);
            st.mark_dirty();
        });
    }

    #[cfg(target_os = "macos")]
    setup_games(&ui);

    let timer = slint::Timer::default();
    {
        let st = Rc::clone(&state);
        let weak = ui.as_weak();
        timer.start(slint::TimerMode::Repeated, Duration::from_micros(1_000_000 / refresh_hz as u64), move || {
            if let Some(ui) = weak.upgrade() {
                st.refresh(&ui);
            }
        });
    }
    state.refresh(&ui);

    ui.show()?;
    if start_minimized {
        ui.window().set_minimized(true);
    }
    slint::run_event_loop()?;
    state.flush(true);
    drop(backend);
    Ok(())
}

fn install_backend() -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        return pc_output::linux::install_udev_rule();
    }
    #[cfg(target_os = "windows")]
    {
        return pc_output::pearbus::install();
    }
    #[allow(unreachable_code)]
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "no installer on this platform"))
}

/// Synthetic DualSense for trying the interface without hardware.
fn spawn_demo(sink: std::sync::Arc<dyn pc_input::Sink>) {
    use pc_core::io::DeviceInfo;
    use pc_core::{DeviceKind, PadState};
    let info = DeviceInfo {
        id: "demo:dualsense".into(),
        name: "DualSense (demo)".into(),
        kind: DeviceKind::DualSense,
        transport: Transport::Bluetooth,
        vendor_id: 0x054C,
        product_id: 0x0CE6,
    };
    std::thread::spawn(move || {
        sink.connected(&info, None);
        let start = Instant::now();
        loop {
            let t = start.elapsed().as_secs_f32();
            let mut s = PadState {
                lx: (t.cos() * 30000.0) as i16,
                ly: (t.sin() * 30000.0) as i16,
                rx: ((t * 0.7).sin() * 20000.0) as i16,
                ry: ((t * 1.3).cos() * 12000.0) as i16,
                lt: (((t * 0.9).sin() * 0.5 + 0.5) * 65535.0) as u16,
                rt: (((t * 1.7).cos() * 0.5 + 0.5) * 65535.0) as u16,
                buttons: Buttons(1 << ((t * 2.0) as u32 % Buttons::COUNT as u32)),
                timestamp_us: pc_core::time::now_us(),
                ..Default::default()
            };
            s.battery.percent = Some(80);
            sink.state(&info.id, &s);
            std::thread::sleep(Duration::from_millis(4));
        }
    });
}

/// Games tab: Apple's per-game Xbox 360 compatibility mode.
#[cfg(target_os = "macos")]
fn setup_games(ui: &AppWindow) {
    use pc_output::macos_games as games;
    if !games::available() {
        return;
    }
    ui.set_games_supported(true);
    let apps = Rc::new(games::installed_apps());
    let names: Vec<SharedString> = apps.iter().map(|a| a.name.as_str().into()).collect();
    ui.set_installable_apps(ModelRc::new(VecModel::from(names)));
    let list: Rc<RefCell<Vec<games::Game>>> = Rc::new(RefCell::new(Vec::new()));

    // Read the saved settings back from macOS and show them.
    let refresh = {
        let (list, weak) = (Rc::clone(&list), ui.as_weak());
        Rc::new(move |expect: Option<(String, bool)>| {
            let Some(ui) = weak.upgrade() else { return };
            match games::games() {
                Ok(g) => {
                    let status = match &expect {
                        Some((bundle, on)) if !g.iter().any(|x| &x.bundle_id == bundle && x.xbox360 == *on) => {
                            "macOS did not save the change — try again".into()
                        }
                        _ => SharedString::new(),
                    };
                    ui.set_games_status(status);
                    let rows: Vec<GameRow> = g
                        .iter()
                        .map(|x| GameRow {
                            title: x.title.as_str().into(),
                            bundle: x.bundle_id.as_str().into(),
                            xbox360: x.xbox360,
                        })
                        .collect();
                    ui.set_games(ModelRc::new(VecModel::from(rows)));
                    *list.borrow_mut() = g;
                }
                Err(e) => ui.set_games_status(e.to_string().into()),
            }
        })
    };
    refresh(None);

    // Changes are saved by macOS on this (main) thread's run loop; check back shortly.
    let apply = {
        let (refresh, weak) = (Rc::clone(&refresh), ui.as_weak());
        Rc::new(move |bundle: String, title: String, on: bool| {
            if let Err(e) = games::set_xbox360(&bundle, &title, on) {
                if let Some(ui) = weak.upgrade() {
                    ui.set_games_status(e.to_string().into());
                }
                return;
            }
            let refresh = Rc::clone(&refresh);
            slint::Timer::single_shot(Duration::from_millis(1500), move || refresh(Some((bundle, on))));
        })
    };
    {
        let (list, apply) = (Rc::clone(&list), Rc::clone(&apply));
        ui.on_games_set(move |row, on| {
            let game = list.borrow().get(row as usize).cloned();
            if let Some(g) = game {
                apply(g.bundle_id, g.title, on);
            }
        });
    }
    {
        let (apps, apply) = (Rc::clone(&apps), Rc::clone(&apply));
        ui.on_games_add(move |index| {
            if let Some(a) = apps.get(index as usize) {
                apply(a.bundle_id.clone(), a.name.clone(), true);
            }
        });
    }
}
