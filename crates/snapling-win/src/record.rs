//! Recording an area of the screen on a thread of its own: GIF through `core::record`, MP4
//! through Media Foundation, which ships with Windows. Long shots live here too: they scroll
//! the window under the area with the wheel and stitch what passes.

use crate::audio::{self, Mixer};
use crate::gpu_rec::{self, Dest};
use crate::{Image, grab};
use snapling_core::config::{Record, RecordFormat};
use snapling_core::i18n::t;
use snapling_core::record::{Added, GifWriter, Stitcher};
use snapling_core::selection::Rect;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{LPARAM, POINT, WPARAM};
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonQuality,
    CODECAPI_AVEncCommonQualityVsSpeed, CODECAPI_AVEncCommonRateControlMode,
    CODECAPI_AVEncMPVGOPSize, CODECAPI_AVEncNumWorkerThreads, CODECAPI_AVLowLatencyMode,
    IMFDXGIDeviceManager, IMFMediaType, IMFSample, IMFSinkWriter, IMFSinkWriterEx, MF_API_VERSION,
    MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AVG_BITRATE,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
    MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
    MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_YUV_MATRIX, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
    MF_SDK_VERSION, MF_SINK_WRITER_D3D_MANAGER, MF_SINK_WRITER_DISABLE_THROTTLING,
    MF_TRANSCODE_CONTAINERTYPE, MFAudioFormat_AAC, MFAudioFormat_PCM, MFCreateAttributes,
    MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL,
    MFMediaType_Audio, MFMediaType_Video, MFNominalRange_16_235, MFSTARTUP_LITE, MFShutdown,
    MFStartup, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_HARDWARE_URL_Attribute,
    MFT_FRIENDLY_NAME_Attribute, MFTranscodeContainerType_FMPEG4, MFVideoFormat_H264,
    MFVideoFormat_NV12, MFVideoFormat_RGB32, MFVideoInterlace_Progressive,
    MFVideoTransferMatrix_BT709, eAVEncCommonRateControlMode_Quality,
    eAVEncCommonRateControlMode_UnconstrainedVBR, eAVEncH264VProfile_High,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::Power::{
    ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput,
    VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, PostThreadMessageW, SetCursorPos, WM_APP,
};
use windows::core::{HSTRING, Interface, PCWSTR};

/// Sent to the tray thread when a recording or a long shot has something to hand over.
pub const WM_JOB_DONE: u32 = WM_APP + 21;

/// Identifies the calling thread for [`Recording::start`] and [`long_shot`].
pub fn this_thread() -> u32 {
    unsafe { GetCurrentThreadId() }
}

pub fn wake(thread: u32) {
    let _ = unsafe { PostThreadMessageW(thread, WM_JOB_DONE, WPARAM(0), LPARAM(0)) };
}

const MF_VERSION: u32 = (MF_SDK_VERSION << 16) | MF_API_VERSION;

pub(crate) struct Mp4 {
    writer: IMFSinkWriter,
    stream: u32,
    width: u32,
    height: u32,
    /// The sound track, when there is one.
    sound: Option<u32>,
    /// Extra tracks: speakers alone, microphone alone.
    split: Option<(u32, u32)>,
    /// Sound frames written so far.
    heard: u64,
}

/// 16-bit PCM in, or AAC out at `kbps` (0 is 192).
pub(crate) fn audio_type(aac: bool, kbps: u32) -> windows::core::Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        let sub = if aac {
            MFAudioFormat_AAC
        } else {
            MFAudioFormat_PCM
        };
        t.SetGUID(&MF_MT_SUBTYPE, &sub)?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, audio::RATE)?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, audio::CHANNELS)?;
        let bytes = if aac {
            match kbps {
                1..=96 => 12_000,
                97..=128 => 16_000,
                129..=160 => 20_000,
                _ => 24_000,
            }
        } else {
            audio::RATE * audio::CHANNELS * 2
        };
        t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes)?;
        if !aac {
            t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, audio::CHANNELS * 2)?;
        }
        Ok(t)
    }
}

pub(crate) fn video_type(
    subtype: &windows::core::GUID,
    w: u32,
    h: u32,
    fps: u32,
) -> windows::core::Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, (u64::from(w) << 32) | u64::from(h))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, (u64::from(fps) << 32) | 1)?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1 << 32) | 1)?;
        Ok(t)
    }
}

pub(crate) struct Mp4Cfg<'a> {
    pub dest: Dest<'a>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub quality: u8,
    pub sound: bool,
    /// With `sound`: also speakers and microphone on tracks of their own.
    pub split: bool,
    pub gpu: Option<(&'a IMFDXGIDeviceManager, bool)>,
    pub gop: u32,
    /// Video bits per second; 0 picks one from `quality`.
    pub bitrate: u32,
    pub audio_kbps: u32,
}

/// How a file made without haste spends its bits.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rate {
    /// The encoder's own way: steady, right for what is encoded as it happens.
    Live,
    /// The same quality everywhere, 1 to 100, however many bits it takes.
    Even(u32),
    /// `bitrate` on average, more where there is motion.
    Average,
}

/// Bits per pixel per frame: 0.1, 0.2, 0.4.
pub(crate) fn auto_bitrate(width: u32, height: u32, fps: u32, quality: u8) -> u32 {
    let busy = u64::from(fps.min(60) + fps.saturating_sub(60) / 2);
    let pixels = u64::from(width) * u64::from(height) * busy;
    ((pixels << quality.min(2)) / 10).clamp(500_000, 80_000_000) as u32
}

impl Mp4 {
    /// H.264 takes even sizes only; the caller crops to `width`×`height`. With `gpu` the input
    /// is NV12 in video memory and `hw` lets the card encode it.
    pub(crate) fn new(c: Mp4Cfg) -> windows::core::Result<Self> {
        Self::open(c, false)
    }

    /// [`Mp4::new`] for a copy made in peace: the best the software encoder can do.
    pub(crate) fn slow(c: Mp4Cfg, rate: Rate) -> windows::core::Result<Self> {
        Self::build(c, false, rate)
    }

    /// [`Mp4::new`]; without `gpu`, `card` lets a file export use the hardware encoder.
    pub(crate) fn open(c: Mp4Cfg, card: bool) -> windows::core::Result<Self> {
        Self::build(c, card, Rate::Live)
    }

    fn build(c: Mp4Cfg, card: bool, rate: Rate) -> windows::core::Result<Self> {
        let Mp4Cfg {
            dest,
            width,
            height,
            fps,
            quality,
            sound,
            split,
            gpu,
            gop,
            bitrate,
            audio_kbps,
        } = c;
        unsafe {
            // Fragmented MP4: what is written stays playable if Snapling or Windows goes down.
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 5)?;
            let attrs = attrs.ok_or_else(windows::core::Error::empty)?;
            attrs.SetGUID(
                &MF_TRANSCODE_CONTAINERTYPE,
                &MFTranscodeContainerType_FMPEG4,
            )?;
            if let Some((manager, hw)) = gpu {
                attrs.SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, manager)?;
                attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, u32::from(hw))?;
                attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
            } else if card {
                attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
                attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 0)?;
            }
            let writer = match dest {
                Dest::File(path) => MFCreateSinkWriterFromURL(&HSTRING::from(path), None, &attrs)?,
                Dest::Stream(stream) => MFCreateSinkWriterFromURL(PCWSTR::null(), stream, &attrs)?,
            };
            let out = video_type(&MFVideoFormat_H264, width, height, fps)?;
            let auto = auto_bitrate(width, height, fps, quality);
            out.SetUINT32(&MF_MT_AVG_BITRATE, if bitrate > 0 { bitrate } else { auto })?;
            if rate != Rate::Live {
                out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            }
            let stream = writer.AddStream(&out)?;
            let mut params = None;
            let input = if gpu.is_some() {
                let input = video_type(&MFVideoFormat_NV12, width, height, fps)?;
                input.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
                input.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
                let mut p = None;
                MFCreateAttributes(&mut p, 2)?;
                if let Some(p) = &p {
                    p.SetUINT32(
                        &CODECAPI_AVEncMPVGOPSize,
                        if gop > 0 { gop } else { fps * 2 },
                    )?;
                    p.SetUINT32(&CODECAPI_AVLowLatencyMode, 1)?;
                }
                params = p;
                input
            } else {
                let input = video_type(&MFVideoFormat_RGB32, width, height, fps)?;
                input.SetUINT32(&MF_MT_DEFAULT_STRIDE, width * 4)?;
                let mut p = None;
                MFCreateAttributes(&mut p, 6)?;
                if let Some(a) = &p {
                    if gop > 0 {
                        a.SetUINT32(&CODECAPI_AVEncMPVGOPSize, gop)?;
                    }
                    if rate != Rate::Live {
                        a.SetUINT32(&CODECAPI_AVEncCommonQualityVsSpeed, 80)?;
                        // With a thread for every core it holds a third more frames in memory
                        // and is no faster.
                        a.SetUINT32(&CODECAPI_AVEncNumWorkerThreads, 8)?;
                    }
                    let mode = &CODECAPI_AVEncCommonRateControlMode;
                    match rate {
                        Rate::Live => {}
                        Rate::Even(q) => {
                            a.SetUINT32(mode, eAVEncCommonRateControlMode_Quality.0 as u32)?;
                            a.SetUINT32(&CODECAPI_AVEncCommonQuality, q)?;
                        }
                        Rate::Average => {
                            let vbr = eAVEncCommonRateControlMode_UnconstrainedVBR;
                            a.SetUINT32(mode, vbr.0 as u32)?;
                            a.SetUINT32(&CODECAPI_AVEncCommonMeanBitRate, bitrate)?;
                        }
                    }
                    if gop > 0 || rate != Rate::Live {
                        params = p;
                    }
                }
                input
            };
            writer.SetInputMediaType(stream, &input, params.as_ref())?;
            let add = || -> windows::core::Result<u32> {
                let track = writer.AddStream(&audio_type(true, audio_kbps)?)?;
                writer.SetInputMediaType(track, &audio_type(false, 0)?, None)?;
                Ok(track)
            };
            let sound_track = if sound { Some(add()?) } else { None };
            let split = if sound && split {
                Some((add()?, add()?))
            } else {
                None
            };
            let sound = sound_track;
            writer.BeginWriting()?;
            Ok(Self {
                writer,
                stream,
                width,
                height,
                sound,
                split,
                heard: 0,
            })
        }
    }

    /// One frame of `src_width` wide BGRA, taken `at` into the recording, shown for `span`.
    pub(crate) fn push(
        &mut self,
        bgra: &[u8],
        src_width: u32,
        at: Duration,
        span: Duration,
    ) -> windows::core::Result<()> {
        let row = self.width as usize * 4;
        let len = row * self.height as usize;
        unsafe {
            let buffer = MFCreateMemoryBuffer(len as u32)?;
            let mut data = std::ptr::null_mut();
            buffer.Lock(&mut data, None, None)?;
            let dst = std::slice::from_raw_parts_mut(data, len);
            let stride = src_width as usize * 4;
            for (d, s) in dst.chunks_exact_mut(row).zip(bgra.chunks_exact(stride)) {
                d.copy_from_slice(&s[..row]);
            }
            buffer.Unlock()?;
            buffer.SetCurrentLength(len as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime((at.as_nanos() / 100) as i64)?;
            sample.SetSampleDuration((span.as_nanos() / 100) as i64)?;
            self.writer.WriteSample(self.stream, &sample)
        }
    }

    /// A sample made on the card, taken `at` into the recording (100 ns), shown for `span`.
    pub(crate) fn push_sample(
        &mut self,
        sample: &IMFSample,
        at: i64,
        span: i64,
    ) -> windows::core::Result<()> {
        unsafe {
            sample.SetSampleTime(at)?;
            sample.SetSampleDuration(span)?;
            self.writer.WriteSample(self.stream, sample)
        }
    }

    /// Name of the H.264 encoder the writer picked and whether it runs on the card.
    pub(crate) fn encoder(&self) -> (String, bool) {
        let Ok(ex) = self.writer.cast::<IMFSinkWriterEx>() else {
            return (String::new(), false);
        };
        let (mut hw, mut name) = (false, None);
        for i in 0.. {
            let mut category = windows::core::GUID::default();
            let mut mft = None;
            if unsafe { ex.GetTransformForStream(self.stream, i, Some(&mut category), &mut mft) }
                .is_err()
            {
                break;
            }
            if category == MFT_CATEGORY_VIDEO_ENCODER {
                let attrs = mft.and_then(|m| unsafe { m.GetAttributes() }.ok());
                hw = attrs.as_ref().is_some_and(|a| {
                    unsafe { a.GetStringLength(&MFT_ENUM_HARDWARE_URL_Attribute) }.is_ok()
                });
                name = attrs.and_then(|a| unsafe {
                    let mut raw = windows::core::PWSTR::null();
                    a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut raw, &mut 0)
                        .ok()?;
                    let name = raw.to_string().ok();
                    CoTaskMemFree(Some(raw.0.cast_const().cast()));
                    name
                });
                break;
            }
        }
        (
            name.unwrap_or_else(|| (if hw { "hardware" } else { "software" }).into()),
            hw,
        )
    }

    /// Interleaved float sound, right after what was written before.
    pub(crate) fn push_sound(&mut self, samples: &[f32]) -> windows::core::Result<()> {
        let Some(track) = self.sound else {
            return Ok(());
        };
        let frames = (samples.len() / audio::CHANNELS as usize) as u64;
        self.write_track(track, samples, frames)?;
        self.heard += frames;
        Ok(())
    }

    /// Sound that belongs at `at` (100 ns): silence up to there in blocks of a second, and what
    /// overlaps the sound already written is dropped.
    pub(crate) fn sound_at(&mut self, samples: &[f32], at: i64) -> windows::core::Result<()> {
        if self.sound.is_none() {
            return Ok(());
        }
        let channels = audio::CHANNELS as usize;
        let want = (at.max(0) as f64 * f64::from(audio::RATE) / 1e7) as u64;
        while self.heard < want {
            let n = (want - self.heard).min(u64::from(audio::RATE)) as usize;
            self.push_sound(&vec![0.0; n * channels])?;
        }
        let skip = (self.heard - want) as usize * channels;
        self.push_sound(samples.get(skip..).unwrap_or_default())
    }

    /// Mix, speakers and microphone of the same stretch, on tracks 1 to 3.
    fn push_split(&mut self, mix: (Vec<f32>, Vec<f32>, Vec<f32>)) -> windows::core::Result<()> {
        let (Some(a), Some((b, c))) = (self.sound, self.split) else {
            return Ok(());
        };
        let frames = (mix.0.len() / audio::CHANNELS as usize) as u64;
        self.write_track(a, &mix.0, frames)?;
        self.write_track(b, &mix.1, frames)?;
        self.write_track(c, &mix.2, frames)?;
        self.heard += frames;
        Ok(())
    }

    fn write_track(&self, track: u32, samples: &[f32], frames: u64) -> windows::core::Result<()> {
        if frames == 0 {
            return Ok(());
        }
        let bytes: Vec<u8> = samples
            .iter()
            .flat_map(|v| ((v * 32767.0) as i16).to_le_bytes())
            .collect();
        let at = |n: u64| (n * 10_000_000 / u64::from(audio::RATE)) as i64;
        unsafe {
            let buffer = MFCreateMemoryBuffer(bytes.len() as u32)?;
            let mut data = std::ptr::null_mut();
            buffer.Lock(&mut data, None, None)?;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(bytes.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(at(self.heard))?;
            sample.SetSampleDuration(at(self.heard + frames) - at(self.heard))?;
            self.writer.WriteSample(track, &sample)
        }
    }

    /// Brings the sound up to `active` of recording, keeping `lag` for late packets.
    pub(crate) fn catch_up(
        &mut self,
        mix: &Mixer,
        active: Duration,
        lag: Duration,
    ) -> Result<(), String> {
        if self.sound.is_none() {
            return Ok(());
        }
        let want = (active.saturating_sub(lag).as_secs_f64() * f64::from(audio::RATE)) as u64;
        // Bounded and in seconds: a jump of the clock must not become hours of silence at once.
        let second = u64::from(audio::RATE);
        let mut left = want.saturating_sub(self.heard).min(10 * second);
        while left > 0 {
            let frames = left.min(second);
            let n = frames as usize * audio::CHANNELS as usize;
            if self.split.is_some() {
                self.push_split(mix.take_split(n))
            } else {
                self.push_sound(&mix.take(n))
            }
            .map_err(|e| e.to_string())?;
            left -= frames;
        }
        Ok(())
    }

    pub(crate) fn finish(self) -> windows::core::Result<()> {
        unsafe { self.writer.Finalize() }
    }
}

enum Sink {
    Gif(GifWriter),
    Mp4(Mp4),
}

pub(crate) struct MediaGuard;

impl Drop for MediaGuard {
    fn drop(&mut self) {
        let _ = unsafe { MFShutdown() };
    }
}

pub(crate) fn start_media() -> Result<(), String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_LITE).map_err(|e| e.to_string())
    }
}

pub(crate) const GRAB_TIMEOUT: Duration = Duration::from_secs(30);

/// How a recording went: which path took it, the encoder and the frame counts.
#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub path: &'static str,
    pub encoder: String,
    pub written: u64,
    pub skipped: u64,
    pub duplicated: u64,
    /// Mean time spent per frame before it went to the encoder.
    pub frame_us: u64,
}

pub struct Finished {
    /// Why the recording ended on its own before the user stopped it.
    pub stopped: Option<String>,
    pub path: PathBuf,
    /// Sound sources that could not be opened.
    pub sound_errors: Vec<String>,
    /// The last frame, for the notification.
    pub last: Image,
    pub seconds: u32,
    pub stats: Stats,
}

/// What the tray asks of the recording thread.
#[derive(Default)]
pub(crate) struct Flags {
    pub(crate) stop: AtomicBool,
    pub(crate) paused: AtomicBool,
    done: AtomicBool,
}

/// A loop step longer than this is the computer asleep, not a slow frame or a still screen.
const ASLEEP: Duration = Duration::from_secs(5);

/// How much of `since`, the time from one loop step to the next, to leave out of the recording.
pub(crate) fn sleep_gap(since: Duration, step: Duration) -> Option<Duration> {
    (since > ASLEEP).then(|| since.saturating_sub(step))
}

/// One step of a recording loop: a sleep since the last one counts as a pause; whether it did.
pub(crate) fn skip_sleep(
    stepped: &mut Instant,
    held: &mut Duration,
    step: Duration,
    mix: &Mixer,
) -> bool {
    let now = Instant::now();
    let gap = sleep_gap(now.duration_since(*stepped), step);
    *stepped = now;
    if let Some(gap) = gap {
        *held += gap;
        mix.skip();
    }
    gap.is_some()
}

/// Keeps the computer and the display on while it lives; the state belongs to the thread.
struct Awake;

impl Awake {
    fn hold() -> Self {
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED)
        };
        Awake
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
    }
}

/// Milliseconds the computer slept through while recording; the replay does not count them.
static SLEPT: AtomicU64 = AtomicU64::new(0);

pub(crate) fn note_sleep(time: Duration) {
    SLEPT.fetch_add(time.as_millis() as u64, Ordering::Relaxed);
}

/// Sleep left out of the recording since the last call.
pub fn take_slept() -> Duration {
    Duration::from_millis(SLEPT.swap(0, Ordering::Relaxed))
}

/// The error of a recording stopped before its first frame.
pub const EMPTY: &str = "stopped before the first frame";

static FIRST_FRAME: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

pub(crate) fn mark_first_frame() {
    if let Ok(mut f) = FIRST_FRAME.lock() {
        f.get_or_insert_with(Instant::now);
    }
}

/// When the first frame of the running recording was written, once.
pub fn take_first_frame() -> Option<Instant> {
    FIRST_FRAME.lock().ok()?.take()
}

pub struct Recording {
    flags: Arc<Flags>,
    /// Stopped to throw the file away.
    discard: AtomicBool,
    thread: std::thread::JoinHandle<Result<Finished, String>>,
    pub started: Instant,
}

impl Recording {
    /// Records `area` (desktop pixels) into `path` until [`Recording::stop`] or `max_seconds`;
    /// 0 has no limit.
    pub fn start(area: Rect, rec: Record, path: PathBuf, notify: u32) -> Self {
        let flags = Arc::new(Flags::default());
        let shared = flags.clone();
        let _ = take_first_frame();
        let thread = std::thread::spawn(move || {
            let file = path.clone();
            let res = record(area, rec, path, &shared);
            if res.is_err() {
                let _ = std::fs::remove_file(snapling_core::studio::sidecar(&file));
                let _ = std::fs::remove_file(file.with_extension("webcam.mp4"));
                let _ = std::fs::remove_file(file);
            }
            shared.done.store(true, Ordering::Release);
            wake(notify);
            res
        });
        Self {
            flags,
            discard: AtomicBool::new(false),
            thread,
            started: Instant::now(),
        }
    }

    pub fn stop(&self) {
        self.flags.stop.store(true, Ordering::Relaxed);
    }

    /// Pauses or goes on; returns whether it is paused now.
    pub fn toggle_pause(&self) -> bool {
        !self.flags.paused.fetch_xor(true, Ordering::Relaxed)
    }

    /// Stops; the caller drops the file when [`Recording::discarded`] says so.
    pub fn cancel(&self) {
        self.discard.store(true, Ordering::Relaxed);
        self.stop();
    }

    pub fn discarded(&self) -> bool {
        self.discard.load(Ordering::Relaxed)
    }

    pub fn finished(&self) -> bool {
        self.flags.done.load(Ordering::Acquire) || self.thread.is_finished()
    }

    pub fn join(self) -> Result<Finished, String> {
        self.thread
            .join()
            .map_err(|_| t("запись оборвалась").to_string())?
    }
}

fn record(area: Rect, rec: Record, path: PathBuf, flags: &Flags) -> Result<Finished, String> {
    // Here and not in the GPU path: the replay buffer shares that and must let the PC sleep.
    let _awake = Awake::hold();
    let (stop, paused) = (&flags.stop, &flags.paused);
    let top = if rec.format == RecordFormat::Mp4 {
        60
    } else {
        30
    };
    let (fps, cursor) = (rec.fps.clamp(1, top), rec.cursor);
    let (w, h) = (area.width as u32, area.height as u32);
    let mp4 = rec.format == RecordFormat::Mp4;
    // Opened before the start: a device takes a moment to begin.
    let (mix, mut sound_errors) = Mixer::start(
        crate::audio::system_sound(mp4 && rec.system_audio, rec.app_audio),
        mp4 && rec.mic,
    );
    let _media = if mp4 {
        start_media()?;
        Some(MediaGuard)
    } else {
        None
    };
    let mut fallback = String::new();
    if mp4 {
        match gpu_rec::record(area, &rec, Dest::File(&path), flags, &mix, 0, false) {
            Ok(mut done) => {
                sound_errors.append(&mut done.sound_errors);
                done.sound_errors = sound_errors;
                return Ok(done);
            }
            Err(gpu_rec::Fail::Early(e)) => {
                let _ = std::fs::remove_file(&path);
                if rec.encoder == snapling_core::config::Encoder::Hardware {
                    return Err(e);
                }
                if rec.clicks
                    || rec.zoom
                    || rec.webcam
                    || rec.keys != snapling_core::config::KeysMode::Off
                {
                    eprintln!("click and key overlay is not drawn on the legacy path");
                }
                if rec.webcam || rec.webcam_file {
                    sound_errors.push("webcam: not recorded on the legacy path".into());
                }
                if rec.studio {
                    sound_errors.push(t("Студийная запись недоступна, курсор вшит в видео").into());
                }
                fallback = e;
            }
            Err(gpu_rec::Fail::Late(e)) => return Err(e),
        }
    }
    let out = snapling_core::fmp4::out_size(w, h, rec.scale);
    let mut sink = match rec.format {
        RecordFormat::Gif => Sink::Gif(GifWriter::new(&path, w, h)?),
        RecordFormat::Mp4 => {
            let made = Mp4::new(Mp4Cfg {
                dest: Dest::File(&path),
                width: out.0,
                height: out.1,
                fps,
                quality: rec.quality,
                sound: !mix.is_empty(),
                split: (rec.split_audio || rec.studio) && mix.both(),
                gpu: None,
                gop: fps * rec.keyframe_secs.min(10),
                bitrate: rec.video_mbps.min(200) * 1_000_000,
                audio_kbps: rec.audio_kbps,
            });
            Sink::Mp4(made.map_err(|e| e.to_string())?)
        }
    };
    let keys = (!mp4 && rec.keys != snapling_core::config::KeysMode::Off)
        .then(|| {
            crate::input_fx::Fx::start(&Record {
                clicks: false,
                zoom: false,
                ..rec
            })
        })
        .flatten();
    let mut key_stamp = crate::input_fx::KeyStamp::default();
    let shrink = w as f32 / snapling_core::record::gif_size(w, h).0 as f32;
    // The overlay has just closed: its last frame must not open the recording.
    std::thread::sleep(Duration::from_millis(150));
    mix.skip();
    let lag = crate::audio::LAG;
    let step = Duration::from_millis(1000 / u64::from(fps));
    let begin = Instant::now();
    let limit = (rec.max_seconds > 0).then(|| Duration::from_secs(u64::from(rec.max_seconds)));
    let mut last = None;
    let mut prev = begin;
    // Time spent paused: left out of frame lengths, the limit and the length.
    let mut held = Duration::ZERO;
    let mut last_grab = begin;
    let mut stopped = None;
    let mut fault = None;
    let (mut written, mut spent) = (0u64, Duration::ZERO);
    let mut stepped = begin;
    loop {
        let before = held;
        if skip_sleep(&mut stepped, &mut held, step, &mix) {
            prev += held - before;
            note_sleep(held - before);
            last_grab = stepped;
        }
        if stop.load(Ordering::Relaxed) || limit.is_some_and(|l| begin.elapsed() - held >= l) {
            break;
        }
        if paused.load(Ordering::Relaxed) {
            let from = Instant::now();
            if let Sink::Mp4(m) = &mut sink {
                // What is still on its way belongs before the pause.
                if let Err(e) = m.catch_up(&mix, from - begin - held, Duration::ZERO) {
                    fault = Some(e);
                    break;
                }
            }
            while paused.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(30));
                if let Some(fx) = &keys {
                    fx.clear();
                }
                mix.skip();
            }
            held += from.elapsed();
            prev += from.elapsed();
            last_grab = Instant::now();
            stepped = last_grab;
            continue;
        }
        let tick = Instant::now();
        let mut frame = match grab(area.left, area.top, area.width, area.height, cursor) {
            Ok(f) => f,
            Err(e) => {
                if last_grab.elapsed() >= GRAB_TIMEOUT {
                    stopped = Some(format!("no frames for {} s: {e}", GRAB_TIMEOUT.as_secs()));
                    break;
                }
                std::thread::sleep(step);
                continue;
            }
        };
        last_grab = tick;
        if let Some(fx) = &keys {
            key_stamp.draw(fx, &mut frame, w, h, shrink);
        }
        // From the last frame's start to this one's: the grab itself is not counted twice.
        let ms = tick.duration_since(prev).as_millis().max(1) as u32;
        // The part of a millisecond goes to the next frame.
        prev += Duration::from_millis(u64::from(ms));
        let pushed = match &mut sink {
            Sink::Gif(g) => g.push(&frame, ms),
            Sink::Mp4(m) if out != (w & !1, h & !1) => {
                let small = snapling_core::ocr::resize(&frame, w, h, out.0, out.1);
                m.push(&small, out.0, tick - begin - held, step)
                    .map_err(|e| e.to_string())
                    .and_then(|()| m.catch_up(&mix, begin.elapsed() - held, lag))
            }
            Sink::Mp4(m) => m
                .push(&frame, w, tick - begin - held, step)
                .map_err(|e| e.to_string())
                .and_then(|()| m.catch_up(&mix, begin.elapsed() - held, lag)),
        };
        if let Err(e) = pushed {
            fault = Some(e);
            break;
        }
        last = Some(frame);
        if written == 0 {
            mark_first_frame();
        }
        written += 1;
        spent += tick.elapsed();
        std::thread::sleep(step.saturating_sub(tick.elapsed()));
    }
    if last.is_none() && fault.is_none() && stopped.is_none() {
        return Err(EMPTY.to_string());
    }
    let closed = match sink {
        Sink::Gif(g) => g.finish(),
        Sink::Mp4(mut m) => {
            let sound = if fault.is_some() {
                Ok(())
            } else {
                m.catch_up(&mix, begin.elapsed() - held, Duration::ZERO)
            };
            sound.and(m.finish().map_err(|e| e.to_string()))
        }
    };
    // What was written stays: an error is the reason it stopped, fatal only with no frame.
    if let Some(e) = fault.or(closed.err()) {
        stopped.get_or_insert(e);
    }
    let bgra = last.ok_or_else(|| stopped.clone().unwrap_or_else(|| EMPTY.to_string()))?;
    sound_errors.extend(mix.errors());
    Ok(Finished {
        stopped,
        path,
        sound_errors,
        last: Image {
            x: area.left,
            y: area.top,
            width: w,
            height: h,
            bgra,
        },
        seconds: (begin.elapsed() - held).as_secs() as u32,
        stats: Stats {
            path: "legacy",
            encoder: fallback,
            written,
            frame_us: spent.as_micros() as u64 / written.max(1),
            ..Stats::default()
        },
    })
}

const WHEEL_NOTCH: i32 = 120;
/// Between looks at the page.
const LOOK: Duration = Duration::from_millis(40);
/// Nothing new for this long after the wheel: the end of the page.
const PAGE_END: Duration = Duration::from_millis(900);
const SCROLL_WAIT: Duration = Duration::from_millis(180);
/// Rows of a long shot, about 30 screens: the clipboard and most viewers give up beyond it.
const MAX_ROWS: usize = 32_000;

/// A long shot in progress, shared with its bar.
pub(crate) mod long {
    use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize};
    /// The user turns the wheel.
    pub static HAND: AtomicBool = AtomicBool::new(false);
    /// 0 goes on, 1 done, 2 cancelled.
    pub static END: AtomicU8 = AtomicU8::new(0);
    pub static ROWS: AtomicUsize = AtomicUsize::new(0);
    /// The view does not touch the page made so far.
    pub static LOST: AtomicBool = AtomicBool::new(false);
    /// The pointer left the area, so nothing is scrolled.
    pub static AWAY: AtomicBool = AtomicBool::new(false);
}

/// `notches` above zero scroll down.
fn wheel(notches: i32) {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                mouseData: (-WHEEL_NOTCH * notches) as u32,
                dwFlags: MOUSEEVENTF_WHEEL,
                ..Default::default()
            },
        },
    };
    unsafe { SendInput(&[input], size_of::<INPUT>() as i32) };
}

/// Stitches the window under `area` while it scrolls, on its own thread: by itself down to the
/// end of the page, or after the wheel of the user until «done». `None`: cancelled.
pub fn long_shot(
    area: Rect,
    notify: u32,
    done: impl FnOnce(Result<Option<Image>, String>) + Send + 'static,
) {
    reset_long(area.height as usize);
    std::thread::spawn(move || {
        let res = scroll_and_stitch(area);
        done(res);
        wake(notify);
    });
}

fn scroll_and_stitch(area: Rect) -> Result<Option<Image>, String> {
    let mut home = POINT::default();
    let _ = unsafe { GetCursorPos(&mut home) };
    let res = stitch_page(area);
    if !long::HAND.load(Ordering::Relaxed) {
        let _ = unsafe { SetCursorPos(home.x, home.y) };
    }
    res
}

/// Called before the thread starts, so that its bar never shows the last shot.
fn reset_long(rows: usize) {
    long::HAND.store(false, Ordering::Relaxed);
    long::END.store(0, Ordering::Relaxed);
    long::ROWS.store(rows, Ordering::Relaxed);
    long::LOST.store(false, Ordering::Relaxed);
    long::AWAY.store(false, Ordering::Relaxed);
}

fn stitch_page(area: Rect) -> Result<Option<Image>, String> {
    let centre = || unsafe {
        let _ = SetCursorPos(area.left + area.width / 2, area.top + area.height / 2);
    };
    let over_page = || {
        let mut p = POINT::default();
        let _ = unsafe { GetCursorPos(&mut p) };
        area.contains(snapling_core::selection::Point { x: p.x, y: p.y })
            && !crate::rec_ui::over_pill(p)
    };
    let escape = || unsafe { GetAsyncKeyState(i32::from(VK_ESCAPE.0)) } != 0;
    escape();
    centre();
    std::thread::sleep(SCROLL_WAIT);
    let shot = || grab(area.left, area.top, area.width, area.height, false);
    let mut stitched = Stitcher::new(&shot()?, area.width as u32, area.height as u32);
    // A step must leave a part of the old view on screen.
    let mut notches = (area.height / 250).clamp(1, 3);
    // When the wheel was turned, and when the page last moved after it.
    let mut turned: Option<(Instant, Option<Instant>)> = None;
    let mut was_hand = false;
    let mut seen = Instant::now();
    while stitched.rows() < MAX_ROWS {
        match long::END.load(Ordering::Relaxed) {
            0 if escape() => return Ok(None),
            0 => {}
            1 => break,
            _ => return Ok(None),
        }
        let hand = long::HAND.load(Ordering::Relaxed);
        if was_hand && !hand {
            centre();
            std::thread::sleep(LOOK);
            turned = None;
        }
        was_hand = hand;
        let away = !hand && !over_page();
        long::AWAY.store(away, Ordering::Relaxed);
        if away {
            turned = None;
            seen = Instant::now();
            std::thread::sleep(LOOK);
            continue;
        }
        if !hand && turned.is_none() {
            wheel(notches);
            turned = Some((Instant::now(), None));
        }
        std::thread::sleep(LOOK);
        // The screen may be away for a moment; what is stitched is worth the wait.
        let view = match shot() {
            Ok(v) => v,
            Err(_) if seen.elapsed() < GRAB_TIMEOUT => continue,
            Err(_) => break,
        };
        seen = Instant::now();
        let added = stitched.add(&view);
        long::ROWS.store(stitched.rows(), Ordering::Relaxed);
        if hand {
            long::LOST.store(added == Added::Lost, Ordering::Relaxed);
            continue;
        }
        let Some((at, moved)) = turned.as_mut() else {
            continue;
        };
        if matches!(added, Added::Grew(_)) {
            long::LOST.store(false, Ordering::Relaxed);
            *moved = Some(Instant::now());
        }
        match *moved {
            // Smooth scrolling goes on for a while after the wheel.
            Some(m) if m.elapsed() >= SCROLL_WAIT => turned = None,
            Some(_) => {}
            None if at.elapsed() < PAGE_END => {}
            None if added != Added::Lost => break,
            None if notches > 1 => {
                // Too far at once: back, and in small steps from here.
                wheel(-notches);
                std::thread::sleep(PAGE_END);
                notches = 1;
                turned = None;
            }
            None => {
                long::LOST.store(true, Ordering::Relaxed);
                long::HAND.store(true, Ordering::Relaxed);
            }
        }
    }
    let (bgra, width, height) = stitched.finish();
    Ok(Some(Image {
        x: area.left,
        y: area.top,
        width,
        height,
        bgra,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_long_step_is_a_sleep() {
        let step = Duration::from_millis(100);
        assert_eq!(sleep_gap(step, step), None);
        assert_eq!(sleep_gap(ASLEEP, step), None);
        let hour = Duration::from_secs(3600);
        assert_eq!(sleep_gap(hour, step), Some(hour - step));
    }

    #[test]
    fn a_disk_error_ends_the_mp4() {
        use std::os::windows::io::AsRawHandle;
        unsafe extern "system" {
            fn LockFile(h: *mut std::ffi::c_void, a: u32, b: u32, c: u32, d: u32) -> i32;
        }
        let dir = std::env::temp_dir().join(format!("snapling-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.mp4");
        let (tx, rx) = std::sync::mpsc::channel();
        let file = path.clone();
        std::thread::spawn(move || {
            start_media().unwrap();
            let (w, h) = (320u32, 240u32);
            let mut mp4 = Mp4::new(Mp4Cfg {
                dest: Dest::File(&file),
                width: w,
                height: h,
                fps: 15,
                quality: 1,
                sound: true,
                split: false,
                gpu: None,
                gop: 0,
                bitrate: 0,
                audio_kbps: 0,
            })
            .unwrap();
            // Everything past the start of the file fails, as on a full disk.
            let held = std::fs::File::open(&file).unwrap();
            let locked = unsafe { LockFile(held.as_raw_handle(), 2000, 0, 1 << 30, 0) };
            assert_ne!(locked, 0);
            let pushed = (0..150u32).try_for_each(|i| {
                let shade = |x: u32| (x.wrapping_mul(i * 7919 + 13) >> 7) as u8;
                let frame: Vec<u8> = (0..w * h * 4).map(shade).collect();
                let at = Duration::from_millis(66 * u64::from(i));
                mp4.push(&frame, w, at, Duration::from_millis(66))?;
                mp4.push_sound(&vec![0.1; 2 * 3168])
            });
            let _ = tx.send(pushed.and(mp4.finish()).is_err());
        });
        assert_eq!(rx.recv_timeout(Duration::from_secs(20)), Ok(true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mp4_frames_make_a_real_file() {
        let dir = std::env::temp_dir().join(format!("snapling-mp4-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.mp4");
        start_media().unwrap();
        let (w, h) = (320u32, 240u32);
        let mut mp4 = Mp4::new(Mp4Cfg {
            dest: Dest::File(&path),
            width: w,
            height: h,
            fps: 15,
            quality: 1,
            sound: true,
            split: false,
            gpu: None,
            gop: 0,
            bitrate: 0,
            audio_kbps: 0,
        })
        .unwrap();
        for i in 0..150u8 {
            let frame = [i.wrapping_mul(16), 80, 200, 255].repeat((w * h) as usize);
            let at = Duration::from_millis(66 * u64::from(i));
            mp4.push(&frame, w, at, Duration::from_millis(66)).unwrap();
            mp4.push_sound(&vec![0.1; 2 * 3168]).unwrap();
        }
        // Fragments reach the disk while recording, so a crash keeps them.
        std::thread::sleep(Duration::from_secs(2));
        let early = std::fs::read(&path).unwrap();
        assert!(
            early.windows(4).any(|w| w == b"moof"),
            "nothing on disk before the end"
        );
        mp4.finish().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.windows(4).any(|w| w == b"moof"), "not fragmented");
        assert_eq!(&bytes[4..8], b"ftyp");
        assert!(bytes.len() > 1000, "{}", bytes.len());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// `seconds` of video at 15 fps with speakers at 0.2 and a voice at 0.4 in every other second,
/// on tracks of their own.
#[cfg(test)]
pub(crate) fn split_sample(path: &std::path::Path, (w, h): (u32, u32), seconds: u32) {
    start_media().unwrap();
    let mut mp4 = Mp4::new(Mp4Cfg {
        dest: Dest::File(path),
        width: w,
        height: h,
        fps: 15,
        quality: 1,
        sound: true,
        split: true,
        gpu: None,
        gop: 0,
        bitrate: 0,
        audio_kbps: 0,
    })
    .unwrap();
    let step = Duration::from_secs(1) / 15;
    for i in 0..seconds * 15 {
        let shade = (40 + i % 60) as u8;
        let frame = [shade, 90, 60, 255].repeat((w * h) as usize);
        mp4.push(&frame, w, step * i, step).unwrap();
        let tone = |loud: f32, hz: f32| -> Vec<f32> {
            (0..audio::RATE / 15 * 2)
                .map(|n| {
                    let t = (i * audio::RATE / 15 + n / 2) as f32 / audio::RATE as f32;
                    (t * hz * std::f32::consts::TAU).sin() * loud
                })
                .collect()
        };
        let system = tone(0.2, 220.0);
        let mic = tone(if i / 15 % 2 == 1 { 0.4 } else { 0.0 }, 330.0);
        let both = system.iter().zip(&mic).map(|(a, b)| a + b).collect();
        mp4.push_split((both, system, mic)).unwrap();
    }
    mp4.finish().unwrap();
}

#[cfg(test)]
mod live {
    /// `SNAP_SAMPLE=<file.mp4> cargo test -p snapling-win split_sample_file -- --ignored`: a
    /// recording for the studio, with the cursor beside it.
    #[test]
    #[ignore]
    fn split_sample_file() {
        let path = std::path::PathBuf::from(std::env::var("SNAP_SAMPLE").unwrap());
        super::split_sample(&path, (1280, 720), 12);
        let mut track = String::from("snapling-cursor 1 1280 720 100\n");
        for i in 0..240u32 {
            let down = u32::from(i % 60 > 50);
            track += &format!("{} {} {} {down} 0\n", i * 50, 200 + i * 3, 150 + i);
        }
        std::fs::write(snapling_core::studio::sidecar(&path), track).unwrap();
        assert!(snapling_core::studio::Track::load(&path).is_some());
    }

    /// `cargo test -p snapling-win record_live -- --ignored --nocapture`: 2 s, a 1 s pause,
    /// 2 s more, with sound; prints where the file is.
    #[test]
    #[ignore]
    fn record_live() {
        use snapling_core::config::{Record, RecordFormat};
        let path = std::env::temp_dir().join("snapling-live.mp4");
        let rec = Record {
            format: RecordFormat::Mp4,
            mic: true,
            ..Record::default()
        };
        let area = snapling_core::selection::Rect {
            left: 0,
            top: 0,
            width: 640,
            height: 360,
        };
        let run = super::Recording::start(area, rec, path.clone(), 0);
        std::thread::sleep(std::time::Duration::from_secs(2));
        assert!(run.toggle_pause());
        std::thread::sleep(std::time::Duration::from_secs(1));
        assert!(!run.toggle_pause());
        std::thread::sleep(std::time::Duration::from_secs(2));
        run.stop();
        let done = run.join().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        println!(
            "{} s, {} bytes, mp4a {}, errors {:?}, {}",
            done.seconds,
            bytes.len(),
            bytes.windows(4).any(|w| w == b"mp4a"),
            done.sound_errors,
            path.display()
        );
    }

    /// `SNAP_AREA=l,t,w,h SNAP_OUT=<dir> [SNAP_HAND=1] cargo test -p snapling-win long_live --
    /// --ignored --nocapture`: a long shot of the window there, by itself or by a «hand» that also
    /// goes back.
    #[test]
    #[ignore]
    fn long_live() {
        use super::*;
        crate::set_dpi_aware();
        let n: Vec<i32> = std::env::var("SNAP_AREA")
            .unwrap()
            .split(',')
            .map(|v| v.trim().parse().unwrap())
            .collect();
        let area = Rect {
            left: n[0],
            top: n[1],
            width: n[2],
            height: n[3],
        };
        reset_long(area.height as usize);
        let hand = std::env::var_os("SNAP_HAND").is_some();
        if hand {
            long::HAND.store(true, Ordering::Relaxed);
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_millis(500));
                for turn in [1, 1, 1, -1, -1, 1, 1, 1, 1, 1] {
                    wheel(turn);
                    std::thread::sleep(Duration::from_millis(150));
                }
                long::END.store(1, Ordering::Relaxed);
            });
        }
        let img = scroll_and_stitch(area).unwrap().unwrap();
        let lost = long::LOST.load(Ordering::Relaxed);
        println!("{}x{}, lost {lost}", img.width, img.height);
        snapling_core::storage::save_bgra(
            &img.bgra,
            img.width,
            img.height,
            std::path::Path::new(&std::env::var_os("SNAP_OUT").unwrap()),
            std::path::Path::new(if hand {
                "long_by_hand"
            } else {
                "long_by_itself"
            }),
            snapling_core::config::Format::Png,
            90,
        )
        .unwrap();
    }

    fn area_640() -> snapling_core::selection::Rect {
        snapling_core::selection::Rect {
            left: 0,
            top: 0,
            width: 640,
            height: 360,
        }
    }

    /// `[SNAP_FORMAT=tall] [SNAP_CAM=1] cargo test --release -p snapling-win studio_live --
    /// --ignored --nocapture`: 3 s with `studio` and the cursor, with `SNAP_CAM` the camera too;
    /// checks the `.cursor` log and renders it again.
    #[test]
    #[ignore]
    fn studio_live() {
        use snapling_core::config::{Record, RecordFormat};
        use snapling_core::studio::{self, Track};
        let path = std::env::temp_dir().join("snapling-studio-live.mp4");
        let out = std::env::temp_dir().join("snapling-studio-live-out.mp4");
        let side = studio::sidecar(&path);
        let cam = path.with_extension("webcam.mp4");
        let _rm = crate::Rm(vec![path.clone(), side.clone(), out.clone(), cam.clone()]);
        let rec = Record {
            format: RecordFormat::Mp4,
            studio: true,
            webcam: std::env::var_os("SNAP_CAM").is_some(),
            cursor: true,
            mic: false,
            ..Record::default()
        };
        let run = super::Recording::start(area_640(), rec, path.clone(), 0);
        std::thread::sleep(std::time::Duration::from_secs(3));
        run.stop();
        let done = run.join().unwrap();
        let size = std::fs::metadata(&path).unwrap().len();
        assert!(size > 0, "empty mp4");
        let log = std::fs::metadata(&side).expect("no .cursor file").len();
        assert!(log > 0, "empty .cursor");
        let track = Track::load(&path).expect("cursor log without samples");
        println!(
            "{} s, mp4 {size} bytes, cursor {log} bytes, {} points, area {}x{}, errors {:?}",
            done.seconds,
            track.samples.len(),
            track.w,
            track.h,
            done.sound_errors
        );
        let seconds = crate::export::duration(&path).unwrap();
        if cam.exists() {
            let long = crate::export::duration(&cam).unwrap();
            println!("camera {long:.2} s of {seconds:.2} s");
        }
        let look = crate::studio_render::live_look();
        let segs = studio::from_clicks(&track.clicks(), seconds);
        let (made, bytes) = crate::studio_render::render(
            &crate::studio_render::Job {
                src: &path,
                join: None,
                cam: cam.exists().then_some(cam.as_path()),
                words: &[],
                track: &track,
                look: &look,
                segs: &segs,
                duration: seconds,
                ranges: &[(0.0, seconds)],
                speed: 1.0,
                mix: &snapling_core::mix::Mix::default(),
                blurs: &[],
            },
            &out,
            |_| true,
        )
        .unwrap();
        assert!(bytes > 0 && std::fs::metadata(&made).unwrap().len() > 0);
        println!("render {bytes} bytes");
    }

    /// `cargo test --release -p snapling-win hide_apps_live -- --ignored --nocapture`: with
    /// powershell.exe hidden, `rects()` covers the screen centre and so does a 2 s recording.
    #[test]
    #[ignore]
    fn hide_apps_live() {
        use snapling_core::config::{Record, RecordFormat};
        use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
        struct Off;
        impl Drop for Off {
            fn drop(&mut self) {
                crate::hide::set_apps(&[]);
            }
        }
        let _off = Off;
        let path = std::env::temp_dir().join("snapling-hide-live.mp4");
        let _rm = crate::Rm(vec![path.clone()]);
        crate::hide::set_apps(&["powershell.exe".into()]);
        let (cx, cy) = unsafe {
            (
                GetSystemMetrics(SM_CXSCREEN) / 2,
                GetSystemMetrics(SM_CYSCREEN) / 2,
            )
        };
        let rects = crate::hide::rects();
        let at_centre = rects
            .iter()
            .any(|r| (r.left..r.right()).contains(&cx) && (r.top..r.bottom()).contains(&cy));
        println!("rects {}, covers centre {at_centre}", rects.len());
        assert!(!rects.is_empty() && at_centre);
        let shot = crate::grab(0, 0, 640, 360, false).unwrap();
        let px = (180 * 640 + 320) * 4;
        println!("grab centre BGRA {:?}", &shot[px..px + 4]);
        assert_eq!(shot[px..px + 4], crate::hide::FILL);
        let rec = Record {
            format: RecordFormat::Mp4,
            mic: false,
            system_audio: false,
            ..Record::default()
        };
        let run = super::Recording::start(area_640(), rec, path.clone(), 0);
        std::thread::sleep(std::time::Duration::from_secs(2));
        run.stop();
        let done = run.join().unwrap();
        let (w, h, rgba) = crate::export::frame_at(&path, 0.5, 640).unwrap();
        let i = ((h / 2 * w + w / 2) * 4) as usize;
        let [r, g, b] = [rgba[i], rgba[i + 1], rgba[i + 2]];
        let [fb, fg, fr, _] = crate::hide::FILL;
        println!(
            "{} s, {w}x{h}, centre RGB ({r},{g},{b}), fill RGB ({fr},{fg},{fb})",
            done.seconds
        );
        let near = |a: u8, c: u8| a.abs_diff(c) <= 16;
        assert!(
            near(r, fr) && near(g, fg) && near(b, fb),
            "not the cover colour"
        );
    }

    /// `[SNAP_SPLIT=1] cargo test -p snapling-win split_audio_live -- --ignored --nocapture`: 3 s of a 128x128
    /// corner with speakers and microphone on separate tracks; prints the audio track count.
    #[test]
    #[ignore]
    fn split_audio_live() {
        use snapling_core::config::{Record, RecordFormat};
        let path = std::env::temp_dir().join("snapling-split.mp4");
        let rec = Record {
            format: RecordFormat::Mp4,
            mic: true,
            split_audio: std::env::var("SNAP_SPLIT").is_ok(),
            ..Record::default()
        };
        let area = snapling_core::selection::Rect {
            left: 0,
            top: 0,
            width: 128,
            height: 128,
        };
        let run = super::Recording::start(area, rec, path.clone(), 0);
        std::thread::sleep(std::time::Duration::from_secs(3));
        run.stop();
        let done = run.join().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let tracks = bytes.windows(4).filter(|w| *w == b"mp4a").count();
        let _ = std::fs::remove_file(&path);
        println!("audio tracks {tracks}, errors {:?}", done.sound_errors);
    }

    /// `SNAP_ZOOM_AREA=l,t,w,h cargo test --release -p snapling-win zoom_live -- --ignored
    /// --nocapture`: 6 s with auto-zoom, one synthetic click at 1 s inside the area.
    #[test]
    #[ignore]
    fn zoom_live() {
        use snapling_core::config::{Record, RecordFormat};
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEINPUT,
            SendInput,
        };
        use windows::Win32::UI::WindowsAndMessaging::SetCursorPos;
        let v: Vec<i32> = std::env::var("SNAP_ZOOM_AREA")
            .expect("SNAP_ZOOM_AREA=l,t,w,h")
            .split(',')
            .map(|s| s.trim().parse().unwrap())
            .collect();
        let area = snapling_core::selection::Rect {
            left: v[0],
            top: v[1],
            width: v[2],
            height: v[3],
        };
        let path = std::env::temp_dir().join("snapling-zoom.mp4");
        let rec = Record {
            format: RecordFormat::Mp4,
            zoom: true,
            ..Record::default()
        };
        let (cx, cy) = (v[0] + v[2] * 3 / 4, v[1] + v[3] * 3 / 4);
        unsafe { SetCursorPos(cx, cy).unwrap() };
        let run = super::Recording::start(area, rec, path.clone(), 0);
        std::thread::sleep(std::time::Duration::from_secs(1));
        let click = |flags| INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dwFlags: flags,
                    ..Default::default()
                },
            },
        };
        unsafe {
            SendInput(
                &[click(MOUSEEVENTF_LEFTDOWN), click(MOUSEEVENTF_LEFTUP)],
                size_of::<INPUT>() as i32,
            )
        };
        std::thread::sleep(std::time::Duration::from_secs(5));
        run.stop();
        let done = run.join().unwrap();
        println!("{} s, {}", done.seconds, path.display());
    }

    /// `cargo test --release -p snapling-win fmp4_gate -- --ignored --nocapture`: 5 s through
    /// `gpu_rec` with GOP = fps and one coded sequence per fragment; prints every fragment.
    #[test]
    #[ignore]
    fn fmp4_gate() {
        use crate::gpu_rec::Fail;
        use snapling_core::config::{Record, RecordFormat};
        use snapling_core::fmp4::{self, Ring};
        let path = std::env::temp_dir().join("snapling-gate.mp4");
        let fps = 60;
        let rec = Record {
            format: RecordFormat::Mp4,
            fps,
            max_seconds: 5,
            system_audio: true,
            mic: false,
            ..Record::default()
        };
        let area = snapling_core::selection::Rect {
            left: 0,
            top: 0,
            width: 1280,
            height: 720,
        };
        super::start_media().unwrap();
        let _media = super::MediaGuard;
        let (mix, _) = crate::audio::Mixer::start(crate::audio::SystemSound::All, false);
        let flags = super::Flags::default();
        if let Err(Fail::Early(e) | Fail::Late(e)) = crate::gpu_rec::record(
            area,
            &rec,
            crate::gpu_rec::Dest::File(&path),
            &flags,
            &mix,
            fps,
            false,
        ) {
            panic!("record failed: {e}");
        }
        let d = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let top = fmp4::boxes(&d, 0, d.len());
        let first = top
            .iter()
            .position(|b| &b.kind == b"moof")
            .expect("no moof in file");
        let tracks = fmp4::parse_init(&d[..top[first].start]);
        println!("init {} bytes, tracks {tracks:?}", top[first].start);
        let (mut n, mut videos, mut keys, mut tfdts) = (0, 0, 0, 0);
        for (i, b) in top.iter().enumerate().skip(first) {
            if &b.kind != b"moof" {
                if &b.kind != b"mdat" {
                    println!("other box {}", String::from_utf8_lossy(&b.kind));
                }
                continue;
            }
            let mdat = top
                .get(i + 1)
                .filter(|m| &m.kind == b"mdat")
                .map_or(0, |m| m.end - m.start);
            let inf = fmp4::info(&d[b.start..b.end], &tracks);
            println!(
                "#{n}: {} bytes, {} ms, video {}, video_key {}, tfdt {}, traf {} ids {:?}, tfhd {:x?}, trun {:x?}",
                b.end - b.start + mdat,
                inf.ms,
                inf.video,
                inf.key,
                inf.tfdt,
                inf.traf,
                inf.ids,
                inf.tfhd,
                inf.trun
            );
            n += 1;
            videos += usize::from(inf.video);
            keys += usize::from(inf.key);
            tfdts += usize::from(inf.tfdt);
        }
        let mut ring = Ring::new(60, 512 << 20);
        ring.write(0, &d, std::time::Instant::now());
        let out = std::env::temp_dir().join("snapling-gate-snapshot.mp4");
        let snap = ring.snapshot().expect("no snapshot");
        println!(
            "ring {} bytes, snapshot fragments {}",
            ring.bytes(),
            snap.frags.len()
        );
        let written = snap
            .write_to(&mut std::fs::File::create(&out).unwrap())
            .unwrap();
        println!("snapshot {written} bytes: {}", out.display());
        let t0 = std::time::Instant::now();
        let mut tail = Ring::new(2, 512 << 20);
        tail.write(0, &d[..top[first].start], t0);
        let mut ms = 0u64;
        for (i, b) in top.iter().enumerate().skip(first) {
            let Some(m) = top
                .get(i + 1)
                .filter(|m| &b.kind == b"moof" && &m.kind == b"mdat")
            else {
                continue;
            };
            ms += fmp4::info(&d[b.start..b.end], &tracks).ms;
            let at = t0 + std::time::Duration::from_millis(ms);
            tail.write(b.start as u64, &d[b.start..m.end], at);
        }
        let out = std::env::temp_dir().join("snapling-gate-tail.mp4");
        let snap = tail.snapshot().expect("no tail snapshot");
        let frags = snap.frags.len();
        let written = snap
            .write_to(&mut std::fs::File::create(&out).unwrap())
            .unwrap();
        println!("tail {frags} fragments, {written} bytes: {}", out.display());
        println!(
            "GATE {}: {n} moof, {videos} with video, {keys} with video_key, {tfdts} with tfdt",
            if keys >= 4 { "ok" } else { "FAIL" }
        );
    }

    /// `SNAP_REC_PATH=legacy|sw cargo test --release -p snapling-win record_bench -- --ignored
    /// --nocapture`: 1920x1080 at 60 fps for 10 s, no sound; prints CPU use and the stats.
    #[test]
    #[ignore]
    fn record_bench() {
        use snapling_core::config::{Record, RecordFormat};
        use windows::Win32::Foundation::FILETIME;
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        let cpu = || {
            let (mut c, mut e, mut k, mut u) = (
                FILETIME::default(),
                FILETIME::default(),
                FILETIME::default(),
                FILETIME::default(),
            );
            unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) }
                .unwrap();
            let ticks =
                |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
            ticks(k) + ticks(u)
        };
        let path = std::env::temp_dir().join("snapling-bench.mp4");
        let rec = Record {
            format: RecordFormat::Mp4,
            fps: 60,
            system_audio: false,
            mic: false,
            ..Record::default()
        };
        let area = snapling_core::selection::Rect {
            left: 0,
            top: 0,
            width: 1920,
            height: 1080,
        };
        let before = cpu();
        let run = super::Recording::start(area, rec, path.clone(), 0);
        std::thread::sleep(std::time::Duration::from_secs(10));
        run.stop();
        let done = run.join().unwrap();
        let used = (cpu() - before) as f64 / 1e7;
        let wall = f64::from(done.seconds.max(1));
        println!(
            "cpu {:.1}% of one core, {:.2}% of 16 threads, {} bytes, {} s, {:?}",
            used / wall * 100.0,
            used / wall * 100.0 / 16.0,
            std::fs::metadata(&path).map_or(0, |m| m.len()),
            done.seconds,
            done.stats
        );
    }
}
