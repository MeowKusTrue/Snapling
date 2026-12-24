//! A finished MP4 shrunk to a size or turned into a GIF: Media Foundation's source reader
//! decodes, the sink writer of `record` encodes. The original is never touched.

use crate::gpu_rec::Dest;
use crate::record::{MediaGuard, Mp4, Mp4Cfg, audio_type, auto_bitrate, start_media};
use snapling_core::export::{self, GIF_SECONDS};
use snapling_core::ocr::resize;
use snapling_core::record::GifWriter;
use snapling_core::storage::unique;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::time::Duration;
use windows::Win32::Media::MediaFoundation::{
    IMFMediaType, IMFSourceReader, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_PD_DURATION, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_ANY_STREAM, MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING,
    MF_SOURCE_READER_MEDIASOURCE, MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_ERROR, MFCreateAttributes, MFCreateMediaType,
    MFCreateSourceReaderFromURL, MFMediaType_Audio, MFMediaType_Video, MFVideoFormat_RGB32,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
};
use windows::Win32::System::Variant::VT_I8;
use windows::core::{GUID, HSTRING};

/// What `compress` answers when the size asked for cannot hold the video.
pub const TOO_LONG: &str = "too long";
/// What `compress` and `to_gif` answer after `CANCEL`.
pub const CANCELLED: &str = "cancelled";
/// Percent done of the running `compress` or `to_gif`; one runs at a time.
pub static PROGRESS: AtomicU8 = AtomicU8::new(0);
/// Set to stop the running `compress` or `to_gif`.
pub static CANCEL: AtomicBool = AtomicBool::new(false);

fn tick(at: i64, seconds: f64) -> Result<(), String> {
    let pct = at as f64 / (seconds.max(0.1) * 1e7) * 100.0;
    PROGRESS.store(pct.clamp(0.0, 99.0) as u8, Ordering::Relaxed);
    if CANCEL.load(Ordering::Relaxed) {
        return Err(CANCELLED.into());
    }
    Ok(())
}

enum Item {
    Video {
        bgra: Vec<u8>,
        w: u32,
        h: u32,
        at: i64,
        span: i64,
    },
    Sound(Vec<f32>, i64),
}

struct Source {
    reader: IMFSourceReader,
    video: u32,
    audio: Option<u32>,
    width: u32,
    height: u32,
    fps: u32,
    seconds: Option<f64>,
    stride: i32,
    /// Streams that have not ended yet.
    live: u32,
    /// The sound ended before the last `seek` was followed by more.
    audio_eof: bool,
}

fn err(e: windows::core::Error) -> String {
    e.to_string()
}

impl Source {
    /// Video as top-down BGRA at its own size, sound as 48 kHz stereo when `sound`.
    fn open(path: &Path, sound: bool) -> Result<Self, String> {
        unsafe {
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 1).map_err(err)?;
            let attrs = attrs.ok_or("MFCreateAttributes")?;
            attrs
                .SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)
                .map_err(err)?;
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), &attrs).map_err(err)?;
            let (mut video, mut audio) = (None, None);
            for i in 0..16u32 {
                let Ok(ty) = reader.GetNativeMediaType(i, 0) else {
                    continue;
                };
                match ty.GetGUID(&MF_MT_MAJOR_TYPE) {
                    Ok(g) if g == MFMediaType_Video && video.is_none() => video = Some(i),
                    Ok(g) if g == MFMediaType_Audio && audio.is_none() => audio = Some(i),
                    _ => {}
                }
            }
            let video = video.ok_or("no video stream")?;
            reader
                .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
                .map_err(err)?;
            reader.SetStreamSelection(video, true).map_err(err)?;
            let rate = reader
                .GetNativeMediaType(video, 0)
                .and_then(|t| t.GetUINT64(&MF_MT_FRAME_RATE))
                .unwrap_or(0);
            let fps = if rate >> 32 == 0 {
                measured_fps(path, video).unwrap_or(30.0)
            } else {
                (rate >> 32) as f64 / f64::from((rate as u32).max(1))
            };
            let fps = fps.round().clamp(1.0, 240.0) as u32;
            let want = MFCreateMediaType().map_err(err)?;
            want.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(err)?;
            want.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
                .map_err(err)?;
            reader
                .SetCurrentMediaType(video, None, &want)
                .map_err(err)?;
            let got = reader.GetCurrentMediaType(video).map_err(err)?;
            let size = got.GetUINT64(&MF_MT_FRAME_SIZE).map_err(err)?;
            let (width, height) = ((size >> 32) as u32, size as u32);
            let stride = got
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .map_or(width as i32 * 4, |v| v as i32);
            let audio = audio.filter(|&a| {
                let ok = sound
                    && reader.SetStreamSelection(a, true).is_ok()
                    && audio_type(false, 0)
                        .and_then(|ty| reader.SetCurrentMediaType(a, None, &ty))
                        .is_ok();
                if !ok {
                    let _ = reader.SetStreamSelection(a, false);
                }
                ok
            });
            let seconds = match reader
                .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
            {
                Ok(d) if d.Anonymous.Anonymous.Anonymous.uhVal > 0 => {
                    Some(d.Anonymous.Anonymous.Anonymous.uhVal as f64 / 1e7)
                }
                _ => fragmented_seconds(path),
            };
            Ok(Self {
                reader,
                video,
                audio,
                width,
                height,
                fps,
                seconds,
                stride,
                live: 1 + u32::from(audio.is_some()),
                audio_eof: false,
            })
        }
    }

    fn next(&mut self) -> Result<Option<Item>, String> {
        while self.live > 0 {
            let (mut idx, mut flags, mut at) = (0u32, 0u32, 0i64);
            let mut sample = None;
            unsafe {
                self.reader.ReadSample(
                    MF_SOURCE_READER_ANY_STREAM.0 as u32,
                    0,
                    Some(&mut idx),
                    Some(&mut flags),
                    Some(&mut at),
                    Some(&mut sample),
                )
            }
            .map_err(err)?;
            if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                return Err("read error".into());
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                self.live -= 1;
                self.audio_eof |= Some(idx) == self.audio;
                let _ = unsafe { self.reader.SetStreamSelection(idx, false) };
                continue;
            }
            if idx == self.video
                && flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0
                && let Ok(got) = unsafe { self.reader.GetCurrentMediaType(self.video) }
            {
                self.adopt(&got);
            }
            let Some(sample) = sample else { continue };
            unsafe {
                let buffer = sample.ConvertToContiguousBuffer().map_err(err)?;
                let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
                buffer.Lock(&mut p, None, Some(&mut len)).map_err(err)?;
                let data = std::slice::from_raw_parts(p, len as usize);
                let item = if idx == self.video {
                    let span = sample
                        .GetSampleDuration()
                        .unwrap_or(10_000_000 / i64::from(self.fps.max(1)));
                    self.frame(data).map(|bgra| Item::Video {
                        bgra,
                        w: self.width,
                        h: self.height,
                        at,
                        span,
                    })
                } else if Some(idx) == self.audio {
                    Ok(Item::Sound(
                        data.as_chunks::<2>()
                            .0
                            .iter()
                            .map(|b| f32::from(i16::from_le_bytes(*b)) / 32767.0)
                            .collect(),
                        at,
                    ))
                } else {
                    buffer.Unlock().map_err(err)?;
                    continue;
                };
                buffer.Unlock().map_err(err)?;
                return item.map(Some);
            }
        }
        Ok(None)
    }

    /// Jumps to `seconds`; the reader delivers from the key frame before it.
    fn seek(&mut self, seconds: f64) -> Result<(), String> {
        let at = std::mem::ManuallyDrop::new(PROPVARIANT {
            Anonymous: PROPVARIANT_0 {
                Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
                    vt: VT_I8,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: PROPVARIANT_0_0_0 {
                        hVal: (seconds * 1e7) as i64,
                    },
                }),
            },
        });
        unsafe {
            self.reader
                .SetCurrentPosition(&GUID::zeroed(), &*at)
                .map_err(err)?;
            self.live = 1 + u32::from(self.audio.is_some());
            self.audio_eof = false;
            for i in [Some(self.video), self.audio].into_iter().flatten() {
                self.reader.SetStreamSelection(i, true).map_err(err)?;
            }
        }
        Ok(())
    }

    /// Asks the reader itself to scale the video to `w`×`h`; before the first read only.
    fn scale_to(&mut self, w: u32, h: u32) {
        if (w, h) == (self.width, self.height) {
            return;
        }
        let set = || unsafe {
            let want = MFCreateMediaType()?;
            want.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            want.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            want.SetUINT64(&MF_MT_FRAME_SIZE, (u64::from(w) << 32) | u64::from(h))?;
            self.reader.SetCurrentMediaType(self.video, None, &want)?;
            self.reader.GetCurrentMediaType(self.video)
        };
        if let Ok(got) = set() {
            self.adopt(&got);
        }
    }

    /// Takes the size and stride of what the reader delivers from now on.
    fn adopt(&mut self, got: &IMFMediaType) {
        let size = unsafe { got.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(0);
        if size != 0 {
            (self.width, self.height) = ((size >> 32) as u32, size as u32);
            self.stride = unsafe { got.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
                .map_or(self.width as i32 * 4, |v| v as i32);
        }
    }

    fn frame(&self, data: &[u8]) -> Result<Vec<u8>, String> {
        let (w, h) = (self.width as usize, self.height as usize);
        let pitch = match self.stride.unsigned_abs() as usize {
            0 => w * 4,
            p => p,
        };
        let mut out = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            let at = if self.stride < 0 { h - 1 - y } else { y } * pitch;
            out.extend_from_slice(data.get(at..at + w * 4).ok_or("short frame")?);
        }
        for px in out.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        Ok(out)
    }
}

/// Frame rate from the timestamps of the first frames, for a file that does not name one.
fn measured_fps(path: &Path, video: u32) -> Option<f64> {
    let reader = unsafe { MFCreateSourceReaderFromURL(&HSTRING::from(path), None) }.ok()?;
    let ends = (MF_SOURCE_READERF_ENDOFSTREAM.0 | MF_SOURCE_READERF_ERROR.0) as u32;
    let mut times = Vec::new();
    for _ in 0..31 {
        let (mut flags, mut at, mut sample) = (0u32, 0i64, None);
        unsafe {
            reader.ReadSample(
                video,
                0,
                None,
                Some(&mut flags),
                Some(&mut at),
                Some(&mut sample),
            )
        }
        .ok()?;
        if sample.is_some() {
            times.push(at);
        }
        if flags & ends != 0 {
            break;
        }
    }
    times.sort_unstable();
    let mut steps: Vec<i64> = times
        .windows(2)
        .map(|p| p[1] - p[0])
        .filter(|&d| d > 0)
        .collect();
    steps.sort_unstable();
    steps.get(steps.len() / 2).map(|&d| 1e7 / d as f64)
}

fn nanos(t: i64) -> Duration {
    Duration::from_nanos(t.max(0) as u64 * 100)
}

/// `bgra` of `w`×`h` for an encoder of `to`: cropped to even or scaled; with the row width.
fn fit(bgra: Vec<u8>, w: u32, h: u32, to: (u32, u32)) -> (Vec<u8>, u32) {
    if (w & !1, h & !1) == to {
        (bgra, w)
    } else {
        (resize(&bgra, w, h, to.0, to.1), to.0)
    }
}

fn encode(src: &Path, dst: &Path, share_mb: u32) -> Result<(), String> {
    let mut s = Source::open(src, true)?;
    let seconds = s.seconds.ok_or("unknown duration")?;
    let plan = export::compress_plan(
        s.width,
        s.height,
        s.fps,
        seconds,
        share_mb,
        s.audio.is_some(),
    )
    .ok_or(TOO_LONG)?;
    let mut mp4 = Mp4::new(Mp4Cfg {
        dest: Dest::File(dst),
        width: plan.width,
        height: plan.height,
        fps: s.fps,
        quality: 1,
        sound: s.audio.is_some(),
        split: false,
        gpu: None,
        gop: 0,
        bitrate: plan.video_bps,
        audio_kbps: 0,
    })
    .map_err(err)?;
    s.scale_to(plan.width, plan.height);
    while let Some(item) = s.next()? {
        match item {
            Item::Video {
                bgra,
                w,
                h,
                at,
                span,
            } => {
                tick(at, seconds)?;
                let (px, w) = fit(bgra, w, h, (plan.width, plan.height));
                mp4.push(&px, w, nanos(at), nanos(span)).map_err(err)?;
            }
            Item::Sound(f, _) => mp4.push_sound(&f).map_err(err)?,
        }
    }
    mp4.finish().map_err(err)
}

/// Seconds of the video that went in when the GIF was cut short.
fn gif(src: &Path, dst: &Path, share_mb: u32) -> Result<Option<u32>, String> {
    let mut s = Source::open(src, false)?;
    let seconds = s
        .seconds
        .unwrap_or(GIF_SECONDS as f64)
        .min(GIF_SECONDS as f64);
    let (gw, gh) = export::gif_dims(s.width, s.height);
    s.scale_to(gw, gh);
    let mut out = GifWriter::new(dst, gw, gh)?;
    let mut held: Option<(Vec<u8>, i64)> = None;
    let mut last = None;
    let (mut cut, mut frames) = (None, 0u32);
    while let Some(item) = s.next()? {
        let Item::Video { bgra, w, h, at, .. } = item else {
            continue;
        };
        tick(at, seconds)?;
        if at > GIF_SECONDS * 10_000_000 {
            cut = Some(GIF_SECONDS as u32);
            break;
        }
        if frames % 15 == 14
            && std::fs::metadata(dst).is_ok_and(|m| !export::fits(m.len(), share_mb))
        {
            cut = Some((at / 10_000_000) as u32);
            break;
        }
        if !export::keep_frame(at, last) {
            continue;
        }
        last = Some(at);
        let px = if (gw, gh) == (w, h) {
            bgra
        } else {
            resize(&bgra, w, h, gw, gh)
        };
        frames += 1;
        if let Some((prev, from)) = held.replace((px, at)) {
            out.push(&prev, ((at - from) / 10_000) as u32)?;
        }
    }
    let (prev, _) = held.ok_or("no frames")?;
    out.push(&prev, 1000 / 15)?;
    out.finish()?;
    Ok(cut)
}

/// `.name.part` next to `dst`: what is written until it is whole.
fn part_of(dst: &Path) -> PathBuf {
    let name = dst.file_name().map(|n| n.to_string_lossy().to_string());
    dst.with_file_name(format!(
        ".{}.{}.part",
        name.unwrap_or_default(),
        std::process::id()
    ))
}

/// Runs `job` into `.part` and renames it to `dst`, or a free name beside it, when whole; gives
/// that path and its size. `background`: the thread goes on at low priority.
fn run<T>(
    dst: &Path,
    background: bool,
    job: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<(PathBuf, u64, T), String> {
    if background {
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
    }
    start_media()?;
    let _media = MediaGuard;
    let part = part_of(dst);
    let done = job(&part).and_then(|v| {
        let dst = unique(dst.to_path_buf());
        std::fs::rename(&part, &dst).map_err(|e| e.to_string())?;
        let len = std::fs::metadata(&dst).map_err(|e| e.to_string())?.len();
        Ok((dst, len, v))
    });
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done
}

/// Deletes the `.name.<pid>.part` files of `dir` older than a day: what a crash left.
pub fn sweep_parts(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let part = name
            .to_string_lossy()
            .strip_prefix('.')
            .and_then(|n| n.strip_suffix(".part"))
            .and_then(|n| n.rsplit_once('.'))
            .is_some_and(|(_, pid)| pid.parse::<u32>().is_ok());
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > Duration::from_secs(24 * 3600));
        if part && old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Re-encodes `src` into `dst` to fit `share_mb`; returns the new size in bytes, or `TOO_LONG`
/// when the video cannot get that small. Blocking.
pub fn compress(src: &Path, dst: &Path, share_mb: u32) -> Result<u64, String> {
    start_progress();
    run(dst, true, |p| encode(src, p, share_mb)).map(|r| r.1)
}

fn start_progress() {
    PROGRESS.store(0, Ordering::Relaxed);
}

/// The first frame of `src` at most `max_w` wide as BGRA, and its length in seconds.
pub fn first_frame(src: &Path, max_w: u32) -> Result<(u32, u32, Vec<u8>, Option<f64>), String> {
    let mut p = Preview::open(src, max_w)?;
    let (w, h, mut px) = p.frame(0.0)?;
    for q in px.as_chunks_mut::<4>().0 {
        q.swap(0, 2);
        q[3] = 255;
    }
    Ok((w, h, px, p.s.seconds))
}

/// The first 30 s of `src` as a GIF of at most 640 pixels and 15 fps, stopped at `share_mb`;
/// returns its size and the seconds it was cut at. Blocking.
pub fn to_gif(src: &Path, dst: &Path, share_mb: u32) -> Result<(u64, Option<u32>), String> {
    start_progress();
    run(dst, true, |p| gif(src, p, share_mb)).map(|r| (r.1, r.2))
}

/// Makes the picture of a frame: BGRA, its size, seconds into `src`; the result goes to the last
/// argument, same size.
pub(crate) type FrameFx<'a> = &'a mut dyn FnMut(&[u8], u32, u32, f64, &mut Vec<u8>);

/// `src` without the gaps between `ranges` (seconds, sorted), `speed` times faster, then `join`
/// shrunk to fit on black, into `dst` or a free name beside it; the sound of `src` stays only at
/// speed 1. `progress` gets 0..1 and cancels by returning false. Returns the path and the size in
/// bytes. Blocking.
pub fn cut(
    src: &Path,
    dst: &Path,
    ranges: &[(f64, f64)],
    speed: f64,
    join: Option<&Path>,
    progress: impl Fn(f32) -> bool,
) -> Result<(PathBuf, u64), String> {
    cut_fx(src, dst, ranges, speed, join, None, progress)
}

/// [`cut`] with every frame of `src` run through `fx`.
pub(crate) fn cut_fx(
    src: &Path,
    dst: &Path,
    ranges: &[(f64, f64)],
    speed: f64,
    join: Option<&Path>,
    fx: Option<FrameFx>,
    progress: impl Fn(f32) -> bool,
) -> Result<(PathBuf, u64), String> {
    if let Some(dir) = dst.parent() {
        sweep_parts(dir);
    }
    run(dst, false, |p| {
        trim(src, p, ranges, speed, join, fx, progress)
    })
    .map(|r| (r.0, r.1))
}

/// What the encoder has to know before the first frame.
#[derive(Clone, Copy)]
struct Head {
    to: (u32, u32),
    fps: u32,
    bitrate: u32,
    sound: bool,
}

struct Shot {
    bgra: Vec<u8>,
    w: u32,
    h: u32,
    /// Seconds into `src`; `None` for the joined video, which `fx` leaves alone.
    src_at: Option<f64>,
    at: i64,
    span: i64,
}

enum Decoded {
    Head(Head),
    /// How much of `ranges` is done, and the frame unless it is dropped.
    Video(f32, Option<Shot>),
    Sound(Vec<f32>),
    End,
}

enum Ready {
    Video(Vec<u8>, u32, i64, i64),
    Sound(Vec<f32>),
    End,
}

/// The reading side of `trim`: what goes into the new video, in order.
fn decode(
    src: &Path,
    ranges: &[(f64, f64)],
    speed: f64,
    join: Option<&Path>,
    tx: &SyncSender<Decoded>,
) -> Result<(), String> {
    start_media()?;
    let _media = MediaGuard;
    let send = |m| tx.send(m).map_err(|_| CANCELLED.to_string());
    let mut s = Source::open(src, speed == 1.0)?;
    let seconds = s.seconds.ok_or("unknown duration")?;
    let total = ranges.iter().map(|r| r.1 - r.0).sum::<f64>() * 1e7;
    if total <= 0.0 {
        return Err("nothing to keep".into());
    }
    let joined = join.map(|p| Source::open(p, true)).transpose()?;
    let sound = s.audio.is_some() || joined.as_ref().is_some_and(|j| j.audio.is_some());
    let len = std::fs::metadata(src).map_err(|e| e.to_string())?.len();
    let to = (s.width & !1, s.height & !1);
    send(Decoded::Head(Head {
        to,
        fps: s.fps,
        bitrate: (len as f64 * 8.0 / seconds.max(1.0)).clamp(2e6, 80e6) as u32,
        sound,
    }))?;
    let scaled = |t: i64| (t as f64 / speed) as i64;
    let per_100ns = f64::from(crate::audio::RATE) / 1e7;
    let channels = crate::audio::CHANNELS as usize;
    let gap = 10_000_000 / i64::from(s.fps.max(1));
    // Silence up to `upto` of the new video, where there is nothing to hear.
    let quiet = |written: &mut u64, upto: i64| {
        let want = (upto as f64 * per_100ns) as u64;
        if !sound || want <= *written {
            return Ok(());
        }
        let n = (want - *written) as usize * channels;
        *written = want;
        send(Decoded::Sound(vec![0.0; n]))
    };
    let mut base = 0i64;
    let (mut written, mut last_out) = (0u64, None::<i64>);
    for &(a, b) in ranges {
        s.seek(a)?;
        let (from, end) = ((a * 1e7) as i64, (b * 1e7) as i64);
        let stop = scaled(base + end - from);
        let (mut video_done, mut sound_done) = (false, s.audio.is_none());
        while !(video_done && (sound_done || s.audio_eof)) {
            let Some(item) = s.next()? else { break };
            match item {
                Item::Video {
                    bgra,
                    w,
                    h,
                    at,
                    span,
                } => {
                    let done = ((base + at - from).max(0) as f64 / total).min(1.0) as f32;
                    let out = scaled(base + at - from);
                    video_done |= at >= end;
                    if at >= end
                        || at < from
                        || (speed > 1.0 && last_out.is_some_and(|l| out - l < gap * 9 / 10))
                    {
                        send(Decoded::Video(done, None))?;
                        continue;
                    }
                    last_out = Some(out);
                    let span = if speed > 1.0 {
                        scaled(span).max(gap)
                    } else {
                        scaled(span)
                    };
                    let shot = Shot {
                        bgra,
                        w,
                        h,
                        src_at: Some(at as f64 / 1e7),
                        at: out,
                        span,
                    };
                    send(Decoded::Video(done, Some(shot)))?;
                    if s.audio.is_none() {
                        quiet(&mut written, (out + span).min(stop))?;
                    }
                }
                Item::Sound(f, at) => {
                    if at >= end {
                        sound_done = true;
                        continue;
                    }
                    let frames = f.len() / channels;
                    let mut first = (((from - at).max(0) as f64 * per_100ns) as usize).min(frames);
                    let last = (((end - at) as f64 * per_100ns) as usize).min(frames);
                    if first < last {
                        let want = ((base + at.max(from) - from) as f64 * per_100ns) as u64;
                        if want > written {
                            quiet(&mut written, base + at.max(from) - from)?;
                        } else {
                            first = (first + (written - want) as usize).min(last);
                        }
                        if first < last {
                            send(Decoded::Sound(
                                f[first * channels..last * channels].to_vec(),
                            ))?;
                            written += (last - first) as u64;
                        }
                    }
                }
            }
        }
        quiet(&mut written, stop)?;
        base += end - from;
    }
    if let Some(mut j) = joined {
        let k = (f64::from(to.0) / f64::from(j.width.max(1)))
            .min(f64::from(to.1) / f64::from(j.height.max(1)));
        let fit_to = |v: u32, max: u32| (((f64::from(v) * k) as u32) & !1).clamp(2, max);
        let (fw, fh) = (fit_to(j.width, to.0), fit_to(j.height, to.1));
        j.scale_to(fw, fh);
        let mut canvas = vec![0u8; to.0 as usize * to.1 as usize * 4];
        for px in canvas.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        let (ox, oy) = ((to.0 - fw) / 2, (to.1 - fh) / 2);
        let end = scaled(base);
        while let Some(item) = j.next()? {
            match item {
                Item::Video {
                    bgra,
                    w,
                    h,
                    at,
                    span,
                } => {
                    let cols = (w.min(to.0 - ox) * 4) as usize;
                    for y in 0..h.min(to.1 - oy) {
                        let d = ((oy + y) * to.0 + ox) as usize * 4;
                        let s = (y * w) as usize * 4;
                        canvas[d..d + cols].copy_from_slice(&bgra[s..s + cols]);
                    }
                    let shot = Shot {
                        bgra: canvas.clone(),
                        w: to.0,
                        h: to.1,
                        src_at: None,
                        at: end + at,
                        span,
                    };
                    send(Decoded::Video(1.0, Some(shot)))?;
                    if j.audio.is_none() {
                        quiet(&mut written, end + at + span)?;
                    }
                }
                Item::Sound(f, _) => send(Decoded::Sound(f))?,
            }
        }
    }
    send(Decoded::End)
}

/// The writing side of `trim`. An error comes with whether the card's encoder was at work.
fn write(
    dst: &Path,
    head: Head,
    card: bool,
    rx: Receiver<Ready>,
    spare: SyncSender<Vec<u8>>,
) -> Result<(), (String, bool)> {
    start_media().map_err(|e| (e, false))?;
    let _media = MediaGuard;
    let cfg = || Mp4Cfg {
        dest: Dest::File(dst),
        width: head.to.0,
        height: head.to.1,
        fps: head.fps,
        quality: 1,
        sound: head.sound,
        split: false,
        gpu: None,
        gop: 0,
        bitrate: head.bitrate,
        audio_kbps: 0,
    };
    let made = if card {
        Mp4::open(cfg(), true).or_else(|_| {
            let _ = std::fs::remove_file(dst);
            Mp4::new(cfg())
        })
    } else {
        Mp4::new(cfg())
    };
    let mut mp4 = made.map_err(|e| (err(e), false))?;
    let on_card = card && mp4.encoder().1;
    let fail = |e| (err(e), on_card);
    for ready in rx {
        match ready {
            Ready::Video(px, w, at, span) => {
                mp4.push(&px, w, nanos(at), nanos(span)).map_err(fail)?;
                let _ = spare.try_send(px);
            }
            Ready::Sound(f) => mp4.push_sound(&f).map_err(fail)?,
            Ready::End => return mp4.finish().map_err(fail),
        }
    }
    Ok(())
}

/// Decoding and encoding on threads of their own, `fx` and `progress` on this one.
#[allow(clippy::too_many_arguments)]
fn pipeline(
    src: &Path,
    dst: &Path,
    ranges: &[(f64, f64)],
    speed: f64,
    join: Option<&Path>,
    fx: &mut Option<FrameFx>,
    progress: &impl Fn(f32) -> bool,
    card: bool,
) -> Result<(), (String, bool)> {
    const LOST: &str = "export thread stopped";
    std::thread::scope(|scope| {
        let (tx, decoded) = sync_channel(3);
        let decoder = scope.spawn(move || decode(src, ranges, speed, join, &tx));
        let lost = || (LOST.to_string(), false);
        let Ok(Decoded::Head(mut head)) = decoded.recv() else {
            let why = decoder.join().ok().and_then(Result::err);
            return Err(why.map_or_else(lost, |e| (e, false)));
        };
        if fx.is_some() {
            head.bitrate = head
                .bitrate
                .max(auto_bitrate(head.to.0, head.to.1, head.fps, 0));
        }
        let (ready, rx) = sync_channel(3);
        let (spare, spares) = sync_channel(3);
        let writer = scope.spawn(move || write(dst, head, card, rx, spare));
        loop {
            let Ok(item) = decoded.recv() else {
                let why = decoder.join().ok().and_then(Result::err);
                return Err(why.map_or_else(lost, |e| (e, false)));
            };
            let next = match item {
                Decoded::Video(done, shot) => {
                    if !progress(done) {
                        return Err((CANCELLED.into(), false));
                    }
                    let Some(s) = shot else { continue };
                    let (px, w) = match (fx.as_mut(), s.src_at) {
                        (Some(f), Some(at)) => {
                            let mut out = spares.try_recv().unwrap_or_default();
                            f(&s.bgra, s.w, s.h, at, &mut out);
                            fit(out, s.w, s.h, head.to)
                        }
                        _ => fit(s.bgra, s.w, s.h, head.to),
                    };
                    Ready::Video(px, w, s.at, s.span)
                }
                Decoded::Sound(f) => Ready::Sound(f),
                Decoded::End => Ready::End,
                Decoded::Head(_) => continue,
            };
            let last = matches!(next, Ready::End);
            if ready.send(next).is_err() || last {
                break;
            }
        }
        writer.join().unwrap_or_else(|_| Err(lost()))
    })
}

fn trim(
    src: &Path,
    dst: &Path,
    ranges: &[(f64, f64)],
    speed: f64,
    join: Option<&Path>,
    mut fx: Option<FrameFx>,
    progress: impl Fn(f32) -> bool,
) -> Result<(), String> {
    let speed = speed.max(0.1);
    let mut go = |card| pipeline(src, dst, ranges, speed, join, &mut fx, &progress, card);
    match go(true) {
        // The card's encoder gave up: once more in software.
        Err((_, true)) => {
            let _ = std::fs::remove_file(dst);
            go(false)
        }
        done => done,
    }
    .map_err(|e| e.0)
}

/// Length of `src` in seconds.
pub fn duration(src: &Path) -> Result<f64, String> {
    start_media()?;
    let _media = MediaGuard;
    Source::open(src, false)?
        .seconds
        .ok_or_else(|| "unknown duration".into())
}

/// A reader kept open for pictures of one video: forward steps read on, anything else seeks.
pub struct Preview {
    s: Source,
    held: Option<(i64, i64, u32, u32, Vec<u8>)>,
    _media: MediaGuard,
}

impl Preview {
    /// Pictures at most `max_w` wide.
    pub fn open(src: &Path, max_w: u32) -> Result<Self, String> {
        start_media()?;
        let media = MediaGuard;
        let mut s = Source::open(src, false)?;
        let w = max_w.clamp(2, s.width.max(2)) & !1;
        s.scale_to(
            w,
            ((u64::from(s.height) * u64::from(w) / u64::from(s.width.max(1))) as u32 & !1).max(2),
        );
        Ok(Self {
            s,
            held: None,
            _media: media,
        })
    }

    /// The frame shown at `seconds` as RGBA.
    pub fn frame(&mut self, seconds: f64) -> Result<(u32, u32, Vec<u8>), String> {
        let want = (seconds * 1e7) as i64;
        let held = self.held.as_ref().map(|h| (h.0, h.1));
        let hit = held.is_some_and(|(a, b)| want >= a && want < b);
        if !hit {
            if !held.is_some_and(|(_, b)| want >= b && want - b < 20_000_000) {
                self.s.seek(seconds)?;
                self.held = None;
            }
            let mut last = None;
            while let Some(item) = self.s.next()? {
                if let Item::Video {
                    bgra,
                    w,
                    h,
                    at,
                    span,
                } = item
                {
                    last = Some((at, at + span, w, h, bgra));
                    if at + span > want {
                        break;
                    }
                }
            }
            self.held = last.or(self.held.take());
        }
        let (_, _, w, h, bgra) = self.held.as_ref().ok_or("no frame")?;
        let mut px = bgra.clone();
        for p in px.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
        }
        Ok((*w, *h, px))
    }
}

/// The frame shown at `seconds`, at most `max_w` wide, as RGBA.
pub fn frame_at(src: &Path, seconds: f64, max_w: u32) -> Result<(u32, u32, Vec<u8>), String> {
    Preview::open(src, max_w)?.frame(seconds)
}

/// Length of a fragmented MP4 without a duration in its header: the video of every moof added
/// up. Only box headers, moov and moof are read.
fn fragmented_seconds(path: &Path) -> Option<f64> {
    use snapling_core::fmp4;
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let (mut at, mut tracks, mut ms) = (0u64, Vec::new(), 0u64);
    while at + 8 <= len {
        let mut h = [0u8; 16];
        f.seek(SeekFrom::Start(at)).ok()?;
        f.read_exact(&mut h[..8]).ok()?;
        let mut size = u64::from(u32::from_be_bytes([h[0], h[1], h[2], h[3]]));
        if size == 1 {
            f.read_exact(&mut h[8..]).ok()?;
            size = u64::from_be_bytes(h[8..16].try_into().ok()?);
        } else if size == 0 {
            size = len - at;
        }
        if size < 8 || at + size > len {
            break;
        }
        let kind = &h[4..8];
        if kind == b"moov" || kind == b"moof" {
            let mut b = vec![0u8; usize::try_from(size).ok()?];
            f.seek(SeekFrom::Start(at)).ok()?;
            f.read_exact(&mut b).ok()?;
            if kind == b"moov" {
                tracks = fmp4::parse_init(&b);
            } else {
                ms += fmp4::info(&b, &tracks).ms;
            }
        }
        at += size;
    }
    (ms > 0).then(|| ms as f64 / 1000.0)
}

#[cfg(test)]
mod live {
    use super::*;
    use std::time::Instant;

    /// `SNAP_EXPORT_IN=<mp4> cargo test --release -p snapling-win export_live -- --ignored
    /// --nocapture`: 2 MB version and a GIF into the temp folder.
    #[test]
    #[ignore]
    fn export_live() {
        let src = std::env::var("SNAP_EXPORT_IN").expect("SNAP_EXPORT_IN=<mp4>");
        let src = Path::new(&src);
        let dir = std::env::temp_dir();
        let t0 = Instant::now();
        let mp4 = compress(src, &dir.join("snapling-export.mp4"), 2).unwrap();
        println!("compress: {mp4} bytes in {} ms", t0.elapsed().as_millis());
        let t0 = Instant::now();
        let gif = to_gif(src, &dir.join("snapling-export.gif"), 10).unwrap();
        println!("gif: {gif:?} bytes in {} ms", t0.elapsed().as_millis());
    }

    /// `SNAP_EXPORT_IN=<mp4> cargo test --release -p snapling-win cut_live -- --ignored
    /// --nocapture`: seconds 1-4 and 8-12 at speed 1 and 2 into the temp folder.
    #[test]
    #[ignore]
    fn cut_live() {
        let src = std::env::var("SNAP_EXPORT_IN").expect("SNAP_EXPORT_IN=<mp4>");
        let dir = std::env::temp_dir();
        for speed in [1.0, 2.0] {
            let t0 = Instant::now();
            let dst = dir.join(format!("snapling-cut-{speed}.mp4"));
            let (_, bytes) = cut(
                Path::new(&src),
                &dst,
                &[(1.0, 4.0), (8.0, 12.0)],
                speed,
                None,
                |_| true,
            )
            .unwrap();
            println!(
                "cut x{speed}: {bytes} bytes in {} ms",
                t0.elapsed().as_millis()
            );
        }
    }
}
