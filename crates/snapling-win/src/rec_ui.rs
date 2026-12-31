//! What shows during a recording or a long shot: a frame around the area and a pill with the
//! time, or the bar of a long shot. Both stay out of the capture.

use crate::lparam_point;
use crate::record::long;
use crate::toast::{blit, helper_window, under_point};
use snapling_core::i18n::{t, tf};
use snapling_core::selection::Rect;
use snapling_scene::{
    LONG_SIZE, PILL_SIZE, draw_long, draw_pill, draw_rec_frame, long_button, pill_button,
};
use std::cell::Cell;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Instant;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DefWindowProcW, GetMessageW, GetWindowRect, HWND_TOPMOST, IsWindowVisible,
    KillTimer, LLMHF_INJECTED, MA_NOACTIVATE, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, PeekMessageW,
    PostThreadMessageW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetTimer,
    SetWindowDisplayAffinity, SetWindowPos, SetWindowsHookExW, ShowWindow, UnhookWindowsHookEx,
    WDA_EXCLUDEFROMCAPTURE, WH_MOUSE_LL, WINDOW_EX_STYLE, WM_LBUTTONUP, WM_MOUSEACTIVATE,
    WM_MOUSEWHEEL, WM_QUIT, WM_TIMER, WM_USER, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT,
};
use windows::core::{PCWSTR, w};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    Stop,
    Pause,
    Cancel,
}

/// Frame thickness outside the area, so it never lands in a frame.
const EDGE: i32 = 4;
/// The pill, for threads other than the one that owns it.
static PILL_WINDOW: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    static FRAME: Cell<HWND> = Cell::new(HWND::default());
    static PILL: Cell<HWND> = Cell::new(HWND::default());
    static ASKED: Cell<Option<Ask>> = const { Cell::new(None) };
    static SCROLLING: Cell<bool> = const { Cell::new(false) };
    /// The thread holding the wheel hook.
    static WHEEL: Cell<Option<u32>> = const { Cell::new(None) };
    static SCALE: Cell<f32> = const { Cell::new(1.0) };
    static BEGIN: Cell<Option<Instant>> = const { Cell::new(None) };
    /// Since when the recording is paused.
    static PAUSED: Cell<Option<Instant>> = const { Cell::new(None) };
}

fn window(class: PCWSTR, extra: WINDOW_EX_STYLE) -> Result<HWND, String> {
    let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | extra;
    let hwnd = helper_window(class, Some(wndproc), ex)?;
    let _ = unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) };
    Ok(hwnd)
}

pub fn init() -> Result<(), String> {
    FRAME.set(window(w!("SnaplingRecordFrame"), WS_EX_TRANSPARENT)?);
    PILL.set(window(w!("SnaplingRecordPill"), WINDOW_EX_STYLE(0))?);
    PILL_WINDOW.store(PILL.get().0 as isize, Ordering::Relaxed);
    Ok(())
}

pub(crate) fn over_pill(p: POINT) -> bool {
    let pill = HWND(PILL_WINDOW.load(Ordering::Relaxed) as *mut _);
    let mut r = RECT::default();
    !pill.is_invalid()
        && unsafe { IsWindowVisible(pill).as_bool() && GetWindowRect(pill, &mut r).is_ok() }
        && (r.left..r.right).contains(&p.x)
        && (r.top..r.bottom).contains(&p.y)
}

fn label() -> (String, Option<String>) {
    let secs = BEGIN.get().map_or(0, |b| match PAUSED.get() {
        Some(p) => p.duration_since(b).as_secs(),
        None => b.elapsed().as_secs(),
    });
    (
        t("Стоп").to_string(),
        Some(format!("{}:{:02}", secs / 60, secs % 60)),
    )
}

fn render_long(hwnd: HWND, s: f32) {
    let on = |v: &std::sync::atomic::AtomicBool| v.load(Ordering::Relaxed);
    let (hand, lost) = (on(&long::HAND), on(&long::LOST));
    let label = if lost {
        t("Слишком быстро, прокрути чуть назад")
    } else if hand {
        t("Крути колесо, я склею")
    } else if on(&long::AWAY) {
        t("Верни курсор на страницу")
    } else {
        t("Прокручиваю")
    };
    let rows = tf("{n} px", &[("n", &long::ROWS.load(Ordering::Relaxed))]);
    let mode = if hand {
        t("Авто")
    } else {
        t("Вручную")
    };
    let (w, h) = ((LONG_SIZE.0 * s) as u32, (LONG_SIZE.1 * s) as u32);
    blit(hwnd, w, h, |pm| {
        draw_long(pm, label, &rows, [mode, t("Готово")], lost, s)
    });
}

/// The user turned the wheel: from here it is theirs.
extern "system" fn wheel_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && wp.0 as u32 == WM_MOUSEWHEEL {
        let info = unsafe { &*(lp.0 as *const MSLLHOOKSTRUCT) };
        // Our own turns are marked as injected.
        if info.flags & LLMHF_INJECTED == 0 {
            long::HAND.store(true, Ordering::Relaxed);
        }
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

/// Hooks the wheel on a thread of its own: on the UI thread every mouse move of the system would
/// wait for it. Returns that thread, to be quit.
fn hook_wheel() -> Option<u32> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || unsafe {
        let Ok(hook) = SetWindowsHookExW(WH_MOUSE_LL, Some(wheel_proc), None, 0) else {
            return;
        };
        let mut msg = MSG::default();
        // Makes the queue before anyone may post to it.
        let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
        let _ = tx.send(GetCurrentThreadId());
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {}
        let _ = UnhookWindowsHookEx(hook);
    });
    rx.recv().ok()
}

fn render_pill() {
    let hwnd = PILL.get();
    let s = SCALE.get();
    if SCROLLING.get() {
        return render_long(hwnd, s);
    }
    let (w, h) = ((PILL_SIZE.0 * s) as u32, (PILL_SIZE.1 * s) as u32);
    let pause = if PAUSED.get().is_some() {
        t("Дальше")
    } else {
        t("Пауза")
    };
    let buttons = [pause, t("Удалить")];
    let (head, time) = label();
    blit(hwnd, w, h, |pm| {
        draw_pill(pm, &head, time.as_deref(), &buttons, s)
    });
}

/// Paused or going on again: the time stops and the button reads «Дальше».
pub fn set_paused(on: bool) {
    match (on, PAUSED.get(), BEGIN.get()) {
        (true, None, _) => PAUSED.set(Some(Instant::now())),
        // The pause is left out of the time by starting it that much later.
        (false, Some(p), Some(b)) => {
            BEGIN.set(Some(b + p.elapsed()));
            PAUSED.set(None);
        }
        _ => {}
    }
    render_pill();
}

pub fn slept(time: std::time::Duration) {
    BEGIN.set(BEGIN.get().map(|b| b + time));
}

pub fn began(at: Instant) {
    if PAUSED.get().is_none() {
        BEGIN.set(Some(at));
    }
}

/// Marks `area` (desktop pixels). `scrolling`: a long shot, with a bar of its own.
pub fn show(area: Rect, scrolling: bool) {
    let (frame, pill) = (FRAME.get(), PILL.get());
    if frame.is_invalid() || pill.is_invalid() {
        return;
    }
    let centre = POINT {
        x: area.left + area.width / 2,
        y: area.top + area.height / 2,
    };
    let (work, s) = under_point(centre);
    ASKED.set(None);
    SCROLLING.set(scrolling);
    SCALE.set(s);
    let (fw, fh) = (area.width + EDGE * 2, area.height + EDGE * 2);
    let dim = |v: i32| u32::try_from(v).ok().filter(|v| *v > 0 && *v < 16384);
    let (Some(fwu), Some(fhu)) = (dim(fw), dim(fh)) else {
        return;
    };
    BEGIN.set(Some(Instant::now()));
    PAUSED.set(None);
    let size = if scrolling { LONG_SIZE } else { PILL_SIZE };
    let (pw, ph) = ((size.0 * s) as i32, (size.1 * s) as i32);
    let px = (area.left + (area.width - pw) / 2)
        .min(work.right - pw)
        .max(work.left);
    let above = area.top - ph - EDGE * 3;
    let py = if above >= work.top {
        above
    } else {
        area.bottom() + EDGE * 3
    };
    let py = py.min(work.bottom - ph);
    unsafe {
        let place = |h: HWND, x, y, w, ht| {
            let _ = SetWindowPos(h, Some(HWND_TOPMOST), x, y, w, ht, SWP_NOACTIVATE);
        };
        place(frame, area.left - EDGE, area.top - EDGE, fw, fh);
        place(pill, px, py, pw, ph);
    }
    blit(frame, fwu, fhu, draw_rec_frame);
    render_pill();
    unsafe {
        let _ = ShowWindow(frame, SW_SHOWNOACTIVATE);
        let _ = ShowWindow(pill, SW_SHOWNOACTIVATE);
        SetTimer(Some(pill), 1, if scrolling { 100 } else { 500 }, None);
        if scrolling && WHEEL.get().is_none() {
            WHEEL.set(hook_wheel());
        }
    }
}

pub fn hide() {
    let (frame, pill) = (FRAME.get(), PILL.get());
    unsafe {
        if let Some(thread) = WHEEL.take() {
            let _ = PostThreadMessageW(thread, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        let _ = KillTimer(Some(pill), 1);
        let _ = ShowWindow(frame, SW_HIDE);
        let _ = ShowWindow(pill, SW_HIDE);
    }
}

/// What the pill was clicked for since the last call.
pub fn asked() -> Option<Ask> {
    ASKED.take()
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_TIMER => render_pill(),
        WM_LBUTTONUP if SCROLLING.get() => {
            match long_button(lparam_point(lp).x as f32, SCALE.get()) {
                Some(0) => {
                    long::HAND.fetch_xor(true, Ordering::Relaxed);
                    long::LOST.store(false, Ordering::Relaxed);
                }
                Some(_) => long::END.store(1, Ordering::Relaxed),
                None => {}
            }
            render_pill();
        }
        WM_LBUTTONUP => {
            let width = PILL_SIZE.0 * SCALE.get();
            let ask = match pill_button(lparam_point(lp).x as f32, width, 2) {
                None => Ask::Stop,
                Some(0) => Ask::Pause,
                Some(_) => Ask::Cancel,
            };
            ASKED.set(Some(ask));
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grab;

    /// `cargo test -p snapling-win rec_ui -- --ignored --nocapture`: shows the frame and the pill
    /// for a moment and looks at the screen through the capture a recording uses.
    #[test]
    #[ignore]
    fn the_pill_stays_out_of_the_capture() {
        init().unwrap();
        let area = Rect {
            left: 40,
            top: 200,
            width: 400,
            height: 200,
        };
        let before = grab(area.left, 120, 400, 100, false).unwrap();
        show(area, false);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let during = grab(area.left, 120, 400, 100, false).unwrap();
        hide();
        let changed = before
            .as_chunks::<4>()
            .0
            .iter()
            .zip(during.as_chunks::<4>().0)
            .filter(|(a, b)| a != b)
            .count();
        assert!(changed < 2000, "{changed} pixels changed");
    }
}
