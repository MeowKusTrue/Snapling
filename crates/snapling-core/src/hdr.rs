//! HDR to SDR: scRGB (linear, 1.0 = 80 nits) into 8-bit sRGB. The HLSL in `snapling-win/hdr.rs`
//! repeats `encode` step by step.

pub const SCRGB_NITS: f32 = 80.0;

pub fn f16_to_f32(h: u16) -> f32 {
    let (e, m) = ((h >> 10) & 31, u32::from(h & 1023));
    let v = match e {
        0 => m as f32 / 16_777_216.0,
        31 if m == 0 => f32::INFINITY,
        31 => f32::NAN,
        _ => f32::from_bits((u32::from(e) + 112) << 23 | m << 13),
    };
    if h >> 15 == 1 { -v } else { v }
}

/// Multiplier that puts the desktop's SDR white at 1.0.
pub fn sdr_scale(sdr_white_nits: f32) -> f32 {
    SCRGB_NITS / sdr_white_nits.max(1.0)
}

pub fn srgb(l: f32) -> f32 {
    if l <= 0.003_130_8 {
        12.92 * l
    } else {
        1.055 * l.powf(1.0 / 2.4) - 0.055
    }
}

/// Everything above SDR white is brought down by its brightest channel: hue stays, nothing jumps.
pub fn tonemap(rgb: [f32; 3], scale: f32) -> [f32; 3] {
    let v = rgb.map(|c| {
        if c > 0.0 {
            (c * scale).min(f32::MAX)
        } else {
            0.0
        }
    });
    let m = v[0].max(v[1]).max(v[2]).max(1.0);
    v.map(|c| c / m)
}

pub fn encode(rgb: [f32; 3], scale: f32) -> [u8; 3] {
    tonemap(rgb, scale).map(|c| (srgb(c) * 255.0 + 0.5) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f16_known_values() {
        assert_eq!(f16_to_f32(0x3C00), 1.0);
        assert_eq!(f16_to_f32(0xC000), -2.0);
        assert_eq!(f16_to_f32(0), 0.0);
        assert_eq!(f16_to_f32(0x0001), 2f32.powi(-24));
        assert!(f16_to_f32(0x7C00).is_infinite() && f16_to_f32(0x7E00).is_nan());
    }

    #[test]
    fn sdr_white_is_255_and_black_is_0() {
        let k = sdr_scale(200.0);
        assert_eq!(encode([2.5; 3], k), [255; 3]);
        assert_eq!(encode([0.0; 3], k), [0; 3]);
        assert_eq!(encode([-1.0, 0.0, 0.0], k), [0; 3]);
        assert_eq!(encode([f32::INFINITY, f32::NAN, 0.0], 1.0), [255, 0, 0]);
    }

    #[test]
    fn rises_with_brightness_and_highlights_keep_their_hue() {
        let mut last = 0;
        for i in 0..=100 {
            let v = encode([i as f32 * 0.025; 3], 1.0)[0];
            assert!(v >= last);
            last = v;
        }
        assert!(encode([0.99; 3], 1.0)[0] >= 253);
        let (a, b) = (encode([4.0, 2.0, 1.0], 1.0), encode([8.0, 4.0, 2.0], 1.0));
        assert_eq!(a, b);
        assert!(a[0] == 255 && a[0] > a[1] && a[1] > a[2]);
    }
}
