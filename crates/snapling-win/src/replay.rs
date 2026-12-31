//! Screen replay: the last seconds of the screen live in memory as fMP4 fragments and are
//! written out on demand. The Media Foundation sink writes into `MemStream`, which feeds a
//! `Ring`; saving is a copy of the fragments, no re-encoding.

use crate::audio::Mixer;
use crate::gpu_rec::{self, Dest, Fail, NO_FRAME, NO_HW};
use crate::record::{Flags, MediaGuard, start_media, wake};
use snapling_core::config::{Record, RecordFormat, ReplayCfg};
use snapling_core::fmp4::{Fit, Ring, replay_fit, replay_least, replay_rate};
use snapling_core::i18n::{t, tf};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{E_FAIL, E_NOTIMPL};
use windows::Win32::Media::MediaFoundation::{
    IMFAsyncCallback, IMFAsyncResult, IMFAttributes, IMFByteStream, IMFByteStream_Impl,
    MFBYTESTREAM_IS_WRITABLE, MFBYTESTREAM_SEEK_ORIGIN, MFCreateAsyncResult, MFCreateAttributes,
    MFInvokeCallback, msoCurrent,
};
use windows::core::{BOOL, GUID, IUnknown, Interface, Ref, implement};

const WRITTEN: GUID = GUID::from_u128(0x6f1c_0a52_3b7e_4d09_9a41_5c2e_77d3_b8a1);
const FAILS_IN_A_ROW: u32 = 5;
const SHORT_RUN: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_secs(2);

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[implement(IMFByteStream)]
struct MemStream {
    ring: Arc<Mutex<Ring>>,
    pos: AtomicU64,
    len: AtomicU64,
}

impl MemStream {
    fn put(&self, pb: *const u8, cb: u32) -> windows::core::Result<u32> {
        if pb.is_null() || cb == 0 {
            return Ok(0);
        }
        let bytes = unsafe { std::slice::from_raw_parts(pb, cb as usize) };
        let at = self.pos.fetch_add(u64::from(cb), Ordering::AcqRel);
        self.len.fetch_max(at + u64::from(cb), Ordering::AcqRel);
        if locked(&self.ring).write(at, bytes, Instant::now()) {
            Ok(cb)
        } else {
            Err(E_FAIL.into())
        }
    }
}

impl IMFByteStream_Impl for MemStream_Impl {
    fn GetCapabilities(&self) -> windows::core::Result<u32> {
        Ok(MFBYTESTREAM_IS_WRITABLE)
    }

    fn GetLength(&self) -> windows::core::Result<u64> {
        Ok(self.len.load(Ordering::Acquire))
    }

    fn SetLength(&self, _: u64) -> windows::core::Result<()> {
        Ok(())
    }

    fn GetCurrentPosition(&self) -> windows::core::Result<u64> {
        Ok(self.pos.load(Ordering::Acquire))
    }

    fn SetCurrentPosition(&self, at: u64) -> windows::core::Result<()> {
        self.pos.store(at, Ordering::Release);
        Ok(())
    }

    fn IsEndOfStream(&self) -> windows::core::Result<BOOL> {
        Ok(true.into())
    }

    fn Read(&self, _: *mut u8, _: u32, _: *mut u32) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn BeginRead(
        &self,
        _: *mut u8,
        _: u32,
        _: Ref<IMFAsyncCallback>,
        _: Ref<IUnknown>,
    ) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EndRead(&self, _: Ref<IMFAsyncResult>) -> windows::core::Result<u32> {
        Err(E_NOTIMPL.into())
    }

    fn Write(&self, pb: *const u8, cb: u32) -> windows::core::Result<u32> {
        self.put(pb, cb)
    }

    fn BeginWrite(
        &self,
        pb: *const u8,
        cb: u32,
        callback: Ref<IMFAsyncCallback>,
        state: Ref<IUnknown>,
    ) -> windows::core::Result<()> {
        let n = self.put(pb, cb)?;
        let mut attrs = None;
        unsafe { MFCreateAttributes(&mut attrs, 1)? };
        let attrs = attrs.ok_or_else(windows::core::Error::empty)?;
        unsafe { attrs.SetUINT32(&WRITTEN, n)? };
        let object: IUnknown = attrs.cast()?;
        let result = unsafe { MFCreateAsyncResult(&object, callback.ok()?, state.as_ref())? };
        unsafe { MFInvokeCallback(&result) }
    }

    fn EndWrite(&self, result: Ref<IMFAsyncResult>) -> windows::core::Result<u32> {
        let object = unsafe { result.ok()?.GetObject()? };
        unsafe { object.cast::<IMFAttributes>()?.GetUINT32(&WRITTEN) }
    }

    fn Seek(
        &self,
        origin: MFBYTESTREAM_SEEK_ORIGIN,
        offset: i64,
        _: u32,
    ) -> windows::core::Result<u64> {
        let from = if origin == msoCurrent {
            self.pos.load(Ordering::Acquire)
        } else {
            0
        };
        let to = from.saturating_add_signed(offset);
        self.pos.store(to, Ordering::Release);
        Ok(to)
    }

    fn Flush(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn Close(&self) -> windows::core::Result<()> {
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct Saved {
    pub path: PathBuf,
    pub seconds: u32,
    pub bytes: u64,
    pub ms: u64,
}

pub type Results = Arc<Mutex<Vec<Result<Saved, String>>>>;

pub struct Replay {
    flags: Arc<Flags>,
    ring: Arc<Mutex<Ring>>,
    error: Arc<Mutex<Option<String>>>,
    fit: Arc<Mutex<Option<Fit>>>,
    results: Results,
    notify: u32,
    thread: Option<std::thread::JoinHandle<()>>,
    /// Clips being written: they hold pieces of the ring.
    saving: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

impl Replay {
    /// Records the monitor of `rec`; sound is the system sound of `rec` and the microphone of
    /// `rep`. `notify` is the thread that gets `WM_JOB_DONE` when a save ends or the replay gives
    /// up; save results land in `results`, which the caller owns and drains. `before` is the end
    /// of the replay this one follows: its memory comes back first.
    pub fn start(
        rec: Record,
        rep: ReplayCfg,
        notify: u32,
        results: Results,
        before: Option<std::thread::JoinHandle<()>>,
    ) -> Self {
        let max = (rep.max_mb.clamp(16, 4096) as usize) << 20;
        let ring = Arc::new(Mutex::new(Ring::new(rep.seconds.clamp(15, 1800), max)));
        let flags = Arc::new(Flags::default());
        let error = Arc::new(Mutex::new(None));
        let fit = Arc::new(Mutex::new(None));
        let job = Job {
            flags: flags.clone(),
            ring: ring.clone(),
            error: error.clone(),
            fit: fit.clone(),
        };
        let thread = std::thread::spawn(move || {
            if let Some(t) = before {
                let _ = t.join();
            }
            run(rec, rep, job, notify);
        });
        Self {
            flags,
            ring,
            error,
            fit,
            results,
            notify,
            thread: Some(thread),
            saving: Mutex::default(),
        }
    }

    /// Writes what the replay holds to `path` on a thread of its own.
    /// `marks` are wall times; those inside the clip go to `<path>.marks`.
    pub fn save(&self, path: PathBuf, marks: Vec<Instant>) {
        let snapshot = locked(&self.ring).snapshot();
        let span = snapshot
            .as_ref()
            .and_then(|s| Some((s.frags.first()?.at, s.frags.last()?.at)));
        let (results, notify) = (self.results.clone(), self.notify);
        let (failed, spare) = (results.clone(), path.clone());
        let work = move || {
            let res = write_out(snapshot, &path, Instant::now());
            if res.is_err() {
                let _ = std::fs::remove_file(&path);
            } else if let Some((first, last)) = span {
                // Counted from the end; the first fragment is taken as one second long.
                let clip = (last.saturating_duration_since(first).as_millis() as i64) + 1000;
                let ms: Vec<u32> = marks
                    .iter()
                    .filter_map(|m| {
                        let behind = if *m <= last {
                            last.duration_since(*m).as_millis() as i64
                        } else {
                            -(m.duration_since(last).as_millis() as i64)
                        };
                        let at = clip - behind;
                        (at >= 0).then_some(at.min(clip) as u32)
                    })
                    .collect();
                if !ms.is_empty() {
                    let _ = std::fs::write(
                        snapling_core::studio::marks_path(&path),
                        snapling_core::studio::marks_to_text(&ms),
                    );
                }
            }
            locked(&results).push(res);
            wake(notify);
        };
        match std::thread::Builder::new().spawn(work) {
            Ok(t) => {
                let mut saving = locked(&self.saving);
                saving.retain(|t| !t.is_finished());
                saving.push(t);
            }
            Err(e) => {
                locked(&failed).push(Err(format!("{}: {e}", spare.display())));
                wake(notify);
            }
        }
    }

    /// What the replay got from the system, once: `WM_JOB_DONE` comes when it is known.
    pub fn take_fit(&self) -> Option<Fit> {
        locked(&self.fit).take()
    }

    pub fn error(&self) -> Option<String> {
        locked(&self.error).clone()
    }

    pub fn bytes(&self) -> usize {
        locked(&self.ring).bytes()
    }

    pub fn stop(mut self) {
        self.flags.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        for t in locked(&self.saving).drain(..) {
            let _ = t.join();
        }
        *locked(&self.ring) = Ring::new(15, 0);
        release_memory();
    }
}

impl Drop for Replay {
    fn drop(&mut self) {
        self.flags.stop.store(true, Ordering::Relaxed);
    }
}

fn write_out(
    snapshot: Option<snapling_core::fmp4::Snapshot>,
    path: &std::path::Path,
    began: Instant,
) -> Result<Saved, String> {
    let snapshot = snapshot.ok_or_else(|| t("в повторе пока нет записанных секунд").to_string())?;
    let seconds = match (snapshot.frags.first(), snapshot.frags.last()) {
        (Some(a), Some(b)) => b.at.saturating_duration_since(a.at).as_secs() as u32 + 1,
        _ => 0,
    };
    let fail = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    let mut file = std::io::BufWriter::new(std::fs::File::create(path).map_err(fail)?);
    let bytes = snapshot.write_to(&mut file).map_err(fail)?;
    file.flush().map_err(fail)?;
    Ok(Saved {
        path: path.to_path_buf(),
        seconds,
        bytes,
        ms: began.elapsed().as_millis() as u64,
    })
}

struct Job {
    flags: Arc<Flags>,
    ring: Arc<Mutex<Ring>>,
    error: Arc<Mutex<Option<String>>>,
    fit: Arc<Mutex<Option<Fit>>>,
}

/// Takes the memory of the whole replay at once: a shorter one when there is little.
fn hold(ring: &Mutex<Ring>, rate: u64, mut rep: ReplayCfg) -> Result<Fit, String> {
    let mut short = false;
    loop {
        let free = crate::mem::free();
        let Some(fit) = replay_fit(rate, &rep, free) else {
            return Err(crate::mem::why(replay_least(rate), free));
        };
        short |= fit.short;
        if locked(ring).reserve(fit.seconds, fit.bytes as usize) {
            return Ok(Fit { short, ..fit });
        }
        // Somebody was faster.
        if fit.seconds <= 15 {
            return Err(crate::mem::why(
                replay_least(rate),
                free.min(replay_least(rate) - 1),
            ));
        }
        rep.seconds = match fit.seconds / 2 {
            n if n >= 60 => n / 60 * 60,
            n => n,
        };
        short = true;
    }
}

fn pause(flags: &Flags) -> bool {
    let until = Instant::now() + PAUSE;
    while Instant::now() < until {
        if flags.stop.load(Ordering::Relaxed) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

fn transient(why: &str) -> bool {
    why == NO_FRAME || why == t("изменилось разрешение экрана") || why == t("захват экрана закрыт")
}

fn run(rec: Record, rep: ReplayCfg, job: Job, notify: u32) {
    let Job {
        flags,
        ring,
        error,
        fit,
    } = job;
    let give_up = |why: String| {
        *locked(&error) = Some(why);
        wake(notify);
    };
    if let Err(e) = start_media() {
        return give_up(e);
    }
    let _media = MediaGuard;
    let mut cfg = Record {
        format: RecordFormat::Mp4,
        fps: rep.fps,
        max_seconds: 0,
        mic: rep.mic,
        clicks: false,
        zoom: false,
        studio: false,
        webcam: false,
        webcam_file: false,
        keys: snapling_core::config::KeysMode::Off,
        ..rec
    };
    let mut fails = 0;
    let mut held = false;
    while !flags.stop.load(Ordering::Relaxed) {
        let Some(area) = crate::monitors::monitor_area(rec.monitor) else {
            if !pause(&flags) {
                break;
            }
            continue;
        };
        if !held {
            let size = (area.width.max(2) as u32, area.height.max(2) as u32);
            match hold(&ring, replay_rate(size, &cfg, cfg.fps), rep) {
                Ok(got) => *locked(&fit) = Some(got),
                Err(e) => return give_up(e),
            }
            held = true;
            wake(notify);
        }
        let began = Instant::now();
        let (mix, _) = Mixer::start(
            crate::audio::system_sound(cfg.system_audio, cfg.app_audio),
            cfg.mic,
        );
        let stream: IMFByteStream = MemStream {
            ring: ring.clone(),
            pos: AtomicU64::new(0),
            len: AtomicU64::new(0),
        }
        .into();
        let res = gpu_rec::record(
            area,
            &cfg,
            Dest::Stream(&stream),
            &flags,
            &mix,
            cfg.fps,
            true,
        );
        drop(mix);
        let early = matches!(res, Err(Fail::Early(_)));
        let why = match res {
            Ok(done) => done.stopped,
            Err(Fail::Early(e) | Fail::Late(e)) => Some(e),
        };
        if flags.stop.load(Ordering::Relaxed) {
            break;
        }
        let why = why.unwrap_or_default();
        if why == NO_HW {
            return give_up(t("для повтора нужен аппаратный видеокодер").to_string());
        }
        locked(&ring).clear();
        crate::replay_ui::RESTARTED.store(true, Ordering::Relaxed);
        if transient(&why) {
            if !pause(&flags) {
                break;
            }
            continue;
        }
        if early && cfg.fps > 60 && !why.contains(gpu_rec::NO_ANSWER) {
            cfg.fps = 60;
            continue;
        }
        fails = if began.elapsed() > SHORT_RUN {
            1
        } else {
            fails + 1
        };
        if fails >= FAILS_IN_A_ROW {
            return give_up(tf("Повтор остановлен после сбоев: {e}", &[("e", &why)]));
        }
        if !pause(&flags) {
            break;
        }
    }
}

/// Hands the freed replay buffer back to Windows instead of keeping it in the heap.
fn release_memory() {
    use windows::Win32::System::Memory::{GetProcessHeap, HEAP_FLAGS, HeapCompact};
    use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
    unsafe {
        if let Ok(heap) = GetProcessHeap() {
            HeapCompact(heap, HEAP_FLAGS(0));
        }
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

#[cfg(test)]
mod live {
    use super::*;
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

    fn cpu() -> u64 {
        let (mut c, mut e, mut k, mut u) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) }.unwrap();
        let ticks = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
        ticks(k) + ticks(u)
    }

    /// `cargo test --release -p snapling-win replay_bench -- --ignored --nocapture`: 60 fps for
    /// 12 s with a 10 s window, saved at 12 s; prints the save time, sizes and CPU use.
    #[test]
    #[ignore]
    fn replay_bench() {
        let env = |k: &str, d: u32| {
            std::env::var(k)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(d)
        };
        let (secs, fps, audio) = (
            env("SNAP_BENCH_SECS", 12),
            env("SNAP_BENCH_FPS", 60),
            env("SNAP_BENCH_AUDIO", 0) == 1,
        );
        let rec = Record {
            format: RecordFormat::Mp4,
            system_audio: audio,
            mic: false,
            ..Record::default()
        };
        let rep = ReplayCfg {
            enabled: true,
            seconds: 15,
            fps,
            max_mb: 512,
            mic: false,
            auto_games: false,
            ..ReplayCfg::default()
        };
        let results = Results::default();
        let path = std::env::temp_dir().join("snapling-replay-bench.mp4");
        let before = cpu();
        let run = Replay::start(rec, rep, 0, results.clone(), None);
        std::thread::sleep(Duration::from_secs(u64::from(secs)));
        let used = (cpu() - before) as f64 / 1e7;
        let ring = run.bytes();
        println!("error {:?}, ring {ring} bytes", run.error());
        run.save(path.clone(), Vec::new());
        let until = Instant::now() + Duration::from_secs(30);
        let saved = loop {
            if let Some(s) = locked(&results).pop() {
                break s;
            }
            assert!(Instant::now() < until, "save did not finish");
            std::thread::sleep(Duration::from_millis(50));
        };
        match saved {
            Ok(s) => println!(
                "save {} ms, {} bytes, about {} s: {}",
                s.ms,
                s.bytes,
                s.seconds,
                s.path.display()
            ),
            Err(e) => println!("save failed: {e}"),
        }
        println!(
            "cpu {:.1}% of one core, {:.2}% of 16 threads",
            used / f64::from(secs) * 100.0,
            used / f64::from(secs) * 100.0 / 16.0
        );
        run.stop();
    }

    /// `cargo test --release -p snapling-win replay_with_record_live -- --ignored --nocapture`:
    /// the replay buffer at 30 fps and a 3 s recording at the same time; both are saved.
    #[test]
    #[ignore]
    fn replay_with_record_live() {
        let rec = Record {
            format: RecordFormat::Mp4,
            system_audio: false,
            mic: false,
            ..Record::default()
        };
        let rep = ReplayCfg {
            enabled: true,
            seconds: 15,
            fps: 30,
            max_mb: 512,
            mic: false,
            auto_games: false,
            ..ReplayCfg::default()
        };
        let results = Results::default();
        let a = std::env::temp_dir().join("snapling-both-replay.mp4");
        let b = std::env::temp_dir().join("snapling-both-record.mp4");
        let _rm = crate::Rm(vec![a.clone(), b.clone()]);
        let run = Replay::start(rec, rep, 0, results.clone(), None);
        let area = snapling_core::selection::Rect {
            left: 0,
            top: 0,
            width: 640,
            height: 360,
        };
        let rc = crate::record::Recording::start(area, rec, b.clone(), 0);
        std::thread::sleep(Duration::from_secs(3));
        rc.stop();
        let done = rc.join().unwrap();
        std::thread::sleep(Duration::from_secs(1));
        println!(
            "replay error {:?}, record errors {:?}",
            run.error(),
            done.sound_errors
        );
        assert!(run.error().is_none(), "replay error");
        run.save(a.clone(), Vec::new());
        let until = Instant::now() + Duration::from_secs(30);
        let saved = loop {
            if let Some(s) = locked(&results).pop() {
                break s;
            }
            assert!(Instant::now() < until, "save did not finish");
            std::thread::sleep(Duration::from_millis(50));
        };
        run.stop();
        let saved = saved.expect("replay save failed");
        let rb = std::fs::metadata(&b).unwrap().len();
        let pb = std::fs::metadata(&a).unwrap().len();
        println!(
            "replay {pb} bytes ({} s), record {rb} bytes ({} s)",
            saved.seconds, done.seconds
        );
        assert!(pb > 0 && rb > 0);
    }
}
