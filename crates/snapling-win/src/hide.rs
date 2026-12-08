//! Windows of the programs in `[privacy] hide_apps`: covered on shots and recordings.
//! Every call looks at the windows afresh; rectangles seen in the last 500 ms stay covered, so
//! a moved, closed or minimized window never shows through a late frame.

use crate::audio::processes;
use snapling_core::selection::Rect;
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, GetClassNameW, GetForegroundWindow, GetWindowRect,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible,
};
use windows::core::{BOOL, w};

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn HungWindowFromGhostWindow(hwnd: HWND) -> HWND;
}

const KEEP: Duration = Duration::from_millis(500);
const PID_TTL: Duration = Duration::from_secs(2);
/// BGRA of the solid cover.
pub(crate) const FILL: [u8; 4] = [28, 24, 24, 255];

#[derive(Default)]
struct Seen {
    /// Process id to lower case file name, looked up again after `PID_TTL`.
    pids: HashMap<u32, (String, Instant)>,
    rects: Vec<(Instant, Rect)>,
}

static APPS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static SEEN: Mutex<Option<Seen>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// File names, lower case, from `[privacy] hide_apps`.
pub fn set_apps(list: &[String]) {
    *lock(&APPS) = list
        .iter()
        .filter_map(|s| s.trim().rsplit(['\\', '/']).next())
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect();
    *lock(&SEEN) = None;
}

pub fn active() -> bool {
    !lock(&APPS).is_empty()
}

fn class_of(hwnd: HWND) -> String {
    let mut class = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut class) } as usize;
    String::from_utf16_lossy(&class[..n])
}

/// The window the user sees: the frame of a UWP app belongs to its CoreWindow child, a ghost of
/// a hung window to the window it stands for.
fn owner_pid(hwnd: HWND) -> u32 {
    let real = match class_of(hwnd).as_str() {
        "Ghost" => {
            let h = unsafe { HungWindowFromGhostWindow(hwnd) };
            if h.is_invalid() { hwnd } else { h }
        }
        "ApplicationFrameWindow" => {
            unsafe { FindWindowExW(Some(hwnd), None, w!("Windows.UI.Core.CoreWindow"), None) }
                .unwrap_or(hwnd)
        }
        _ => hwnd,
    };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(real, Some(&mut pid)) };
    pid
}

fn bounds(hwnd: HWND) -> Option<Rect> {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return None;
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
        if cloaked != 0 {
            return None;
        }
        let mut r = RECT::default();
        let dwm = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut r).cast(),
            size_of::<RECT>() as u32,
        );
        if dwm.is_err() {
            GetWindowRect(hwnd, &mut r).ok()?;
        }
        (r.right > r.left && r.bottom > r.top).then_some(Rect {
            left: r.left,
            top: r.top,
            width: r.right - r.left,
            height: r.bottom - r.top,
        })
    }
}

extern "system" fn on_window(hwnd: HWND, out: LPARAM) -> BOOL {
    if let Some(r) = bounds(hwnd) {
        unsafe { (*(out.0 as *mut Vec<(HWND, Rect)>)).push((hwnd, r)) };
    }
    true.into()
}

/// Visible windows, topmost first.
fn visible() -> Vec<(HWND, Rect)> {
    let mut out: Vec<(HWND, Rect)> = Vec::new();
    let _ = unsafe { EnumWindows(Some(on_window), LPARAM(&raw mut out as isize)) };
    out
}

fn inside(a: Rect, b: Rect) -> bool {
    a.intersect(b) == Some(a)
}

/// The foreground window covers its whole monitor, e.g. a game.
fn fullscreen(r: Rect) -> bool {
    let at = RECT {
        left: r.left,
        top: r.top,
        right: r.right(),
        bottom: r.bottom(),
    };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let m = unsafe { MonitorFromRect(&at, MONITOR_DEFAULTTONEAREST) };
    unsafe { GetMonitorInfoW(m, &mut info) }.as_bool()
        && (
            info.rcMonitor.left,
            info.rcMonitor.top,
            info.rcMonitor.right,
            info.rcMonitor.bottom,
        ) == (at.left, at.top, at.right, at.bottom)
}

/// File names of programs with a visible window, for the settings list.
pub fn running_apps() -> Vec<String> {
    let list = processes();
    let names: std::collections::BTreeSet<String> = visible()
        .into_iter()
        .filter_map(|(h, _)| {
            let pid = owner_pid(h);
            list.iter().find(|p| p.0 == pid).map(|p| p.2.clone())
        })
        .filter(|e| !e.eq_ignore_ascii_case("snapling.exe"))
        .collect();
    names.into_iter().collect()
}

/// Screen rectangles to cover: windows of the hidden programs now, and those of the last 500 ms.
pub fn rects() -> Vec<Rect> {
    let apps = lock(&APPS).clone();
    if apps.is_empty() {
        return Vec::new();
    }
    let now = Instant::now();
    let wins: Vec<(Rect, u32, HWND)> = visible()
        .into_iter()
        .map(|(h, r)| (r, owner_pid(h), h))
        .collect();
    let mut guard = lock(&SEEN);
    let seen = guard.get_or_insert_with(Seen::default);
    seen.pids
        .retain(|_, (_, t)| now.duration_since(*t) < PID_TTL);
    if wins.iter().any(|w| !seen.pids.contains_key(&w.1)) {
        let list = processes();
        for w in &wins {
            seen.pids.entry(w.1).or_insert_with(|| {
                let name = list.iter().find(|p| p.0 == w.1).map(|p| p.2.to_lowercase());
                (name.unwrap_or_default(), now)
            });
        }
    }
    let fore = unsafe { GetForegroundWindow() };
    let over = wins
        .iter()
        .position(|w| w.2 == fore)
        .filter(|i| fullscreen(wins[*i].0));
    for (i, (r, pid, _)) in wins.iter().enumerate() {
        let hidden = seen.pids.get(pid).is_some_and(|(n, _)| apps.contains(n));
        let under = over.is_some_and(|o| i > o && inside(*r, wins[o].0));
        if !hidden || under {
            continue;
        }
        match seen.rects.iter_mut().find(|e| e.1 == *r) {
            Some(e) => e.0 = now,
            None => seen.rects.push((now, *r)),
        }
    }
    seen.rects.retain(|e| now.duration_since(e.0) < KEEP);
    seen.rects.iter().map(|e| e.1).collect()
}

/// Paints the hidden windows over a BGRA picture whose top-left is the desktop point `origin`.
pub fn cover(bgra: &mut [u8], w: u32, h: u32, origin: (i32, i32)) {
    let area = Rect {
        left: origin.0,
        top: origin.1,
        width: w as i32,
        height: h as i32,
    };
    for r in rects().iter().filter_map(|r| r.intersect(area)) {
        let x = (r.left - origin.0) as usize;
        for y in (r.top - origin.1) as usize..(r.bottom() - origin.1) as usize {
            let row = (y * w as usize + x) * 4;
            for px in bgra[row..row + r.width as usize * 4].as_chunks_mut::<4>().0 {
                px.copy_from_slice(&FILL);
            }
        }
    }
}
