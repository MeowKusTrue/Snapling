//! Shared pin opacity: keep a visible minimum so it can always be recovered.
pub fn opacity_step(alpha: u8, up: bool) -> u8 {
    (i16::from(alpha) + if up { 20 } else { -20 }).clamp(40, 255) as u8
}

pub fn opacity_pct(alpha: u8) -> u8 {
    ((u16::from(alpha) * 100 + 127) / 255) as u8
}

/// Toolbar click: 100 → 80 → 60 → 40 → 100 %.
pub fn opacity_cycle(alpha: u8) -> u8 {
    let next: u16 = match opacity_pct(alpha) {
        91.. => 80,
        71..=90 => 60,
        51..=70 => 40,
        _ => 100,
    };
    ((next * 255 + 50) / 100) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn opacity_stays_visible_and_can_return_to_full() {
        assert_eq!(opacity_step(255, true), 255);
        assert_eq!(opacity_step(255, false), 235);
        assert_eq!(opacity_step(40, false), 40);
        assert_eq!(opacity_step(40, true), 60);
    }
    #[test]
    fn the_toolbar_cycles_opacity() {
        let pcts: Vec<u8> = std::iter::successors(Some(255u8), |a| Some(opacity_cycle(*a)))
            .take(5)
            .map(opacity_pct)
            .collect();
        assert_eq!(pcts, [100, 80, 60, 40, 100]);
    }
}
