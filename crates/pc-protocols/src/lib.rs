//! # pc-protocols
//!
//! Wire formats of every controller PearController reads or emulates. Pure
//! functions only — no I/O, no allocation on the per-report paths except
//! where a variable-length reply is inherent.
//!
//! | Module | Reads (physical pads) | Emulates |
//! |---|---|---|
//! | [`sony`] | DualShock 4, DualSense (USB/BT) | DualShock 4, DualSense |
//! | [`xbox`] | Xbox 360 (XUSB), Xbox One/Series (GIP, BT HID) | Xbox 360, Xbox One |
//! | [`nintendo`] | Switch Pro, Joy-Con, Switch 2 (BLE) | Switch Pro |
//!
//! [`descriptors`] holds the HID report descriptors of the emulated pads,
//! [`combine`] the Joy-Con pairing logic and [`devices`] the id table.

pub mod combine;
pub mod crc;
pub mod descriptors;
pub mod devices;
pub mod nintendo;
pub mod sony;
pub mod xbox;
