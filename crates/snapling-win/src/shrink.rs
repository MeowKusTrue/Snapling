//! A recording made small enough for a limit. Short pieces of it are encoded first, so the size
//! and the look of the result are known before the work begins.

use crate::export::{
    CANCEL, CANCELLED, Item, PROGRESS, Pace, SOUND_LAG, Source, TOO_LONG, err, fit, frame_at,
    middle, nanos, run, start_progress, tick,
};
use crate::gpu_rec::Dest;
use crate::record::{MediaGuard, Mp4, Mp4Cfg, Rate, start_media};
use snapling_core::export::{AIM, GIF_STEPS, GifStep, Need, Plan, bytes_of, likeness};
use snapling_core::ocr::resize;
use snapling_core::record::GifWriter;
use snapling_core::storage::{gif_frames, gif_times};
use snapling_core::track::{self, Area};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;
use windows::Win32::Media::MediaFoundation::{
    IMFSourceReader, MF_MT_MAJOR_TYPE, MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READERF_ENDOFSTREAM,
    MF_SOURCE_READERF_ERROR, MFCreateSourceReaderFromURL, MFMediaType_Video,
};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
};
use windows::core::HSTRING;

/// Encoder quality at which the losses are hard to see.
const GOOD: u32 = 60;
/// Seconds of a piece encoded for the measure, and how many there are.
const PIECE: f64 = 0.6;
const PIECES: u32 = 4;
/// Seconds between key frames of a copy.
const GOP: u32 = 5;
/// Bytes of frames kept from a GIF to try the steps on.
const KEEP: usize = 400 << 20;
/// Set when something newer is wanted than the picture being tried.
pub static HURRY: AtomicBool = AtomicBool::new(false);

fn stopped() -> Result<(), String> {
    if CANCEL.load(Ordering::Relaxed) || HURRY.load(Ordering::Relaxed) {
        return Err(CANCELLED.into());
    }
    Ok(())
}
/// Color reduction of a GIF made without haste.
const GIF_CARE: i32 = 10;

/// What is known about a file before anything is chosen.
#[derive(Debug, Clone, Copy)]
pub struct Facts {
    pub gif: bool,
    pub bytes: u64,
    pub seconds: f64,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub sound: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum How {
    /// The file will do as it is.
    AsIs,
    Mp4(Plan),
    /// A step of [`GIF_STEPS`].
    Gif(usize),
}

/// A picture in RGBA.
pub struct Pic {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// The hardest place of the recording before and after, and how alike they are, 1 for equal.
pub struct Look {
    pub before: Pic,
    pub after: Pic,
    pub alike: f32,
}

/// Frames next to each other: BGRA, when each begins and how long it stays, 100 ns.
type Strip = Vec<(Vec<u8>, i64, i64)>;

/// A file being tried on. Belongs to the thread that opened it.
pub struct Probe {
    src: PathBuf,
    pub facts: Facts,
    areas: Vec<Area>,
    need: Need,
    /// Where the piece with the most bits begins, seconds.
    hard: f64,
    strips: Vec<Strip>,
    /// Bytes each step of a GIF gives, once tried.
    tried: [Option<u64>; GIF_STEPS.len()],
    _media: MediaGuard,
}

/// Bits of an encoded piece.
struct Weight {
    key: f64,
    /// All frames but the first, a second.
    rest: f64,
}

/// Encodes frames as `plan` says, dropping those that are too many.
struct Feed<'a> {
    mp4: Mp4,
    plan: &'a Plan,
    /// The source has more frames than the plan.
    thin: bool,
    held: Option<(Vec<u8>, u32, i64)>,
    end: i64,
}

impl<'a> Feed<'a> {
    fn new(dst: &Path, plan: &'a Plan, fps: u32, sound: bool) -> Result<Self, String> {
        let rate = match plan.video_bps {
            0 => Rate::Even(GOOD),
            _ => Rate::Average,
        };
        let cfg = Mp4Cfg {
            dest: Dest::File(dst),
            width: plan.width,
            height: plan.height,
            fps: plan.fps,
            quality: 1,
            sound,
            split: false,
            gpu: None,
            gop: plan.fps * GOP,
            bitrate: plan.video_bps,
            audio_kbps: plan.audio_kbps,
        };
        Ok(Self {
            mp4: Mp4::slow(cfg, rate).map_err(err)?,
            plan,
            thin: plan.fps < fps,
            held: None,
            end: 0,
        })
    }

    fn frame(&mut self, bgra: Vec<u8>, w: u32, h: u32, at: i64, span: i64) -> Result<(), String> {
        let (px, row) = fit(bgra, w, h, (self.plan.width, self.plan.height));
        self.end = at + span;
        // The last frame of a slot stands for it: what is on the screen in the end is never lost.
        let slot = |at: i64| (at as f64 * f64::from(self.plan.fps) / 1e7 + 0.25).floor();
        let same = self.thin && self.held.as_ref().is_some_and(|h| slot(h.2) == slot(at));
        let begins = match (&self.held, same) {
            (Some(h), true) => h.2,
            _ => at,
        };
        if let Some(prev) = self.held.replace((px, row, begins))
            && !same
        {
            self.write(&prev, at)?;
        }
        Ok(())
    }

    fn write(&mut self, (px, row, at): &(Vec<u8>, u32, i64), end: i64) -> Result<(), String> {
        let span = nanos((end - at).max(1));
        self.mp4.push(px, *row, nanos(*at), span).map_err(err)
    }

    fn finish(mut self) -> Result<(), String> {
        let last = self.held.take().ok_or("no frames")?;
        // The encoder drops a last frame shorter than its rate.
        let least = last.2 + 10_000_000 / i64::from(self.plan.fps.max(1));
        self.write(&last, self.end.max(least))?;
        self.mp4.finish().map_err(err)
    }
}

/// A file in the temp folder that goes away with this.
struct Temp(PathBuf);

impl Temp {
    /// What was left by a process closed in the middle of a try.
    fn sweep() {
        let Ok(dir) = std::fs::read_dir(std::env::temp_dir()) else {
            return;
        };
        for file in dir.flatten() {
            let ours = file
                .file_name()
                .to_string_lossy()
                .starts_with("snapling-try-");
            let age = file.metadata().and_then(|m| m.modified()).ok();
            let age = age.and_then(|t| t.elapsed().ok());
            if ours && age.is_some_and(|a| a > Duration::from_secs(600)) {
                let _ = std::fs::remove_file(file.path());
            }
        }
    }

    fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("snapling-try-{}-{n}.mp4", std::process::id());
        Self(std::env::temp_dir().join(name))
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Bytes of every encoded video frame of `path`.
fn packets(path: &Path) -> Result<Vec<u32>, String> {
    unsafe {
        let reader: IMFSourceReader =
            MFCreateSourceReaderFromURL(&HSTRING::from(path), None).map_err(err)?;
        let video = (0..16)
            .find(|&i| {
                reader
                    .GetNativeMediaType(i, 0)
                    .and_then(|t| t.GetGUID(&MF_MT_MAJOR_TYPE))
                    .is_ok_and(|g| g == MFMediaType_Video)
            })
            .ok_or("no video stream")?;
        let all = MF_SOURCE_READER_ALL_STREAMS.0 as u32;
        reader.SetStreamSelection(all, false).map_err(err)?;
        reader.SetStreamSelection(video, true).map_err(err)?;
        let over = (MF_SOURCE_READERF_ENDOFSTREAM.0 | MF_SOURCE_READERF_ERROR.0) as u32;
        let mut sizes = Vec::new();
        loop {
            let (mut flags, mut sample) = (0u32, None);
            reader
                .ReadSample(video, 0, None, Some(&mut flags), None, Some(&mut sample))
                .map_err(err)?;
            if let Some(s) = sample {
                sizes.push(s.GetTotalLength().map_err(err)?);
            }
            if flags & over != 0 {
                return Ok(sizes);
            }
        }
    }
}

fn weigh(path: &Path, seconds: f64) -> Result<Weight, String> {
    let sizes = packets(path)?;
    let key = f64::from(*sizes.first().ok_or("no frames")?) * 8.0;
    let rest: f64 = sizes[1..].iter().map(|&n| f64::from(n) * 8.0).sum();
    let step = seconds / sizes.len() as f64;
    Ok(Weight {
        key,
        rest: rest / (seconds - step).max(0.01),
    })
}

/// Bits a second a whole video takes with pieces like these.
fn typical(pieces: &[Weight]) -> f64 {
    let n = pieces.len().max(1) as f64;
    pieces
        .iter()
        .map(|w| w.key / f64::from(GOP) + w.rest)
        .sum::<f64>()
        / n
}

/// The last picture of a video, RGBA.
fn last_picture(path: &Path) -> Result<Pic, String> {
    let mut s = Source::open(path, false)?;
    let mut last = None;
    while let Some(item) = s.next()? {
        if let Item::Video { bgra, w, h, .. } = item {
            last = Some((bgra, w, h));
        }
    }
    let (bgra, w, h) = last.ok_or("no frames")?;
    Ok(rgba(bgra, w, h))
}

fn rgba(mut px: Vec<u8>, width: u32, height: u32) -> Pic {
    crate::export::swap_rb(&mut px);
    Pic {
        width,
        height,
        rgba: px,
    }
}

fn look(mut before: Pic, after: Pic) -> Look {
    let (w, h) = (after.width, after.height);
    if (before.width & !1, before.height & !1) == (w, h) {
        // An odd last row or column is cut off in an MP4, not squeezed in.
        let (row, keep) = (before.width as usize * 4, w as usize * 4);
        let rows = before.rgba.chunks_exact(row).take(h as usize);
        before.rgba = rows.flat_map(|r| &r[..keep]).copied().collect();
        (before.width, before.height) = (w, h);
    }
    let (w, h) = (before.width, before.height);
    let scaled;
    let px = if (after.width, after.height) == (w, h) {
        &after.rgba
    } else {
        scaled = resize(&after.rgba, after.width, after.height, w, h);
        &scaled
    };
    let alike = likeness(&before.rgba, px, w, h);
    Look {
        before,
        after,
        alike,
    }
}

/// Every frame of a GIF once as BGRA with its place; `f` ends it with an error.
fn each_frame(
    src: &Path,
    mut f: impl FnMut(Vec<u8>, u32, u32, i64, i64) -> Result<(), String>,
) -> Result<(), String> {
    let (mut at, mut bad) = (0i64, None);
    gif_frames(src, |w, h, mut px, wait| {
        for p in px.as_chunks_mut::<4>().0 {
            // Clear pixels are shown on white, as on most pages.
            if p[3] < 128 {
                *p = [255; 4];
            }
            p.swap(0, 2);
        }
        let span = (wait.as_nanos() / 100) as i64;
        bad = f(px, w, h, at, span).err();
        at += span;
        bad.is_none()
    })?;
    bad.map_or(Ok(()), Err)
}

/// Frames of a GIF at the rate and size of a step, into `out`.
struct Thin<W: std::io::Write> {
    out: GifWriter<W>,
    fps: u32,
    held: Option<(Vec<u8>, i64)>,
    end: i64,
    /// End of what is written, in the hundredths a GIF counts in.
    told: i64,
}

impl<W: std::io::Write> Thin<W> {
    fn new(out: W, size: (u32, u32), step: &GifStep) -> Result<Self, String> {
        Ok(Self {
            out: GifWriter::over(out, size, gif_side(size, step), step, GIF_CARE)?,
            fps: step.fps,
            held: None,
            end: 0,
            told: 0,
        })
    }

    fn frame(&mut self, bgra: Vec<u8>, at: i64, span: i64) -> Result<(), String> {
        self.end = at + span;
        let slot = |at: i64| (at as f64 * f64::from(self.fps) / 1e7 + 0.05).floor();
        match &mut self.held {
            Some(h) if slot(h.1) == slot(at) => h.0 = bgra,
            None => {
                self.told = at / 100_000;
                self.held = Some((bgra, at));
            }
            Some(_) => {
                self.flush(at)?;
                self.held = Some((bgra, at));
            }
        }
        Ok(())
    }

    fn flush(&mut self, end: i64) -> Result<(), String> {
        let Some((px, _)) = self.held.take() else {
            return Ok(());
        };
        let n = (end / 100_000 - self.told).max(2);
        self.told += n;
        self.out.push(&px, n as u32 * 10)
    }
}

fn gif_side((w, h): (u32, u32), step: &GifStep) -> (u32, u32) {
    let part = |v: u32| ((v as f32 * step.scale).round() as u32).max(1);
    (part(w), part(h))
}

/// Size and frames a second of a GIF after step `i`.
pub fn gif_result(facts: &Facts, i: usize) -> (u32, u32, u32, u16) {
    let step = &GIF_STEPS[i];
    let (w, h) = gif_side((facts.width, facts.height), step);
    (w, h, step.fps.min(facts.fps), step.colors)
}

impl Probe {
    /// Opens `src` and encodes a few pieces of it: some seconds of work.
    pub fn open(src: &Path) -> Result<Self, String> {
        snapling_core::mem::need(256 << 20)?;
        Temp::sweep();
        start_media()?;
        let media = MediaGuard;
        let bytes = std::fs::metadata(src).map_err(|e| e.to_string())?.len();
        let is_gif = src
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("gif"));
        let facts = if is_gif {
            let (width, height, waits) = gif_times(src)?;
            let seconds = waits.iter().map(Duration::as_secs_f64).sum::<f64>();
            let fps = (waits.len() as f64 / seconds.max(0.01)).round();
            Facts {
                gif: true,
                bytes,
                seconds,
                width,
                height,
                fps: fps.clamp(1.0, 50.0) as u32,
                sound: false,
            }
        } else {
            let s = Source::open(src, true)?;
            Facts {
                gif: false,
                bytes,
                seconds: s.seconds.ok_or("unknown duration")?,
                width: s.width,
                height: s.height,
                fps: s.fps,
                sound: s.audio.is_some(),
            }
        };
        if facts.seconds <= 0.0 || facts.width < 2 || facts.height < 2 {
            return Err("no frames".into());
        }
        // The encoder holds about that many frames at once.
        let frame = u64::from(facts.width) * u64::from(facts.height) * 4;
        snapling_core::mem::need((256 << 20) + frame * 85)?;
        let mut p = Self {
            src: src.to_path_buf(),
            facts,
            areas: if is_gif {
                Vec::new()
            } else {
                track::load(src)?
            },
            need: Need {
                width: facts.width,
                height: facts.height,
                fps: facts.fps,
                seconds: facts.seconds,
                video_bps: 0.0,
                sound: facts.sound,
            },
            hard: 0.0,
            strips: Vec::new(),
            tried: [None; GIF_STEPS.len()],
            _media: media,
        };
        if is_gif {
            p.keep_strips()?;
        }
        match p.measure() {
            // A GIF does without an MP4: the encoder refuses very small pictures.
            Err(e) if !is_gif || e == CANCELLED => Err(e),
            _ => Ok(p),
        }
    }

    fn starts(&self) -> Vec<f64> {
        let mut n = ((self.facts.seconds / PIECE) as u32).clamp(1, PIECES);
        if self.facts.gif {
            // Whole pieces, even if fewer: a few frames say little about the changes.
            let frame = u64::from(self.facts.width) * u64::from(self.facts.height) * 4;
            let piece = frame * (f64::from(self.facts.fps) * PIECE).ceil() as u64;
            n = n.min((KEEP as u64 / piece.max(1)) as u32).max(1);
        }
        let step = self.facts.seconds / f64::from(n);
        (0..n)
            .map(|i| (f64::from(i) * step + (step - PIECE) / 2.0).max(0.0))
            .collect()
    }

    /// Reads a few runs of frames out of a GIF: it plays only from its beginning.
    fn keep_strips(&mut self) -> Result<(), String> {
        let starts = self.starts();
        let frame = self.facts.width as usize * self.facts.height as usize * 4;
        let most = (KEEP / frame.max(1) / starts.len()).max(2);
        let mut strips: Vec<Strip> = starts.iter().map(|_| Vec::new()).collect();
        each_frame(&self.src, |px, _, _, at, span| {
            stopped()?;
            let i = starts
                .iter()
                .rposition(|s| (at + span) as f64 / 1e7 > *s)
                .unwrap_or(0);
            // Two frames at least, or there is no change to weigh.
            let inside = at as f64 / 1e7 < starts[i] + PIECE || strips[i].len() < 2;
            if inside && strips[i].len() < most {
                strips[i].push((px, at, span));
            }
            Ok(())
        })?;
        strips.retain(|s| !s.is_empty());
        if strips.is_empty() {
            return Err("no frames".into());
        }
        self.strips = strips;
        Ok(())
    }

    /// One piece encoded into `dst`: its length and the source time of its last frame.
    fn piece(&self, i: usize, from: f64, plan: &Plan, dst: &Path) -> Result<(f64, f64), String> {
        let mut feed = Feed::new(dst, plan, self.facts.fps, false)?;
        let (mut first, mut last, mut mid) = (None, 0i64, 0i64);
        if self.facts.gif {
            let (w, h) = (self.facts.width, self.facts.height);
            for (px, at, span) in &self.strips[i] {
                stopped()?;
                let zero = *first.get_or_insert(*at);
                feed.frame(px.clone(), w, h, at - zero, *span)?;
                (last, mid) = (at + span, at + span / 2);
            }
        } else {
            let mut s = Source::open(&self.src, false)?;
            s.scale_to(plan.width, plan.height);
            if from > 0.0 {
                s.seek(from)?;
            }
            let (from, end) = ((from * 1e7) as i64, ((from + PIECE) * 1e7) as i64);
            while let Some(item) = s.next()? {
                let Item::Video {
                    mut bgra,
                    w,
                    h,
                    at,
                    span,
                } = item
                else {
                    continue;
                };
                stopped()?;
                if at + span <= from {
                    continue;
                }
                if at >= end && first.is_some() {
                    break;
                }
                let zero = *first.get_or_insert(at);
                track::apply(&mut bgra, w, h, &self.areas, middle(at, span));
                feed.frame(bgra, w, h, at - zero, span)?;
                (last, mid) = (at + span, at + span / 2);
            }
        }
        let zero = first.ok_or("no frames")?;
        feed.finish()?;
        // A still screen may be one long frame.
        Ok(((last - zero) as f64 / 1e7, mid as f64 / 1e7))
    }

    /// Finds the bits a good copy needs and the hardest place.
    fn measure(&mut self) -> Result<(), String> {
        let plan = self.need.plan(None).ok_or("no plan")?;
        let starts = match self.facts.gif {
            true => self.strips.iter().map(|s| s[0].1 as f64 / 1e7).collect(),
            false => self.starts(),
        };
        let one = |(i, &from): (usize, &f64)| -> Result<Weight, String> {
            let tmp = Temp::new();
            let (seconds, _) = self.piece(i, from, &plan, &tmp.0)?;
            weigh(&tmp.0, seconds)
        };
        let pieces = (starts.iter().enumerate())
            .map(one)
            .collect::<Result<Vec<_>, _>>()?;
        let bits = |w: &Weight| w.key / f64::from(GOP) + w.rest;
        let hard = pieces.iter().zip(&starts);
        let hard = hard.max_by(|a, b| bits(a.0).total_cmp(&bits(b.0)));
        self.hard = hard.map_or(0.0, |h| *h.1);
        self.need.video_bps = typical(&pieces);
        Ok(())
    }

    /// Bytes a GIF takes after step `i`, from the kept frames.
    fn gif_bytes(&mut self, i: usize) -> Result<u64, String> {
        if let Some(n) = self.tried[i] {
            return Ok(n);
        }
        let step = &GIF_STEPS[i];
        let (mut key, mut rest, mut seconds) = (0.0, 0.0, 0.0);
        for strip in &self.strips {
            let one = self.gif_strip(&strip[..1], step)?.len() as f64;
            key += one;
            if strip.len() > 1 {
                rest += self.gif_strip(strip, step)?.len() as f64 - one;
                let last = &strip[strip.len() - 1];
                seconds += (last.1 + last.2 - strip[1].1) as f64 / 1e7;
            }
        }
        let first = self.strips[0][0].2 as f64 / 1e7;
        let later = (self.facts.seconds - first).max(0.0);
        let bytes = key / self.strips.len() as f64 + rest / f64::max(seconds, 0.01) * later;
        self.tried[i] = Some(bytes as u64);
        Ok(bytes as u64)
    }

    fn gif_strip(&self, strip: &[(Vec<u8>, i64, i64)], step: &GifStep) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        let mut thin = Thin::new(&mut out, (self.facts.width, self.facts.height), step)?;
        let zero = strip[0].1;
        for (px, at, span) in strip {
            stopped()?;
            thin.frame(px.clone(), at - zero, *span)?;
        }
        thin.flush(thin.end)?;
        drop(thin);
        Ok(out)
    }

    fn fits_as_is(&self, limit: Option<u64>) -> bool {
        self.areas.is_empty() && limit.is_some_and(|l| self.facts.bytes <= l)
    }

    /// The gentlest way to fit `mb`, or with no limit to lose nothing that can be seen, and the
    /// bytes it takes. `None`: it cannot get that small.
    pub fn choose(&mut self, mb: Option<u32>) -> Result<Option<(How, u64)>, String> {
        let limit = mb.map(bytes_of);
        let as_is = (How::AsIs, self.facts.bytes);
        if self.fits_as_is(limit) {
            return Ok(Some(as_is));
        }
        let found = if self.facts.gif {
            self.choose_step(limit)?
        } else {
            match self.need.plan(limit) {
                Some(p) => Some((How::Mp4(self.best_side(p)?), self.need.bytes(&p))),
                None => None,
            }
        };
        // A copy no smaller than the file is of no use.
        let useless = |n: u64| n as f64 > self.facts.bytes as f64 * AIM;
        Ok(match found {
            Some((_, n)) if limit.is_none() && self.areas.is_empty() && useless(n) => Some(as_is),
            other => other,
        })
    }

    /// With few bits a smaller picture may look better or worse: tries the hardest place at the
    /// size of `plan` and at larger ones.
    fn best_side(&self, plan: Plan) -> Result<Plan, String> {
        let sides = self.need.larger(&plan);
        if sides.len() < 2 {
            return Ok(plan);
        }
        let alike = sides
            .iter()
            .map(|p| Ok(self.look(&How::Mp4(*p))?.alike))
            .collect::<Result<Vec<f32>, String>>()?;
        let best = sides.iter().zip(alike).max_by(|a, b| a.1.total_cmp(&b.1));
        Ok(best.map_or(plan, |b| *b.0))
    }

    fn choose_step(&mut self, limit: Option<u64>) -> Result<Option<(How, u64)>, String> {
        let Some(limit) = limit else {
            return Ok(Some((How::Gif(0), self.gif_bytes(0)?)));
        };
        let aim = (limit as f64 * AIM) as u64;
        // Halves the steps: each one tried takes a part of a second.
        let (mut lo, mut hi) = (0, GIF_STEPS.len());
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.gif_bytes(mid)? <= aim {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        Ok(self
            .tried
            .get(lo)
            .copied()
            .flatten()
            .map(|n| (How::Gif(lo), n)))
    }

    /// The least whole number of megabytes `choose` has an answer for.
    pub fn least_mb(&mut self) -> Result<u32, String> {
        if !self.facts.gif {
            return Ok(self.need.least_mb());
        }
        let n = self.gif_bytes(GIF_STEPS.len() - 1)?;
        Ok((n as f64 / AIM / 1e6).ceil().max(1.0) as u32)
    }

    /// An MP4 of a GIF without visible losses.
    pub fn as_mp4(&self) -> Option<(How, u64)> {
        if self.need.video_bps <= 0.0 {
            return None;
        }
        let plan = self.need.plan(None)?;
        Some((How::Mp4(plan), self.need.bytes(&plan)))
    }

    /// The hardest place as `how` would leave it.
    pub fn look(&self, how: &How) -> Result<Look, String> {
        let hard = |s: &Strip| s[0].1 as f64 / 1e7 == self.hard;
        let i = self.strips.iter().position(hard).unwrap_or(0);
        let tmp = Temp::new();
        let (after, at) = match how {
            How::AsIs => (None, self.hard),
            How::Mp4(plan) => {
                let (_, at) = self.piece(i, self.hard, plan, &tmp.0)?;
                (Some(last_picture(&tmp.0)?), at)
            }
            How::Gif(step) => {
                let bytes = self.gif_strip(&self.strips[i], &GIF_STEPS[*step])?;
                std::fs::write(&tmp.0, bytes).map_err(|e| e.to_string())?;
                let mut last = None;
                gif_frames(&tmp.0, |w, h, rgba, _| {
                    last = Some(Pic {
                        width: w,
                        height: h,
                        rgba,
                    });
                    true
                })?;
                (Some(last.ok_or("no frames")?), 0.0)
            }
        };
        let before = if let Some(strip) = self.strips.get(i) {
            let px = strip[strip.len() - 1].0.clone();
            rgba(px, self.facts.width, self.facts.height)
        } else {
            let (width, height, mut rgba) = frame_at(&self.src, at, u32::MAX)?;
            // The areas are in the copy whatever is chosen, so both sides show them.
            track::apply(&mut rgba, width, height, &self.areas, at);
            Pic {
                width,
                height,
                rgba,
            }
        };
        let after = after.unwrap_or_else(|| Pic {
            width: before.width,
            height: before.height,
            rgba: before.rgba.clone(),
        });
        Ok(look(before, after))
    }

    /// Makes the copy in `dst` or a free name beside it, over again a little smaller when it
    /// misses `mb`; gives its path and size. `PROGRESS` goes along and `CANCEL` stops it.
    pub fn make(
        &mut self,
        how: How,
        mb: Option<u32>,
        dst: &Path,
        background: bool,
    ) -> Result<(PathBuf, u64), String> {
        start_progress();
        let limit = mb.map_or(u64::MAX, bytes_of);
        let mut how = how;
        let done = run(dst, background, |part| {
            for n in 0..6 {
                let wrote = match &how {
                    How::AsIs => std::fs::copy(&self.src, part)
                        .map(|_| ())
                        .map_err(|e| e.to_string()),
                    How::Mp4(plan) => self.write_mp4(plan, part),
                    How::Gif(i) => self.write_gif(&GIF_STEPS[*i], part),
                };
                let len = match wrote {
                    Ok(()) => std::fs::metadata(part).map_err(|e| e.to_string())?.len(),
                    // The encoder gives up on a large picture with very few bits.
                    Err(e) => match how {
                        How::Mp4(p) if e != CANCELLED && p.video_bps > 0 => {
                            how = How::Mp4(self.need.smaller(&p).ok_or(e)?);
                            continue;
                        }
                        _ => return Err(e),
                    },
                };
                if len <= limit {
                    return Ok(());
                }
                how = self.harder(how, len, limit).ok_or(TOO_LONG)?;
                // Fewer bits alone did not help: a short copy is mostly its first pictures.
                if let (1.., How::Mp4(p)) = (n, how) {
                    how = How::Mp4(self.need.smaller(&p).unwrap_or(p));
                }
                PROGRESS.store(0, Ordering::Relaxed);
            }
            Err(TOO_LONG.into())
        })?;
        Ok((done.0, done.1))
    }

    /// `how` again after it gave `len` bytes for a `limit`.
    fn harder(&self, how: How, len: u64, limit: u64) -> Option<How> {
        match how {
            How::AsIs => None,
            How::Gif(i) => (i + 1 < GIF_STEPS.len()).then_some(How::Gif(i + 1)),
            How::Mp4(plan) => {
                let sound = f64::from(plan.audio_kbps) * 1000.0;
                let was = len as f64 * 8.0 / self.facts.seconds - sound;
                let want = limit as f64 * 8.0 * AIM / self.facts.seconds - sound;
                let asked = match plan.video_bps {
                    0 => was,
                    v => f64::from(v),
                };
                let bps = asked * (want / was.max(1.0)).min(0.95);
                (bps >= 1000.0).then_some(How::Mp4(Plan {
                    video_bps: bps as u32,
                    ..plan
                }))
            }
        }
    }

    fn write_gif(&self, step: &GifStep, dst: &Path) -> Result<(), String> {
        let file = std::fs::File::create(dst).map_err(|e| e.to_string())?;
        let out = std::io::BufWriter::new(file);
        let mut thin = Thin::new(out, (self.facts.width, self.facts.height), step)?;
        each_frame(&self.src, |px, _, _, at, span| {
            tick(at, self.facts.seconds)?;
            thin.frame(px, at, span)
        })?;
        thin.flush(thin.end)?;
        thin.out.finish()
    }

    fn write_mp4(&self, plan: &Plan, dst: &Path) -> Result<(), String> {
        let seconds = self.facts.seconds;
        let mut feed = Feed::new(dst, plan, self.facts.fps, self.facts.sound)?;
        if self.facts.gif {
            each_frame(&self.src, |px, w, h, at, span| {
                tick(at, seconds)?;
                feed.frame(px, w, h, at, span)
            })?;
            return feed.finish();
        }
        let mut s = Source::open(&self.src, true)?;
        s.scale_to(plan.width, plan.height);
        let mut pace = Pace::new(1.0);
        while let Some(item) = s.next()? {
            match item {
                Item::Video {
                    mut bgra,
                    w,
                    h,
                    at,
                    span,
                } => {
                    tick(at, seconds)?;
                    track::apply(&mut bgra, w, h, &self.areas, middle(at, span));
                    feed.frame(bgra, w, h, at, span)?;
                    let heard = if s.audio_eof {
                        at + span
                    } else {
                        at - SOUND_LAG
                    };
                    feed.mp4.sound_at(&[], heard).map_err(err)?;
                }
                Item::Sound(f, at) => {
                    let (f, at) = pace.push(f, at);
                    feed.mp4.sound_at(&f, at).map_err(err)?;
                }
            }
        }
        feed.finish()
    }
}

/// `src` made to fit `mb` in `dst`, or a free name beside it, without asking anything; the path
/// and the size, or `TOO_LONG`. Blocking.
pub fn compress(src: &Path, dst: &Path, mb: u32) -> Result<(PathBuf, u64), String> {
    start_progress();
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
    let mut p = Probe::open(src)?;
    let (how, _) = p.choose(Some(mb))?.ok_or(TOO_LONG)?;
    p.make(how, Some(mb), dst, true)
}

#[cfg(test)]
mod live {
    use super::*;
    use std::time::Instant;

    /// `SNAP_EXPORT_IN=<mp4 or gif> SNAP_EXPORT_MB=8,25,0 cargo test -p snapling-win shrink_live
    /// -- --ignored --nocapture`: what is promised and what comes out, into the temp folder.
    #[test]
    #[ignore]
    fn shrink_live() {
        let src = std::env::var("SNAP_EXPORT_IN").expect("SNAP_EXPORT_IN");
        let src = Path::new(&src);
        let t0 = Instant::now();
        let mut p = Probe::open(src).unwrap();
        println!("{:?} {:?} in {:?}", p.facts, p.need, t0.elapsed());
        println!(
            "least {} MB, as mp4 {:?}",
            p.least_mb().unwrap(),
            p.as_mp4()
        );
        let best = p.as_mp4().unwrap_or((How::AsIs, 0));
        println!("even quality: alike {:.4}", p.look(&best.0).unwrap().alike);
        for mb in std::env::var("SNAP_EXPORT_MB").unwrap().split(',') {
            let mb = mb.parse().ok().filter(|&n: &u32| n > 0);
            let t0 = Instant::now();
            let Some((how, bytes)) = p.choose(mb).unwrap() else {
                println!("{mb:?}: does not fit");
                continue;
            };
            let chosen = t0.elapsed();
            let look = p.look(&how).unwrap();
            println!(
                "{mb:?}: {how:?} about {bytes}, alike {:.3}, {chosen:?} + {:?}",
                look.alike,
                t0.elapsed() - chosen
            );
            let ext = src.extension().unwrap().to_string_lossy();
            let dst =
                std::env::temp_dir().join(format!("snapling-shrink-{}.{ext}", mb.unwrap_or(0)));
            let t0 = Instant::now();
            let (path, len) = p.make(how, mb, &dst, false).unwrap();
            println!(
                "   made {len} ({:+.1} %) in {:?}: {}",
                (len as f64 / bytes as f64 - 1.0) * 100.0,
                t0.elapsed(),
                path.display()
            );
        }
    }
}
