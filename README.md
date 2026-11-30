<div align="center">

# PearController

**Low-latency gamepad translation for Windows, macOS and Linux — written entirely in Rust.**

Use any controller as any other: a DualSense or Switch 2 Pro Controller as an Xbox One pad,
an Xbox 360 pad as an Xbox One pad, an Xbox pad as a DualSense or Switch Pro Controller —
with rumble, lights and motion carried across, and under a millisecond of added latency.
Or play gamepad-only games with **keyboard and mouse**, presented to the game as a real
Xbox controller.

[![CI](https://github.com/denizomer10/PearController/actions/workflows/ci.yml/badge.svg)](https://github.com/denizomer10/PearController/actions/workflows/ci.yml)
![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)
![Rust](https://img.shields.io/badge/rust-1.95%2B-orange.svg)

</div>

> **Status: alpha.** Every part of the [roadmap](#roadmap) up to the Windows driver is
> implemented and unit-tested, but it has not yet been tested on real controllers. Expect
> rough edges; bug reports with your controller model and OS are very welcome.

---

## Why PearController

- **No third-party drivers or tools.** Windows emulation uses PearController's own
  driver (PearBus, written in Rust) instead of ViGEmBus, HidHide or DS4Windows, and installs
  it automatically on first run. Linux needs no driver at all.
- **Real identities.** Emulated pads carry the genuine USB IDs, HID descriptors and protocol
  behaviour of the controller they impersonate, so games, Steam Input and SDL treat them as
  the real thing — XInput for Xbox, native HID for DualSense, DualShock 4 and Switch Pro.
- **Built for latency.** One event-driven thread per device parses, maps and emits each
  report in a single hop — no polling, no queues, no allocation on the hot path. Latency is
  measured continuously and shown in the app.
- **Small footprint.** Idle CPU usage near zero, a few megabytes of memory without the
  window, a native [Slint](https://slint.dev) interface when you want it.

## Supported controllers

| Controller | Read | Emulate |
|---|:---:|:---:|
| Xbox 360 (wired / wireless receiver) | ✓ | ✓ |
| Xbox One, Series X\|S, Elite Series 2 (USB / Bluetooth) | ✓ | ✓ (Xbox One) |
| DualShock 4 (USB / Bluetooth) | ✓ | ✓ |
| DualSense, DualSense Edge (USB / Bluetooth) | ✓ | ✓ (DualSense) |
| Switch Pro Controller, Joy-Con (single or paired) | ✓ | ✓ (Switch Pro) |
| Switch 2 Pro Controller, Joy-Con 2 (Bluetooth LE) | ✓ | — |
| **Keyboard & mouse** | ✓ | — |

Every readable controller can be emulated as any target in the right-hand column.

## Platform support

| | Reading controllers | Virtual controllers |
|---|---|---|
| **Linux** | `hidraw`, `evdev`; keyboard & mouse via `evdev` | `uinput` / `uhid` — all identities, no driver; one udev rule installed from the app |
| **Windows 10/11 (x64)** | HID, XInput; keyboard & mouse via low-level hooks | **PearBus** virtual USB bus (Rust, KMDF): XInput Xbox 360/One, HID DualSense/DS4/Switch Pro; installed from the app |
| **macOS 13+** | IOKit HID; keyboard & mouse via `CGEventTap` | **PearHID** DriverKit extension: Xbox Wireless (Bluetooth HID), DualSense, DS4, Switch Pro — built; loading needs Apple-granted entitlements ([details](drivers/pearhid-macos/README.md)) |

**Windows note:** kernel drivers need a Microsoft signature to load with Secure Boot on.
Until PearBus is signed, the alpha driver is test-signed and loads only in test-signing
mode (`bcdedit /set testsigning on`, then reboot). Reading controllers and the interface
work without it.

## Features

- Per-device **output identity**: Xbox 360, Xbox One, DualShock 4, DualSense, Switch Pro, or off
- **Layout handling**: keep Nintendo button *positions* or *labels* when converting
- Stick **dead zones**, anti-dead zones, outer range and response curves; trigger dead zones
- Full **button remapping** including back paddles, Joy-Con SL/SR and Switch 2 GL/GR/C
- **Gyro to stick** (with optional hold-to-aim button)
- **Joy-Con pairing** (L+R as one pad) or sideways single Joy-Con play
- **Feedback passthrough**: rumble, trigger rumble, light bar and player LEDs back to the physical pad
- **Profiles** per device, stored in a readable `settings.ini`
- Live input view, latency (p50/p99/max) and report-rate statistics
- **Keyboard & mouse → gamepad**: WASD to the left stick, mouse to the right stick through a
  velocity model (sensitivity, smoothing, response curve, anti-dead zone), every key and
  mouse button bindable; **F8** starts and stops capturing, and while capturing the input
  reaches only the virtual controller

## Architecture

```
app/pear-controller   Slint UI, headless and monitor modes, elevated driver installer
crates/pc-core        PadState, mapping profiles, keyboard & mouse mapper, triple buffer, latency stats, settings
crates/pc-protocols   Report parsers & encoders, HID descriptors, Switch Pro emulation, Joy-Con combining
crates/pc-input       Controller and keyboard/mouse capture for Windows / macOS / Linux
crates/pc-engine      Per-device pipeline: map → virtual pad → feedback, Joy-Con pairing, UI views
crates/pc-output      Virtual controllers: uinput/uhid, PearBus client & installer, USB identities
crates/pc-platform    Settings location, App Nap opt-out
crates/pearbus-proto  PearBus protocol and USB device model (no_std, shared with the driver)
drivers/pearbus       PearBus virtual USB bus driver (KMDF, Rust)
drivers/pearhid-macos PearHID virtual HID driver extension (DriverKit, the only C++ component)
```

PearBus is deliberately generic: PearController hands it a complete USB identity
(descriptors, HID report descriptor, feature reports, vendor replies, Plug and Play ids)
and Windows loads its own inbox drivers for the new device — `xusb22.sys` for Xbox
controllers, `hidusb.sys` for HID pads. All controller knowledge lives in portable, tested
user-mode code, so new identities never require a driver update.

The hot path for each report is

```
device report ─▶ parse (pc-protocols) ─▶ map (pc-core::Mapper) ─▶ encode ─▶ virtual device
     └──────────────── same thread, no locks, no allocation ────────────────┘
```

The UI only reads the newest state through a wait-free triple buffer, so it can never
slow down input.

## Building

Requires Rust 1.95 or newer. On Linux, Slint needs
`libxkbcommon-dev libfontconfig1-dev libwayland-dev libx11-dev`.

```bash
cargo build --release
cargo test --workspace
```

The binary is `target/release/PearController`. Useful flags: `--headless` (no window),
`--monitor [seconds]` (print live input), `--demo` (interface with a simulated pad).

### Building PearBus

The driver builds on Windows with the WDK (10.0.26100), LLVM 17 and
[`cargo-wdk`](https://github.com/microsoft/windows-drivers-rs):

```powershell
cd drivers\pearbus
cargo wdk build --profile release --target-arch amd64
```

CI builds and test-signs it on every change (`.github/workflows/driver.yml`) and release
archives ship it in a `driver` folder next to `PearController.exe`.

## Roadmap

| Phase | Scope | State |
|---|---|---|
| A | Workspace, core types, mapping engine, protocols, tests | ✅ done |
| B | Input backends: macOS, Linux, Windows | ✅ done |
| C | Linux virtual controllers (uinput/uhid), udev setup | ✅ done |
| D | PearBus Windows driver (Rust, KMDF) and automatic installer | ✅ alpha (test-signed) |
| E | Slint interface, profiles, live view, keyboard & mouse controller | ✅ done |
| F | Hardware testing, optimisation, benchmarks, tray | ⏳ next |
| G | macOS DriverKit extension | ✅ built — awaiting Apple entitlements |
| H | Driver signing (Microsoft attestation, Apple Developer ID), installers | planned |

## Acknowledgements

Protocol knowledge comes from public documentation and the open-source community, in
particular the Nintendo Switch reverse-engineering notes by dekuNukem and contributors,
the BlueRetro and JoyCon2Mac projects (Switch 2 BLE commands), and the publicly documented
DualShock 4 / DualSense report formats. PearController contains no code from these projects.

## License

[MIT](LICENSE)

---

<details>
<summary><b>Türkçe özet</b></summary>

PearController; Windows, macOS ve Linux'ta çalışan, tamamen Rust ile yazılmış, düşük
gecikmeli bir oyun kumandası dönüştürücüsüdür. DualSense veya Switch 2 kumandasını Xbox One,
Xbox 360 kumandasını Xbox One, Xbox kumandasını DualSense veya Switch Pro olarak
gösterebilir. Titreşim, ışık ve hareket sensörü de aktarılır. Klavye ve fare ile sadece
gamepad destekleyen oyunlar da oynanabilir (F8 ile yakalama açılır/kapanır; oyun bunu gerçek
bir Xbox kumandası olarak görür). Windows'ta ViGEm veya DS4Windows yerine kendi Rust
sürücüsünü (PearBus) uygulamadan tek tıkla kurar; imzalı sürüm yayınlanana kadar test-signing
modu gerekir. Linux'ta sürücü gerekmez. Proje alfa aşamasındadır; gerçek kumandalarla
testler sürüyor.

</details>
