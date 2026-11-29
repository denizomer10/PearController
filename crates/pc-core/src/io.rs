//! Interfaces between the platform backends and the engine.

use crate::pad::PadState;
use crate::profile::{DeviceKind, OutputKind};

/// How a physical pad is connected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Transport {
    Usb,
    Bluetooth,
    BluetoothLe,
    /// Built by combining other devices (Joy-Con pairs).
    Combined,
}

/// Static description of a connected physical pad.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Stable per-connection id (OS path, MAC, …).
    pub id: String,
    pub name: String,
    pub kind: DeviceKind,
    pub transport: Transport,
    pub vendor_id: u16,
    pub product_id: u16,
}

/// Feedback travelling from games back to the physical pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feedback {
    /// Low-frequency (strong, left) and high-frequency (weak, right) motors, 0..=255.
    Rumble { strong: u8, weak: u8 },
    /// Xbox One impulse triggers, 0..=255.
    TriggerRumble { left: u8, right: u8 },
    /// Light bar colour.
    Led { r: u8, g: u8, b: u8 },
    /// Player indicator 1..=8 (0 = off).
    Player(u8),
}

/// Events produced by an input backend.
#[derive(Clone, Debug, PartialEq)]
pub enum InputEvent {
    Connected(DeviceInfo),
    Disconnected { id: String },
    State { id: String, state: PadState },
}

/// A virtual controller presented to the operating system.
pub trait VirtualPad: Send {
    fn kind(&self) -> OutputKind;
    /// Send a new state to the OS (called on the input thread; must not block).
    fn submit(&mut self, state: &PadState) -> std::io::Result<()>;
    /// Pending feedback from the game, if any (non-blocking).
    fn take_feedback(&mut self) -> Option<Feedback>;
}

/// Sends feedback to a physical pad.
pub trait FeedbackSink: Send {
    fn send(&mut self, fb: Feedback) -> std::io::Result<()>;
}
