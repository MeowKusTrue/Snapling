//! Sound of a recording for the studio: played through the speakers over the kept pieces, read
//! whole for speech recognition; and the little pictures of the timeline.

use crate::audio::{CHANNELS, RATE};
use crate::export::{CANCELLED, Item, Source, floats, seconds_of, seek_to, swap_rb};
use crate::record::{MediaGuard, audio_type, start_media};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioClient, IAudioClock, IAudioRenderClient,
    IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, eConsole, eRender,
};
use windows::Win32::Media::MediaFoundation::{
    IMFSourceReader, MF_MT_MAJOR_TYPE, MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READERF_ENDOFSTREAM,
    MF_SOURCE_READERF_ERROR, MFCreateSourceReaderFromURL, MFMediaType_Audio,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::core::HSTRING;

const CH: usize = CHANNELS as usize;
/// 5 ms at the edges of every piece, in frames.
const FADE: i64 = RATE as i64 / 200;
/// Longest silence made at once, in frames.
const BLOCK: i64 = RATE as i64 / 10;

fn err(e: windows::core::Error) -> String {
    e.to_string()
}

/// The first sound track of a file as 48 kHz stereo.
struct Sound {
    reader: IMFSourceReader,
    stream: u32,
    _media: MediaGuard,
}

impl Sound {
    fn open(path: &Path) -> Result<Self, String> {
        start_media()?;
        let media = MediaGuard;
        unsafe {
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), None).map_err(err)?;
            let stream = (0..16u32)
                .find(|&i| {
                    reader
                        .GetNativeMediaType(i, 0)
                        .and_then(|t| t.GetGUID(&MF_MT_MAJOR_TYPE))
                        .is_ok_and(|g| g == MFMediaType_Audio)
                })
                .ok_or("no sound")?;
            reader
                .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
                .map_err(err)?;
            reader.SetStreamSelection(stream, true).map_err(err)?;
            let want = audio_type(false, 0).map_err(err)?;
            reader
                .SetCurrentMediaType(stream, None, &want)
                .map_err(err)?;
            Ok(Self {
                reader,
                stream,
                _media: media,
            })
        }
    }

    /// The next samples and the frame they begin at; `None` at the end.
    fn next(&mut self) -> Result<Option<(Vec<f32>, i64)>, String> {
        loop {
            let (mut flags, mut at, mut sample) = (0u32, 0i64, None);
            unsafe {
                self.reader
                    .ReadSample(
                        self.stream,
                        0,
                        None,
                        Some(&mut flags),
                        Some(&mut at),
                        Some(&mut sample),
                    )
                    .map_err(err)?;
                if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                    return Err("read error".into());
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    return Ok(None);
                }
                let Some(sample) = sample else { continue };
                let buffer = sample.ConvertToContiguousBuffer().map_err(err)?;
                let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
                buffer.Lock(&mut p, None, Some(&mut len)).map_err(err)?;
                let got = floats(std::slice::from_raw_parts(p, len as usize));
                buffer.Unlock().map_err(err)?;
                return Ok(Some((got, frame_at(at as f64 / 1e7))));
            }
        }
    }
}

fn frame_at(seconds: f64) -> i64 {
    (seconds * f64::from(RATE)).round() as i64
}

/// 48 kHz stereo to 16 kHz mono in blocks: a windowed-sinc low-pass read at every third sample.
struct Thin {
    taps: Vec<f32>,
    /// Both channels summed, from the start of the next window on.
    line: Vec<f32>,
}

impl Thin {
    const HALF: usize = 47;

    fn new() -> Self {
        use std::f32::consts::PI;
        // Passes to about 6.5 kHz, silent from 8 kHz.
        const CUT: f32 = 7200.0 / RATE as f32;
        let mut taps: Vec<f32> = (0..=2 * Self::HALF)
            .map(|i| {
                let x = i as f32 - Self::HALF as f32;
                let sinc = if x == 0.0 {
                    2.0 * CUT
                } else {
                    (2.0 * PI * CUT * x).sin() / (PI * x)
                };
                sinc * (0.54 + 0.46 * (PI * x / Self::HALF as f32).cos())
            })
            .collect();
        // Halved: the two channels are summed.
        let sum = taps.iter().sum::<f32>() * 2.0;
        taps.iter_mut().for_each(|v| *v /= sum);
        Self {
            taps,
            line: vec![0.0; Self::HALF],
        }
    }

    fn push(&mut self, stereo: &[f32], out: &mut Vec<f32>) {
        self.line
            .extend(stereo.as_chunks::<2>().0.iter().map(|[l, r]| l + r));
        let mut at = 0;
        while let Some(window) = self.line.get(at..at + self.taps.len()) {
            out.push(window.iter().zip(&self.taps).map(|(v, k)| v * k).sum());
            at += 3;
        }
        self.line.drain(..at);
    }

    fn finish(mut self, out: &mut Vec<f32>) {
        self.push(&[0.0; Self::HALF * CH], out);
    }
}

/// The whole sound of `src` as 16 kHz mono, in its place in time; `progress` gets 0..1 and
/// cancels by returning false. Blocking.
pub fn speech_pcm(src: &Path, progress: impl Fn(f32) -> bool) -> Result<Vec<f32>, String> {
    let mut sound = Sound::open(src)?;
    let seconds = seconds_of(&sound.reader, src).ok_or("unknown duration")?;
    let most = frame_at(seconds) + i64::from(RATE);
    let mut thin = Thin::new();
    let mut out = Vec::with_capacity((most / 3).clamp(0, 4 * 3600 * 16_000) as usize);
    let mut seen = 0i64;
    while let Some((f, at)) = sound.next()? {
        if at >= most {
            break;
        }
        // Rounding of the timestamps is no gap.
        if at > seen + 2 {
            while seen < at {
                let n = (at - seen).min(BLOCK);
                thin.push(&vec![0.0; n as usize * CH], &mut out);
                seen += n;
            }
        }
        thin.push(&f, &mut out);
        seen += (f.len() / CH) as i64;
        if !progress((seen as f32 / most as f32).min(1.0)) {
            return Err(CANCELLED.into());
        }
    }
    thin.finish(&mut out);
    Ok(out)
}

/// `n` pictures `h` high spread evenly over `src`, RGBA: the key frame before each moment. `each`
/// gets the number, the size and the pixels, and stops by returning false. Blocking.
pub fn thumbs(
    src: &Path,
    n: usize,
    h: u32,
    mut each: impl FnMut(usize, u32, u32, Vec<u8>) -> bool,
) -> Result<(), String> {
    start_media()?;
    let _media = MediaGuard;
    let mut s = Source::open(src, false)?;
    let seconds = s.seconds.ok_or("unknown duration")?;
    let h = h.clamp(2, s.height.max(2)) & !1;
    let w = u64::from(s.width) * u64::from(h) / u64::from(s.height.max(1));
    s.scale_to((w as u32 & !1).max(2), h);
    for i in 0..n {
        if s.seek(seconds * (i as f64 + 0.5) / n as f64).is_err() {
            continue;
        }
        if let Ok(Some(Item::Video { mut bgra, w, h, .. })) = s.next() {
            swap_rb(&mut bgra);
            if !each(i, w, h, bgra) {
                break;
            }
        }
    }
    Ok(())
}

/// Reads a stream of stereo frames `speed` times faster, between frames linearly.
pub(crate) struct Stretch {
    speed: f64,
    /// Where the next frame is read, in frames of the chunk to come; -1 is `last`.
    at: f64,
    last: [f32; 2],
}

impl Stretch {
    pub(crate) fn new(speed: f64) -> Self {
        Self {
            speed,
            at: 0.0,
            last: [0.0; 2],
        }
    }

    pub(crate) fn push(&mut self, input: &[f32], out: &mut VecDeque<f32>) {
        let frames = input.as_chunks::<2>().0;
        let Some(&last) = frames.last() else { return };
        let n = frames.len() as f64;
        while self.at < n - 1.0 {
            let i = self.at.floor();
            let k = (self.at - i) as f32;
            let a = if i < 0.0 {
                self.last
            } else {
                frames[i as usize]
            };
            let b = frames[(i + 1.0) as usize];
            out.extend([a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k]);
            self.at += self.speed;
        }
        self.at -= n;
        self.last = last;
    }
}

/// Fades frame `at` of the piece `a..b` near its edges.
fn gain(at: i64, a: i64, b: i64) -> f32 {
    ((at - a).min(b - 1 - at) as f32 / FADE as f32).clamp(0.0, 1.0)
}

/// `ranges` from `from` on, in frames, touching ones as one.
fn pieces(from: f64, ranges: &[(f64, f64)]) -> VecDeque<(i64, i64)> {
    let from = frame_at(from.max(0.0));
    let mut out: VecDeque<(i64, i64)> = VecDeque::new();
    for r in ranges {
        let (a, b) = (frame_at(r.0).max(from), frame_at(r.1));
        match out.back_mut() {
            _ if a >= b => {}
            Some(l) if a <= l.1 + 1 => l.1 = l.1.max(b),
            _ => out.push_back((a, b)),
        }
    }
    out
}

/// Where playing `ranges` from `from` gets to after `seconds` of the recording; `None` past the end.
fn later(from: f64, seconds: f64, ranges: &[(f64, f64)]) -> Option<f64> {
    let mut left = frame_at(seconds);
    for (a, b) in pieces(from, ranges) {
        if left < b - a {
            return Some((a + left) as f64 / f64::from(RATE));
        }
        left -= b - a;
    }
    None
}

/// Turns the kept pieces of the sound into what the speakers get.
struct Feed {
    left: VecDeque<(i64, i64)>,
    /// The piece being read and the next frame of it.
    now: Option<(i64, i64, i64)>,
    /// Read, but it belongs later.
    kept: Option<(Vec<f32>, i64)>,
    /// No more sound in this piece.
    dry: bool,
    tone: Stretch,
    out: VecDeque<f32>,
    /// Frames taken from `out`.
    sent: u64,
    /// Frame of the output and the second of the recording it plays.
    marks: VecDeque<(u64, f64)>,
}

impl Feed {
    fn new(from: f64, speed: f64, ranges: &[(f64, f64)]) -> Self {
        Self {
            left: pieces(from, ranges),
            now: None,
            kept: None,
            dry: false,
            tone: Stretch::new(speed),
            out: VecDeque::new(),
            sent: 0,
            marks: VecDeque::new(),
        }
    }

    /// Adds a little to `out`; false when everything is in it.
    fn step(&mut self, sound: &mut Sound) -> bool {
        let Some((a, b, pos)) = self.now else {
            let Some((a, b)) = self.left.pop_front() else {
                return false;
            };
            self.kept = None;
            self.dry = seek_to(&sound.reader, a as f64 / f64::from(RATE)).is_err();
            self.now = Some((a, b, a));
            return true;
        };
        if pos >= b {
            self.now = None;
            return true;
        }
        let quiet = |upto: i64| vec![0.0; (upto - pos).min(BLOCK) as usize * CH];
        let mut chunk = if self.dry {
            quiet(b)
        } else {
            let got = match self.kept.take() {
                Some(k) => Some(k),
                None => sound.next().ok().flatten(),
            };
            match got {
                Some((f, at)) if at < b => {
                    let len = (f.len() / CH) as i64;
                    if at + len <= pos {
                        return true;
                    }
                    if at > pos + 2 {
                        self.kept = Some((f, at));
                        quiet(at)
                    } else {
                        let skip = (pos - at).max(0);
                        let end = len.min(skip + b - pos);
                        f[skip as usize * CH..end as usize * CH].to_vec()
                    }
                }
                _ => {
                    self.dry = true;
                    return true;
                }
            }
        };
        for (i, f) in chunk.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let g = gain(pos + i as i64, a, b);
            f[0] *= g;
            f[1] *= g;
        }
        let made = self.sent + (self.out.len() / CH) as u64;
        self.marks.push_back((made, pos as f64 / f64::from(RATE)));
        self.tone.push(&chunk, &mut self.out);
        self.now = Some((a, b, pos + (chunk.len() / CH) as i64));
        true
    }

    /// The second of the recording at frame `heard` of the output.
    fn second(&mut self, heard: u64) -> Option<f64> {
        while self.marks.get(1).is_some_and(|m| m.0 <= heard) {
            self.marks.pop_front();
        }
        let &(at, second) = self.marks.front()?;
        let on = heard.saturating_sub(at) as f64 / f64::from(RATE) * self.tone.speed;
        Some(second + on)
    }
}

enum Cmd {
    /// Number of the request, start, speed, pieces.
    Play(u64, f64, f64, Vec<(f64, f64)>),
    Stop,
}

struct Shared {
    /// The last request and what is heard of it.
    at: Mutex<(u64, Option<f64>)>,
    /// `f32` bits.
    volume: AtomicU32,
}

impl Shared {
    fn tell(&self, id: u64, at: Option<f64>) {
        let mut g = self.at.lock().unwrap_or_else(|e| e.into_inner());
        if g.0 == id {
            g.1 = at;
        }
    }
}

/// Plays the sound of a recording; a thread of its own does the work.
pub struct Player {
    tx: Sender<Cmd>,
    shared: Arc<Shared>,
}

impl Player {
    /// `None` when `src` has no sound.
    pub fn open(src: &Path) -> Option<Self> {
        let shared = Arc::new(Shared {
            at: Mutex::new((0, None)),
            volume: AtomicU32::new(1.0f32.to_bits()),
        });
        let (tx, rx) = channel();
        let (ready, opened) = channel();
        let (mine, src) = (shared.clone(), src.to_path_buf());
        std::thread::spawn(move || match Sound::open(&src) {
            Ok(mut sound) => {
                let _ = ready.send(true);
                run(&mut sound, &rx, &mine);
            }
            Err(_) => {
                let _ = ready.send(false);
            }
        });
        opened.recv().ok()?.then_some(Self { tx, shared })
    }

    /// Plays from second `from` of the recording over `ranges` (seconds, sorted).
    pub fn play(&self, from: f64, speed: f64, ranges: &[(f64, f64)]) {
        if pieces(from, ranges).is_empty() {
            return self.stop();
        }
        let id = self.renew(Some(from));
        let speed = if speed.is_finite() {
            speed.clamp(0.1, 16.0)
        } else {
            1.0
        };
        let _ = self.tx.send(Cmd::Play(id, from, speed, ranges.to_vec()));
    }

    pub fn stop(&self) {
        self.renew(None);
        let _ = self.tx.send(Cmd::Stop);
    }

    fn renew(&self, at: Option<f64>) -> u64 {
        let mut g = self.shared.at.lock().unwrap_or_else(|e| e.into_inner());
        *g = (g.0 + 1, at);
        g.0
    }

    /// Second of the recording heard now; `None` when nothing plays, the end was reached or there
    /// is no device to play on.
    pub fn position(&self) -> Option<f64> {
        self.shared.at.lock().unwrap_or_else(|e| e.into_inner()).1
    }

    /// 0..1.
    pub fn set_volume(&self, volume: f32) {
        let v = if volume.is_finite() { volume } else { 1.0 };
        let bits = v.clamp(0.0, 1.0).to_bits();
        self.shared.volume.store(bits, Ordering::Relaxed);
    }
}

fn run(sound: &mut Sound, rx: &Receiver<Cmd>, shared: &Shared) {
    let mut waiting = None;
    loop {
        let cmd = match waiting.take() {
            Some(c) => c,
            None => match rx.recv() {
                Ok(c) => c,
                Err(_) => return,
            },
        };
        let Cmd::Play(id, from, speed, ranges) = cmd else {
            continue;
        };
        let mut start = Some(from);
        // A lost device: the default one may be another by now.
        for _ in 0..4 {
            let Some(from) = start else { break };
            match speak(sound, id, from, speed, &ranges, rx, shared) {
                Ok(next) => {
                    waiting = next;
                    break;
                }
                Err(at) => {
                    // The picture goes on by itself meanwhile; the sound joins it where it is.
                    shared.tell(id, None);
                    let since = Instant::now();
                    match rx.recv_timeout(Duration::from_millis(200)) {
                        Ok(c) => {
                            waiting = Some(c);
                            break;
                        }
                        Err(RecvTimeoutError::Disconnected) => return,
                        Err(RecvTimeoutError::Timeout) => {}
                    }
                    start = later(at, since.elapsed().as_secs_f64() * speed, &ranges);
                }
            }
        }
        shared.tell(id, None);
    }
}

struct Device {
    client: IAudioClient,
    render: IAudioRenderClient,
    clock: IAudioClock,
    /// Frames the buffer holds, and ticks of `clock` in a second.
    size: u32,
    ticks: f64,
}

impl Device {
    fn open() -> windows::core::Result<Self> {
        unsafe {
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let client: IAudioClient = devices
                .GetDefaultAudioEndpoint(eRender, eConsole)?
                .Activate(CLSCTX_ALL, None)?;
            let format = WAVEFORMATEX {
                wFormatTag: 3, // WAVE_FORMAT_IEEE_FLOAT
                nChannels: CHANNELS as u16,
                nSamplesPerSec: RATE,
                nAvgBytesPerSec: RATE * CHANNELS * 4,
                nBlockAlign: (CHANNELS * 4) as u16,
                wBitsPerSample: 32,
                cbSize: 0,
            };
            // 80 ms of buffer, in 100 ns units.
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                800_000,
                0,
                &format,
                None,
            )?;
            let clock: IAudioClock = client.GetService()?;
            Ok(Self {
                render: client.GetService()?,
                size: client.GetBufferSize()?,
                ticks: clock.GetFrequency()?.max(1) as f64,
                clock,
                client,
            })
        }
    }

    /// Fills the free part of the buffer from `feed`; `loud` glides to `volume`.
    fn fill(&self, feed: &mut Feed, loud: &mut f32, volume: f32) -> windows::core::Result<()> {
        unsafe {
            let free = self.size.saturating_sub(self.client.GetCurrentPadding()?);
            let n = (free as usize).min(feed.out.len() / CH);
            if n == 0 {
                return Ok(());
            }
            let p = self.render.GetBuffer(n as u32)?.cast::<f32>();
            // SAFETY: GetBuffer gave room for `n` frames of stereo float.
            let room = std::slice::from_raw_parts_mut(p, n * CH);
            for (f, v) in room.iter_mut().zip(feed.out.drain(..n * CH)) {
                *loud += (volume - *loud) * 0.002;
                *f = v * *loud;
            }
            feed.sent += n as u64;
            self.render.ReleaseBuffer(n as u32, 0)
        }
    }

    /// Frames that have left the speakers.
    fn heard(&self) -> windows::core::Result<u64> {
        let mut at = 0;
        unsafe { self.clock.GetPosition(&mut at, None)? };
        Ok((at as f64 / self.ticks * f64::from(RATE)) as u64)
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = unsafe { self.client.Stop() };
    }
}

/// Plays until the end or the next request, which it returns; the error is the second the device
/// was lost at.
fn speak(
    sound: &mut Sound,
    id: u64,
    from: f64,
    speed: f64,
    ranges: &[(f64, f64)],
    rx: &Receiver<Cmd>,
    shared: &Shared,
) -> Result<Option<Cmd>, f64> {
    let mut at = from;
    let mut feed = Feed::new(from, speed, ranges);
    let device = Device::open().map_err(|_| at)?;
    let volume = || f32::from_bits(shared.volume.load(Ordering::Relaxed));
    let (mut loud, mut started, mut more) = (volume(), false, true);
    let mut empty = None;
    loop {
        match rx.try_recv() {
            Ok(c) => return Ok(Some(c)),
            Err(TryRecvError::Disconnected) => return Ok(None),
            Err(TryRecvError::Empty) => {}
        }
        while more && feed.out.len() < device.size as usize * CH * 2 {
            more = feed.step(sound);
        }
        device
            .fill(&mut feed, &mut loud, volume())
            .map_err(|_| at)?;
        if !started {
            unsafe { device.client.Start() }.map_err(|_| at)?;
            started = true;
        }
        let heard = device.heard().map_err(|_| at)?.min(feed.sent);
        let padding = unsafe { device.client.GetCurrentPadding() }.map_err(|_| at)?;
        if !more && feed.out.is_empty() && padding == 0 {
            // The last frames are still on their way to the speakers.
            if empty.get_or_insert_with(Instant::now).elapsed() > Duration::from_millis(100) {
                return Ok(None);
            }
        }
        if let Some(s) = feed.second(heard) {
            at = s;
            shared.tell(id, Some(s));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stretched(speed: f64, sizes: &[usize]) -> Vec<f32> {
        let mut tone = Stretch::new(speed);
        let (mut out, mut n) = (VecDeque::new(), 0);
        for &size in sizes {
            let part: Vec<f32> = (n..n + size)
                .flat_map(|i| [i as f32, -(i as f32)])
                .collect();
            n += size;
            tone.push(&part, &mut out);
        }
        out.into_iter().step_by(2).collect()
    }

    #[test]
    fn stretch_does_not_see_the_chunks() {
        let plain: Vec<f32> = (0..9).map(|i| i as f32).collect();
        assert_eq!(stretched(1.0, &[4, 1, 5]), plain);
        assert_eq!(stretched(2.0, &[3, 1, 5]), [0.0, 2.0, 4.0, 6.0]);
        assert_eq!(stretched(0.5, &[1, 2]), [0.0, 0.5, 1.0, 1.5]);
    }

    #[test]
    fn pieces_start_at_the_cursor_and_join() {
        let r = [(0.0, 1.0), (2.0, 3.0), (3.0, 4.0)];
        let s = i64::from(RATE);
        assert_eq!(pieces(0.5, &r), [(s / 2, s), (2 * s, 4 * s)]);
        assert_eq!(pieces(1.5, &r), [(2 * s, 4 * s)]);
        assert!(pieces(5.0, &r).is_empty());
        assert!(pieces(1.0, &[]).is_empty());
    }

    #[test]
    fn later_skips_the_cuts() {
        let r = [(0.0, 1.0), (2.0, 3.0)];
        assert_eq!(later(0.5, 0.25, &r), Some(0.75));
        assert_eq!(later(0.5, 1.0, &r), Some(2.5));
        assert_eq!(later(0.5, 1.5, &r), None);
    }

    #[test]
    fn thin_does_not_see_the_blocks() {
        let tone = |hz: f32| -> Vec<f32> {
            let step = std::f32::consts::TAU * hz / RATE as f32;
            (0..4800)
                .flat_map(|i| [(i as f32 * step).sin(); 2])
                .collect()
        };
        let run = |sound: &[f32], frames: usize| {
            let (mut thin, mut out) = (Thin::new(), Vec::new());
            for part in sound.chunks(frames * 2) {
                thin.push(part, &mut out);
            }
            thin.finish(&mut out);
            out
        };
        let peak = |v: &[f32]| v[50..1550].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        let low = run(&tone(1000.0), 4800);
        assert_eq!(low.len(), 1600);
        assert_eq!(low, run(&tone(1000.0), 7));
        assert!((peak(&low) - 1.0).abs() < 0.01);
        assert!(peak(&run(&tone(10_000.0), 1024)) < 0.01);
        assert_eq!(run(&[0.0; 4], 1).len(), 1);
    }

    #[test]
    fn edges_are_silent() {
        assert_eq!((gain(0, 0, 1000), gain(999, 0, 1000)), (0.0, 0.0));
        assert_eq!(gain(500, 0, 1000), 1.0);
    }

    /// `SNAP_EXPORT_IN=<mp4> cargo test --release -p snapling-win play_live -- --ignored
    /// --nocapture`: 4 s of sound with a cut, then the length of the speech PCM and 10 thumbnails.
    #[test]
    #[ignore]
    fn play_live() {
        let src = std::env::var("SNAP_EXPORT_IN").expect("SNAP_EXPORT_IN=<mp4>");
        let src = Path::new(&src);
        let p = Player::open(src).expect("no sound");
        p.set_volume(0.5);
        p.play(0.0, 1.0, &[(0.0, 2.0), (4.0, 6.0)]);
        while let Some(at) = p.position() {
            println!("{at:.2}");
            std::thread::sleep(Duration::from_millis(250));
        }
        let t0 = Instant::now();
        let sound = speech_pcm(src, |_| true).unwrap();
        let seconds = sound.len() as f64 / 16_000.0;
        println!("pcm {seconds:.2} s in {} ms", t0.elapsed().as_millis());
        let t0 = Instant::now();
        let mut n = 0;
        thumbs(src, 10, 96, |_, _, _, _| {
            n += 1;
            true
        })
        .unwrap();
        println!("{n} thumbs in {} ms", t0.elapsed().as_millis());
    }
}
