<div align="center">

# PearController

**Low-latency gamepad translation for Windows, macOS and Linux — written entirely in Rust.**

Use any controller as any other: a DualSense or Switch 2 Pro Controller as an Xbox One pad,
an Xbox 360 pad as an Xbox One pad, an Xbox pad as a DualSense or Switch Pro Controller —
with rumble, lights and motion carried across, and under a millisecond of added latency.

[![CI](https://github.com/denizomer10/PearController/actions/workflows/ci.yml/badge.svg)](https://github.com/denizomer10/PearController/actions/workflows/ci.yml)
![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)
![Rust](https://img.shields.io/badge/rust-1.80%2B-orange.svg)

</div>

> **Status: early development (phase A of the [roadmap](#roadmap)).** The protocol and
> mapping core is implemented and tested; platform backends, the virtual-controller drivers
> and the user interface are in progress. It is not yet usable as an application.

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

Every readable controller can be emulated as any target in the right-hand column.

## Platform support

| | Reading controllers | Virtual controllers |
|---|---|---|
| **Linux** | `hidraw`, `evdev`, BlueZ | `uinput` / `uhid` — all identities, no driver; one udev rule installed on first run |
| **Windows 10/11** | HID, XInput, WinRT Bluetooth LE | **PearBus** driver (Rust, KMDF + UdeCx): XInput Xbox 360/One, HID DualSense/DS4/Switch Pro; installed on first run |
| **macOS 13+** | IOKit HID, CoreBluetooth, IOUSBHost | DriverKit extension (requires Apple entitlements); PearRuntime-hosted games are supported in-process |

**Note:** Kernel drivers need a Microsoft signature to load with Secure Boot enabled. Until
PearBus is signed, Windows emulation works only in test-signing mode.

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

## Architecture

```
app/pear-controller   Slint UI, tray, headless mode
crates/pc-core        PadState, mapping profiles, lock-free triple buffer, latency stats, settings
crates/pc-protocols   Report parsers & encoders, HID descriptors, Switch Pro emulation, Joy-Con combining
crates/pc-input       Windows / macOS / Linux input backends
crates/pc-output      Virtual controller backends (uinput/uhid, PearBus client, DriverKit client)
crates/pc-platform    Settings location, thread priority, hot-plug, autostart
drivers/              PearBus (Windows) and the macOS DriverKit extension
```

The hot path for each report is

```
device report ─▶ parse (pc-protocols) ─▶ map (pc-core::Mapper) ─▶ encode ─▶ virtual device
     └──────────────── same thread, no locks, no allocation ────────────────┘
```

The UI only reads the newest state through a wait-free triple buffer, so it can never
slow down input.

## Building

Requires Rust 1.80 or newer.

```bash
cargo build --release
cargo test --workspace
```

The binary is `target/release/PearController`.

## Roadmap

| Phase | Scope | State |
|---|---|---|
| A | Workspace, core types, mapping engine, protocols, tests | ✅ done |
| B | Input backends: macOS, Linux, Windows | ⏳ next |
| C | Linux virtual controllers (uinput/uhid), automatic udev setup | planned |
| D | PearBus Windows driver (Rust, KMDF + UdeCx) and automatic installer | planned |
| E | Slint interface, tray, profiles, live latency view | planned |
| F | Optimisation, benchmarks, documentation | planned |
| G | macOS DriverKit extension, driver signing, installers | planned |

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
gösterebilir. Titreşim, ışık ve hareket sensörü de aktarılır. Windows'ta ViGEm veya
DS4Windows yerine kendi sürücüsünü (PearBus) ilk açılışta otomatik kurar. Linux'ta sürücü
gerekmez. Proje erken geliştirme aşamasındadır (A aşaması tamamlandı).

</details>
