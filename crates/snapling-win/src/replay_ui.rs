//! Badge while the replay runs: a dot with the buffer length, unfolding on hover into the buffer
//! and a save button. Dragged anywhere; stays out of every capture.

use crate::lparam_point;
use crate::toast::{blit, helper_window, under_point};
use snapling_core::i18n::t;
use snapling_scene::{BADGE_DOT, BADGE_FULL, Badge, badge_on_save, draw_badge};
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

const MARGIN: i32 = 12;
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
    scale: f32,
    full: bool,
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
fn default_pos() -> POINT {
    let (work, s) = under_point(POINT::default());
    POINT {
        x: work.right - MARGIN - (BADGE_DOT.0 * s) as i32,
        y: work.top + MARGIN,
    }
}

/// Window rectangle for the state: the folded badge, or the unfolded one opening away from the
/// nearer screen edge, kept inside the work area.
fn frame(st: &State) -> RECT {
    let s = st.scale;
    let (dw, dh) = ((BADGE_DOT.0 * s) as i32, (BADGE_DOT.1 * s) as i32);
    if !st.full {
        return RECT {
            left: st.pos.x,
            top: st.pos.y,
            right: st.pos.x + dw,
            bottom: st.pos.y + dh,
        };
    }
    let (fw, fh) = ((BADGE_FULL.0 * s) as i32, (BADGE_FULL.1 * s) as i32);
    let (work, _) = under_point(st.pos);
    let right_half = st.pos.x + dw / 2 > (work.left + work.right) / 2;
    let left = if right_half {
        st.pos.x + dw - fw
    } else {
        st.pos.x
    };
    let left = left.clamp(work.left, (work.right - fw).max(work.left));
    let top = (st.pos.y + (dh - fh) / 2).clamp(work.top, (work.bottom - fh).max(work.top));
    RECT {
        left,
        top,
        right: left + fw,
        bottom: top + fh,
    }
}

fn clock(secs: u64) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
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
        let length = format!("{} {}", st.seconds, t("с"));
        let time = format!("{} / {}", clock(have), clock(u64::from(st.seconds)));
        let saved = st.saved.is_some();
        let badge = Badge {
            length: &length,
            time: &time,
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
        let (full, s) = (st.full, st.scale);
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
        blit(hwnd, w, h, |pm| draw_badge(pm, &badge, full, s));
    });
}

/// Shows the badge; `pos` is where it was last dropped.
pub fn show(seconds: u32, keys: &str, pos: Option<[i32; 2]>) {
    let hwnd = HWND_BADGE.get();
    if hwnd.is_invalid() {
        return;
    }
    STATE.with_borrow_mut(|st| {
        let pos = pos.map_or_else(default_pos, |[x, y]| POINT { x, y });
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
            scale: s,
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
                        return true;
                    }
                    return false;
                }
                let over = st.full && badge_on_save(x, st.scale);
                let changed = !st.full || over != st.over_save;
                st.full = true;
                st.over_save = over;
                changed
            });
            if redraw {
                render();
            }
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
                    st.scale = under_point(st.pos).1;
                    Some(BadgeAsk::Moved(st.pos.x, st.pos.y))
                }
                Some(_) if st.full && badge_on_save(x, st.scale) => Some(BadgeAsk::Save),
                _ => None,
            });
            if ask.is_some() {
                ASKED.set(ask);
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
            render();
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}
