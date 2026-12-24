//! Studio render: a recording with the cursor, zoom and background of the editor, as a new MP4.
//! Decoding, sound, cuts, speed and joining are those of `export::cut`; every frame passes
//! through the compositor of `snapling_core::studio_comp`.

use crate::export::cut_fx;
use snapling_core::studio::{Look, Plan, Seg, Track};
use snapling_core::studio_comp::{Comp, Pointer};
use std::path::{Path, PathBuf};

pub struct Job<'a> {
    pub src: &'a Path,
    /// Added after the recording as it is, shrunk to fit.
    pub join: Option<&'a Path>,
    pub track: &'a Track,
    pub look: &'a Look,
    pub segs: &'a [Seg],
    pub duration: f64,
    /// What stays of the recording, seconds; see `snapling_core::cut::Edit`.
    pub ranges: &'a [(f64, f64)],
    pub speed: f64,
}

/// Writes `dst`, or a free name beside it; returns the path and size in bytes. `progress` gets
/// 0..1 and cancels by returning false. Blocking.
pub fn render(
    job: &Job,
    dst: &Path,
    progress: impl Fn(f32) -> bool,
) -> Result<(PathBuf, u64), String> {
    let (track, look) = (job.track, job.look);
    let area = (track.w as f32, track.h as f32);
    let motion = track.motion(look.smooth);
    let segs = if look.zoom { job.segs } else { &[] };
    let plan = Plan::new(area, &motion, segs, look.level, job.duration);
    let clicks = if look.ripple {
        track.clicks()
    } else {
        Vec::new()
    };
    let mut comp: Option<Comp> = None;
    let spent = std::cell::Cell::new(std::time::Duration::ZERO);
    let mut fx = |bgra: &[u8], w: u32, h: u32, at: f64, out: &mut Vec<u8>| {
        if !comp.as_ref().is_some_and(|c| c.fits(w, h)) {
            comp = Comp::new(w, h, area, track.scale, look, true);
        }
        let began = std::time::Instant::now();
        let Some(c) = comp.as_mut() else {
            out.clear();
            out.extend_from_slice(bgra);
            return;
        };
        let (x, y) = motion.at(at as f32);
        let shape = motion.shape(at as f32);
        c.draw_into(
            bgra,
            plan.at(at),
            at,
            Some(Pointer { x, y, shape }),
            &clicks,
            out,
        );
        spent.set(spent.get() + began.elapsed());
    };
    let res = cut_fx(
        job.src,
        dst,
        job.ranges,
        job.speed,
        job.join,
        Some(&mut fx),
        progress,
    );
    if std::env::var_os("SNAP_STUDIO_PROF").is_some() {
        eprintln!("studio composite total: {} ms", spent.get().as_millis());
    }
    res
}

#[cfg(test)]
mod live {
    use super::*;
    use snapling_core::studio::{self, Sample, Shape};
    use std::time::Instant;

    /// A circling cursor with a click every 2 s, 60 samples a second, for an area of `w`×`h`.
    fn synthetic(w: u32, h: u32, seconds: f64) -> Track {
        let samples = (0..(seconds * 60.0) as u32)
            .map(|i| {
                let t = f64::from(i) / 60.0;
                let a = t * 1.3;
                Sample {
                    t_ms: (t * 1000.0) as u32,
                    x: (f64::from(w) * (0.5 + 0.3 * a.cos())) as i32,
                    y: (f64::from(h) * (0.5 + 0.3 * a.sin())) as i32,
                    buttons: u8::from(t % 2.0 < 0.1),
                    shape: [Shape::Arrow, Shape::Hand, Shape::IBeam][(t / 3.0) as usize % 3],
                }
            })
            .collect();
        Track {
            w,
            h,
            scale: 1.0,
            samples,
        }
    }

    /// `SNAP_EXPORT_IN=<mp4> cargo test --release -p snapling-win studio_render_live --
    /// --ignored --nocapture`: the whole video with a synthetic cursor track into the temp
    /// folder.
    #[test]
    #[ignore]
    fn studio_render_live() {
        let src = std::env::var("SNAP_EXPORT_IN").expect("SNAP_EXPORT_IN=<mp4>");
        let src = Path::new(&src);
        let seconds = crate::export::duration(src).unwrap();
        let (w, h, _) = crate::export::frame_at(src, 0.0, 8192).unwrap();
        let track = synthetic(w, h, seconds);
        let segs = studio::from_clicks(&track.clicks(), seconds);
        let look = Look::default();
        let dst = std::env::temp_dir().join("snapling-studio.mp4");
        let t0 = Instant::now();
        let (_, bytes) = render(
            &Job {
                src,
                join: None,
                track: &track,
                look: &look,
                segs: &segs,
                duration: seconds,
                ranges: &[(0.0, seconds)],
                speed: 1.0,
            },
            &dst,
            |_| true,
        )
        .unwrap();
        let took = t0.elapsed().as_secs_f64();
        println!(
            "studio {w}x{h}: {bytes} bytes, {seconds:.1} s of video in {took:.1} s ({:.2}x realtime)",
            seconds / took
        );
    }
}
