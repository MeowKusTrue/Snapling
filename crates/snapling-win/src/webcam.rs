//! The webcam picture in a corner of MP4 recordings: a thread reads the camera through Media
//! Foundation and keeps only the newest frame. The camera runs only while a recording uses it.

use crate::gpu_rec::Dest;
use crate::record::{MediaGuard, Mp4, Mp4Cfg, start_media};
use std::cell::Cell;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer, IMFActivate, IMFMediaBuffer, IMFMediaSource, IMFMediaType, IMFSourceReader,
    MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, MF_MT_DEFAULT_STRIDE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED, MF_SOURCE_READERF_ENDOFSTREAM,
    MF_SOURCE_READERF_ERROR, MFCreateAttributes, MFCreateMediaType,
    MFCreateSourceReaderFromMediaSource, MFEnumDeviceSources, MFMediaType_Video,
    MFVideoFormat_RGB32,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::core::{GUID, Interface, PWSTR};

/// Enough for the circle over a recording.
pub(crate) const SMALL: (u32, u32) = (640, 360);
/// For a camera file of its own.
pub(crate) const LARGE: (u32, u32) = (1280, 720);

static DEVICE: Mutex<String> = Mutex::new(String::new());

/// The camera of `[webcam] device`; empty means the first one.
pub fn set_device(link: &str) {
    if let Ok(mut d) = DEVICE.lock() {
        *d = link.to_string();
    }
}

pub(crate) fn device() -> String {
    DEVICE.lock().map(|d| d.clone()).unwrap_or_default()
}

pub(crate) struct Frame {
    pub(crate) w: u32,
    pub(crate) h: u32,
    /// Top-down BGRA, rows of `w * 4` bytes.
    pub(crate) bgra: Vec<u8>,
}

/// MF media sources are free-threaded, so the handle may move to the stopping thread.
struct FreeSource(IMFMediaSource);
unsafe impl Send for FreeSource {}

struct Shared {
    frame: Mutex<Option<Frame>>,
    count: AtomicU64,
    stop: AtomicBool,
    source: Mutex<Option<FreeSource>>,
}

pub(crate) struct Webcam {
    shared: Arc<Shared>,
    join: Option<JoinHandle<()>>,
    /// Set when the camera does not give the wanted size and another size is used.
    pub(crate) note: Option<String>,
}

fn err(e: windows::core::Error) -> String {
    e.to_string()
}

fn text(a: &IMFActivate, key: &GUID) -> Option<String> {
    let (mut p, mut n) = (PWSTR::null(), 0);
    unsafe {
        a.GetAllocatedString(key, &mut p, &mut n).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const c_void));
        s
    }
}

fn sources() -> windows::core::Result<Vec<IMFActivate>> {
    unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.ok_or_else(windows::core::Error::empty)?;
        attrs.SetGUID(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        )?;
        let (mut list, mut n) = (std::ptr::null_mut(), 0u32);
        MFEnumDeviceSources(&attrs, &mut list, &mut n)?;
        let found = (0..n as usize)
            .filter_map(|i| (*list.add(i)).take())
            .collect();
        CoTaskMemFree(Some(list as *const c_void));
        Ok(found)
    }
}

/// Cameras as (friendly name, symbolic link). Runs on its own thread: the caller's COM mode stays.
pub fn cameras() -> Vec<(String, String)> {
    std::thread::spawn(|| {
        if start_media().is_err() {
            return Vec::new();
        }
        let _media = MediaGuard;
        sources()
            .map(|list| {
                list.iter()
                    .filter_map(|a| {
                        Some((
                            text(a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)?,
                            text(a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK)?,
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default()
    })
    .join()
    .unwrap_or_default()
}

struct Shut(IMFMediaSource);

impl Drop for Shut {
    fn drop(&mut self) {
        let _ = unsafe { self.0.Shutdown() };
    }
}

struct Open {
    reader: IMFSourceReader,
    stream: u32,
    exact: bool,
    source: Shut,
}

fn open(link: &str, size: (u32, u32)) -> Result<Open, String> {
    unsafe {
        let list = sources().map_err(err)?;
        let act = if link.is_empty() {
            list.first()
        } else {
            list.iter().find(|a| {
                text(a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK)
                    .is_some_and(|l| l == link)
            })
        }
        .ok_or(if link.is_empty() {
            "no camera"
        } else {
            "the chosen camera is not found"
        })?;
        let source = Shut(act.ActivateObject().map_err(err)?);
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1).map_err(err)?;
        let attrs = attrs.ok_or("MFCreateAttributes")?;
        attrs
            .SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)
            .map_err(err)?;
        let reader = MFCreateSourceReaderFromMediaSource(&source.0, &attrs).map_err(err)?;
        let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        let near = (0..)
            .map_while(|i| reader.GetNativeMediaType(stream, i).ok())
            .filter_map(|t| t.GetUINT64(&MF_MT_FRAME_SIZE).ok())
            .map(|s| ((s >> 32) as u32, s as u32))
            .min_by_key(|&(w, h)| (i64::from(w * h) - i64::from(size.0 * size.1)).abs());
        let tries = [
            (Some(size), true),
            (Some(size), false),
            (near, true),
            (None, false),
        ];
        for (i, (size, rate)) in tries.into_iter().enumerate() {
            let want = MFCreateMediaType().map_err(err)?;
            want.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(err)?;
            want.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
                .map_err(err)?;
            if let Some((w, h)) = size {
                want.SetUINT64(&MF_MT_FRAME_SIZE, (u64::from(w) << 32) | u64::from(h))
                    .map_err(err)?;
            }
            if rate {
                want.SetUINT64(&MF_MT_FRAME_RATE, (30 << 32) | 1)
                    .map_err(err)?;
            }
            if reader.SetCurrentMediaType(stream, None, &want).is_ok() {
                return Ok(Open {
                    reader,
                    stream,
                    exact: i < 2,
                    source,
                });
            }
        }
        Err("the camera gives no RGB32".into())
    }
}

fn layout(t: &IMFMediaType) -> (u32, u32, i32) {
    let size = unsafe { t.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(0);
    let (w, h) = ((size >> 32) as u32, size as u32);
    let stride = unsafe { t.GetUINT32(&MF_MT_DEFAULT_STRIDE) }.map_or(w as i32 * 4, |v| v as i32);
    (w, h, stride)
}

/// Copies the picture top-down into `f`; the signed pitch of `IMF2DBuffer` says where the top is.
fn fill(f: &mut Frame, buffer: &IMFMediaBuffer, (w, h, stride): (u32, u32, i32)) -> bool {
    if w == 0 || h == 0 {
        return false;
    }
    let (wu, hu) = (w as usize, h as usize);
    f.bgra.clear();
    unsafe {
        if let Ok(b2) = buffer.cast::<IMF2DBuffer>() {
            let (mut p, mut pitch) = (std::ptr::null_mut(), 0i32);
            if b2.Lock2D(&mut p, &mut pitch).is_ok() {
                for y in 0..hu {
                    let row = p.offset(y as isize * pitch as isize);
                    f.bgra
                        .extend_from_slice(std::slice::from_raw_parts(row, wu * 4));
                }
                let _ = b2.Unlock2D();
                (f.w, f.h) = (w, h);
                return true;
            }
        }
        let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
        if buffer.Lock(&mut p, None, Some(&mut len)).is_err() {
            return false;
        }
        let data = std::slice::from_raw_parts(p, len as usize);
        let pitch = match stride.unsigned_abs() as usize {
            0 => wu * 4,
            p => p,
        };
        let ok = (0..hu).all(|y| {
            let at = if stride < 0 { hu - 1 - y } else { y } * pitch;
            data.get(at..at + wu * 4)
                .map(|r| f.bgra.extend_from_slice(r))
                .is_some()
        });
        let _ = buffer.Unlock();
        (f.w, f.h) = if ok { (w, h) } else { (0, 0) };
        ok
    }
}

fn pump(cam: &Open, shared: &Shared) {
    unsafe {
        let mut lay = cam
            .reader
            .GetCurrentMediaType(cam.stream)
            .map_or((0, 0, 0), |t| layout(&t));
        while !shared.stop.load(Ordering::Relaxed) {
            let (mut flags, mut sample) = (0u32, None);
            let read = cam.reader.ReadSample(
                cam.stream,
                0,
                None,
                Some(&mut flags),
                None,
                Some(&mut sample),
            );
            if read.is_err()
                || flags & (MF_SOURCE_READERF_ERROR.0 | MF_SOURCE_READERF_ENDOFSTREAM.0) as u32 != 0
            {
                break;
            }
            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0
                && let Ok(t) = cam.reader.GetCurrentMediaType(cam.stream)
            {
                lay = layout(&t);
            }
            let Some(buffer) = sample.and_then(|s| s.ConvertToContiguousBuffer().ok()) else {
                continue;
            };
            if let Ok(mut g) = shared.frame.lock() {
                let f = g.get_or_insert_with(|| Frame {
                    w: 0,
                    h: 0,
                    bgra: Vec::new(),
                });
                if fill(f, &buffer, lay) {
                    shared.count.fetch_add(1, Ordering::Release);
                }
            }
        }
    }
}

fn run(link: &str, size: (u32, u32), shared: &Shared, ready: &Sender<Result<bool, String>>) {
    if let Err(e) = start_media() {
        let _ = ready.send(Err(e));
        return;
    }
    let _media = MediaGuard;
    match open(link, size) {
        Ok(cam) => {
            if let Ok(mut s) = shared.source.lock() {
                *s = Some(FreeSource(cam.source.0.clone()));
            }
            let _ = ready.send(Ok(cam.exact));
            pump(&cam, shared);
            if let Ok(mut s) = shared.source.lock() {
                *s = None;
            }
        }
        Err(e) => {
            let _ = ready.send(Err(e));
        }
    }
}

impl Webcam {
    /// Opens the camera with this symbolic link; empty means the first one.
    pub(crate) fn start(link: &str, size: (u32, u32)) -> Result<Self, String> {
        let shared = Arc::new(Shared {
            frame: Mutex::new(None),
            count: AtomicU64::new(0),
            stop: AtomicBool::new(false),
            source: Mutex::new(None),
        });
        let (tx, rx) = std::sync::mpsc::channel();
        let (mine, link) = (shared.clone(), link.to_string());
        let join = std::thread::spawn(move || run(&link, size, &mine, &tx));
        let mut me = Self {
            shared,
            join: Some(join),
            note: None,
        };
        let exact = rx
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| "the camera did not open".to_string())??;
        if !exact {
            me.note = Some(format!(
                "the camera has no {}x{} mode, another size is used",
                size.0, size.1
            ));
        }
        Ok(me)
    }

    pub(crate) fn has_frame(&self) -> bool {
        self.shared.count.load(Ordering::Acquire) > 0
    }

    /// Calls `f` with the newest frame when it is not the one counted in `seen`.
    pub(crate) fn with_new(&self, seen: &Cell<u64>, f: impl FnOnce(&Frame)) {
        if let Ok(g) = self.shared.frame.lock()
            && let Some(frame) = g.as_ref()
        {
            let n = self.shared.count.load(Ordering::Acquire);
            if n != seen.get() && frame.w > 0 {
                f(frame);
                seen.set(n);
            }
        }
    }
}

/// `<name>.webcam.mp4`: the raw camera frames, no sound; made when the first frame comes. A frame
/// is written once the next one tells how long it lasted.
pub(crate) struct CamFile {
    path: PathBuf,
    /// The first picture counts from the start of the video, however late the camera woke up.
    from_start: bool,
    held: Option<(u32, u32, Vec<u8>, Duration)>,
    seen: Cell<u64>,
    mp4: Option<(Mp4, u32, u32)>,
    fps: u32,
    quality: u8,
}

impl CamFile {
    pub(crate) fn new(video: &Path, fps: u32, quality: u8, from_start: bool) -> Self {
        Self {
            path: video.with_extension("webcam.mp4"),
            from_start,
            held: None,
            seen: Cell::new(0),
            mp4: None,
            fps,
            quality,
        }
    }

    /// The newest frame of `cam`, taken `at` into the recording.
    pub(crate) fn push(&mut self, cam: &Webcam, at: Duration) -> Result<(), String> {
        let mut got = None;
        cam.with_new(&self.seen, |f| got = Some((f.w, f.h, f.bgra.clone())));
        let Some((w, h, bgra)) = got else {
            return Ok(());
        };
        let first = self.held.is_none() && self.mp4.is_none();
        let at = if first && self.from_start {
            Duration::ZERO
        } else {
            at
        };
        self.flush(at)?;
        self.held = Some((w, h, bgra, at));
        Ok(())
    }

    /// Writes the held frame as shown until `until`.
    fn flush(&mut self, until: Duration) -> Result<(), String> {
        let Some((w, h, bgra, at)) = self.held.take() else {
            return Ok(());
        };
        let span = until.saturating_sub(at).max(Duration::from_millis(1));
        let (ew, eh) = (w & !1, h & !1);
        if self.mp4.is_none() {
            let mp4 = Mp4::new(Mp4Cfg {
                dest: Dest::File(&self.path),
                width: ew,
                height: eh,
                fps: self.fps,
                quality: self.quality,
                sound: false,
                split: false,
                gpu: None,
                gop: self.fps * 2,
                bitrate: 0,
                audio_kbps: 0,
            })
            .map_err(err)?;
            self.mp4 = Some((mp4, ew, eh));
        }
        match self.mp4.as_mut() {
            Some((mp4, mw, mh)) if (*mw, *mh) == (ew, eh) => {
                mp4.push(&bgra, w, at, span).map_err(err)
            }
            _ => Ok(()),
        }
    }

    pub(crate) fn discard(self) {
        let path = self.path.clone();
        let _ = self.finish(Duration::ZERO);
        let _ = std::fs::remove_file(path);
    }

    /// `end`: the length of the recording.
    pub(crate) fn finish(mut self, end: Duration) -> Result<(), String> {
        self.flush(end)?;
        self.mp4.map_or(Ok(()), |(m, _, _)| m.finish().map_err(err))
    }
}

impl Drop for Webcam {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Ok(s) = self.shared.source.lock()
            && let Some(source) = s.as_ref()
        {
            let _ = unsafe { source.0.Shutdown() };
        }
        if let Some(j) = self.join.take() {
            let end = Instant::now() + Duration::from_secs(2);
            while !j.is_finished() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(10));
            }
            if j.is_finished() {
                let _ = j.join();
            }
        }
    }
}

#[cfg(test)]
mod live {
    use super::*;

    /// `cargo test --release -p snapling-win webcam_file_live -- --ignored --nocapture`: 2 s of
    /// 320x180 with `webcam_file`; both files are not empty, then both are removed.
    #[test]
    #[ignore]
    fn webcam_file_live() {
        use snapling_core::config::{Record, RecordFormat};
        let path = std::env::temp_dir().join("snapling-webcam-file-live.mp4");
        let side = path.with_extension("webcam.mp4");
        let _rm = crate::Rm(vec![path.clone(), side.clone()]);
        let rec = Record {
            format: RecordFormat::Mp4,
            system_audio: false,
            mic: false,
            webcam: true,
            webcam_file: true,
            ..Record::default()
        };
        let area = snapling_core::selection::Rect {
            left: 0,
            top: 0,
            width: 320,
            height: 180,
        };
        let run = crate::record::Recording::start(area, rec, path.clone(), 0);
        std::thread::sleep(Duration::from_secs(2));
        run.stop();
        let done = run.join().unwrap();
        let (a, b) = (
            std::fs::metadata(&path).unwrap().len(),
            std::fs::metadata(&side).unwrap().len(),
        );
        assert!(a > 0 && b > 0, "empty file: {a} {b}");
        println!(
            "main {a} bytes, camera {b} bytes, errors {:?}",
            done.sound_errors
        );
    }

    /// `cargo test --release -p snapling-win webcam_live -- --ignored --nocapture`: lists the
    /// cameras, reads the first for 2 s and keeps its last frame as a PNG in the temp folder
    /// (not deleted).
    #[test]
    #[ignore]
    fn webcam_live() {
        let list = cameras();
        println!("cameras: {list:?}");
        let Some((_, link)) = list.first() else {
            return;
        };
        let cam = Webcam::start(link, SMALL).expect("start");
        std::thread::sleep(Duration::from_secs(2));
        let frame = cam.shared.frame.lock().unwrap().take();
        println!(
            "frames {}, size {:?}, wider than tall {:?}, no mirroring in webcam.rs",
            cam.shared.count.load(Ordering::Acquire),
            frame.as_ref().map(|f| (f.w, f.h)),
            frame.as_ref().map(|f| f.w > f.h)
        );
        if let Some(f) = frame {
            let png = snapling_core::storage::encode_png(&f.bgra, f.w, f.h).unwrap();
            let path = std::env::temp_dir().join("snapling-webcam-live.png");
            std::fs::write(&path, &png).unwrap();
            println!("png {} bytes: {}", png.len(), path.display());
        }
    }
}
