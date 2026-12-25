//! A place of the screen that stays translated: a frame, the text over it or beside it, and a bar.
//! None of the windows get into a capture, so the reader sees only what is under them.

use crate::overlay::{reader, target};
use crate::toast::{blit_at, helper_window, under_point};
use crate::{grab, lparam_point};
use snapling_core::i18n::t;
use snapling_core::selection::Rect;
use snapling_scene::Control;
use snapling_scene::area::{Area, Bar, Seen, Todo, draw_bar, draw_beside, draw_edge};
use snapling_scene::live::{Act, Found};
use snapling_scene::session::Lookup;
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GetCursorPos, HWND_TOPMOST, KillTimer, MA_NOACTIVATE, PostMessageW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetTimer, SetWindowDisplayAffinity,
    SetWindowPos, ShowWindow, WDA_EXCLUDEFROMCAPTURE, WINDOW_EX_STYLE, WM_APP, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_TIMER, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT,
};
use windows::core::{PCWSTR, w};

/// Reads the place once more and reports only what changed since `Seen`.
pub type FollowFn = fn(&Lookup, &mut Seen, &dyn Fn(Found), &dyn Fn() -> bool);

const WM_FOUND: u32 = WM_APP + 41;
/// Between two looks, at the least.
const PAUSE: Duration = Duration::from_millis(250);
/// The bar stays this long after the mouse has left.
const LINGER: Duration = Duration::from_millis(1500);
const EDGE: i32 = 4;

static FOLLOW: OnceLock<FollowFn> = OnceLock::new();
/// The reader that is wanted; the others end.
static RUN: AtomicU64 = AtomicU64::new(0);
static FOUND: Mutex<Vec<(u64, Found)>> = Mutex::new(Vec::new());
/// The picture the bar asks about: the yes is for its model, whatever is on screen by then.
static ASKED: Mutex<Vec<u8>> = Mutex::new(Vec::new());

struct Watch {
    area: Area,
    rect: Rect,
    work: RECT,
    scale: f32,
    bar: Option<Bar>,
    bar_at: (i32, i32),
    bar_on: bool,
    hover: Option<Control>,
    near: Instant,
    /// The capture overlay is open.
    hidden: bool,
}

/// What has to be painted anew; the bar always is.
#[derive(Clone, Copy, PartialEq)]
enum Paint {
    Bar,
    Text,
    All,
}

thread_local! {
    static WINDOWS: Cell<Option<[HWND; 3]>> = const { Cell::new(None) };
    static WATCH: RefCell<Option<Watch>> = const { RefCell::new(None) };
    static BESIDE: Cell<bool> = const { Cell::new(false) };
}

fn window(class: PCWSTR, extra: WINDOW_EX_STYLE) -> Result<HWND, String> {
    let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | extra;
    helper_window(class, Some(wndproc), ex)
}

pub fn init(follow: FollowFn) -> Result<(), String> {
    let _ = FOLLOW.set(follow);
    let frame = window(w!("SnaplingLiveFrame"), WS_EX_TRANSPARENT)?;
    let text = window(w!("SnaplingLiveText"), WS_EX_TRANSPARENT)?;
    let bar = window(w!("SnaplingLiveBar"), WINDOW_EX_STYLE(0))?;
    for hwnd in [frame, text, bar] {
        // Without this the reader would read the translation.
        unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) }
            .map_err(|e| format!("SetWindowDisplayAffinity: {e}"))?;
    }
    WINDOWS.set(Some([frame, text, bar]));
    Ok(())
}

/// Watches `rect` (desktop pixels) instead of the place before it.
pub fn start(rect: Rect) -> Result<(), String> {
    close();
    let Some([.., bar]) = WINDOWS.get() else {
        return Err(t("Эта система не даёт следить за областью").into());
    };
    let (work, scale) = under_point(POINT {
        x: rect.left + rect.width / 2,
        y: rect.top + rect.height / 2,
    });
    WATCH.with(|w| {
        *w.borrow_mut() = Some(Watch {
            area: Area::new(target(), BESIDE.get()),
            rect,
            work,
            scale,
            bar: None,
            bar_at: (0, 0),
            bar_on: false,
            hover: None,
            near: Instant::now(),
            hidden: false,
        });
    });
    unsafe { SetTimer(Some(bar), 1, 100, None) };
    launch(Act::Read);
    show(Paint::All);
    Ok(())
}

/// Out of the way of the capture overlay, and back after it.
pub(crate) fn suspend(on: bool) {
    let paused = WATCH.with(|w| {
        let mut w = w.borrow_mut();
        w.as_mut().map(|w| {
            w.hidden = on;
            w.area.paused
        })
    });
    match paused {
        Some(_) if on => {
            RUN.fetch_add(1, Ordering::Relaxed);
            for hwnd in WINDOWS.get().into_iter().flatten() {
                let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
            }
        }
        Some(paused) => {
            if !paused {
                launch(Act::Read);
            }
            show(Paint::All);
        }
        None => {}
    }
}

pub fn close() {
    RUN.fetch_add(1, Ordering::Relaxed);
    WATCH.with(|w| w.borrow_mut().take());
    if let Some(all) = WINDOWS.get() {
        unsafe {
            let _ = KillTimer(Some(all[2]), 1);
            for hwnd in all {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }
}

fn launch(act: Act) {
    let run = RUN.fetch_add(1, Ordering::Relaxed) + 1;
    let (Some(follow), Some([.., bar])) = (FOLLOW.get().copied(), WINDOWS.get()) else {
        return;
    };
    let Some((rect, target, force)) = WATCH.with(|w| {
        let w = w.borrow();
        w.as_ref().map(|w| (w.rect, w.area.target, w.area.force))
    }) else {
        return;
    };
    let bar = bar.0 as isize;
    std::thread::spawn(move || {
        let stop = || RUN.load(Ordering::Relaxed) != run;
        // A question or an error waits for the user, not for the next look.
        let asked = Cell::new(false);
        let tell = |found: Found| {
            asked.set(matches!(
                found,
                Found::Missing { .. } | Found::Failed { .. }
            ));
            if let Ok(mut all) = FOUND.lock() {
                all.push((run, found));
            }
            let _ = unsafe { PostMessageW(Some(HWND(bar as _)), WM_FOUND, WPARAM(0), LPARAM(0)) };
        };
        let mut seen = Seen::default();
        let mut last = Vec::new();
        let mut act = act;
        let mut asked_about = match act {
            Act::Fetch => ASKED.lock().map(|mut a| std::mem::take(&mut *a)).ok(),
            Act::Read => None,
        }
        .filter(|b| b.len() == rect.width as usize * rect.height as usize * 4);
        while !stop() && !asked.get() {
            let t0 = Instant::now();
            let shot = match asked_about.take() {
                Some(bgra) => Ok(bgra),
                None => grab(rect.left, rect.top, rect.width, rect.height, false),
            };
            match shot {
                Ok(bgra) if bgra != last => {
                    let look = Lookup {
                        seq: run,
                        width: rect.width as u32,
                        height: rect.height as u32,
                        bgra,
                        translate: true,
                        target,
                        force,
                        act: std::mem::take(&mut act),
                    };
                    follow(&look, &mut seen, &tell, &stop);
                    if asked.get()
                        && let Ok(mut a) = ASKED.lock()
                    {
                        a.clone_from(&look.bgra);
                    }
                    // An unsure text is read once more even if the picture stands still.
                    last = if seen.maybe.is_none() {
                        look.bgra
                    } else {
                        Vec::new()
                    };
                }
                Ok(_) => {}
                // The lock screen, a UAC question: it passes.
                Err(_) => std::thread::sleep(Duration::from_secs(1)),
            }
            // At most half of the time goes to reading: a game runs next to it.
            std::thread::sleep(t0.elapsed().clamp(PAUSE, Duration::from_secs(3)));
        }
    });
}

/// Moves, paints and shows a window.
fn put(
    hwnd: HWND,
    at: (i32, i32),
    (w, h): (i32, i32),
    draw: impl FnOnce(&mut tiny_skia::PixmapMut<'_>),
) {
    blit_at(hwnd, Some(at), w as u32, h as u32, draw);
    let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE;
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

fn show(paint: Paint) {
    let Some([frame, text, bar_window]) = WINDOWS.get() else {
        return;
    };
    WATCH.with(|w| {
        let mut w = w.borrow_mut();
        let Some(w) = w.as_mut().filter(|w| !w.hidden) else {
            return;
        };
        let (a, s, work) = (w.rect, w.scale, w.work);
        if paint == Paint::All {
            let size = (a.width + EDGE * 2, a.height + EDGE * 2);
            put(frame, (a.left - EDGE, a.top - EDGE), size, |pm| {
                draw_edge(pm, w.area.paused, s)
            });
        }
        let gap = (8.0 * s) as i32;
        let (mut above, mut below) = (a.top - EDGE - gap, a.bottom() + EDGE + gap);
        if !w.area.beside {
            if paint != Paint::Bar {
                put(text, (a.left, a.top), (a.width, a.height), |pm| {
                    w.area.draw_over(pm)
                });
            }
        } else {
            let width = a.width.max((280.0 * s) as i32).min(work.right - work.left);
            if let Some((lines, h)) = w.area.beside(width as f32, s) {
                let h = (h as i32).min(work.bottom - work.top);
                let x = a.left.min(work.right - width).max(work.left);
                let y = if below + h <= work.bottom {
                    below += h + gap;
                    below - h - gap
                } else {
                    above -= h + gap;
                    (above + gap).max(work.top)
                };
                if paint != Paint::Bar {
                    put(text, (x, y), (width, h), |pm| draw_beside(pm, &lines, s));
                }
            } else {
                let _ = unsafe { ShowWindow(text, SW_HIDE) };
            }
        }

        // The row of buttons keeps its place when the menu opens.
        let (row, menu) = w.area.bar_height(s);
        let (row, menu) = (row.ceil() as i32, menu.ceil() as i32);
        let over = above - row >= work.top;
        let top = if over {
            above - row
        } else {
            below.min(work.bottom - row).max(work.top)
        };
        let up = (over && top - menu >= work.top) || top + row + menu > work.bottom;
        let langs = reader().map_or_else(Vec::new, |r| (r.langs)(""));
        let room = (work.right - work.left) as f32 - 16.0 * s;
        let bar = w.area.bar(&langs, room, up, s);
        let size = (bar.width as i32, bar.height as i32);
        w.bar_at = (
            a.left.min(work.right - size.0).max(work.left),
            if up { top - menu } else { top },
        );
        if w.bar_on {
            put(bar_window, w.bar_at, size, |pm| {
                draw_bar(pm, &bar, w.hover, s)
            });
        } else {
            let _ = unsafe { ShowWindow(bar_window, SW_HIDE) };
        }
        w.bar = Some(bar);
    });
}

/// Shows the bar while the mouse is near the frame or the bar has something to say.
fn tick() {
    let mut p = POINT::default();
    let _ = unsafe { GetCursorPos(&mut p) };
    let changed = WATCH.with(|w| {
        let mut w = w.borrow_mut();
        let Some(w) = w.as_mut().filter(|w| !w.hidden) else {
            return false;
        };
        let within = |r: Rect, reach: i32| {
            (r.left - reach..r.right() + reach).contains(&p.x)
                && (r.top - reach..r.bottom() + reach).contains(&p.y)
        };
        let reach = (48.0 * w.scale) as i32;
        let bar = w.bar.as_ref().filter(|_| w.bar_on).map(|b| Rect {
            left: w.bar_at.0,
            top: w.bar_at.1,
            width: b.width as i32,
            height: b.height as i32,
        });
        let near = within(w.rect, reach) || bar.is_some_and(|b| within(b, reach));
        if near {
            w.near = Instant::now();
        }
        let gone = w.near.elapsed() >= LINGER;
        if gone {
            w.area.close_menu();
        }
        let left = !bar.is_some_and(|b| within(b, 0)) && w.hover.take().is_some();
        let on = !gone || w.area.asks();
        std::mem::replace(&mut w.bar_on, on) != on || left
    });
    if changed {
        show(Paint::Bar);
    }
}

fn take_found() {
    let all = FOUND.lock().map(|mut f| std::mem::take(&mut *f));
    let run = RUN.load(Ordering::Relaxed);
    let (mut any, mut text) = (false, false);
    WATCH.with(|w| {
        if let Some(w) = w.borrow_mut().as_mut() {
            for (_, found) in all.unwrap_or_default().into_iter().filter(|f| f.0 == run) {
                text |= w.area.found(found);
                any = true;
            }
        }
    });
    if any {
        show(if text { Paint::Text } else { Paint::Bar });
    }
}

fn press(lp: LPARAM) {
    let Some(reader) = reader() else { return };
    let todo = WATCH.with(|w| {
        let mut w = w.borrow_mut();
        let w = w.as_mut()?;
        let hit = w.bar.as_ref()?.at(lparam_point(lp));
        let todo = w.area.press(hit, reader.langs);
        BESIDE.set(w.area.beside);
        Some(todo)
    });
    match todo {
        Some(Todo::Read(act)) => launch(act),
        Some(Todo::StopFetch) => (reader.stop_fetch)(),
        Some(Todo::Pause) => {
            RUN.fetch_add(1, Ordering::Relaxed);
        }
        Some(Todo::Close) => return close(),
        _ => {}
    }
    show(Paint::All);
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_TIMER => tick(),
        WM_FOUND => take_found(),
        WM_LBUTTONUP => press(lp),
        WM_MOUSEMOVE => {
            let changed = WATCH.with(|w| {
                let mut w = w.borrow_mut();
                let Some(w) = w.as_mut() else { return false };
                let hit = w.bar.as_ref().and_then(|b| b.at(lparam_point(lp)));
                std::mem::replace(&mut w.hover, hit) != hit
            });
            if changed {
                show(Paint::Bar);
            }
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}
