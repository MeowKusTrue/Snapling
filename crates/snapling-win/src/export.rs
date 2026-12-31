//! A finished MP4 shrunk to a size or turned into a GIF: Media Foundation's source reader
//! decodes, the sink writer of `record` encodes. The original is never touched.

use crate::gpu_rec::Dest;
use crate::mix::{Pass, Voices};
use crate::play::Stretch;
use crate::record::{MediaGuard, Mp4, Mp4Cfg, audio_type, auto_bitrate, start_media};
use snapling_core::export::{self, GIF_SECONDS, GifStep};
use snapling_core::look::Look;
use snapling_core::mix::Mix;
use snapling_core::ocr::resize;
use snapling_core::record::GifWriter;
use snapling_core::storage::unique;
use snapling_core::track::{self, Area};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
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

pub(crate) fn tick(at: i64, seconds: f64) -> Result<(), String> {
    let pct = at as f64 / (seconds.max(0.1) * 1e7) * 100.0;
    PROGRESS.store(pct.clamp(0.0, 99.0) as u8, Ordering::Relaxed);
    if CANCEL.load(Ordering::Relaxed) {
        return Err(CANCELLED.into());
    }
    Ok(())
}

/// Most the sound may trail the picture before silence is written in its place, 100 ns: the
/// sink writer blocks when one track runs far ahead of the other.
pub(crate) const SOUND_LAG: i64 = 20_000_000;

/// Frame buffers to be used again.
#[derive(Clone, Default)]
struct Pool(Arc<Mutex<Vec<Vec<u8>>>>);

impl Pool {
    fn take(&self) -> Vec<u8> {
        let kept = self.0.lock().ok().and_then(|mut v| v.pop());
        kept.unwrap_or_default()
    }

    fn give(&self, px: Vec<u8>) {
        if let Ok(mut v) = self.0.lock()
            && v.len() < 8
        {
            v.push(px);
        }
    }
}

pub(crate) enum Item {
    Video {
        bgra: Vec<u8>,
        w: u32,
        h: u32,
        at: i64,
        span: i64,
    },
    Sound(Vec<f32>, i64),
}

pub(crate) struct Source {
    reader: IMFSourceReader,
    video: u32,
    pub(crate) audio: Option<u32>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) fps: u32,
    pub(crate) seconds: Option<f64>,
    stride: i32,
    /// Streams that have not ended yet.
    live: u32,
    /// The sound ended before the last `seek` was followed by more.
    pub(crate) audio_eof: bool,
    pool: Pool,
}

pub(crate) fn err(e: windows::core::Error) -> String {
    e.to_string()
}

/// Length of what `reader` plays from `path`, seconds.
pub(crate) fn seconds_of(reader: &IMFSourceReader, path: &Path) -> Option<f64> {
    unsafe {
        match reader
            .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
        {
            Ok(d) if d.Anonymous.Anonymous.Anonymous.uhVal > 0 => {
                Some(d.Anonymous.Anonymous.Anonymous.uhVal as f64 / 1e7)
            }
            _ => fragmented_seconds(path),
        }
    }
}

/// Moves `reader` to `seconds`.
pub(crate) fn seek_to(reader: &IMFSourceReader, seconds: f64) -> Result<(), String> {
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
    unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &*at) }.map_err(err)
}

/// 16-bit PCM bytes as float samples.
pub(crate) fn floats(pcm: &[u8]) -> Vec<f32> {
    pcm.as_chunks::<2>()
        .0
        .iter()
        .map(|b| f32::from(i16::from_le_bytes(*b)) / 32767.0)
        .collect()
}

/// BGRA to RGBA or back.
pub(crate) fn swap_rb(px: &mut [u8]) {
    for p in px.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
}

/// Numbers of the sound streams in the order of the tracks: of an MP4 or MOV Windows lists them
/// from the last one to the first, of other files as they are.
pub(crate) fn audio_streams(reader: &IMFSourceReader, path: &Path) -> Vec<u32> {
    let mut found: Vec<u32> = (0..16)
        .filter(|&i| unsafe {
            reader
                .GetNativeMediaType(i, 0)
                .and_then(|t| t.GetGUID(&MF_MT_MAJOR_TYPE))
                .is_ok_and(|g| g == MFMediaType_Audio)
        })
        .collect();
    let mut head = [0; 8];
    let read = std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut head));
    if read.is_ok() && head.ends_with(b"ftyp") {
        found.reverse();
    }
    found
}

impl Source {
    /// Video as top-down BGRA at its own size, sound as 48 kHz stereo when `sound`.
    pub(crate) fn open(path: &Path, sound: bool) -> Result<Self, String> {
        unsafe {
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 1).map_err(err)?;
            let attrs = attrs.ok_or("MFCreateAttributes")?;
            attrs
                .SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)
                .map_err(err)?;
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), &attrs).map_err(err)?;
            let (mut video, audio) = (None, audio_streams(&reader, path).first().copied());
            for i in 0..16u32 {
                let Ok(ty) = reader.GetNativeMediaType(i, 0) else {
                    continue;
                };
                match ty.GetGUID(&MF_MT_MAJOR_TYPE) {
                    Ok(g) if g == MFMediaType_Video && video.is_none() => video = Some(i),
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
            let seconds = seconds_of(&reader, path);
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
                pool: Pool::default(),
            })
        }
    }

    pub(crate) fn next(&mut self) -> Result<Option<Item>, String> {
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
                    Ok(Item::Sound(floats(data), at))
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
    pub(crate) fn seek(&mut self, seconds: f64) -> Result<(), String> {
        seek_to(&self.reader, seconds)?;
        self.live = 1 + u32::from(self.audio.is_some());
        self.audio_eof = false;
        for i in [Some(self.video), self.audio].into_iter().flatten() {
            unsafe { self.reader.SetStreamSelection(i, true) }.map_err(err)?;
        }
        Ok(())
    }

    /// Asks the reader itself to scale the video to `w`×`h`; before the first read only.
    pub(crate) fn scale_to(&mut self, w: u32, h: u32) {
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
        let mut out = self.pool.take();
        out.clear();
        out.reserve(w * h * 4);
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

pub(crate) fn nanos(t: i64) -> Duration {
    Duration::from_nanos(t.max(0) as u64 * 100)
}

/// `bgra` of `w`×`h` for an encoder of `to`: cropped to even or scaled; with the row width.
pub(crate) fn fit(bgra: Vec<u8>, w: u32, h: u32, to: (u32, u32)) -> (Vec<u8>, u32) {
    if (w & !1, h & !1) == to {
        (bgra, w)
    } else {
        (resize(&bgra, w, h, to.0, to.1), to.0)
    }
}

/// The second a frame is mostly seen at, where the blurred areas are taken from.
pub(crate) fn middle(at: i64, span: i64) -> f64 {
    (at + span / 2) as f64 / 1e7
}

/// What the GIF encoder wrote and the file has not got yet.
#[derive(Clone, Default)]
struct Fresh(Rc<RefCell<Vec<u8>>>);

impl Write for Fresh {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A GIF file that never grows over `room` bytes, unless its first frame alone does.
struct CappedGif {
    enc: GifWriter<Fresh>,
    fresh: Fresh,
    file: File,
    len: u64,
    room: u64,
}

impl CappedGif {
    fn new(dst: &Path, size: (u32, u32), room: u64) -> Result<Self, String> {
        let fresh = Fresh::default();
        let step = GifStep {
            scale: 1.0,
            fps: 0,
            colors: 256,
            slack: 0,
        };
        Ok(Self {
            enc: GifWriter::over(fresh.clone(), size, size, &step, 30)?,
            fresh,
            file: File::create(dst).map_err(|e| e.to_string())?,
            len: 0,
            room,
        })
    }

    /// `false`: the frame did not fit and is left out; no more may follow.
    fn push(&mut self, bgra: &[u8], ms: u32) -> Result<bool, String> {
        self.enc.push(bgra, ms)?;
        let part = self.fresh.0.take();
        // One more byte ends the file.
        let len = self.len + part.len() as u64;
        if self.len > 0 && len + 1 > self.room {
            return Ok(false);
        }
        self.file.write_all(&part).map_err(|e| e.to_string())?;
        self.len = len;
        Ok(true)
    }

    fn finish(mut self) -> Result<(), String> {
        // The encoder writes the end when it goes.
        drop(self.enc);
        let end = self.fresh.0.take();
        self.file.write_all(&end).map_err(|e| e.to_string())?;
        self.file.sync_all().map_err(|e| e.to_string())
    }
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
    let mut out = CappedGif::new(dst, (gw, gh), export::bytes_of(share_mb))?;
    let mut held: Option<(Vec<u8>, i64)> = None;
    let mut last = None;
    let mut cut = None;
    let areas = track::load(src)?;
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
        tick(at, seconds)?;
        if at > GIF_SECONDS * 10_000_000 {
            cut = Some(GIF_SECONDS as u32);
            break;
        }
        if !export::keep_frame(at, last) {
            continue;
        }
        last = Some(at);
        track::apply(&mut bgra, w, h, &areas, middle(at, span));
        let px = if (gw, gh) == (w, h) {
            bgra
        } else {
            resize(&bgra, w, h, gw, gh)
        };
        if let Some((prev, from)) = held.replace((px, at))
            && !out.push(&prev, ((at - from) / 10_000) as u32)?
        {
            cut = Some((from / 10_000_000) as u32);
            held = None;
            break;
        }
    }
    if let Some((prev, from)) = held {
        if !out.push(&prev, 1000 / 15)? {
            cut = Some((from / 10_000_000) as u32);
        }
    } else if cut.is_none() {
        return Err("no frames".into());
    }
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
pub(crate) fn run<T>(
    dst: &Path,
    background: bool,
    job: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<(PathBuf, u64, T), String> {
    snapling_core::mem::need(256 << 20)?;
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

pub(crate) fn start_progress() {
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
/// returns its path, its size and the seconds it was cut at. Blocking.
pub fn to_gif(
    src: &Path,
    dst: &Path,
    share_mb: u32,
) -> Result<(PathBuf, u64, Option<u32>), String> {
    start_progress();
    run(dst, true, |p| gif(src, p, share_mb))
}

/// Makes the BGRA picture of a frame at the size given; the result goes to the last argument.
pub(crate) type Paint<'a> = Box<dyn FnMut(&Shot, (u32, u32), &mut Vec<u8>) + 'a>;

/// What a studio export adds to `cut`.
pub(crate) struct Fx<'a> {
    /// Gives the size of the new video.
    pub(crate) look: &'a Look,
    /// The camera recorded beside the video.
    pub(crate) cam: Option<&'a Path>,
    /// Called once on every compositing thread.
    pub(crate) paint: &'a (dyn Fn() -> Paint<'a> + Sync),
}

/// `src` without the gaps between `ranges` (seconds, sorted), `speed` times faster, then `join`
/// shrunk to fit on black, into `dst` or a free name beside it; the sound of `src` is sped up with
/// the picture, its pitch with it. `progress` gets 0..1 and cancels by returning false. Returns the path and the size in
/// bytes. Blocking.
pub fn cut(
    src: &Path,
    dst: &Path,
    ranges: &[(f64, f64)],
    speed: f64,
    join: Option<&Path>,
    blurs: &[Area],
    progress: impl Fn(f32) -> bool,
) -> Result<(PathBuf, u64), String> {
    cut_fx(src, dst, ranges, speed, join, blurs, None, None, progress)
}

/// [`cut`] with every frame of `src` painted by `fx` and its sound made by `mix`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn cut_fx(
    src: &Path,
    dst: &Path,
    ranges: &[(f64, f64)],
    speed: f64,
    join: Option<&Path>,
    blurs: &[Area],
    fx: Option<&Fx>,
    mix: Option<&Mix>,
    progress: impl Fn(f32) -> bool,
) -> Result<(PathBuf, u64), String> {
    if let Some(dir) = dst.parent() {
        sweep_parts(dir);
    }
    run(dst, false, |p| {
        trim(src, p, ranges, speed, join, blurs, fx, mix, progress)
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

pub(crate) struct Shot {
    pub(crate) bgra: Vec<u8>,
    pub(crate) w: u32,
    pub(crate) h: u32,
    /// Seconds into `src`; `None` for the joined video, which `fx` leaves alone.
    pub(crate) src_at: Option<f64>,
    /// The camera at that moment.
    pub(crate) cam: Option<Arc<Pic>>,
    at: i64,
    span: i64,
}

enum Decoded {
    Head(Head),
    /// How much of `ranges` is done, and the frame unless it is dropped.
    Video(f32, Option<Shot>),
    /// Sound and its place in the new video; empty stands for silence up to there.
    Sound(Vec<f32>, i64),
    End,
}

enum Ready {
    Video(Vec<u8>, u32, i64, i64),
    /// A frame still being painted: the order is that of this queue.
    Painted(Receiver<Vec<u8>>, i64, i64),
    Sound(Vec<f32>, i64),
    End,
}

/// Puts sound into the time of the new video. What follows on is placed by counting samples, so
/// rounded timestamps leave no gaps of a sample.
pub(crate) struct Pace {
    speed: f64,
    tone: Stretch,
    /// The source frame expected next and the frame of the new video it goes to.
    next: Option<(i64, i64)>,
}

impl Pace {
    pub(crate) fn new(speed: f64) -> Self {
        Self {
            speed,
            tone: Stretch::new(speed),
            next: None,
        }
    }

    /// `f` that begins at `at` (100 ns, before the speed) and its place in the new video.
    pub(crate) fn push(&mut self, f: Vec<f32>, at: i64) -> (Vec<f32>, i64) {
        let rate = i64::from(crate::audio::RATE);
        let channels = crate::audio::CHANNELS as usize;
        let at = (at as f64 * rate as f64 / 1e7).round() as i64;
        let (from, to) = match self.next {
            Some(n) if (at - n.0).abs() <= rate / 1000 => n,
            _ => {
                self.tone = Stretch::new(self.speed);
                (at, (at as f64 / self.speed).round() as i64)
            }
        };
        let read = (f.len() / channels) as i64;
        let out = if self.speed == 1.0 {
            f
        } else {
            let mut out = std::collections::VecDeque::new();
            self.tone.push(&f, &mut out);
            out.into()
        };
        self.next = Some((from + read, to + (out.len() / channels) as i64));
        // The middle of the frame, so that rounding down finds it again.
        (out, (to * 10_000_000 + 5_000_000) / rate)
    }
}

/// Sends the mix up to 100 ns `until` of the new video.
fn mixed(
    pass: &mut Pass,
    voices: &mut Voices,
    mix: &Mix,
    until: i64,
    send: &impl Fn(Decoded) -> Result<(), String>,
) -> Result<(), String> {
    let rate = i64::from(crate::audio::RATE);
    let mut out = VecDeque::new();
    while pass.at * 10_000_000 / rate < until {
        let at = pass.at;
        let more = pass.step(voices, mix, &mut out).is_some();
        if let Some(e) = voices.failure() {
            return Err(e);
        }
        if !more {
            break;
        }
        if !out.is_empty() {
            let f = std::mem::take(&mut out).into();
            send(Decoded::Sound(f, (at * 10_000_000 + 5_000_000) / rate))?;
        }
    }
    Ok(())
}

/// The frame of a video of `fps` nearest to 100 ns `at`: trembling timestamps stay in place.
fn slot(at: i64, fps: i64) -> i64 {
    (at * fps + 5_000_000) / 10_000_000
}

/// The reading side of `trim`: what goes into the new video, in order.
#[allow(clippy::too_many_arguments)]
fn decode(
    src: &Path,
    ranges: &[(f64, f64)],
    speed: f64,
    join: Option<&Path>,
    blurs: &[Area],
    fx: Option<&Fx>,
    mix: Option<&Mix>,
    pool: Pool,
    tx: &SyncSender<Decoded>,
) -> Result<(), String> {
    start_media()?;
    let _media = MediaGuard;
    let send = |m| tx.send(m).map_err(|_| CANCELLED.to_string());
    let mix = mix.filter(|m| !m.plain());
    let mut own = mix.map(|m| (Voices::open(src, true), Pass::new(0.0, speed, ranges, m)));
    let mut s = Source::open(src, mix.is_none())?;
    s.pool = pool.clone();
    let mut cam = fx
        .and_then(|f| f.cam)
        .and_then(|p| CamReader::open(p, false).ok());
    let seconds = s.seconds.ok_or("unknown duration")?;
    let total = ranges.iter().map(|r| r.1 - r.0).sum::<f64>() * 1e7;
    if total <= 0.0 {
        return Err("nothing to keep".into());
    }
    let joined = join.map(|p| Source::open(p, true)).transpose()?;
    let joined_blurs = join.map(track::load).transpose()?.unwrap_or_default();
    let sound =
        mix.is_some() || s.audio.is_some() || joined.as_ref().is_some_and(|j| j.audio.is_some());
    let len = std::fs::metadata(src).map_err(|e| e.to_string())?.len();
    let to = match fx {
        Some(f) => f.look.out_size(s.width, s.height),
        None => (s.width & !1, s.height & !1),
    };
    send(Decoded::Head(Head {
        to,
        fps: s.fps,
        bitrate: (len as f64 * 8.0 / seconds.max(1.0)).clamp(2e6, 80e6) as u32,
        sound,
    }))?;
    let scaled = |t: i64| (t as f64 / speed) as i64;
    let per_100ns = f64::from(crate::audio::RATE) / 1e7;
    let channels = crate::audio::CHANNELS as usize;
    let fps = i64::from(s.fps.max(1));
    let gap = 10_000_000 / fps;
    let mut base = 0i64;
    let mut last_slot = None::<i64>;
    let mut pace = Pace::new(speed);
    for &(a, b) in ranges {
        s.seek(a)?;
        let (from, end) = ((a * 1e7) as i64, (b * 1e7) as i64);
        let stop = scaled(base + end - from);
        let (mut video_done, mut sound_done) = (false, s.audio.is_none());
        while !(video_done && (sound_done || s.audio_eof)) {
            let Some(item) = s.next()? else { break };
            match item {
                Item::Video {
                    mut bgra,
                    w,
                    h,
                    at,
                    span,
                } => {
                    let done = ((base + at - from).max(0) as f64 / total).min(1.0) as f32;
                    let mut out = scaled(base + at - from);
                    let nth = slot(out, fps);
                    if speed > 1.0 {
                        out = nth * 10_000_000 / fps;
                    }
                    video_done |= at >= end;
                    if at >= end
                        || at < from
                        || (speed > 1.0 && (last_slot == Some(nth) || out >= stop))
                    {
                        pool.give(bgra);
                        send(Decoded::Video(done, None))?;
                        continue;
                    }
                    last_slot = Some(nth);
                    track::apply(&mut bgra, w, h, blurs, middle(at, span));
                    let span = if speed > 1.0 {
                        scaled(span).max(gap)
                    } else {
                        scaled(span)
                    };
                    let src_at = at as f64 / 1e7;
                    let shot = Shot {
                        bgra,
                        w,
                        h,
                        src_at: Some(src_at),
                        cam: cam.as_mut().and_then(|c| c.at(src_at)),
                        at: out,
                        span,
                    };
                    send(Decoded::Video(done, Some(shot)))?;
                    if let (Some((voices, pass)), Some(m)) = (&mut own, mix) {
                        mixed(pass, voices, m, (out + span).min(stop), &send)?;
                        continue;
                    }
                    let heard = if sound_done || s.audio_eof {
                        (out + span).min(stop)
                    } else {
                        out - SOUND_LAG
                    };
                    send(Decoded::Sound(Vec::new(), heard))?;
                }
                Item::Sound(f, at) => {
                    if at >= end {
                        sound_done = true;
                        continue;
                    }
                    let frames = f.len() / channels;
                    let first = (((from - at).max(0) as f64 * per_100ns) as usize).min(frames);
                    let last = (((end - at) as f64 * per_100ns) as usize).min(frames);
                    if first < last {
                        let kept = f[first * channels..last * channels].to_vec();
                        let (f, at) = pace.push(kept, base + at.max(from) - from);
                        send(Decoded::Sound(f, at))?;
                    }
                }
            }
        }
        if let (Some((voices, pass)), Some(m)) = (&mut own, mix) {
            mixed(pass, voices, m, stop, &send)?;
        }
        send(Decoded::Sound(Vec::new(), stop))?;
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
        let mut pace = Pace::new(1.0);
        while let Some(item) = j.next()? {
            match item {
                Item::Video {
                    mut bgra,
                    w,
                    h,
                    at,
                    span,
                } => {
                    track::apply(&mut bgra, w, h, &joined_blurs, middle(at, span));
                    let cols = (w.min(to.0 - ox) * 4) as usize;
                    for y in 0..h.min(to.1 - oy) {
                        let d = ((oy + y) * to.0 + ox) as usize * 4;
                        let s = (y * w) as usize * 4;
                        canvas[d..d + cols].copy_from_slice(&bgra[s..s + cols]);
                    }
                    pool.give(bgra);
                    let mut px = pool.take();
                    px.clone_from(&canvas);
                    let shot = Shot {
                        bgra: px,
                        w: to.0,
                        h: to.1,
                        src_at: None,
                        cam: None,
                        at: end + at,
                        span,
                    };
                    send(Decoded::Video(1.0, Some(shot)))?;
                    let heard = if j.audio.is_none() || j.audio_eof {
                        end + at + span
                    } else {
                        end + at - SOUND_LAG
                    };
                    send(Decoded::Sound(Vec::new(), heard))?;
                }
                Item::Sound(f, at) => {
                    let (f, at) = pace.push(f, end + at);
                    send(Decoded::Sound(f, at))?;
                }
            }
        }
    }
    send(Decoded::End)
}

const LOST: &str = "export thread stopped";
/// How long the encoder may take over one call before it counts as stuck, and over the last one.
const STUCK: Duration = Duration::from_secs(20);
const CLOSING: Duration = Duration::from_secs(60);
/// Messages, sound included, that may wait for the encoder.
const QUEUE: usize = 64;

/// What the feeding side knows about the writing one.
#[derive(Default)]
struct Gate {
    /// Frames being painted or waiting for the encoder.
    frames: AtomicUsize,
    queued: AtomicUsize,
    /// When the encoder call in progress counts as stuck.
    due: Mutex<Option<Instant>>,
    over: AtomicBool,
}

impl Gate {
    fn set(&self, due: Option<Instant>) {
        *self.due.lock().unwrap_or_else(|e| e.into_inner()) = due;
    }

    fn timed<T>(&self, most: Duration, call: impl FnOnce() -> T) -> T {
        self.set(Some(Instant::now() + most));
        let v = call();
        self.set(None);
        v
    }

    fn stuck(&self) -> bool {
        let due = *self.due.lock().unwrap_or_else(|e| e.into_inner());
        due.is_some_and(|d| Instant::now() > d)
    }
}

fn disk_full(e: &windows::core::Error) -> bool {
    matches!(e.code().0 as u32, 0x8007_0070 | 0x8007_0027)
}

/// The writing side of `trim`. An error comes with whether software may do better.
fn write(
    dst: &Path,
    head: Head,
    card: bool,
    rx: Receiver<Ready>,
    gate: &Gate,
    pool: &Pool,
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
    let made = gate.timed(STUCK, || {
        if card {
            Mp4::open(cfg(), true).or_else(|_| {
                let _ = std::fs::remove_file(dst);
                Mp4::new(cfg())
            })
        } else {
            Mp4::new(cfg())
        }
    });
    let mut mp4 = made.map_err(|e| (err(e), false))?;
    let on_card = card && mp4.encoder().1;
    let fail = |e: windows::core::Error| {
        let again = on_card && !disk_full(&e);
        (err(e), again)
    };
    for ready in rx {
        gate.queued.fetch_sub(1, Ordering::AcqRel);
        let (px, w, at, span) = match ready {
            Ready::Video(px, w, at, span) => (px, w, at, span),
            Ready::Painted(slot, at, span) => {
                let px = slot.recv().map_err(|_| (LOST.to_string(), false))?;
                (px, head.to.0, at, span)
            }
            Ready::Sound(f, at) => {
                gate.timed(STUCK, || mp4.sound_at(&f, at)).map_err(fail)?;
                continue;
            }
            Ready::End => return gate.timed(CLOSING, || mp4.finish()).map_err(fail),
        };
        gate.timed(STUCK, || mp4.push(&px, w, nanos(at), nanos(span)))
            .map_err(fail)?;
        pool.give(px);
        gate.frames.fetch_sub(1, Ordering::AcqRel);
    }
    Ok(())
}

/// Decoding, painting and encoding on threads of their own, `progress` on this one. The encoder's
/// thread is left behind when it is stuck; it deletes `dst` if it ever comes back.
#[allow(clippy::too_many_arguments)]
fn pipeline(
    src: &Path,
    dst: &Path,
    ranges: &[(f64, f64)],
    speed: f64,
    join: Option<&Path>,
    blurs: &[Area],
    fx: Option<&Fx>,
    mix: Option<&Mix>,
    progress: &impl Fn(f32) -> bool,
    card: bool,
) -> Result<(), (String, bool)> {
    let lost = || (LOST.to_string(), false);
    let cancelled = || (CANCELLED.to_string(), false);
    let stuck = || ("the encoder is stuck".to_string(), card);
    let painters = if fx.is_some() {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        (cores / 3).clamp(1, 4)
    } else {
        1
    };
    let pool = Pool::default();
    std::thread::scope(|scope| {
        let (tx, decoded) = sync_channel(2);
        let buffers = pool.clone();
        let decoder =
            scope.spawn(move || decode(src, ranges, speed, join, blurs, fx, mix, buffers, &tx));
        let Ok(Decoded::Head(mut head)) = decoded.recv() else {
            let why = decoder.join().ok().and_then(Result::err);
            return Err(why.map_or_else(lost, |e| (e, false)));
        };
        let (jobs, work) = channel::<(Shot, SyncSender<Vec<u8>>)>();
        if let Some(fx) = fx {
            head.bitrate = head
                .bitrate
                .max(auto_bitrate(head.to.0, head.to.1, head.fps, 0));
            let work = Arc::new(Mutex::new(work));
            for _ in 0..painters {
                let (work, pool) = (work.clone(), pool.clone());
                scope.spawn(move || {
                    let mut paint = (fx.paint)();
                    loop {
                        let job = work.lock().unwrap_or_else(|e| e.into_inner()).recv();
                        let Ok((shot, slot)) = job else { return };
                        let mut out = pool.take();
                        let painted =
                            catch_unwind(AssertUnwindSafe(|| paint(&shot, head.to, &mut out)));
                        if painted.is_err() {
                            return;
                        }
                        pool.give(shot.bgra);
                        let _ = slot.send(out);
                    }
                });
            }
        }
        let gate = Arc::new(Gate::default());
        let (ready, rx) = channel();
        let (tell, told) = channel();
        let (file, shared, buffers) = (dst.to_path_buf(), gate.clone(), pool.clone());
        std::thread::spawn(move || {
            let done = catch_unwind(AssertUnwindSafe(|| {
                write(&file, head, card, rx, &shared, &buffers)
            }))
            .unwrap_or_else(|_| Err((LOST.to_string(), false)));
            shared.over.store(true, Ordering::Release);
            if tell.send(done).is_err() {
                let _ = std::fs::remove_file(&file);
            }
        });
        let fed = (|| {
            let mut done = 0.0;
            loop {
                let Ok(item) = decoded.recv() else {
                    let why = decoder.join().ok().and_then(Result::err);
                    return Err(why.map_or_else(lost, |e| (e, false)));
                };
                if let Decoded::Video(at, _) = &item {
                    done = *at;
                    if !progress(done) {
                        return Err(cancelled());
                    }
                }
                let frame = matches!(item, Decoded::Video(_, Some(_)));
                let mut asked = Instant::now();
                while (gate.queued.load(Ordering::Acquire) >= QUEUE
                    || frame && gate.frames.load(Ordering::Acquire) >= painters + 2)
                    && !gate.over.load(Ordering::Acquire)
                {
                    if gate.stuck() {
                        return Err(stuck());
                    }
                    if asked.elapsed() > Duration::from_millis(100) {
                        asked = Instant::now();
                        if !progress(done) {
                            return Err(cancelled());
                        }
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                let next = match item {
                    Decoded::Video(_, Some(s)) => {
                        gate.frames.fetch_add(1, Ordering::AcqRel);
                        let (at, span) = (s.at, s.span);
                        if fx.is_some() && s.src_at.is_some() {
                            let (slot, out) = sync_channel(1);
                            let _ = jobs.send((s, slot));
                            Ready::Painted(out, at, span)
                        } else {
                            let (px, w) = fit(s.bgra, s.w, s.h, head.to);
                            Ready::Video(px, w, at, span)
                        }
                    }
                    Decoded::Sound(f, at) => Ready::Sound(f, at),
                    Decoded::End => Ready::End,
                    Decoded::Video(_, None) | Decoded::Head(_) => continue,
                };
                let last = matches!(next, Ready::End);
                gate.queued.fetch_add(1, Ordering::AcqRel);
                if ready.send(next).is_err() || last {
                    return Ok(());
                }
            }
        })();
        drop(ready);
        let since = Instant::now();
        loop {
            match told.recv_timeout(Duration::from_millis(50)) {
                Ok(wrote) => return fed.and(wrote),
                Err(RecvTimeoutError::Disconnected) => return fed.and(Err(lost())),
                Err(RecvTimeoutError::Timeout) => {}
            }
            if fed.is_err() {
                if gate.stuck() || since.elapsed() > Duration::from_secs(2) {
                    return fed;
                }
            } else if gate.stuck() {
                return Err(stuck());
            } else if !progress(1.0) {
                return Err(cancelled());
            }
        }
    })
}

#[allow(clippy::too_many_arguments)]
fn trim(
    src: &Path,
    dst: &Path,
    ranges: &[(f64, f64)],
    speed: f64,
    join: Option<&Path>,
    blurs: &[Area],
    fx: Option<&Fx>,
    mix: Option<&Mix>,
    progress: impl Fn(f32) -> bool,
) -> Result<(), String> {
    let speed = speed.max(0.1);
    let go = |to: &Path, card| {
        pipeline(
            src, to, ranges, speed, join, blurs, fx, mix, &progress, card,
        )
    };
    // A stuck encoder keeps its file open, so the card gets a name of its own.
    let first = part_of(dst);
    let mut done = go(&first, true);
    if done.is_ok() {
        done = std::fs::rename(&first, dst).map_err(|e| (e.to_string(), false));
    }
    if done.is_err() {
        let _ = std::fs::remove_file(&first);
    }
    match done {
        // The card's encoder gave up: once more in software.
        Err((_, true)) => go(dst, false),
        done => done,
    }
    .map_err(|e| e.0)
}

/// Length of `src` in seconds.
pub fn duration(src: &Path) -> Result<f64, String> {
    info(src).map(|i| i.0)
}

/// Length of `src` in seconds and its frame rate.
pub fn info(src: &Path) -> Result<(f64, u32), String> {
    start_media()?;
    let _media = MediaGuard;
    let s = Source::open(src, false)?;
    Ok((s.seconds.ok_or("unknown duration")?, s.fps))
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
        swap_rb(&mut px);
        Ok((*w, *h, px))
    }
}

/// Four-byte pixels, rows of `w * 4`.
pub struct Pic {
    pub px: Vec<u8>,
    pub w: u32,
    pub h: u32,
}

/// The camera file of a recording, read along with the recording.
pub struct CamReader {
    s: Source,
    rgba: bool,
    now: Option<(i64, Arc<Pic>)>,
    next: Option<(i64, Arc<Pic>)>,
    /// Nothing more to read; the last picture stays.
    over: bool,
    _media: MediaGuard,
}

impl CamReader {
    /// Pictures at most 1080 on the longer side, BGRA unless `rgba`.
    pub fn open(path: &Path, rgba: bool) -> Result<Self, String> {
        start_media()?;
        let media = MediaGuard;
        let mut s = Source::open(path, false)?;
        let k = (1080.0 / f64::from(s.width.max(s.height).max(1))).min(1.0);
        let side = |v: u32| ((f64::from(v) * k) as u32 & !1).max(2);
        s.scale_to(side(s.width), side(s.height));
        Ok(Self {
            s,
            rgba,
            now: None,
            next: None,
            over: false,
            _media: media,
        })
    }

    fn read(&mut self) -> Option<(i64, Arc<Pic>)> {
        loop {
            if let Item::Video {
                bgra: mut px,
                w,
                h,
                at,
                ..
            } = self.s.next().ok()??
            {
                if self.rgba {
                    swap_rb(&mut px);
                }
                return Some((at, Arc::new(Pic { px, w, h })));
            }
        }
    }

    /// The newest picture at `seconds` of the recording; `None` before the first one.
    pub fn at(&mut self, seconds: f64) -> Option<Arc<Pic>> {
        let want = (seconds * 1e7) as i64;
        let back = self.now.as_ref().is_some_and(|f| want < f.0);
        let near = self.next.as_ref().or(self.now.as_ref()).map_or(0, |f| f.0);
        if back || (!self.over && want - near > 20_000_000) {
            let end = self.s.seconds.map_or(seconds, |d| (d - 0.1).max(0.0));
            if self.s.seek(seconds.clamp(0.0, end.max(0.0))).is_ok() {
                (self.now, self.next, self.over) = (None, None, false);
            }
        }
        loop {
            if self.next.is_none() && !self.over {
                self.next = self.read();
                self.over = self.next.is_none();
            }
            match self.next.take_if(|f| f.0 <= want) {
                Some(f) => self.now = Some(f),
                None => break,
            }
        }
        self.now.as_ref().map(|f| f.1.clone())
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
mod tests {
    use super::*;

    /// Two pieces of a second in chunks of 1024 frames with rounded-down timestamps; the frames
    /// made, each chunk landing right after the one before.
    fn paced(speed: f64) -> i64 {
        let mut pace = Pace::new(speed);
        let mut made = 0;
        for piece in 0..2 {
            for from in (0..48_000i64).step_by(1024) {
                let n = (48_000 - from).min(1024);
                let at = piece * 10_000_000 + from * 10_000_000 / 48_000;
                let (f, at) = pace.push(vec![0.5; n as usize * 2], at);
                assert_eq!((at as f64 * 48_000.0 / 1e7) as i64, made, "x{speed}");
                made += (f.len() / 2) as i64;
            }
        }
        made
    }

    #[test]
    fn sped_up_sound_is_as_long_as_the_picture() {
        for speed in [0.5, 1.0, 1.5, 2.0, 4.0] {
            let want = 96_000.0 / speed;
            assert!((paced(speed) as f64 - want).abs() <= 2.0, "x{speed}");
        }
    }

    #[test]
    fn a_faster_video_keeps_its_frame_rate() {
        for speed in [1.25, 1.5, 2.0] {
            let at = |i: i64| ((i * 10_000_000 / 30) as f64 / speed) as i64;
            let mut kept: Vec<i64> = (0..300).map(|i| slot(at(i), 30)).collect();
            kept.dedup();
            let all: Vec<i64> = (0..=kept[kept.len() - 1]).collect();
            assert_eq!(kept, all, "x{speed}");
        }
    }

    #[test]
    fn trembling_timestamps_lose_no_frames() {
        let at = |i: i64| i * 10_000_000 / 60 + [0, 60_000, -60_000][i as usize % 3];
        assert!((0..300).all(|i| slot(at(i), 60) == i));
    }

    #[test]
    fn a_gif_stays_under_its_limit() {
        let path = std::env::temp_dir().join(format!("snapling-cap-{}.gif", std::process::id()));
        let mut seed = 1u32;
        let mut noise = || -> Vec<u8> {
            let next = |_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            };
            (0..64 * 64 * 4).map(next).collect()
        };
        for (room, least) in [(20_000, 2), (1, 1)] {
            let mut gif = CappedGif::new(&path, (64, 64), room).unwrap();
            let mut n = 0;
            while gif.push(&noise(), 66).unwrap() {
                n += 1;
            }
            let len = gif.len;
            gif.finish().unwrap();
            let bytes = std::fs::read(&path).unwrap();
            assert!(n >= least && bytes.len() as u64 == len + 1);
            assert_eq!(bytes.last(), Some(&0x3B));
            assert!(n == 1 || bytes.len() as u64 <= room);
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_gap_moves_the_sound() {
        let mut pace = Pace::new(2.0);
        pace.push(vec![0.5; 960], 0);
        let (_, at) = pace.push(vec![0.5; 960], 20_000_000);
        assert_eq!(at / 10_000, 1000);
    }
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
        let mp4 = crate::shrink::compress(src, &dir.join("snapling-export.mp4"), 2).unwrap();
        println!("compress: {mp4:?} in {} ms", t0.elapsed().as_millis());
        let t0 = Instant::now();
        let gif = to_gif(src, &dir.join("snapling-export.gif"), 10).unwrap();
        println!("gif: {gif:?} in {} ms", t0.elapsed().as_millis());
    }

    /// `SNAP_EXPORT_IN=<mp4> cargo test --release -p snapling-win cut_live -- --ignored
    /// --nocapture`: seconds 1-4 and 8-12 at speed 1, 1.5 and 2 into the temp folder.
    #[test]
    #[ignore]
    fn cut_live() {
        let src = std::env::var("SNAP_EXPORT_IN").expect("SNAP_EXPORT_IN=<mp4>");
        let dir = std::env::temp_dir();
        for speed in [1.0, 1.5, 2.0] {
            let t0 = Instant::now();
            let dst = dir.join(format!("snapling-cut-{speed}.mp4"));
            let (_, bytes) = cut(
                Path::new(&src),
                &dst,
                &[(1.0, 4.0), (8.0, 12.0)],
                speed,
                None,
                &[],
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
