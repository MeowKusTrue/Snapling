//! Studio render: a recording with the cursor, zoom and background of the editor, as a new MP4.
//! Decoding, sound, cuts, speed and joining are those of `export::cut`; every frame passes
//! through the compositor of `snapling_core::studio_comp`.

use crate::export::{Fx, Paint, Shot, cut_fx};
use snapling_core::look::{Layout, Look, Word};
use snapling_core::mix::Mix;
use snapling_core::ocr::resize;
use snapling_core::studio::{Plan, Seg, Track};
use snapling_core::studio_comp::{CamFrame, Comp, Moment};
use snapling_core::track::Area;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub struct Job<'a> {
    pub src: &'a Path,
    /// Added after the recording as it is, shrunk to fit.
    pub join: Option<&'a Path>,
    /// The `.webcam.mp4` beside the recording.
    pub cam: Option<&'a Path>,
    /// Subtitles.
    pub words: &'a [Word],
    pub track: &'a Track,
    pub look: &'a Look,
    pub segs: &'a [Seg],
    pub duration: f64,
    /// What stays of the recording, seconds; see `snapling_core::cut::Edit`.
    pub ranges: &'a [(f64, f64)],
    pub speed: f64,
    pub mix: &'a Mix,
    /// Blurred areas of the recording.
    pub blurs: &'a [Area],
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
    let clicks = track.clicks();
    let spent = AtomicU64::new(0);
    let (motion, plan, clicks, total) = (&motion, &plan, &clicks[..], &spent);
    let (words, scale) = (job.words, track.scale);
    let paint = || {
        let mut comp: Option<Comp> = None;
        Box::new(move |s: &Shot, to: (u32, u32), out: &mut Vec<u8>| {
            let began = std::time::Instant::now();
            let src = (s.w, s.h);
            if !comp.as_ref().is_some_and(|c| c.fits(src, to)) {
                comp = Comp::new(src, to, area, scale, look, true);
            }
            let Some(c) = comp.as_mut() else {
                *out = resize(&s.bgra, s.w, s.h, to.0, to.1);
                return;
            };
            let t = s.src_at.unwrap_or_default();
            let moment = Moment {
                t,
                view: plan.at(t),
                motion,
                clicks,
                words,
                cam: s.cam.as_ref().map(|p| CamFrame {
                    px: &p.px,
                    w: p.w,
                    h: p.h,
                }),
            };
            c.draw_into(&s.bgra, &moment, out);
            total.fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
        }) as Paint
    };
    let fx = Fx {
        look,
        cam: job
            .cam
            .filter(|_| look.cam.on || look.layout == Layout::CamTop),
        paint: &paint,
    };
    let res = cut_fx(
        job.src,
        dst,
        job.ranges,
        job.speed,
        job.join,
        job.blurs,
        Some(&fx),
        Some(job.mix),
        progress,
    );
    if std::env::var_os("SNAP_STUDIO_PROF").is_some() {
        let ms = spent.load(Ordering::Relaxed) / 1000;
        eprintln!("studio composite total, all threads: {ms} ms");
    }
    res
}

/// The look of the live tests: `SNAP_FORMAT=tall` makes it 9:16.
#[cfg(test)]
pub(crate) fn live_look() -> Look {
    use snapling_core::look::{Bg, Format};
    let tall = std::env::var("SNAP_FORMAT").is_ok_and(|f| f == "tall");
    Look {
        bg: Bg::Relief,
        format: if tall { Format::Tall } else { Format::Wide },
        ..Look::default()
    }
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

    /// `SNAP_EXPORT_IN=<mp4> [SNAP_FORMAT=tall] cargo test --release -p snapling-win
    /// studio_render_live -- --ignored --nocapture`: the whole video with a synthetic cursor
    /// track, and its `.webcam.mp4` when there is one, into the temp folder.
    #[test]
    #[ignore]
    fn studio_render_live() {
        let src = std::env::var("SNAP_EXPORT_IN").expect("SNAP_EXPORT_IN=<mp4>");
        let src = Path::new(&src);
        let seconds = crate::export::duration(src).unwrap();
        let (w, h, _) = crate::export::frame_at(src, 0.0, 8192).unwrap();
        let track = synthetic(w, h, seconds);
        let segs = studio::from_clicks(&track.clicks(), seconds);
        let look = live_look();
        let cam = src.with_extension("webcam.mp4");
        let words = [Word {
            start: 0.5,
            end: 1.5,
            text: "Snapling".into(),
            at: None,
        }];
        let dst = std::env::temp_dir().join("snapling-studio.mp4");
        let t0 = Instant::now();
        let (_, bytes) = render(
            &Job {
                src,
                join: None,
                cam: cam.exists().then_some(cam.as_path()),
                words: &words,
                track: &track,
                look: &look,
                segs: &segs,
                duration: seconds,
                ranges: &[(0.0, seconds)],
                speed: 1.0,
                mix: &Mix::default(),
                blurs: &[],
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
