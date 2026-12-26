//! Card of an update in the corner of the notifications: a layered window in the tray process.
//! It never takes focus and stays until a button is pressed; drawing comes from `snapling-scene`.

use crate::lparam_point;
use crate::toast::{blit, corner_pos, helper_window, place_area};
use snapling_scene::{UPDATE_SHADOW, UpdateAsk, UpdateCard, draw_update, update_at, update_size};
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, HWND_TOPMOST, MA_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SetWindowDisplayAffinity, SetWindowPos, ShowWindow, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};
use windows::core::w;

/// New buttons take no clicks this long.
const SETTLE: Duration = Duration::from_millis(500);

struct State {
    card: UpdateCard,
    scale: f32,
    hover: Option<UpdateAsk>,
}

thread_local! {
    static HWND_CARD: Cell<HWND> = Cell::new(HWND::default());
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    /// The button the mouse went down on: only its own release counts.
    static DOWN: Cell<Option<UpdateAsk>> = const { Cell::new(None) };
    /// When the buttons changed: a click meant for the old ones is dropped.
    static CHANGED: Cell<Option<Instant>> = const { Cell::new(None) };
    static ASKED: Cell<Option<UpdateAsk>> = const { Cell::new(None) };
}

pub fn init() -> Result<(), String> {
    let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    HWND_CARD.set(helper_window(w!("SnaplingUpdate"), Some(wndproc), ex)?);
    Ok(())
}

/// The button pressed since the last call. The card stays: the caller says what comes next.
pub fn asked() -> Option<UpdateAsk> {
    ASKED.take()
}

/// A button waits for [`asked`].
pub fn is_asked() -> bool {
    ASKED.get().is_some()
}

pub fn is_open() -> bool {
    STATE.with(|s| s.borrow().is_some())
}

/// Shows the card, or puts new words on the open one.
pub fn show(card: UpdateCard) {
    let hwnd = HWND_CARD.get();
    if hwnd.is_invalid() || STATE.with(|s| s.borrow().as_ref().is_some_and(|s| s.card == card)) {
        return;
    }
    let (work, scale, corner) = place_area();
    let (w, h) = update_size(&card, scale);
    let edge = (UPDATE_SHADOW * scale) as i32;
    let bare = |v: u32| v - 2 * edge as u32;
    let (x, y) = corner_pos(work, corner, bare(w), bare(h), scale);
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        // The buttons under the pointer may be other ones now.
        let same = s.as_ref().is_some_and(|s| {
            s.card.buttons == card.buttons && update_size(&s.card, s.scale) == (w, h)
        });
        let hover = s.as_ref().and_then(|s| s.hover).filter(|_| same);
        if !same {
            DOWN.set(None);
            CHANGED.set(Some(Instant::now()));
        }
        *s = Some(State { card, scale, hover });
    });
    let mode = if crate::toast::HIDDEN.load(std::sync::atomic::Ordering::Relaxed) {
        WDA_EXCLUDEFROMCAPTURE
    } else {
        WDA_NONE
    };
    unsafe {
        let _ = SetWindowDisplayAffinity(hwnd, mode);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x - edge,
            y - edge,
            w as i32,
            h as i32,
            SWP_NOACTIVATE,
        );
    }
    render(hwnd);
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

pub fn close() {
    if STATE.with(|s| s.borrow_mut().take()).is_some() {
        unsafe {
            let _ = ShowWindow(HWND_CARD.get(), SW_HIDE);
        }
    }
}

fn render(hwnd: HWND) {
    STATE.with(|s| {
        let s = s.borrow();
        let Some(s) = s.as_ref() else { return };
        let (w, h) = update_size(&s.card, s.scale);
        blit(hwnd, w, h, |pm| draw_update(pm, &s.card, s.scale, s.hover));
    });
}

fn set_hover(hwnd: HWND, hover: Option<UpdateAsk>) {
    let changed = STATE.with(|s| {
        s.borrow_mut()
            .as_mut()
            .is_some_and(|s| std::mem::replace(&mut s.hover, hover) != hover)
    });
    if changed {
        render(hwnd);
    }
}

fn ask_at(lp: LPARAM) -> Option<UpdateAsk> {
    let p = lparam_point(lp);
    STATE.with(|s| {
        let s = s.borrow();
        let s = s.as_ref()?;
        update_at(&s.card, s.scale, p)
    })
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
            set_hover(hwnd, ask_at(lp));
        }
        WM_MOUSELEAVE => set_hover(hwnd, None),
        WM_LBUTTONDOWN => {
            let settled = CHANGED.get().is_none_or(|t| t.elapsed() > SETTLE);
            DOWN.set(ask_at(lp).filter(|_| settled));
        }
        WM_LBUTTONUP => {
            let down = DOWN.take();
            if down.is_some() && down == ask_at(lp) {
                ASKED.set(down);
            }
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}
