//! Seconds left before a delayed shot or a recording: a small pill, never in the shot itself.

use crate::toast::{blit, corner_pos, helper_window, place_area};
use snapling_scene::{Toast, ToastAction, ToastKind, draw_toast, toast_at, toast_size};
use std::cell::Cell;
use std::time::Instant;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, HWND_TOPMOST, KillTimer, MA_NOACTIVATE, PostThreadMessageW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetTimer, SetWindowDisplayAffinity, SetWindowPos,
    ShowWindow, WDA_EXCLUDEFROMCAPTURE, WM_HOTKEY, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
    WM_TIMER, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};
use windows::core::w;

/// The ring runs down smoothly, not by a second at a time.
const FRAME_MS: u32 = 33;

pub fn init() -> Result<(), String> {
    let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    let pill = helper_window(w!("SnaplingCountdownPill"), Some(pill_proc), ex)?;
    let _ = unsafe { SetWindowDisplayAffinity(pill, WDA_EXCLUDEFROMCAPTURE) };
    HWND_PILL.set(pill);
    Ok(())
}

/// Stops the count as its button does.
pub fn cancel() {
    if PILL.get().is_some() {
        end_pill(HWND_PILL.get());
        CANCELLED.get()();
    }
}

thread_local! {
    static HWND_PILL: Cell<HWND> = Cell::new(HWND::default());
    static PILL: Cell<Option<(Instant, u8, i32, f32)>> = const { Cell::new(None) };
    static VIDEO: Cell<bool> = const { Cell::new(false) };
    static HOVER: Cell<bool> = const { Cell::new(false) };
    static CANCELLED: Cell<fn()> = const { Cell::new(|| {}) };
}

/// Whole seconds to show and thousandths of the ring, `gone` seconds after the start.
fn left_of(gone: f32, total: u8) -> (u8, u16) {
    let left = (f32::from(total) - gone).max(0.0);
    let ring = left / f32::from(total.max(1)) * 1000.0;
    (left.ceil() as u8, ring as u16)
}

fn pill_kind() -> Option<(ToastKind, i32, f32)> {
    PILL.get().map(|(began, total, id, scale)| {
        let (left, ring) = left_of(began.elapsed().as_secs_f32(), total);
        (
            ToastKind::Countdown {
                left,
                total,
                ring,
                video: VIDEO.get(),
            },
            id,
            scale,
        )
    })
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
/// the pill to leave the screen, sends this thread the hotkey `id`; «Отмена» calls `cancelled`.
pub fn start(seconds: u32, id: i32, video: bool, cancelled: fn()) -> bool {
    let hwnd = HWND_PILL.get();
    if hwnd.is_invalid() || PILL.get().is_some() {
        return false;
    }
    crate::toast::close();
    let total = seconds.clamp(1, 255) as u8;
    let (r, scale, corner) = place_area();
    let kind = ToastKind::Countdown {
        left: total,
        total,
        ring: 1000,
        video,
    };
    let (w, h) = toast_size(scale, kind, "", "");
    let (x, y) = corner_pos(r, corner, w, h, scale);
    PILL.set(Some((Instant::now(), total, id, scale)));
    HOVER.set(false);
    CANCELLED.set(cancelled);
    VIDEO.set(video);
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
        SetTimer(Some(hwnd), 1, FRAME_MS, None);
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
                CANCELLED.get()();
            }
        }
        WM_TIMER if wp.0 == 1 => {
            let Some((ToastKind::Countdown { left, .. }, ..)) = pill_kind() else {
                return LRESULT(0);
            };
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

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, MSG};

    /// Shows the pill in the corner for a second: how many times the ring moved.
    #[test]
    #[ignore]
    fn ring_live() {
        init().unwrap();
        assert!(start(1, 77, true, || {}));
        let (mut msg, mut rings, t0) = (MSG::default(), Vec::new(), Instant::now());
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() && msg.message != WM_HOTKEY {
            unsafe { DispatchMessageW(&msg) };
            if let Some((ToastKind::Countdown { ring, .. }, ..)) = pill_kind() {
                rings.push(ring);
            }
        }
        rings.dedup();
        println!("{} steps in {:?}: {rings:?}", rings.len(), t0.elapsed());
        assert!(rings.len() > 15);
    }

    #[test]
    fn the_ring_runs_between_the_seconds() {
        assert_eq!(left_of(0.0, 3), (3, 1000));
        assert_eq!(left_of(0.75, 3), (3, 750));
        assert_eq!(left_of(1.5, 3), (2, 500));
        assert_eq!(left_of(3.2, 3), (0, 0));
    }
}
