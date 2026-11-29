//! Encoding of feedback (rumble, light bar, player LEDs) for physical pads.

use pc_core::io::{Feedback, Transport};
use pc_core::DeviceKind;
use pc_protocols::nintendo::rumble;
use pc_protocols::sony::SonyOutput;
use pc_protocols::xbox::{self, GipEncoder};

/// Accumulated feedback state of one physical pad and its encoder.
#[derive(Clone, Debug)]
pub struct FeedbackEncoder {
    kind: DeviceKind,
    transport: Transport,
    sony: SonyOutput,
    gip: GipEncoder,
    seq: u8,
    trigger: (u8, u8),
}

impl FeedbackEncoder {
    pub fn new(kind: DeviceKind, transport: Transport) -> Self {
        Self { kind, transport, sony: SonyOutput::default(), gip: GipEncoder::default(), seq: 0, trigger: (0, 0) }
    }

    /// Output report(s) to send to the physical pad for `fb`, if the pad
    /// supports that kind of feedback.
    pub fn encode(&mut self, fb: Feedback) -> Option<Vec<u8>> {
        use DeviceKind::*;
        self.seq = self.seq.wrapping_add(1);
        match self.kind {
            DualSense | DualSenseEdge => {
                self.sony.apply(fb);
                Some(match self.transport {
                    Transport::Bluetooth => self.sony.dualsense_bt(self.seq).to_vec(),
                    _ => self.sony.dualsense_usb().to_vec(),
                })
            }
            DualShock4 => {
                self.sony.apply(fb);
                Some(match self.transport {
                    Transport::Bluetooth => self.sony.ds4_bt().to_vec(),
                    _ => self.sony.ds4_usb().to_vec(),
                })
            }
            SwitchPro | JoyConLeft | JoyConRight => match fb {
                Feedback::Rumble { strong, weak } => {
                    let act = rumble::encode(strong, weak);
                    Some(rumble::output_report(self.seq, act, act).to_vec())
                }
                Feedback::Player(p) => Some(pc_protocols::nintendo::switch1::player_lights(
                    self.seq,
                    if p == 0 { 0 } else { 1 << ((p - 1) % 4) },
                )),
                _ => None,
            },
            XboxOne | XboxSeries | XboxElite2 => {
                let (strong, weak) = match fb {
                    Feedback::Rumble { strong, weak } => (strong, weak),
                    Feedback::TriggerRumble { left, right } => {
                        self.trigger = (left, right);
                        (0, 0)
                    }
                    _ => return None,
                };
                Some(match self.transport {
                    Transport::Usb => self.gip.rumble(strong, weak, self.trigger.0, self.trigger.1).to_vec(),
                    _ => xbox::bt_rumble(strong, weak, self.trigger.0, self.trigger.1).to_vec(),
                })
            }
            Xbox360 => match fb {
                Feedback::Rumble { strong, weak } => Some(xbox::x360_rumble(strong, weak).to_vec()),
                _ => None,
            },
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dualsense_usb_rumble_report() {
        let mut e = FeedbackEncoder::new(DeviceKind::DualSense, Transport::Usb);
        let r = e.encode(Feedback::Rumble { strong: 10, weak: 20 }).unwrap();
        assert_eq!(r[0], 0x02);
        assert_eq!((r[3], r[4]), (20, 10));
    }

    #[test]
    fn switch_rumble_and_unsupported() {
        let mut e = FeedbackEncoder::new(DeviceKind::SwitchPro, Transport::Usb);
        assert_eq!(e.encode(Feedback::Rumble { strong: 255, weak: 0 }).unwrap()[0], 0x10);
        assert!(e.encode(Feedback::Led { r: 1, g: 2, b: 3 }).is_none());
    }
}
