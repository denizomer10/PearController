//! Joy-Con handling: merge a left/right pair into one pad, or turn a single
//! Joy-Con sideways into a small standalone pad.

use pc_core::pad::{Buttons, PadState};

const LEFT_ONLY: Buttons = Buttons(
    Buttons::DPAD_UP.0
        | Buttons::DPAD_DOWN.0
        | Buttons::DPAD_LEFT.0
        | Buttons::DPAD_RIGHT.0
        | Buttons::L1.0
        | Buttons::L2.0
        | Buttons::L3.0
        | Buttons::SELECT.0
        | Buttons::CAPTURE.0
        | Buttons::PADDLE3.0
        | Buttons::PADDLE4.0,
);

/// Merge left and right Joy-Con states (motion comes from the right one).
pub fn merge_pair(left: &PadState, right: &PadState) -> PadState {
    PadState {
        buttons: (left.buttons & LEFT_ONLY) | (right.buttons & !LEFT_ONLY),
        lx: left.lx,
        ly: left.ly,
        rx: right.rx,
        ry: right.ry,
        lt: left.lt,
        rt: right.rt,
        motion: right.motion.or(left.motion),
        touch: Default::default(),
        battery: if left.battery.percent <= right.battery.percent { left.battery } else { right.battery },
        timestamp_us: left.timestamp_us.max(right.timestamp_us),
    }
}

/// A left Joy-Con held sideways (rails up): stick rotated, d-pad becomes face buttons.
pub fn sideways_left(src: &PadState) -> PadState {
    let b = src.buttons;
    let mut out = Buttons::NONE;
    out.set(Buttons::SOUTH, b.contains(Buttons::DPAD_LEFT));
    out.set(Buttons::EAST, b.contains(Buttons::DPAD_DOWN));
    out.set(Buttons::WEST, b.contains(Buttons::DPAD_UP));
    out.set(Buttons::NORTH, b.contains(Buttons::DPAD_RIGHT));
    out.set(Buttons::L1, b.contains(Buttons::PADDLE3)); // SL
    out.set(Buttons::R1, b.contains(Buttons::PADDLE4)); // SR
    out.set(Buttons::START, b.contains(Buttons::SELECT));
    out.set(Buttons::GUIDE, b.contains(Buttons::CAPTURE));
    out.set(Buttons::L3, b.contains(Buttons::L3));
    PadState { buttons: out, lx: src.ly.saturating_neg(), ly: src.lx, rx: 0, ry: 0, lt: 0, rt: 0, ..*src }
}

/// A right Joy-Con held sideways (rails up).
pub fn sideways_right(src: &PadState) -> PadState {
    let b = src.buttons;
    let mut out = Buttons::NONE;
    out.set(Buttons::SOUTH, b.contains(Buttons::EAST)); // A
    out.set(Buttons::EAST, b.contains(Buttons::NORTH)); // X
    out.set(Buttons::WEST, b.contains(Buttons::SOUTH)); // B
    out.set(Buttons::NORTH, b.contains(Buttons::WEST)); // Y
    out.set(Buttons::L1, b.contains(Buttons::PADDLE1)); // SL
    out.set(Buttons::R1, b.contains(Buttons::PADDLE2)); // SR
    out.set(Buttons::START, b.contains(Buttons::START));
    out.set(Buttons::GUIDE, b.contains(Buttons::GUIDE));
    out.set(Buttons::L3, b.contains(Buttons::R3));
    PadState { buttons: out, lx: src.ry, ly: src.rx.saturating_neg(), rx: 0, ry: 0, lt: 0, rt: 0, ..*src }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pair_takes_each_side() {
        let l = PadState {
            buttons: Buttons::DPAD_UP | Buttons::L1 | Buttons::EAST,
            lx: 100,
            rx: 999,
            ..Default::default()
        };
        let r = PadState {
            buttons: Buttons::EAST | Buttons::DPAD_UP | Buttons::GUIDE,
            rx: -5,
            lx: 999,
            ..Default::default()
        };
        let m = merge_pair(&l, &r);
        assert_eq!(m.buttons, Buttons::DPAD_UP | Buttons::L1 | Buttons::EAST | Buttons::GUIDE);
        assert_eq!((m.lx, m.rx), (100, -5));
    }

    #[test]
    fn sideways_maps_dpad_to_faces() {
        let l = PadState { buttons: Buttons::DPAD_LEFT, lx: 1000, ly: 0, ..Default::default() };
        let s = sideways_left(&l);
        assert!(s.pressed(Buttons::SOUTH));
        assert_eq!((s.lx, s.ly), (0, 1000));
    }
}
