//! Seconds left before a delayed shot: a small click-through mark, never in the shot itself.

use crate::toast::{blit, corner_pos, helper_window, place_area, under_cursor};
use snapling_scene::{
    COUNT_SIZE, Toast, ToastAction, ToastKind, draw_count, draw_toast, toast_at, toast_size,
};
use std::cell::Cell;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, HWND_TOPMOST, KillTimer, MA_NOACTIVATE, PostThreadMessageW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetTimer, SetWindowDisplayAffinity, SetWindowPos,
    ShowWindow, WDA_EXCLUDEFROMCAPTURE, WM_HOTKEY, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
    WM_TIMER, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
};
use windows::core::w;

thread_local! {
    static HWND_COUNT: Cell<HWND> = Cell::new(HWND::default());
    static LEFT: Cell<u32> = const { Cell::new(0) };
    static HOTKEY: Cell<i32> = const { Cell::new(0) };
    static SCALE: Cell<f32> = const { Cell::new(1.0) };
}

pub fn init() -> Result<(), String> {
    let ex =
        WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT;
    let hwnd = helper_window(w!("SnaplingCountdown"), Some(wndproc), ex)?;
    let _ = unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) };
    HWND_COUNT.set(hwnd);
    let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    let pill = helper_window(w!("SnaplingCountdownPill"), Some(pill_proc), ex)?;
    let _ = unsafe { SetWindowDisplayAffinity(pill, WDA_EXCLUDEFROMCAPTURE) };
    HWND_PILL.set(pill);
    Ok(())
}

fn render(hwnd: HWND) {
    let (scale, left) = (SCALE.get(), LEFT.get());
    let side = (COUNT_SIZE * scale).ceil() as u32;
    blit(hwnd, side, side, |pm| draw_count(pm, left, scale));
}

/// Shows `seconds`, then sends this thread the hotkey `id`. A running count stays as it is.
pub fn start(seconds: u32, id: i32) -> bool {
    let hwnd = HWND_COUNT.get();
    if hwnd.is_invalid() || LEFT.get() > 0 {
        return false;
    }
    let (_, work, scale) = under_cursor();
    let side = (COUNT_SIZE * scale).ceil() as i32;
    let x = (work.left + work.right - side) / 2;
    let y = work.top + (48.0 * scale) as i32;
    LEFT.set(seconds.max(1));
    HOTKEY.set(id);
    SCALE.set(scale);
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, side, side, SWP_NOACTIVATE);
    }
    render(hwnd);
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(Some(hwnd), 1, 1000, None);
    }
    true
}

pub fn cancel() {
    let hwnd = HWND_COUNT.get();
    LEFT.set(0);
    if !hwnd.is_invalid() {
        unsafe {
            let _ = KillTimer(Some(hwnd), 1);
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

thread_local! {
    static HWND_PILL: Cell<HWND> = Cell::new(HWND::default());
    static PILL: Cell<Option<(u8, u8, i32, f32)>> = const { Cell::new(None) };
    static HOVER: Cell<bool> = const { Cell::new(false) };
}

fn pill_kind() -> Option<(ToastKind, i32, f32)> {
    PILL.get()
        .map(|(left, total, id, scale)| (ToastKind::Countdown { left, total }, id, scale))
}

fn render_pill(hwnd: HWND) {
    let Some((kind, _, scale)) = pill_kind() else {
        return;
    };
    let (w, h) = toast_size(scale, kind, "", "");
    blit(hwnd, w, h, |pm| {
        let hover = HOVER.get().then_some(ToastAction::Cancel);
        let tt = Toast {
            scale,
            title: "",
            sub: "",
            shot: None,
            hover,
            kind,
        };
        draw_toast(pm, &tt);
    });
}

/// Pill in the notification corner: ring, seconds, «Отмена». After `seconds` and a short wait for
/// the pill to leave the screen, sends this thread the hotkey `id`.
pub fn start_pill(seconds: u32, id: i32) -> bool {
    let hwnd = HWND_PILL.get();
    if hwnd.is_invalid() || PILL.get().is_some() {
        return false;
    }
    crate::toast::close();
    let total = seconds.clamp(1, 255) as u8;
    let (r, scale, corner) = place_area();
    let kind = ToastKind::Countdown { left: total, total };
    let (w, h) = toast_size(scale, kind, "", "");
    let (x, y) = corner_pos(r, corner, w, h, scale);
    PILL.set(Some((total, total, id, scale)));
    HOVER.set(false);
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            w as i32,
            h as i32,
            SWP_NOACTIVATE,
        );
    }
    render_pill(hwnd);
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(Some(hwnd), 1, 1000, None);
    }
    true
}

fn end_pill(hwnd: HWND) {
    unsafe {
        let _ = KillTimer(Some(hwnd), 1);
        let _ = KillTimer(Some(hwnd), 2);
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
    PILL.set(None);
}

extern "system" fn pill_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            let Some((kind, _, scale)) = pill_kind() else {
                return LRESULT(0);
            };
            let on = toast_at(scale, kind, crate::lparam_point(lp)).is_some();
            if HOVER.replace(on) != on {
                render_pill(hwnd);
            }
        }
        WM_LBUTTONUP => {
            if let Some((kind, _, scale)) = pill_kind()
                && toast_at(scale, kind, crate::lparam_point(lp)) == Some(ToastAction::Cancel)
            {
                end_pill(hwnd);
            }
        }
        WM_TIMER if wp.0 == 1 => {
            let Some((left, total, id, scale)) = PILL.get() else {
                return LRESULT(0);
            };
            let left = left.saturating_sub(1);
            PILL.set(Some((left, total, id, scale)));
            if left > 0 {
                render_pill(hwnd);
            } else {
                unsafe {
                    let _ = KillTimer(Some(hwnd), 1);
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    SetTimer(Some(hwnd), 2, 150, None);
                }
            }
        }
        WM_TIMER if wp.0 == 2 => {
            let id = PILL.get().map_or(0, |p| p.2);
            end_pill(hwnd);
            let id = WPARAM(id as usize);
            let _ = unsafe { PostThreadMessageW(GetCurrentThreadId(), WM_HOTKEY, id, LPARAM(0)) };
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg != WM_TIMER {
        return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
    }
    let left = LEFT.get().saturating_sub(1);
    LEFT.set(left);
    if left > 0 {
        render(hwnd);
        return LRESULT(0);
    }
    unsafe {
        let _ = KillTimer(Some(hwnd), 1);
        let _ = ShowWindow(hwnd, SW_HIDE);
        let id = WPARAM(HOTKEY.get() as usize);
        let _ = PostThreadMessageW(GetCurrentThreadId(), WM_HOTKEY, id, LPARAM(0));
    }
    LRESULT(0)
}
