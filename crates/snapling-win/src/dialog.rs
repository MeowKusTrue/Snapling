use crate::toast::{
    HIDDEN, blit, corner_pos, cursor_inside, helper_window, place_area, under_cursor,
};
use snapling_core::config::Corner;
use snapling_scene::{DialogHit, DialogKind, DialogLayout, dialog_at, dialog_layout, draw_dialog};
use std::cell::RefCell;
use std::sync::Mutex;
use std::sync::atomic::Ordering;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, HWND_TOPMOST, KillTimer,
    MA_NOACTIVATE, MSG, PostMessageW, PostQuitMessage, PostThreadMessageW, SW_SHOW,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetForegroundWindow, SetTimer, SetWindowDisplayAffinity,
    SetWindowPos, ShowWindow, TranslateMessage, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WM_APP, WM_CLOSE,
    WM_DESTROY, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_TIMER,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};
use windows::core::w;

const LIFE_MS: u32 = 12_000;

struct Shared {
    hwnd: isize,
    kind: DialogKind,
    text: String,
    pending: bool,
}

struct Dlg {
    kind: DialogKind,
    scale: f32,
    lay: DialogLayout,
    hover: Option<DialogHit>,
    answer: bool,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared {
    hwnd: 0,
    kind: DialogKind::Warn,
    text: String::new(),
    pending: false,
});

thread_local! {
    static STATE: RefCell<Option<Dlg>> = const { RefCell::new(None) };
}

pub fn warn(text: &str) {
    notify(DialogKind::Warn, text);
}

pub fn warn_wait(text: &str) {
    notify(DialogKind::Warn, text);
    while SHARED.lock().is_ok_and(|s| s.hwnd != 0) {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

pub fn error(text: &str) {
    notify(DialogKind::Error, text);
}

fn notify(kind: DialogKind, text: &str) {
    let Ok(mut s) = SHARED.lock() else { return };
    // One still on the screen stays above the new one.
    if s.text.is_empty() || s.text.len() > 800 {
        s.text = text.to_string();
    } else if !s.text.contains(text) {
        s.text = format!("{}\n\n{text}", s.text);
    }
    s.kind = kind;
    s.pending = true;
    match s.hwnd {
        0 => {
            s.hwnd = -1;
            std::thread::spawn(notice_thread);
        }
        -1 => {}
        h => {
            let _ = unsafe { PostMessageW(Some(HWND(h as _)), WM_APP, WPARAM(0), LPARAM(0)) };
        }
    }
}

fn notice_thread() {
    let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    let Ok(hwnd) = helper_window(w!("SnaplingDialog"), Some(wndproc), ex) else {
        if let Ok(mut s) = SHARED.lock() {
            s.hwnd = 0;
        }
        return;
    };
    affinity(hwnd);
    if let Ok(mut s) = SHARED.lock() {
        s.hwnd = hwnd.0 as isize;
    }
    on_app(hwnd);
    pump();
}

/// The pump of a question on the tray's thread. Messages for the thread itself, such as a finished
/// recording, wait for the tray's own loop; a hotkey answers «no» and runs after that.
fn pump_ask(hwnd: HWND) {
    let mut kept = Vec::new();
    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        // Timers of the thread come again by themselves.
        if msg.hwnd.is_invalid() && msg.message != WM_TIMER {
            kept.push((msg.message, msg.wParam, msg.lParam));
            if msg.message == WM_HOTKEY {
                let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            }
            continue;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    let me = unsafe { GetCurrentThreadId() };
    for (m, w, l) in kept {
        let _ = unsafe { PostThreadMessageW(me, m, w, l) };
    }
}

fn pump() {
    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn affinity(hwnd: HWND) {
    let mode = if HIDDEN.load(Ordering::Relaxed) {
        WDA_EXCLUDEFROMCAPTURE
    } else {
        WDA_NONE
    };
    let _ = unsafe { SetWindowDisplayAffinity(hwnd, mode) };
}

/// Yes/No question; `true` = Yes.
pub fn ask(text: &str) -> bool {
    let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
    let Ok(hwnd) = helper_window(w!("SnaplingDialog"), Some(wndproc), ex) else {
        return false;
    };
    affinity(hwnd);
    show(hwnd, DialogKind::Ask, text);
    unsafe {
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
    }
    pump_ask(hwnd);
    STATE.with(|s| s.borrow_mut().take().is_some_and(|d| d.answer))
}

fn show(hwnd: HWND, kind: DialogKind, text: &str) {
    let ask = kind == DialogKind::Ask;
    let (r, scale, corner) = if ask {
        let (_, r, scale) = under_cursor();
        (r, scale, Corner::BottomRight)
    } else {
        place_area()
    };
    let lay = dialog_layout(scale, kind, text);
    let (w, h) = lay.size;
    let (x, y) = if ask {
        (
            (r.left + r.right - w as i32) / 2,
            (r.top + r.bottom - h as i32) / 2,
        )
    } else {
        corner_pos(r, corner, w, h, scale)
    };
    STATE.with(|s| {
        *s.borrow_mut() = Some(Dlg {
            kind,
            scale,
            lay,
            hover: None,
            answer: false,
        })
    });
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
    render(hwnd);
    unsafe {
        let _ = ShowWindow(hwnd, if ask { SW_SHOW } else { SW_SHOWNOACTIVATE });
    }
}

fn on_app(hwnd: HWND) {
    let (kind, text) = match SHARED.lock() {
        Ok(mut s) => {
            s.pending = false;
            (s.kind, s.text.clone())
        }
        Err(_) => return,
    };
    show(hwnd, kind, &text);
    unsafe { SetTimer(Some(hwnd), 1, LIFE_MS, None) };
}

fn render(hwnd: HWND) {
    STATE.with(|st| {
        let st = st.borrow();
        let Some(d) = st.as_ref() else { return };
        blit(hwnd, d.lay.size.0, d.lay.size.1, |pm| {
            draw_dialog(pm, d.scale, d.kind, &d.lay, d.hover);
        });
    });
}

fn kind() -> Option<DialogKind> {
    STATE.with(|s| s.borrow().as_ref().map(|d| d.kind))
}

fn finish(hwnd: HWND, answer: bool) {
    STATE.with(|s| {
        if let Some(d) = s.borrow_mut().as_mut() {
            d.answer = answer;
        }
    });
    if kind() != Some(DialogKind::Ask)
        && SHARED.lock().is_ok_and(|mut s| {
            let again = s.pending;
            if !again {
                s.text.clear();
                s.hwnd = 0;
            }
            again
        })
    {
        on_app(hwnd);
        return;
    }
    unsafe {
        let _ = KillTimer(Some(hwnd), 1);
        let _ = DestroyWindow(hwnd);
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE if kind() != Some(DialogKind::Ask) => {
            return LRESULT(MA_NOACTIVATE as isize);
        }
        WM_APP => on_app(hwnd),
        WM_MOUSEMOVE => {
            let p = crate::lparam_point(lp);
            let changed = STATE.with(|s| {
                s.borrow_mut().as_mut().is_some_and(|d| {
                    let hover = dialog_at(&d.lay, p);
                    std::mem::replace(&mut d.hover, hover) != hover
                })
            });
            if changed {
                render(hwnd);
            }
        }
        WM_LBUTTONUP => {
            let p = crate::lparam_point(lp);
            let hit = STATE.with(|s| s.borrow().as_ref().map(|d| (d.kind, dialog_at(&d.lay, p))));
            match hit {
                Some((DialogKind::Ask, Some(DialogHit::Button(0)))) => finish(hwnd, true),
                Some((DialogKind::Ask, Some(_))) => finish(hwnd, false),
                Some((DialogKind::Ask, None)) | None => {}
                Some(_) => finish(hwnd, true),
            }
        }
        WM_KEYDOWN if kind() == Some(DialogKind::Ask) => match wp.0 as u16 {
            x if x == VK_RETURN.0 => finish(hwnd, true),
            x if x == VK_ESCAPE.0 => finish(hwnd, false),
            _ => {}
        },
        WM_CLOSE => finish(hwnd, false),
        WM_TIMER if kind() != Some(DialogKind::Ask) && !cursor_inside(hwnd) => finish(hwnd, true),
        WM_TIMER => {}
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}
