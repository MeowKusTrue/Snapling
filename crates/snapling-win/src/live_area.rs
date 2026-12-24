//! A place of the screen that stays translated: a frame, the text over it or beside it, and a bar.
//! None of the windows get into a capture, so the reader sees only what is under them.

use crate::overlay::{reader, target};
use crate::toast::{blit, helper_window, under_point};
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
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetTimer, SetWindowDisplayAffinity, SetWindowPos,
    ShowWindow, WDA_EXCLUDEFROMCAPTURE, WINDOW_EX_STYLE, WM_APP, WM_LBUTTONUP, WM_MOUSEACTIVATE,
    WM_MOUSEMOVE, WM_TIMER, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT,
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
        });
    });
    unsafe { SetTimer(Some(bar), 1, 100, None) };
    launch(Act::Read);
    show();
    Ok(())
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
        let mut seen = Seen::new();
        let mut last = Vec::new();
        let mut act = act;
        while !stop() && !asked.get() {
            let t0 = Instant::now();
            match grab(rect.left, rect.top, rect.width, rect.height, false) {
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
                    last = look.bgra;
                }
                Ok(_) => {}
                Err(text) => tell(Found::Failed { text, fetch: false }),
            }
            // At most half of the time goes to reading: a game runs next to it.
            std::thread::sleep(t0.elapsed().clamp(PAUSE, Duration::from_secs(3)));
        }
    });
}

fn put(hwnd: HWND, x: i32, y: i32, w: i32, h: i32) {
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

/// Places and paints all three windows.
fn show() {
    let Some([frame, text, bar_window]) = WINDOWS.get() else {
        return;
    };
    WATCH.with(|w| {
        let mut w = w.borrow_mut();
        let Some(w) = w.as_mut() else { return };
        let (a, s, work) = (w.rect, w.scale, w.work);
        let (fw, fh) = (a.width + EDGE * 2, a.height + EDGE * 2);
        blit(frame, fw as u32, fh as u32, |pm| {
            draw_edge(pm, w.area.paused, s)
        });
        put(frame, a.left - EDGE, a.top - EDGE, fw, fh);

        let gap = (8.0 * s) as i32;
        let (mut above, mut below) = (a.top - EDGE - gap, a.bottom() + EDGE + gap);
        if !w.area.beside {
            blit(text, a.width as u32, a.height as u32, |pm| {
                w.area.draw_over(pm)
            });
            put(text, a.left, a.top, a.width, a.height);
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
                blit(text, width as u32, h as u32, |pm| {
                    draw_beside(pm, &lines, s)
                });
                put(text, x, y, width, h);
            } else {
                let _ = unsafe { ShowWindow(text, SW_HIDE) };
            }
        }

        let langs = reader().map_or_else(Vec::new, |r| (r.langs)(""));
        let room = (work.right - work.left) as f32 - 16.0 * s;
        let bar = w.area.bar(&langs, room, s);
        let (bw, bh) = (bar.width as i32, bar.height as i32);
        let x = a.left.min(work.right - bw).max(work.left);
        let y = if above - bh >= work.top {
            above - bh
        } else {
            below.min(work.bottom - bh).max(work.top)
        };
        w.bar_at = (x, y);
        if w.bar_on {
            blit(bar_window, bar.width, bar.height, |pm| {
                draw_bar(pm, &bar, w.hover, s)
            });
            put(bar_window, x, y, bw, bh);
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
        let Some(w) = w.as_mut() else { return false };
        let reach = (48.0 * w.scale) as i32;
        let within = |l: i32, t: i32, r: i32, b: i32| {
            (l - reach..r + reach).contains(&p.x) && (t - reach..b + reach).contains(&p.y)
        };
        let a = w.rect;
        let on_bar = w.bar.as_ref().filter(|_| w.bar_on).is_some_and(|b| {
            let (x, y) = w.bar_at;
            within(x, y, x + b.width as i32, y + b.height as i32)
        });
        if on_bar || within(a.left, a.top, a.right(), a.bottom()) || w.area.asks() {
            w.near = Instant::now();
        }
        let on = w.near.elapsed() < LINGER;
        let left = w.hover.is_some() && !on_bar;
        if left {
            w.hover = None;
        }
        std::mem::replace(&mut w.bar_on, on) != on || left
    });
    if changed {
        show();
    }
}

fn take_found() {
    let all = FOUND.lock().map(|mut f| std::mem::take(&mut *f));
    let run = RUN.load(Ordering::Relaxed);
    let mut any = false;
    WATCH.with(|w| {
        if let Some(w) = w.borrow_mut().as_mut() {
            for (_, found) in all.unwrap_or_default().into_iter().filter(|f| f.0 == run) {
                w.area.found(found);
                any = true;
            }
        }
    });
    if any {
        show();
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
    show();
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
                show();
            }
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}
