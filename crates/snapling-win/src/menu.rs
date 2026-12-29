//! Tray menu, `assets/design/TrayPlus.dc.html`: a layered popup in the tray process.
//! It takes focus so that a click anywhere else closes it; drawing comes from `snapling-scene`.

use crate::lparam_point;
use crate::toast::{blit, helper_window, under_cursor};
use snapling_scene::{
    MENU_SHADOW, MenuIcon, MenuRow, draw_menu, menu_at, menu_pick, menu_side, menu_size, menu_step,
};
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetDoubleClickTime, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_DOWN, VK_ESCAPE, VK_LEFT,
    VK_RETURN, VK_RIGHT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, HWND_TOPMOST, SW_HIDE, SW_SHOW, SWP_NOACTIVATE, SetForegroundWindow,
    SetWindowPos, ShowWindow, WA_INACTIVE, WM_ACTIVATE, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_RBUTTONUP, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};
use windows::core::w;

const GAP: f32 = 12.0;
/// A press on the tray icon closes the open menu; its release must not reopen it.
const REOPEN: Duration = Duration::from_millis(250);

struct State {
    rows: Vec<MenuRow>,
    scale: f32,
    light: bool,
    hover: Option<(usize, usize)>,
}

thread_local! {
    static HWND_MENU: Cell<HWND> = Cell::new(HWND::default());
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    static DOWN: Cell<Option<PartId>> = const { Cell::new(None) };
    static PICKED: Cell<Option<MenuIcon>> = const { Cell::new(None) };
    static CLOSED: Cell<Option<Instant>> = const { Cell::new(None) };
    static OPENED: Cell<Option<Instant>> = const { Cell::new(None) };
    static ANCHOR: Cell<Option<(POINT, RECT, f32)>> = const { Cell::new(None) };
}

pub fn init() -> Result<(), String> {
    let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
    HWND_MENU.set(helper_window(w!("SnaplingMenu"), Some(wndproc), ex)?);
    Ok(())
}

/// What the user chose since the last call.
pub fn picked() -> Option<MenuIcon> {
    PICKED.take()
}

pub fn show(rows: Vec<MenuRow>, light: bool) {
    open(rows, light, false);
}

/// The menu again after a choice that keeps it open, where it was.
pub fn reshow(rows: Vec<MenuRow>, light: bool) {
    open(rows, light, true);
}

/// Closes the menu; nothing is picked.
pub fn close() {
    if is_open() {
        hide(HWND_MENU.get());
    }
}

pub fn is_open() -> bool {
    STATE.with(|s| s.borrow().is_some())
}

/// New rows for the open menu, without taking the focus; nothing when it is closed.
pub fn refresh(rows: Vec<MenuRow>) {
    let light = STATE.with(|s| s.borrow().as_ref().map(|s| s.light));
    if let Some(light) = light {
        place(HWND_MENU.get(), rows, light, true);
    }
}

fn open(rows: Vec<MenuRow>, light: bool, keep: bool) {
    let hwnd = HWND_MENU.get();
    let reopened = !keep && CLOSED.get().is_some_and(|t| t.elapsed() < REOPEN);
    if hwnd.is_invalid() || reopened {
        return;
    }
    place(hwnd, rows, light, keep);
    if !keep {
        OPENED.set(Some(Instant::now()));
    }
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
}

fn place(hwnd: HWND, mut rows: Vec<MenuRow>, light: bool, keep: bool) {
    let anchor = match ANCHOR.get() {
        Some(a) if keep => a,
        _ => under_cursor(),
    };
    ANCHOR.set(Some(anchor));
    let (cursor, work, scale) = anchor;
    // Too tall for the screen: the last shot goes first, the bottom must stay.
    let room = (work.bottom - work.top) as f32 - 2.0 * GAP * scale;
    if menu_size(&rows, scale).1 as f32 - 2.0 * MENU_SHADOW * scale > room {
        rows.retain(|r| !matches!(r, MenuRow::Last(..)));
    }
    let (w, h) = menu_size(&rows, scale);
    let (w, h) = (w as i32, h as i32);
    let gap = (GAP * scale) as i32 - (MENU_SHADOW * scale) as i32;
    let x = (cursor.x - w / 2).clamp(work.left + gap, (work.right - gap - w).max(work.left + gap));
    let y = if cursor.y > (work.top + work.bottom) / 2 {
        work.bottom - gap - h
    } else {
        work.top + gap
    }
    .max(work.top + gap);
    let hover = if keep {
        STATE
            .with(|s| s.borrow().as_ref().and_then(|s| part_id(&s.rows, s.hover?)))
            .and_then(|id| find_part(&rows, id))
    } else {
        None
    };
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            rows,
            scale,
            light,
            hover,
        })
    });
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
    }
    render(hwnd);
}

fn second_press() -> bool {
    let quick = u128::from(unsafe { GetDoubleClickTime() });
    let (was, now) = (ANCHOR.get(), under_cursor());
    OPENED
        .take()
        .is_some_and(|t| t.elapsed().as_millis() < quick)
        && was.is_some_and(|(p, ..)| (p.x - now.0.x).abs() <= 4 && (p.y - now.0.y).abs() <= 4)
}

fn hide(hwnd: HWND) {
    if STATE.with(|s| s.borrow_mut().take()).is_some() {
        CLOSED.set(Some(Instant::now()));
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

fn render(hwnd: HWND) {
    STATE.with(|st| {
        let st = st.borrow();
        let Some(s) = st.as_ref() else { return };
        let (w, h) = menu_size(&s.rows, s.scale);
        blit(hwnd, w, h, |pm| {
            draw_menu(pm, &s.rows, s.scale, s.hover, s.light);
        });
    });
}

fn set_hover(hwnd: HWND, hover: Option<(usize, usize)>) {
    let changed = STATE.with(|s| {
        s.borrow_mut()
            .as_mut()
            .is_some_and(|s| std::mem::replace(&mut s.hover, hover) != hover)
    });
    if changed {
        render(hwnd);
    }
}

/// What a part is, whatever row it stands in: rows come and go in the open menu.
type PartId = (std::mem::Discriminant<MenuRow>, MenuIcon);

fn part_id(rows: &[MenuRow], (i, k): (usize, usize)) -> Option<PartId> {
    let row = rows.get(i)?;
    Some((std::mem::discriminant(row), menu_pick(row, k)?))
}

fn find_part(rows: &[MenuRow], id: PartId) -> Option<(usize, usize)> {
    (0..rows.len())
        .flat_map(|i| (0..5).map(move |k| (i, k)))
        .find(|&at| part_id(rows, at) == Some(id))
}

fn id_at(lp: LPARAM) -> Option<PartId> {
    let at = part_at(lp)?;
    STATE.with(|s| part_id(&s.borrow().as_ref()?.rows, at))
}

fn part_at(lp: LPARAM) -> Option<(usize, usize)> {
    let p = lparam_point(lp);
    STATE.with(|s| {
        let s = s.borrow();
        let s = s.as_ref()?;
        menu_at(&s.rows, s.scale, p)
    })
}

/// Arrows: Up and Down between rows, Left and Right inside one.
fn step(hwnd: HWND, key: u16) {
    let next = STATE.with(|s| {
        let s = s.borrow();
        let s = s.as_ref()?;
        match key {
            k if k == VK_DOWN.0 => menu_step(&s.rows, s.hover, true),
            k if k == VK_UP.0 => menu_step(&s.rows, s.hover, false),
            k => menu_side(&s.rows, s.hover, k == VK_RIGHT.0).or(s.hover),
        }
    });
    set_hover(hwnd, next);
}

fn choose(hwnd: HWND, at: Option<(usize, usize)>) {
    let Some(chosen) =
        at.and_then(|(i, k)| STATE.with(|s| menu_pick(s.borrow().as_ref()?.rows.get(i)?, k)))
    else {
        return;
    };
    let stays = matches!(
        chosen,
        MenuIcon::RecordOpts
            | MenuIcon::Opt(_)
            | MenuIcon::Seconds(_)
            | MenuIcon::Replay
            | MenuIcon::SaveReplay
            | MenuIcon::Pause
    );
    if !stays {
        hide(hwnd);
    }
    PICKED.set(Some(chosen));
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => {
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = unsafe { TrackMouseEvent(&mut track) };
            set_hover(hwnd, part_at(lp));
        }
        WM_MOUSELEAVE => set_hover(hwnd, None),
        // The menu may cover its icon: the second press of a double click lands here.
        WM_LBUTTONDOWN if second_press() => {
            hide(hwnd);
            PICKED.set(Some(MenuIcon::History));
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN => DOWN.set(id_at(lp)),
        WM_LBUTTONUP | WM_RBUTTONUP => {
            let down = DOWN.take();
            if down.is_some() && down == id_at(lp) {
                choose(hwnd, part_at(lp));
            }
        }
        WM_ACTIVATE if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE => hide(hwnd),
        WM_KEYDOWN => match wp.0 as u16 {
            k if k == VK_ESCAPE.0 => hide(hwnd),
            k if [VK_DOWN.0, VK_UP.0, VK_LEFT.0, VK_RIGHT.0].contains(&k) => step(hwnd, k),
            k if k == VK_RETURN.0 => {
                let at = STATE.with(|s| s.borrow().as_ref()?.hover);
                choose(hwnd, at);
            }
            _ => {}
        },
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}
