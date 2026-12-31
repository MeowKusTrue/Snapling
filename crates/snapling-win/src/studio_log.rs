//! The cursor log of a studio recording: position, held buttons and shape about 60 times a
//! second, on the clock of the video without the paused time. Never reads the keyboard.

use snapling_core::studio::{Sample, Shape, Track, sidecar};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{JoinHandle, sleep};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSORINFO, GetCursorInfo, GetCursorPos, HCURSOR, IDC_ARROW, IDC_HAND,
    IDC_IBEAM, LoadCursorW,
};

const STEP: Duration = Duration::from_micros(16_667);
/// How often the samples reach the disk, so a crash keeps the log.
const FLUSH: Duration = Duration::from_secs(2);

#[derive(Default)]
struct Flags {
    stop: AtomicBool,
    paused: AtomicBool,
}

pub(crate) struct CursorLog {
    flags: Arc<Flags>,
    thread: Option<JoinHandle<Vec<Sample>>>,
    video: PathBuf,
    head: Track,
}

/// Leaves out the presses that begin on the recording pill, until they are released.
#[derive(Default)]
struct Presses {
    down: u8,
    muted: u8,
}

impl Presses {
    /// The held and tapped buttons that count; `on_pill` is asked when a button goes down.
    fn pass(&mut self, down: u8, tapped: u8, on_pill: impl FnOnce() -> bool) -> (u8, u8) {
        let fresh = down & !self.down;
        let ours = (fresh | tapped) != 0 && on_pill();
        self.muted = (self.muted | if ours { fresh } else { 0 }) & down;
        self.down = down;
        (down & !self.muted, if ours { 0 } else { tapped })
    }
}

fn sample(
    origin: (i32, i32),
    size: (i32, i32),
    shapes: &[Option<HCURSOR>; 3],
    presses: &mut Presses,
) -> Option<(i32, i32, u8, u8, Shape)> {
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p) }.ok()?;
    // `tapped`: pressed and released since the last call, so only the low bit shows it.
    let (mut buttons, mut tapped) = (0u8, 0u8);
    for (i, vk) in [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].iter().enumerate() {
        let key = unsafe { GetAsyncKeyState(i32::from(vk.0)) };
        buttons |= u8::from(key < 0) << i;
        tapped |= u8::from(key >= 0 && key & 1 != 0) << i;
    }
    (buttons, tapped) = presses.pass(buttons, tapped, || crate::rec_ui::over_pill(p));
    let mut ci = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    let shape = if unsafe { GetCursorInfo(&mut ci) }.is_err() {
        Shape::Other
    } else if ci.flags.0 & CURSOR_SHOWING.0 == 0 {
        Shape::Hidden
    } else if shapes[0] == Some(ci.hCursor) {
        Shape::Arrow
    } else if shapes[1] == Some(ci.hCursor) {
        Shape::Hand
    } else if shapes[2] == Some(ci.hCursor) {
        Shape::IBeam
    } else {
        Shape::Other
    };
    let (x, y) = (p.x - origin.0, p.y - origin.1);
    if (0..size.0).contains(&x) && (0..size.1).contains(&y) {
        Some((x, y, buttons, tapped, shape))
    } else {
        Some((
            x.clamp(0, size.0 - 1),
            y.clamp(0, size.1 - 1),
            0,
            0,
            Shape::Hidden,
        ))
    }
}

fn append(video: &Path, head: &Track, samples: &[Sample]) {
    let text = Track {
        samples: samples.to_vec(),
        ..head.clone()
    }
    .to_text();
    let lines = text.split_once('\n').map_or("", |t| t.1);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .append(true)
        .open(sidecar(video))
    {
        let _ = f.write_all(lines.as_bytes());
    }
}

fn run(flags: &Flags, origin: (i32, i32), video: &Path, head: &Track) -> Vec<Sample> {
    let size = (head.w as i32, head.h as i32);
    let shapes = [IDC_ARROW, IDC_HAND, IDC_IBEAM].map(|id| unsafe { LoadCursorW(None, id) }.ok());
    let begin = Instant::now();
    let (mut held, mut since, mut next) = (Duration::ZERO, None::<Instant>, begin);
    let mut out = Vec::new();
    let (mut saved, mut flushed) = (0, begin);
    let mut presses = Presses::default();
    let mut stepped = begin;
    // Forgets the presses from before the start.
    sample(origin, size, &shapes, &mut presses);
    while !flags.stop.load(Ordering::Relaxed) {
        if flags.paused.load(Ordering::Relaxed) {
            since.get_or_insert_with(Instant::now);
            sleep(Duration::from_millis(20));
            next = Instant::now();
            stepped = next;
            continue;
        }
        if let Some(from) = since.take() {
            held += from.elapsed();
            stepped = Instant::now();
            sample(origin, size, &shapes, &mut presses);
        }
        // The computer slept: the video leaves that time out too.
        let now = Instant::now();
        if let Some(gap) = crate::record::sleep_gap(now.duration_since(stepped), STEP) {
            held += gap;
            next = now;
        }
        stepped = now;
        if let Some((x, y, buttons, tapped, shape)) = sample(origin, size, &shapes, &mut presses) {
            let mut s = Sample {
                t_ms: begin.elapsed().saturating_sub(held).as_millis() as u32,
                x,
                y,
                buttons: buttons | tapped,
                shape,
            };
            if tapped != 0 {
                out.push(s);
                s.t_ms += 1;
                s.buttons = buttons;
            }
            out.push(s);
        }
        if flushed.elapsed() >= FLUSH {
            append(video, head, &out[saved..]);
            (saved, flushed) = (out.len(), Instant::now());
        }
        next += STEP;
        sleep(next.saturating_duration_since(Instant::now()));
    }
    out
}

impl CursorLog {
    /// Begins `<video>.cursor` for an area of `w`×`h` with its corner at `origin` on the desktop.
    pub(crate) fn start(video: &Path, origin: (i32, i32), w: u32, h: u32) -> Self {
        let centre = POINT {
            x: origin.0 + w as i32 / 2,
            y: origin.1 + h as i32 / 2,
        };
        let head = Track {
            w,
            h,
            scale: crate::toast::under_point(centre).1,
            samples: Vec::new(),
        };
        let _ = head.save(video);
        let flags = Arc::new(Flags::default());
        let (shared, path, first) = (flags.clone(), video.to_path_buf(), head.clone());
        Self {
            flags,
            thread: Some(std::thread::spawn(move || {
                run(&shared, origin, &path, &first)
            })),
            video: video.to_path_buf(),
            head,
        }
    }

    pub(crate) fn pause(&self, on: bool) {
        self.flags.paused.store(on, Ordering::Relaxed);
    }

    fn end(&mut self) -> Option<Vec<Sample>> {
        self.flags.stop.store(true, Ordering::Relaxed);
        self.thread.take().map(|t| t.join().unwrap_or_default())
    }

    /// Stops and writes the whole log; the one kept so far stays when that fails.
    pub(crate) fn finish(mut self) -> Result<(), String> {
        let samples = self.end().unwrap_or_default();
        if samples.is_empty() {
            let _ = std::fs::remove_file(sidecar(&self.video));
            return Err("no cursor samples".into());
        }
        self.head.samples = samples;
        let path = sidecar(&self.video);
        let part = path.with_extension("cursor.tmp");
        std::fs::write(&part, self.head.to_text())
            .and_then(|()| std::fs::rename(&part, &path))
            .map_err(|e| {
                let _ = std::fs::remove_file(&part);
                e.to_string()
            })
    }
}

/// Dropped without `finish`: the recording was given up, so is its log.
impl Drop for CursorLog {
    fn drop(&mut self) {
        if self.end().is_some() {
            let _ = std::fs::remove_file(sidecar(&self.video));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pill_presses_are_muted_until_released() {
        let mut p = Presses::default();
        assert_eq!(p.pass(1, 0, || true), (0, 0));
        assert_eq!(p.pass(1, 0, || false), (0, 0), "left the pill while held");
        assert_eq!(p.pass(0, 0, || false), (0, 0));
        assert_eq!(p.pass(1, 0, || false), (1, 0));
        assert_eq!(p.pass(1, 0, || true), (1, 0), "a drag across the pill");
        assert_eq!(p.pass(0, 1, || true), (0, 0));
        assert_eq!(p.pass(0, 1, || false), (0, 1));
    }
}
