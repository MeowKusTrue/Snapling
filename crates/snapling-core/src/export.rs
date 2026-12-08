//! Numbers for shrinking a finished MP4 and for turning it into a GIF.

/// Sound track of every MP4 Snapling writes: AAC at 192 kbit/s.
const AUDIO_BPS: f64 = 192_000.0;
const MIN_VIDEO_BPS: f64 = 300_000.0;
/// Bits per pixel per frame below which H.264 turns to mush.
const MIN_BPP: f64 = 0.05;
const GIF_FPS: i64 = 15;
const GIF_WIDTH: u32 = 640;
pub const GIF_SECONDS: i64 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    pub width: u32,
    pub height: u32,
    pub video_bps: u32,
}

pub fn fits(len: u64, share_mb: u32) -> bool {
    len <= u64::from(share_mb) * 1_000_000
}

/// Size and video bitrate that put `seconds` of `w`×`h` at `fps` into `share_mb`; the picture
/// shrinks to 1080p, 720p, 480p while it would have fewer bits per pixel than `MIN_BPP`.
/// `None`: even the least video bitrate does not fit.
pub fn compress_plan(
    w: u32,
    h: u32,
    fps: u32,
    seconds: f64,
    share_mb: u32,
    audio: bool,
) -> Option<Plan> {
    let total = f64::from(share_mb) * 8e6 * 0.95 / seconds.max(1.0);
    let bps = total - if audio { AUDIO_BPS } else { 0.0 };
    if bps < MIN_VIDEO_BPS {
        return None;
    }
    let (mut sw, mut sh) = (w & !1, h & !1);
    for target in [1080u32, 720, 480] {
        let bpp = bps / (f64::from(sw) * f64::from(sh) * f64::from(fps.max(1)));
        if bpp >= MIN_BPP {
            break;
        }
        if sh > target {
            sw = (u64::from(w) * u64::from(target) / u64::from(h)) as u32 & !1;
            sh = target & !1;
        }
    }
    Some(Plan {
        width: sw.max(2),
        height: sh.max(2),
        video_bps: bps as u32,
    })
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

    #[test]
    fn plan_keeps_size_when_bits_suffice_and_shrinks_when_not() {
        let p = compress_plan(1920, 1080, 30, 20.0, 10, true).unwrap();
        assert_eq!((p.width, p.height), (1920, 1080));
        assert_eq!(p.video_bps, (10.0 * 8e6 * 0.95 / 20.0 - 192_000.0) as u32);
        let p = compress_plan(2560, 1440, 30, 120.0, 10, true).unwrap();
        assert_eq!((p.width, p.height), (852, 480));
        assert!(compress_plan(1280, 720, 30, 3600.0, 5, true).is_none());
        assert!(compress_plan(1280, 720, 30, 120.0, 5, true).is_none());
        let p = compress_plan(1280, 720, 30, 120.0, 5, false).unwrap();
        assert_eq!(p.height, 480);
        let p = compress_plan(640, 360, 30, 120.0, 5, false).unwrap();
        assert_eq!((p.width, p.height), (640, 360));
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
