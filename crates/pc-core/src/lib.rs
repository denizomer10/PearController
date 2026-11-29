//! # pc-core
//!
//! Platform-independent heart of PearController:
//!
//! * [`pad`] — the universal pad state every parser produces and every
//!   virtual controller consumes;
//! * [`profile`] — device families, emulation targets and the mapping engine;
//! * [`sync`] — wait-free latest-value exchange between threads;
//! * [`latency`] — lock-free latency and report-rate statistics;
//! * [`kbm`] — keyboard & mouse → gamepad mapping;
//! * [`config`] — the settings file format;
//! * [`io`] — traits implemented by the per-OS input and output backends.

pub mod config;
pub mod io;
pub mod kbm;
pub mod latency;
pub mod pad;
pub mod profile;
pub mod sync;
pub mod time;

pub use pad::{Buttons, PadState};
pub use profile::{DeviceKind, Family, Mapper, OutputKind, Profile};
