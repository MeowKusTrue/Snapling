//! Numbers for shrinking a finished recording and for turning it into a GIF.

const GIF_FPS: i64 = 15;
const GIF_WIDTH: u32 = 640;
pub const GIF_SECONDS: i64 = 30;

/// Bits a second the MP4 container takes for its own tables.
const BOXES_BPS: f64 = 14_000.0;
/// Part of a limit an encoder is asked for: it never lands exactly.
pub const AIM: f64 = 0.95;
/// Below this part of the bits it needs a picture falls to pieces, whatever its size.
const MUSH: f64 = 0.2;
/// Short sides a picture shrinks to.
const SIDES: [u32; 5] = [1440, 1080, 720, 480, 360];

/// What a video would take without visible losses, measured on short pieces of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Need {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub seconds: f64,
    pub video_bps: f64,
    pub sound: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// 0: as many as an even good quality takes.
    pub video_bps: u32,
    /// 0 without sound.
    pub audio_kbps: u32,
}

impl Need {
    fn total(&self, video_bps: f64, audio_kbps: u32) -> u64 {
        let bps = video_bps + f64::from(audio_kbps) * 1000.0 + BOXES_BPS;
        (bps * self.seconds / 8.0) as u64
    }

    /// Bytes `plan` is expected to give.
    pub fn bytes(&self, plan: &Plan) -> u64 {
        let video = match plan.video_bps {
            0 => self.video_bps,
            v => f64::from(v),
        };
        self.total(video, plan.audio_kbps)
    }

    /// How to fit `limit` bytes with the least harm: fewer bits, then fewer frames, then a
    /// smaller picture. `None`: it would be mush.
    pub fn plan(&self, limit: Option<u64>) -> Option<Plan> {
        let mut plan = Plan {
            width: self.width & !1,
            height: self.height & !1,
            fps: self.fps,
            video_bps: 0,
            audio_kbps: if self.sound { 192 } else { 0 },
        };
        let Some(limit) = limit else {
            return Some(plan);
        };
        let aim = limit as f64 * AIM;
        if self.bytes(&plan) as f64 <= aim {
            return Some(plan);
        }
        let total = aim * 8.0 / self.seconds.max(0.1);
        if self.sound {
            plan.audio_kbps = match total as u32 {
                0..900_000 => 96,
                900_000..1_800_000 => 128,
                _ => 192,
            };
        }
        let bps = total - f64::from(plan.audio_kbps) * 1000.0 - BOXES_BPS;
        // Halving the frames saves about a third; bits grow slower than the picture.
        let mut left = bps / self.video_bps.max(1.0);
        while left < 0.6 && plan.fps > 30 {
            plan.fps = plan.fps.div_ceil(2);
            left *= 1.5;
        }
        let mut side = self.width.min(self.height);
        for to in SIDES {
            if left < 0.55 && side > to {
                left *= (f64::from(side) / f64::from(to)).powf(1.5);
                side = to;
                (plan.width, plan.height) = self.size(to);
            }
        }
        if left < MUSH {
            return None;
        }
        plan.video_bps = bps.min(self.video_bps).max(1000.0) as u32;
        Some(plan)
    }

    /// Even width and height with the short side `side`.
    fn size(&self, side: u32) -> (u32, u32) {
        let short = u64::from(self.width.min(self.height));
        let part = |v: u32| (((u64::from(v) * u64::from(side) / short) as u32) & !1).max(2);
        (part(self.width), part(self.height))
    }

    /// `plan` and the same one with up to two larger pictures.
    pub fn larger(&self, plan: &Plan) -> Vec<Plan> {
        let full = self.width.min(self.height) & !1;
        let now = plan.width.min(plan.height);
        let mut sides: Vec<u32> = SIDES.into_iter().filter(|&s| s < full).collect();
        sides.insert(0, full);
        let at = sides.iter().position(|&s| s <= now).unwrap_or(0);
        sides[at.saturating_sub(2)..=at]
            .iter()
            .map(|&s| {
                let (width, height) = if s == full {
                    (self.width & !1, self.height & !1)
                } else {
                    self.size(s)
                };
                Plan {
                    width,
                    height,
                    ..*plan
                }
            })
            .collect()
    }

    /// `plan` with the next smaller picture.
    pub fn smaller(&self, plan: &Plan) -> Option<Plan> {
        let now = plan.width.min(plan.height);
        let (width, height) = self.size(SIDES.into_iter().find(|&s| s < now)?);
        Some(Plan {
            width,
            height,
            ..*plan
        })
    }

    /// The least whole number of megabytes there is a plan for.
    pub fn least_mb(&self) -> u32 {
        (1..10_000)
            .find(|&mb| self.plan(Some(bytes_of(mb))).is_some())
            .unwrap_or(10_000)
    }
}

pub fn bytes_of(mb: u32) -> u64 {
    u64::from(mb) * 1_000_000
}

/// One way to make a GIF smaller.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GifStep {
    /// Part of the width and height.
    pub scale: f32,
    /// Most frames a second.
    pub fps: u32,
    pub colors: u16,
    /// Largest change of a color channel that is not drawn again.
    pub slack: u8,
}

const fn step(scale: f32, fps: u32, colors: u16, slack: u8) -> GifStep {
    GifStep {
        scale,
        fps,
        colors,
        slack,
    }
}

/// From the gentlest to the harshest; each gives a smaller file than the one before.
pub const GIF_STEPS: [GifStep; 12] = [
    step(1.0, 50, 256, 3),
    step(1.0, 50, 256, 8),
    step(1.0, 20, 256, 8),
    step(1.0, 15, 256, 10),
    step(1.0, 15, 128, 12),
    step(0.85, 15, 128, 12),
    step(0.75, 12, 128, 12),
    step(0.65, 12, 128, 14),
    step(0.55, 12, 128, 14),
    step(0.5, 10, 64, 16),
    step(0.4, 10, 64, 16),
    step(0.33, 8, 64, 16),
];

/// Likeness of two pictures of the same size in RGBA or BGRA, 1 for equal: the mean SSIM of
/// their brightness over 8×8 windows.
pub fn likeness(a: &[u8], b: &[u8], width: u32, height: u32) -> f32 {
    let (w, h) = (width as usize, height as usize);
    if w < 8 || h < 8 || a.len() < w * h * 4 || b.len() < w * h * 4 {
        return 1.0;
    }
    let luma = |px: &[u8], i: usize| {
        let p = &px[i * 4..];
        // The middle channel weighs most, and red and blue trade places between the formats.
        (u32::from(p[0]) + 3 * u32::from(p[1]) + u32::from(p[2])) as f32 / 5.0
    };
    let (mut sum, mut count) = (0.0f64, 0u32);
    for y in (0..=h - 8).step_by(8) {
        for x in (0..=w - 8).step_by(8) {
            let (mut ma, mut mb, mut aa, mut bb, mut ab) = (0.0, 0.0, 0.0, 0.0, 0.0);
            for i in (0..64).map(|k| (y + k / 8) * w + x + k % 8) {
                let (p, q) = (luma(a, i), luma(b, i));
                ma += p;
                mb += q;
                aa += p * p;
                bb += q * q;
                ab += p * q;
            }
            let (ma, mb) = (ma / 64.0, mb / 64.0);
            let (va, vb) = (aa / 64.0 - ma * ma, bb / 64.0 - mb * mb);
            let both = ab / 64.0 - ma * mb;
            // Even windows are alike in any copy and would hide what happened to the rest.
            if va < 4.0 && vb < 4.0 {
                continue;
            }
            let ssim = (2.0 * ma * mb + 6.5) * (2.0 * both + 58.5)
                / ((ma * ma + mb * mb + 6.5) * (va + vb + 58.5));
            sum += f64::from(ssim);
            count += 1;
        }
    }
    if count == 0 {
        1.0
    } else {
        (sum / f64::from(count)) as f32
    }
}

pub fn fits(len: u64, share_mb: u32) -> bool {
    len <= bytes_of(share_mb)
}

/// GIF size: at most 640 wide, same proportions.
pub fn gif_dims(w: u32, h: u32) -> (u32, u32) {
    if w <= GIF_WIDTH {
        return (w.max(1), h.max(1));
    }
    (
        GIF_WIDTH,
        ((u64::from(h) * u64::from(GIF_WIDTH) / u64::from(w)) as u32).max(1),
    )
}

/// Whether the frame at `at` (100 ns) is kept for a GIF of at most 15 fps.
pub fn keep_frame(at: i64, last_kept: Option<i64>) -> bool {
    last_kept.is_none_or(|l| at - l >= 10_000_000 / GIF_FPS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn need(video_bps: f64, seconds: f64) -> Need {
        Need {
            width: 2560,
            height: 1440,
            fps: 60,
            seconds,
            video_bps,
            sound: true,
        }
    }

    #[test]
    fn a_smaller_picture_goes_down_to_the_last_side() {
        let need = Need {
            width: 2560,
            height: 1440,
            fps: 30,
            seconds: 3.0,
            video_bps: 2e7,
            sound: false,
        };
        let mut plan = need.plan(None);
        let mut sides = Vec::new();
        while let Some(p) = plan {
            sides.push(p.height);
            plan = need.smaller(&p);
        }
        assert_eq!(sides, [1440, 1080, 720, 480, 360]);
    }

    #[test]
    fn harm_comes_in_order() {
        let game = need(8e6, 40.0);
        // Room to spare: nothing is lost, and the file is not blown up to the limit.
        let p = game.plan(Some(bytes_of(100))).unwrap();
        assert_eq!((p.width, p.fps, p.video_bps), (2560, 60, 0));
        assert!(game.bytes(&p) < bytes_of(42));
        let p = game.plan(Some(bytes_of(35))).unwrap();
        assert_eq!((p.width, p.fps), (2560, 60));
        let p = game.plan(Some(bytes_of(20))).unwrap();
        assert_eq!((p.width, p.fps), (2560, 30));
        let p = game.plan(Some(bytes_of(8))).unwrap();
        assert!(p.width < 1920 && p.fps == 30, "{p:?}");
        assert!(game.plan(Some(bytes_of(1))).is_none());
        for mb in [8, 20, 35, 100] {
            let p = game.plan(Some(bytes_of(mb))).unwrap();
            assert!(game.bytes(&p) <= bytes_of(mb), "{mb}");
        }
        let least = game.least_mb();
        assert!(least > 1 && game.plan(Some(bytes_of(least - 1))).is_none());
    }

    #[test]
    fn a_still_screen_fits_where_a_game_does_not() {
        assert!(need(8e6, 840.0).plan(Some(bytes_of(20))).is_none());
        assert!(need(1e5, 840.0).plan(Some(bytes_of(20))).is_some());
    }

    #[test]
    fn a_tall_video_shrinks_by_its_short_side() {
        let tall = Need {
            width: 1080,
            height: 1920,
            ..need(8e6, 40.0)
        };
        let p = tall.plan(Some(bytes_of(8))).unwrap();
        assert!(p.width < p.height && p.width.is_multiple_of(2), "{p:?}");
        assert!([720, 480, 360].contains(&p.width), "{p:?}");
        let sizes: Vec<u32> = tall.larger(&p).iter().map(|p| p.width).collect();
        assert!(
            sizes.last() == Some(&p.width) && sizes[0] > sizes[1],
            "{sizes:?}"
        );
    }

    #[test]
    fn likeness_falls_with_harm() {
        let px = |f: &dyn Fn(usize) -> u8| -> Vec<u8> {
            (0..64 * 64).flat_map(|i| [f(i), f(i), f(i), 255]).collect()
        };
        let a = px(&|i| if (i / 4) % 2 == 0 { 230 } else { 20 });
        let soft = px(&|i| if (i / 4) % 2 == 0 { 210 } else { 40 });
        let flat = px(&|_| 125);
        assert!(likeness(&a, &a, 64, 64) > 0.999);
        let (soft, flat) = (likeness(&a, &soft, 64, 64), likeness(&a, &flat, 64, 64));
        assert!(soft > 0.9 && soft < 0.999 && flat < 0.2, "{soft} {flat}");
    }

    #[test]
    fn gif_size_and_step() {
        assert_eq!(gif_dims(1920, 1080), (640, 360));
        assert_eq!(gif_dims(320, 200), (320, 200));
        let kept: Vec<i64> = (0..10)
            .map(|i| i * 333_333)
            .scan(None, |last, at| {
                let k = keep_frame(at, *last);
                if k {
                    *last = Some(at);
                }
                Some(k.then_some(at))
            })
            .flatten()
            .collect();
        assert_eq!(kept.len(), 5);
        assert!(keep_frame(666_667, Some(0)) && !keep_frame(500_000, Some(0)));
    }
}
