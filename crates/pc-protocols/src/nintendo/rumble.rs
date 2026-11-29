//! Switch "HD Rumble" amplitude/frequency encoding (4 bytes per actuator),
//! following the publicly documented encoding formulas.

/// Neutral (silent) actuator data.
pub const NEUTRAL: [u8; 4] = [0x00, 0x01, 0x40, 0x40];

fn encode_freq(hz: f32) -> u8 {
    ((hz.clamp(41.0, 1253.0) / 10.0).log2() * 32.0).round() as u8
}

fn encode_amp(amp: f32) -> u8 {
    let a = amp.clamp(0.0, 1.0);
    if a <= 0.0 {
        0
    } else if a > 0.23 {
        ((a * 8.7).log2() * 32.0).round() as u8
    } else if a > 0.12 {
        ((a * 17.0).log2() * 16.0).round() as u8
    } else {
        (((a.log2() * 32.0) - 96.0) / (4.0 - 2.0 * a)).round().clamp(1.0, 255.0) as u8
    }
}

fn decode_amp(code: u8) -> f32 {
    if code == 0 {
        0.0
    } else {
        ((code as f32 / 32.0).exp2() / 8.7).clamp(0.0, 1.0)
    }
}

/// Encode one actuator: `low` drives the 160 Hz band, `high` the 320 Hz band.
pub fn encode(low: u8, high: u8) -> [u8; 4] {
    if low == 0 && high == 0 {
        return NEUTRAL;
    }
    let hf = ((encode_freq(320.0) as u16).saturating_sub(0x60)) * 4;
    let lf = encode_freq(160.0).saturating_sub(0x40);
    let hf_amp = encode_amp(high as f32 / 255.0) as u16 * 2;
    let lf_amp = encode_amp(low as f32 / 255.0) as u16 / 2 + 64;
    [
        (hf & 0xFF) as u8,
        (hf_amp + ((hf >> 8) & 0xFF)) as u8,
        lf.wrapping_add(((lf_amp >> 8) & 0xFF) as u8),
        (lf_amp & 0xFF) as u8,
    ]
}

/// Approximate (low, high) motor strengths from encoded actuator data.
pub fn decode(b: &[u8]) -> (u8, u8) {
    if b.len() < 4 || b[..4] == NEUTRAL {
        return (0, 0);
    }
    let hf_amp = (b[1] & 0xFE) / 2;
    let lf_amp = (((b[2] as u16 & 0x80) << 1 | b[3] as u16).saturating_sub(64) * 2).min(255) as u8;
    ((decode_amp(lf_amp) * 255.0) as u8, (decode_amp(hf_amp) * 255.0) as u8)
}

/// Rumble-only output report (`0x10`) for a physical Switch pad.
pub fn output_report(seq: u8, left: [u8; 4], right: [u8; 4]) -> [u8; 10] {
    let mut r = [0u8; 10];
    r[0] = 0x10;
    r[1] = seq & 0x0F;
    r[2..6].copy_from_slice(&left);
    r[6..10].copy_from_slice(&right);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silent_is_neutral() {
        assert_eq!(encode(0, 0), NEUTRAL);
        assert_eq!(decode(&NEUTRAL), (0, 0));
    }

    #[test]
    fn strong_rumble_decodes_strong() {
        let (lo, hi) = decode(&encode(255, 255));
        assert!(lo > 200 && hi > 200, "{lo} {hi}");
        let (lo, hi) = decode(&encode(128, 0));
        assert!(lo > 60 && hi == 0, "{lo} {hi}");
    }
}
