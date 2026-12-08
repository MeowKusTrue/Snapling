//! Badge while the replay runs: a dot with the buffer start time, unfolding on hover into the buffer
//! and a save button. Dragged anywhere; stays out of every capture.

use crate::lparam_point;
use crate::toast::{blit, helper_window, under_point};
use snapling_core::i18n::{t, tf};
use snapling_scene::{BADGE_DOT, Badge, badge_on_save, badge_size, draw_badge};
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GetCursorPos, GetWindowRect, HWND_TOPMOST, KillTimer, MA_NOACTIVATE, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetTimer, SetWindowDisplayAffinity, SetWindowPos,
    ShowWindow, WDA_EXCLUDEFROMCAPTURE, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE,
    WM_MOUSEMOVE, WM_TIMER, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};
use windows::core::w;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadgeAsk {
    Save,
    /// Dropped at this desktop point (top left of the folded badge).
    Moved(i32, i32),
}

const MARGIN: i32 = 24;
/// Unfold and fold time.
const ANIM: Duration = Duration::from_millis(180);
const ANIM_TIMER: usize = 2;
/// How long the cursor may be away before the badge folds again.
const LINGER: Duration = Duration::from_millis(700);
const SAVED_FOR: Duration = Duration::from_millis(1800);

#[derive(Default)]
struct State {
    seconds: u32,
    keys: String,
    begin: Option<Instant>,
    /// Top left of the folded badge, desktop pixels.
    pos: POINT,
    /// Monitor DPI scale times the size from the config.
    scale: f32,
    zoom: f32,
    /// Wanted state and how far the badge is unfolded now, 0..1.
    full: bool,
    open: f32,
    tick: Option<Instant>,
    over_save: bool,
    away: Option<Instant>,
    saved: Option<Instant>,
    /// Cursor and window corner when the button went down, and whether it moved since.
    drag: Option<(POINT, POINT, bool)>,
}

thread_local! {
    static HWND_BADGE: Cell<HWND> = Cell::new(HWND::default());
    static STATE: RefCell<State> = RefCell::new(State::default());
    static ASKED: Cell<Option<BadgeAsk>> = const { Cell::new(None) };
}

pub fn init() -> Result<(), String> {
    let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    let hwnd = helper_window(w!("SnaplingReplayBadge"), Some(wndproc), ex)?;
    let _ = unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) };
    HWND_BADGE.set(hwnd);
    Ok(())
}

fn cursor() -> POINT {
    let mut p = POINT::default();
    let _ = unsafe { GetCursorPos(&mut p) };
    p
}

/// Default spot: top right of the primary work area.
fn default_pos(zoom: f32) -> POINT {
    let (work, s) = under_point(POINT::default());
    let m = (MARGIN as f32 * s) as i32;
    POINT {
        x: work.right - m - (BADGE_DOT.0 * s * zoom) as i32,
        y: work.top + m,
    }
}

fn ease(k: f32) -> f32 {
    let k = k.clamp(0.0, 1.0);
    k * k * (3.0 - 2.0 * k)
}

/// Opens to the left: the badge sits in the right half of its screen.
fn on_right(st: &State) -> bool {
    let dw = (BADGE_DOT.0 * st.scale) as i32;
    let (work, _) = under_point(st.pos);
    st.pos.x + dw / 2 > (work.left + work.right) / 2
}

/// Window rectangle for the state: the badge as far unfolded as it is now, opening away from
/// the nearer screen edge, kept inside the work area.
fn frame(st: &State) -> RECT {
    let s = st.scale;
    let (dw, dh) = badge_size(0.0, s);
    let (w, h) = badge_size(ease(st.open), s);
    let (dw, dh, w, h) = (dw as i32, dh as i32, w as i32, h as i32);
    let (work, _) = under_point(st.pos);
    let left = if on_right(st) {
        st.pos.x + dw - w
    } else {
        st.pos.x
    };
    let left = left.clamp(work.left, (work.right - w).max(work.left));
    let top = (st.pos.y + (dh - h) / 2).clamp(work.top, (work.bottom - h).max(work.top));
    RECT {
        left,
        top,
        right: left + w,
        bottom: top + h,
    }
}

fn clock(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Wall clock `ago` seconds back, as (hh:mm, hh:mm:ss).
fn since(ago: u64) -> (String, String) {
    let now = crate::local_stamp();
    let day = i64::from(now.hour) * 3600 + i64::from(now.minute) * 60 + i64::from(now.second);
    let at = (day - ago as i64).rem_euclid(86_400);
    let (h, m, s) = (at / 3600, at / 60 % 60, at % 60);
    (format!("{h:02}:{m:02}"), format!("{h:02}:{m:02}:{s:02}"))
}

/// Moves `open` toward the wanted state; true while still moving.
fn step(st: &mut State) -> bool {
    let to = if st.full { 1.0 } else { 0.0 };
    let now = Instant::now();
    let dt = st.tick.map_or(0.016, |t| (now - t).as_secs_f32());
    st.tick = Some(now);
    let d = dt / ANIM.as_secs_f32();
    st.open = if st.open < to {
        (st.open + d).min(to)
    } else {
        (st.open - d).max(to)
    };
    if st.open == to {
        st.tick = None;
    }
    st.open != to
}

/// Starts the 60 fps timer when the badge has somewhere to go.
fn animate(hwnd: HWND) {
    let moving = STATE.with_borrow(|st| st.open != if st.full { 1.0 } else { 0.0 });
    if moving {
        unsafe {
            SetTimer(Some(hwnd), ANIM_TIMER, 16, None);
        }
    }
}

fn render() {
    let hwnd = HWND_BADGE.get();
    STATE.with_borrow_mut(|st| {
        if st.saved.is_some_and(|at| at.elapsed() > SAVED_FOR) {
            st.saved = None;
        }
        let r = frame(st);
        let (w, h) = ((r.right - r.left) as u32, (r.bottom - r.top) as u32);
        let have = st
            .begin
            .map_or(0, |b| b.elapsed().as_secs())
            .min(u64::from(st.seconds));
        let (short, long) = since(have);
        let since_short = tf("с {время}", &[("время", &short)]);
        let span = format!("{} · {}", tf("с {время}", &[("время", &long)]), clock(have));
        let saved = st.saved.is_some();
        let badge = Badge {
            since: &since_short,
            span: &span,
            fill: have as f32 / st.seconds.max(1) as f32,
            title: t("Повтор"),
            save: if saved {
                t("Сохранено")
            } else {
                t("Сохранить")
            },
            keys: &st.keys,
            saved,
            over_save: st.over_save,
        };
        let (open, right, s) = (ease(st.open), on_right(st), st.scale);
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                r.left,
                r.top,
                w as i32,
                h as i32,
                SWP_NOACTIVATE,
            );
        }
        blit(hwnd, w, h, |pm| draw_badge(pm, &badge, open, right, s));
    });
}

/// Shows the badge; `pos` is where it was last dropped.
pub fn show(seconds: u32, keys: &str, pos: Option<[i32; 2]>, size: u32) {
    let hwnd = HWND_BADGE.get();
    if hwnd.is_invalid() {
        return;
    }
    STATE.with_borrow_mut(|st| {
        let zoom = size.clamp(75, 250) as f32 / 100.0;
        let pos = pos.map_or_else(|| default_pos(zoom), |[x, y]| POINT { x, y });
        let (_, s) = under_point(pos);
        let fresh = st.begin.is_none() || st.seconds != seconds;
        *st = State {
            seconds: seconds.max(1),
            keys: keys.replace("PrintScreen", "PrtScn"),
            begin: if fresh {
                Some(Instant::now())
            } else {
                st.begin
            },
            pos,
            scale: s * zoom,
            zoom,
            ..State::default()
        };
    });
    render();
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(Some(hwnd), 1, 500, None);
    }
}

pub fn hide() {
    let hwnd = HWND_BADGE.get();
    STATE.with_borrow_mut(|st| st.begin = None);
    unsafe {
        let _ = KillTimer(Some(hwnd), 1);
        let _ = KillTimer(Some(hwnd), ANIM_TIMER);
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

/// The replay was saved: a tick on the badge for a moment.
pub fn saved() {
    STATE.with_borrow_mut(|st| st.saved = Some(Instant::now()));
    if !HWND_BADGE.get().is_invalid() {
        render();
    }
}

/// What the badge was used for since the last call.
pub fn asked() -> Option<BadgeAsk> {
    ASKED.take()
}

fn inside(hwnd: HWND, p: POINT) -> bool {
    let mut r = RECT::default();
    let ok = unsafe { GetWindowRect(hwnd, &mut r).is_ok() };
    ok && p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            let x = lparam_point(lp).x as f32;
            let now = cursor();
            let redraw = STATE.with_borrow_mut(|st| {
                st.away = None;
                if let Some((from, corner, moved)) = st.drag.as_mut() {
                    let (dx, dy) = (now.x - from.x, now.y - from.y);
                    if dx.abs() + dy.abs() > 4 {
                        *moved = true;
                    }
                    if *moved {
                        st.pos = POINT {
                            x: corner.x + dx,
                            y: corner.y + dy,
                        };
                        st.full = false;
                        st.open = 0.0;
                        st.tick = None;
                        return true;
                    }
                    return false;
                }
                let over = st.open >= 1.0 && badge_on_save(x, st.scale);
                let changed = !st.full || over != st.over_save;
                st.full = true;
                st.over_save = over;
                changed
            });
            if redraw {
                render();
            }
            animate(hwnd);
        }
        WM_LBUTTONDOWN => {
            STATE.with_borrow_mut(|st| st.drag = Some((cursor(), st.pos, false)));
            unsafe {
                SetCapture(hwnd);
            }
        }
        WM_LBUTTONUP => {
            let _ = unsafe { ReleaseCapture() };
            let x = lparam_point(lp).x as f32;
            let ask = STATE.with_borrow_mut(|st| match st.drag.take() {
                Some((_, _, true)) => {
                    st.scale = under_point(st.pos).1 * st.zoom;
                    Some(BadgeAsk::Moved(st.pos.x, st.pos.y))
                }
                Some(_) if st.open >= 1.0 && badge_on_save(x, st.scale) => Some(BadgeAsk::Save),
                _ => None,
            });
            if ask.is_some() {
                ASKED.set(ask);
            }
            render();
        }
        WM_TIMER if wp.0 == ANIM_TIMER => {
            let moving = STATE.with_borrow_mut(step);
            if !moving {
                let _ = unsafe { KillTimer(Some(hwnd), ANIM_TIMER) };
            }
            render();
        }
        WM_TIMER => {
            let here = inside(hwnd, cursor());
            STATE.with_borrow_mut(|st| {
                if st.full && st.drag.is_none() && !here {
                    let since = *st.away.get_or_insert_with(Instant::now);
                    if since.elapsed() >= LINGER {
                        st.full = false;
                        st.over_save = false;
                        st.away = None;
                    }
                }
            });
            animate(hwnd);
            render();
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}
