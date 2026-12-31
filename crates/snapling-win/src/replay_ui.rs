//! Badge while the replay runs: a dot with the buffer start time, unfolding on hover into the buffer
//! and a save button. Dragged anywhere; stays out of every capture.

use crate::lparam_point;
use crate::toast::{blit, helper_window, under_point};
use snapling_core::i18n::{t, tf};
use snapling_scene::{BADGE_DOT, Badge, BadgeSpot, badge_size, badge_spot, draw_badge};
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, FindWindowW, GetCursorPos, GetPropW, HWND_TOPMOST, KillTimer, MA_NOACTIVATE,
    PostMessageW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetPropW, SetTimer,
    SetWindowDisplayAffinity, SetWindowPos, ShowWindow, WDA_EXCLUDEFROMCAPTURE, WM_APP,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_TIMER, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};
use windows::core::w;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadgeAsk {
    Save,
    Folder,
    Settings,
    /// Turn the replay off.
    Stop,
    /// Dropped at this desktop point (top left of the folded badge).
    Moved(i32, i32),
}

const MARGIN: i32 = 24;
/// Unfolding: quick start, soft landing.
const OPEN_FOR: Duration = Duration::from_millis(240);
/// Folding: a bit quicker, it gets out of the way.
const FOLD_FOR: Duration = Duration::from_millis(170);
const TICK_TIMER: usize = 1;
const LEAVE_TIMER: usize = 3;
/// Grace after the cursor leaves, so a slip past the edge does not fold it.
const LINGER: Duration = Duration::from_millis(120);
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
    /// Running animation: when it started and from where.
    anim: Option<(Instant, f32)>,
    /// Window rectangle last set, to move the window only when it really moves.
    placed: Option<RECT>,
    over: Option<BadgeSpot>,
    away: Option<Instant>,
    saved: Option<Instant>,
    /// Cursor and window corner when the button went down, and whether it moved since.
    drag: Option<(POINT, POINT, bool)>,
    drawn: Option<(u64, bool, Option<BadgeSpot>, u32, RECT, String)>,
}

thread_local! {
    static HWND_BADGE: Cell<HWND> = Cell::new(HWND::default());
    static STATE: RefCell<State> = RefCell::new(State::default());
    static ASKED: Cell<Option<BadgeAsk>> = const { Cell::new(None) };
    /// Seconds the replay holds when memory gave fewer than asked.
    static FIT: Cell<Option<u32>> = const { Cell::new(None) };
    static GAME_HIDDEN: Cell<bool> = const { Cell::new(false) };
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

fn ease_out(k: f32) -> f32 {
    1.0 - (1.0 - k).powi(4)
}

fn ease_in_out(k: f32) -> f32 {
    if k < 0.5 {
        4.0 * k * k * k
    } else {
        1.0 - (-2.0 * k + 2.0).powi(3) / 2.0
    }
}

/// Opens to the left: the badge sits in the right half of its screen.
fn on_right(st: &State) -> bool {
    let dw = (BADGE_DOT.0 * st.scale) as i32;
    let (work, _) = under_point(st.pos);
    st.pos.x + dw / 2 > (work.left + work.right) / 2
}

/// Window rectangle: the unfolded badge, opening away from the nearer screen edge, kept inside
/// the work area. It never changes size while animating; only the pill inside grows.
fn frame(st: &State) -> RECT {
    let s = st.scale;
    let (dw, dh) = badge_size(0.0, s);
    let (w, h) = badge_size(1.0, s);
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

/// The visible pill on the desktop, for telling whether the cursor is on it.
fn pill(st: &State) -> RECT {
    let r = frame(st);
    let (w, h) = badge_size(st.open, st.scale);
    let (w, h) = (w as i32, h as i32);
    let left = if on_right(st) { r.right - w } else { r.left };
    let top = r.top + (r.bottom - r.top - h) / 2;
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

/// Points the badge at folded or unfolded; animates from wherever it is now, so a quick
/// in-and-out reverses smoothly instead of jumping.
fn want(st: &mut State, full: bool) {
    if st.full != full {
        st.full = full;
        st.anim = Some((Instant::now(), st.open));
    }
    if !full {
        st.over = None;
    }
}

/// Advances the animation; true while it still runs.
fn step(st: &mut State) -> bool {
    let Some((start, from)) = st.anim else {
        return false;
    };
    let (to, dur, curve): (f32, Duration, fn(f32) -> f32) = if st.full {
        (1.0, OPEN_FOR, ease_out)
    } else {
        (0.0, FOLD_FOR, ease_in_out)
    };
    let k = (start.elapsed().as_secs_f32() / dur.as_secs_f32()).min(1.0);
    st.open = from + (to - from) * curve(k);
    if k >= 1.0 {
        st.open = to;
        st.anim = None;
    }
    st.anim.is_some()
}

/// Starts frame ticks when an animation runs.
fn animate(hwnd: HWND) {
    if STATE.with_borrow(|st| st.anim.is_none()) || ANIMATING.swap(true, Ordering::AcqRel) {
        return;
    }
    // A frame per display refresh: the compositor's clock, not the coarse window timer, which
    // ticks every 15.6 ms and makes the motion stutter.
    let raw = hwnd.0 as isize;
    std::thread::spawn(move || {
        while ANIMATING.load(Ordering::Acquire) {
            if unsafe { DwmFlush() }.is_err() {
                std::thread::sleep(Duration::from_millis(7));
            }
            if !FRAME_QUEUED.swap(true, Ordering::AcqRel) {
                let hwnd = HWND(raw as _);
                let _ = unsafe { PostMessageW(Some(hwnd), WM_FRAME, WPARAM(0), LPARAM(0)) };
            }
        }
    });
}

static ANIMATING: AtomicBool = AtomicBool::new(false);
/// A frame is posted and not drawn yet; a slow frame is skipped, not queued up.
/// The buffer was emptied: its length counts from now.
pub(crate) static RESTARTED: AtomicBool = AtomicBool::new(false);
static FRAME_QUEUED: AtomicBool = AtomicBool::new(false);
const WM_FRAME: u32 = WM_APP + 1;

fn render() {
    let hwnd = HWND_BADGE.get();
    STATE.with_borrow_mut(|st| {
        if RESTARTED.swap(false, Ordering::Relaxed) {
            st.begin = st.begin.map(|_| Instant::now());
        }
        if st.saved.is_some_and(|at| at.elapsed() > SAVED_FOR) {
            st.saved = None;
        }
        let r = frame(st);
        let dim = |v: i32| u32::try_from(v).ok().filter(|v| *v > 0 && *v < 16384);
        let (Some(w), Some(h)) = (dim(r.right - r.left), dim(r.bottom - r.top)) else {
            return;
        };
        let limit = FIT.get().unwrap_or(st.seconds).max(1);
        let have = st
            .begin
            .map_or(0, |b| b.elapsed().as_secs())
            .min(u64::from(limit));
        let (short, long) = since(have);
        // Both do not fit; the folded badge has the start anyway.
        let span = if limit < st.seconds {
            clock(have)
        } else {
            format!("{} · {}", tf("с {время}", &[("время", &long)]), clock(have))
        };
        let of = if limit < st.seconds {
            tf("из {n}", &[("n", &clock(u64::from(st.seconds)))])
        } else {
            String::new()
        };
        let saved = st.saved.is_some();
        let key = (have, saved, st.over, st.open.to_bits(), r, long.clone());
        if st.drawn.as_ref() == Some(&key) {
            return;
        }
        st.drawn = Some(key);
        let badge = Badge {
            since: &short,
            span: &span,
            of: &of,
            fill: have as f32 / limit as f32,
            title: t("Повтор"),
            save: if saved {
                t("Сохранено")
            } else {
                t("Сохранить")
            },
            keys: &st.keys,
            saved,
            over: st.over,
        };
        let (open, right, s) = (st.open, on_right(st), st.scale);
        if st.placed != Some(r) {
            st.placed = Some(r);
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
    GAME_HIDDEN.set(false);
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(Some(hwnd), TICK_TIMER, 500, None);
    }
}

pub fn hide() {
    let hwnd = HWND_BADGE.get();
    STATE.with_borrow_mut(|st| st.begin = None);
    unsafe {
        ANIMATING.store(false, Ordering::Release);
        for id in [TICK_TIMER, LEAVE_TIMER] {
            let _ = KillTimer(Some(hwnd), id);
        }
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

/// Window property with the megabytes the replay took from the system.
const TAKEN: windows::core::PCWSTR = w!("SnaplingReplayMb");

/// What the replay got: `short` are its seconds when they are fewer than asked.
pub fn set_fit(short: Option<u32>, mb: u32) {
    FIT.set(short);
    let hwnd = HWND_BADGE.get();
    if !hwnd.is_invalid() {
        let _ = unsafe { SetPropW(hwnd, TAKEN, Some(HANDLE(mb as usize as *mut _))) };
    }
}

/// Megabytes held by the replay of the running tray, asked from any process.
pub fn taken_mb() -> u32 {
    unsafe {
        FindWindowW(w!("SnaplingReplayBadge"), None)
            .map_or(0, |h| GetPropW(h, TAKEN).0 as usize as u32)
    }
}

/// The replay was saved: a tick on the badge for a moment.
pub fn saved() {
    // Hidden in the settings: the timer below would bring it back.
    if STATE.with_borrow(|st| st.begin.is_none()) {
        return;
    }
    STATE.with_borrow_mut(|st| st.saved = Some(Instant::now()));
    let hwnd = HWND_BADGE.get();
    if !hwnd.is_invalid() {
        render();
        unsafe { SetTimer(Some(hwnd), TICK_TIMER, 500, None) };
    }
}

/// What the badge was used for since the last call.
pub fn asked() -> Option<BadgeAsk> {
    ASKED.take()
}

fn on_pill(st: &State, p: POINT) -> bool {
    let r = pill(st);
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

/// Folds when the cursor has been off the pill for a moment.
fn fold_if_away(hwnd: HWND) {
    let at = cursor();
    STATE.with_borrow_mut(|st| {
        if st.drag.is_some() || !st.full || on_pill(st, at) {
            st.away = None;
            return;
        }
        let since = *st.away.get_or_insert_with(Instant::now);
        if since.elapsed() >= LINGER {
            st.away = None;
            want(st, false);
        }
    });
    animate(hwnd);
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = unsafe { TrackMouseEvent(&mut track) };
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
                        st.anim = None;
                        st.over = None;
                        return true;
                    }
                    return false;
                }
                let over = (st.open >= 1.0).then(|| badge_spot(x, st.scale)).flatten();
                let changed = over != st.over;
                want(st, true);
                st.over = over;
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
                Some(_) if st.open >= 1.0 => badge_spot(x, st.scale).map(|spot| match spot {
                    BadgeSpot::Save => BadgeAsk::Save,
                    BadgeSpot::Folder => BadgeAsk::Folder,
                    BadgeSpot::Settings => BadgeAsk::Settings,
                    BadgeSpot::Stop => BadgeAsk::Stop,
                }),
                _ => None,
            });
            if ask.is_some() {
                ASKED.set(ask);
            }
            render();
        }
        WM_MOUSELEAVE => {
            STATE.with_borrow_mut(|st| st.away = Some(Instant::now()));
            unsafe {
                SetTimer(Some(hwnd), LEAVE_TIMER, LINGER.as_millis() as u32, None);
            }
        }
        WM_TIMER if wp.0 == LEAVE_TIMER => {
            let _ = unsafe { KillTimer(Some(hwnd), LEAVE_TIMER) };
            fold_if_away(hwnd);
        }
        WM_FRAME => {
            FRAME_QUEUED.store(false, Ordering::Release);
            if !STATE.with_borrow_mut(step) {
                ANIMATING.store(false, Ordering::Release);
            }
            render();
        }
        WM_TIMER => {
            let game = crate::game_in_front();
            if game != GAME_HIDDEN.replace(game) {
                unsafe {
                    let _ = ShowWindow(hwnd, if game { SW_HIDE } else { SW_SHOWNOACTIVATE });
                }
            }
            if game {
                return LRESULT(0);
            }
            fold_if_away(hwnd);
            animate(hwnd);
            render();
            let idle = STATE.with_borrow(|st| {
                st.anim.is_none()
                    && st.saved.is_none()
                    && st
                        .begin
                        .is_some_and(|b| b.elapsed().as_secs() >= u64::from(st.seconds))
            });
            if idle {
                unsafe { SetTimer(Some(hwnd), TICK_TIMER, 2000, None) };
            }
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}
