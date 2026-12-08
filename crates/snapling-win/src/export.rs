//! A finished MP4 shrunk to a size or turned into a GIF: Media Foundation's source reader
//! decodes, the sink writer of `record` encodes. The original is never touched.

use crate::gpu_rec::Dest;
use crate::record::{MediaGuard, Mp4, Mp4Cfg, audio_type, start_media};
use snapling_core::export::{self, GIF_SECONDS};
use snapling_core::ocr::resize;
use snapling_core::record::GifWriter;
use std::path::{Path, PathBuf};
use std::time::Duration;
use windows::Win32::Media::MediaFoundation::{
    IMFMediaType, IMFSourceReader, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_PD_DURATION, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_ANY_STREAM, MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING,
    MF_SOURCE_READER_MEDIASOURCE, MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_ERROR, MFCreateAttributes, MFCreateMediaType,
    MFCreateSourceReaderFromURL, MFMediaType_Audio, MFMediaType_Video, MFVideoFormat_RGB32,
};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
};
use windows::core::HSTRING;

/// What `compress` answers when the size asked for cannot hold the video.
pub const TOO_LONG: &str = "too long";

enum Item {
    Video {
        bgra: Vec<u8>,
        w: u32,
        h: u32,
        at: i64,
        span: i64,
    },
    Sound(Vec<f32>),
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
                .unwrap_or((30 << 32) | 1);
            let fps = ((rate >> 32) as f64 / f64::from((rate as u32).max(1)))
                .round()
                .clamp(1.0, 240.0) as u32;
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
                    && audio_type(false)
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
                        .unwrap_or(10_000_000 / i64::from(self.fps));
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
        gpu: None,
        gop: 0,
        bitrate: plan.video_bps,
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
                let (px, w) = fit(bgra, w, h, (plan.width, plan.height));
                mp4.push(&px, w, nanos(at), nanos(span)).map_err(err)?;
            }
            Item::Sound(f) => mp4.push_sound(&f).map_err(err)?,
        }
    }
    mp4.finish().map_err(err)
}

/// Seconds of the video that went in when the GIF was cut short.
fn gif(src: &Path, dst: &Path, share_mb: u32) -> Result<Option<u32>, String> {
    let mut s = Source::open(src, false)?;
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
    dst.with_file_name(format!(".{}.part", name.unwrap_or_default()))
}

/// Runs `job` on a low-priority thread into `.part` and renames it to `dst` when whole; gives
/// the size of `dst`.
fn run<T>(dst: &Path, job: impl FnOnce(&Path) -> Result<T, String>) -> Result<(u64, T), String> {
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
    start_media()?;
    let _media = MediaGuard;
    let part = part_of(dst);
    let done = job(&part).and_then(|v| {
        std::fs::rename(&part, dst).map_err(|e| e.to_string())?;
        let len = std::fs::metadata(dst).map_err(|e| e.to_string())?.len();
        Ok((len, v))
    });
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done
}

/// Re-encodes `src` into `dst` to fit `share_mb`; returns the new size in bytes, or `TOO_LONG`
/// when the video cannot get that small. Blocking.
pub fn compress(src: &Path, dst: &Path, share_mb: u32) -> Result<u64, String> {
    run(dst, |p| encode(src, p, share_mb)).map(|r| r.0)
}

/// The first 30 s of `src` as a GIF of at most 640 pixels and 15 fps, stopped at `share_mb`;
/// returns its size and the seconds it was cut at. Blocking.
pub fn to_gif(src: &Path, dst: &Path, share_mb: u32) -> Result<(u64, Option<u32>), String> {
    run(dst, |p| gif(src, p, share_mb))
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
}
