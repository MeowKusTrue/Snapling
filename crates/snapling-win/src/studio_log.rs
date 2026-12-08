//! The cursor log of a studio recording: position, held buttons and shape about 60 times a
//! second, on the clock of the video without the paused time. Never reads the keyboard.

use snapling_core::studio::{Sample, Shape, Track};
use std::path::Path;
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

#[derive(Default)]
struct Flags {
    stop: AtomicBool,
    paused: AtomicBool,
}

pub(crate) struct CursorLog {
    flags: Arc<Flags>,
    thread: Option<JoinHandle<Vec<Sample>>>,
}

fn sample(
    origin: (i32, i32),
    size: (i32, i32),
    shapes: &[Option<HCURSOR>; 3],
) -> Option<(i32, i32, u8, Shape)> {
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p) }.ok()?;
    let down = |vk: i32| u8::from(unsafe { GetAsyncKeyState(vk) } < 0);
    let buttons = down(i32::from(VK_LBUTTON.0))
        | down(i32::from(VK_RBUTTON.0)) << 1
        | down(i32::from(VK_MBUTTON.0)) << 2;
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
        Some((x, y, buttons, shape))
    } else {
        Some((
            x.clamp(0, size.0 - 1),
            y.clamp(0, size.1 - 1),
            0,
            Shape::Hidden,
        ))
    }
}

fn run(flags: &Flags, origin: (i32, i32), size: (i32, i32)) -> Vec<Sample> {
    let shapes = [IDC_ARROW, IDC_HAND, IDC_IBEAM].map(|id| unsafe { LoadCursorW(None, id) }.ok());
    let begin = Instant::now();
    let (mut held, mut since, mut next) = (Duration::ZERO, None::<Instant>, begin);
    let mut out = Vec::new();
    while !flags.stop.load(Ordering::Relaxed) {
        if flags.paused.load(Ordering::Relaxed) {
            since.get_or_insert_with(Instant::now);
            sleep(Duration::from_millis(20));
            next = Instant::now();
            continue;
        }
        if let Some(from) = since.take() {
            held += from.elapsed();
        }
        if let Some((x, y, buttons, shape)) = sample(origin, size, &shapes) {
            out.push(Sample {
                t_ms: begin.elapsed().saturating_sub(held).as_millis() as u32,
                x,
                y,
                buttons,
                shape,
            });
        }
        next += STEP;
        sleep(next.saturating_duration_since(Instant::now()));
    }
    out
}

impl CursorLog {
    /// `origin`: the desktop point of the recorded area's corner.
    pub(crate) fn start(origin: (i32, i32), size: (i32, i32)) -> Self {
        let flags = Arc::new(Flags::default());
        let shared = flags.clone();
        Self {
            flags,
            thread: Some(std::thread::spawn(move || run(&shared, origin, size))),
        }
    }

    pub(crate) fn pause(&self, on: bool) {
        self.flags.paused.store(on, Ordering::Relaxed);
    }

    /// Stops and writes `<video>.cursor` for an area of `w`×`h`.
    pub(crate) fn finish(mut self, video: &Path, w: u32, h: u32) -> Result<(), String> {
        self.flags.stop.store(true, Ordering::Relaxed);
        let samples = self
            .thread
            .take()
            .and_then(|t| t.join().ok())
            .unwrap_or_default();
        if samples.is_empty() {
            return Err("no cursor samples".into());
        }
        Track { w, h, samples }
            .save(video)
            .map_err(|e| e.to_string())
    }
}

impl Drop for CursorLog {
    fn drop(&mut self) {
        self.flags.stop.store(true, Ordering::Relaxed);
    }
}
