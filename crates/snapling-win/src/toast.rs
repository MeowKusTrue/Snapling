//! Notification after a shot, `assets/design/Toast.dc.html`: a layered window in the tray process.
//! It never takes focus and leaves by itself; drawing comes from `snapling-scene`.

use crate::{Image, dib_header};
use snapling_core::config::Corner;
use snapling_scene::{
    Toast, ToastAction, ToastKind, draw_toast, toast_at, toast_size, toast_thumb,
};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BLENDFUNCTION, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromPoint, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetCursorPos, GetWindowRect, HWND_TOPMOST, IDC_ARROW,
    KillTimer, LoadCursorW, MA_NOACTIVATE, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetTimer, SetWindowDisplayAffinity, SetWindowPos,
    ShowWindow, ULW_ALPHA, UpdateLayeredWindow, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_TIMER, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCWSTR, w};

const MARGIN: f32 = 16.0;

type OnClick = Box<dyn FnOnce(ToastAction, Option<Image>)>;
/// The file behind the picture of a card, written when there is none yet.
type FileOf = Box<dyn Fn(Option<&Image>) -> Option<PathBuf>>;

/// Corner, monitor and the dropped position of `Corner::Free`.
static PLACE: Mutex<(Corner, i32, Option<[i32; 2]>)> = Mutex::new((Corner::BottomRight, -1, None));
static LIFE_MS: AtomicU32 = AtomicU32::new(5000);
pub(crate) static HIDDEN: AtomicBool = AtomicBool::new(false);

struct State {
    img: Option<Image>,
    kind: ToastKind,
    title: String,
    sub: String,
    scale: f32,
    hover: Option<ToastAction>,
    on_click: OnClick,
    file: Option<FileOf>,
    /// The pointer is on a picture that can be dragged out.
    hint: bool,
    /// Top of the window before the rows of «⋯» pushed it up.
    top: Option<i32>,
    /// Whose progress a progress card shows.
    work: Work,
}

/// Works that show their progress and may go on at the same time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Work {
    Export,
    Upload,
}

thread_local! {
    static HWND_TOAST: Cell<HWND> = Cell::new(HWND::default());
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    /// Cards of work still going on, covered by another one for now.
    static PARKED: RefCell<Vec<State>> = const { RefCell::new(Vec::new()) };
    /// Cursor and window corner at the press, and whether it became a drag.
    static DRAG: Cell<Option<(POINT, POINT, bool)>> = const { Cell::new(None) };
    static MOVED: Cell<Option<[i32; 2]>> = const { Cell::new(None) };
}

/// A hidden popup of a class of its own, for the small windows of the tray process.
pub(crate) fn helper_window(
    class: PCWSTR,
    proc: windows::Win32::UI::WindowsAndMessaging::WNDPROC,
    ex: windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE,
) -> Result<HWND, String> {
    unsafe {
        let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let wc = WNDCLASSW {
            lpfnWndProc: proc,
            hInstance: hinst.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        CreateWindowExW(
            ex,
            class,
            w!("Snapling"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("CreateWindowExW: {e}"))
    }
}

pub fn init() -> Result<(), String> {
    let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    HWND_TOAST.set(helper_window(w!("SnaplingToast"), Some(wndproc), ex)?);
    Ok(())
}

/// Cursor, work area of the monitor under it, and that monitor's scale.
pub(crate) fn under_cursor() -> (POINT, RECT, f32) {
    let mut cursor = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut cursor);
    }
    let (work, scale) = under_point(cursor);
    (cursor, work, scale)
}

/// Work area and scale of the monitor holding `p`, or the nearest one.
pub(crate) fn under_point(p: POINT) -> (RECT, f32) {
    unsafe {
        let mon = MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let (mut dx, mut dy) = (96, 96);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        (mi.rcWork, dx as f32 / 96.0)
    }
}

/// Where the notification goes: a corner (or `Free` at `pos`), and a monitor (-1 under the cursor,
/// 0 primary, else its number).
pub fn set_place(corner: Corner, monitor: i32, pos: Option<[i32; 2]>) {
    if let Ok(mut p) = PLACE.lock() {
        *p = (corner, monitor, pos);
    }
}

/// How long it stays, in seconds.
pub fn set_life(seconds: u32) {
    LIFE_MS.store(seconds.clamp(2, 60) * 1000, Ordering::Relaxed);
}

/// Where the notification was dropped since the last call, top left on the desktop.
pub fn moved() -> Option<[i32; 2]> {
    MOVED.take()
}

/// Window position and size: the chosen corner of the work area of the chosen monitor, or the
/// dropped spot pulled into the monitor it is on; and that monitor's scale.
fn place(kind: ToastKind, title: &str, sub: &str) -> (i32, i32, u32, u32, f32) {
    let spot = PLACE.lock().ok().and_then(|p| match p.0 {
        Corner::Free => p.2,
        _ => None,
    });
    if let Some([x, y]) = spot {
        let (r, scale) = under_point(POINT { x, y });
        let (w, h) = toast_size(scale, kind, title, sub);
        let x = x.min(r.right - w as i32).max(r.left);
        let y = y.min(r.bottom - h as i32).max(r.top);
        return (x, y, w, h, scale);
    }
    let (r, scale, corner) = place_area();
    let (w, h) = toast_size(scale, kind, title, sub);
    let (x, y) = corner_pos(r, corner, w, h, scale);
    (x, y, w, h, scale)
}

pub(crate) fn place_area() -> (RECT, f32, Corner) {
    let (corner, mon) = PLACE
        .lock()
        .map(|p| (p.0, p.1))
        .unwrap_or((Corner::BottomRight, -1));
    let (r, scale) = match u32::try_from(mon).ok().and_then(crate::monitor_area) {
        Some(a) => under_point(POINT {
            x: a.left + a.width / 2,
            y: a.top + a.height / 2,
        }),
        None => {
            let (_, r, scale) = under_cursor();
            (r, scale)
        }
    };
    (r, scale, corner)
}

pub(crate) fn corner_pos(r: RECT, corner: Corner, w: u32, h: u32, scale: f32) -> (i32, i32) {
    let gap = (MARGIN * scale) as i32;
    let x = match corner {
        Corner::BottomLeft | Corner::TopLeft => r.left + gap,
        _ => r.right - w as i32 - gap,
    };
    let y = match corner {
        Corner::TopLeft | Corner::TopRight => r.top + gap,
        _ => r.bottom - h as i32 - gap,
    };
    (x, y)
}

/// A card with a thumbnail or play tile and buttons (`kind` says which), or a plain message.
/// An error stays until closed, work in progress until replaced, a pill for 1.5 s.
pub fn show(img: Option<Image>, kind: ToastKind, title: String, sub: String, on_click: OnClick) {
    show_work(img, kind, title, sub, on_click, Work::Export);
}

fn show_work(
    img: Option<Image>,
    kind: ToastKind,
    title: String,
    sub: String,
    on_click: OnClick,
    work: Work,
) {
    let hwnd = HWND_TOAST.get();
    if hwnd.is_invalid() {
        return;
    }
    let sub: String = sub.chars().take(200).collect();
    let working = |k: ToastKind| matches!(k, ToastKind::Progress { .. });
    // A shot that did not get to the clipboard may live nowhere else.
    let old = STATE.take().filter(|s| {
        working(s.kind) || s.kind == ToastKind::NotCopied && kind != ToastKind::NotCopied
    });
    PARKED.with_borrow_mut(|p| {
        p.extend(old);
        if working(kind) {
            p.retain(|s| s.work != work || !working(s.kind));
        }
    });
    // Undoes `warn_recording`.
    set_hidden_from_capture(HIDDEN.load(Ordering::Relaxed));
    let scale = move_to(hwnd, kind, &title, &sub);
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            img,
            kind,
            title,
            sub,
            scale,
            hover: None,
            on_click,
            file: None,
            hint: false,
            top: None,
            work,
        })
    });
    present(hwnd, kind);
}

fn present(hwnd: HWND, kind: ToastKind) {
    render(hwnd);
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = KillTimer(Some(hwnd), 1);
        let _ = KillTimer(Some(hwnd), 2);
    }
    arm(hwnd, kind);
}

/// Brings the covered card of running work back once nothing is over it.
fn resume(hwnd: HWND) {
    if is_open() {
        return;
    }
    let Some(mut s) = PARKED.with_borrow_mut(Vec::pop) else {
        return;
    };
    s.scale = move_to(hwnd, s.kind, &s.title, &s.sub);
    let kind = s.kind;
    STATE.set(Some(s));
    present(hwnd, kind);
}

/// The work is over: its card goes, shown or covered.
pub fn progress_done(work: Work) {
    PARKED.with_borrow_mut(|p| {
        p.retain(|s| s.work != work || s.kind == ToastKind::NotCopied);
    });
    let shown = STATE.with_borrow(|s| {
        s.as_ref()
            .is_some_and(|s| s.work == work && matches!(s.kind, ToastKind::Progress { .. }))
    });
    if shown {
        hide(HWND_TOAST.get());
        resume(HWND_TOAST.get());
    }
}

/// The picture of the card just shown can be dragged into a chat or a folder as a file.
pub fn draggable(file: FileOf) {
    STATE.with(|s| {
        if let Some(s) = s.borrow_mut().as_mut() {
            s.file = Some(file);
        }
    });
}

/// The point of the window is on a picture that gives a file.
fn on_picture(p: snapling_core::selection::Point) -> bool {
    STATE.with(|s| {
        s.borrow().as_ref().is_some_and(|s| {
            s.file.is_some() && toast_thumb(s.scale, s.kind).is_some_and(|r| r.contains(p))
        })
    })
}

/// Hands the file over to the window under the pointer; returns when the button is released.
fn drag_out(hwnd: HWND) {
    let path = STATE.with(|s| {
        let s = s.borrow();
        let s = s.as_ref()?;
        s.file.as_ref()?(s.img.as_ref())
    });
    unsafe {
        let _ = KillTimer(Some(hwnd), 1);
    }
    let dropped = path.map_or(Ok(false), |p| crate::drag_file(&p));
    if let Err(e) = dropped {
        let title = snapling_core::i18n::t("Не удалось перетащить файл");
        message(title.into(), e, true);
    } else if dropped == Ok(true) {
        hide(hwnd);
        resume(hwnd);
    } else if let Some(kind) = STATE.with(|s| s.borrow().as_ref().map(|s| s.kind)) {
        arm(hwnd, kind);
    }
}

/// Starts the timer of `kind` over.
fn arm(hwnd: HWND, kind: ToastKind) {
    unsafe {
        match kind {
            ToastKind::Error { .. }
            | ToastKind::Memory(_)
            | ToastKind::NotCopied
            | ToastKind::Uploaded => {}
            // Time to take the recording back.
            ToastKind::Deleted => {
                SetTimer(Some(hwnd), 1, 30_000, None);
            }
            ToastKind::Progress { .. } => {
                SetTimer(Some(hwnd), 2, 150, None);
            }
            ToastKind::Pill => {
                SetTimer(Some(hwnd), 1, 1500, None);
            }
            _ => {
                SetTimer(Some(hwnd), 1, LIFE_MS.load(Ordering::Relaxed), None);
            }
        }
    }
}

fn set_hover(hwnd: HWND, hover: Option<ToastAction>, hint: bool) {
    let changed = STATE.with(|s| {
        s.borrow_mut().as_mut().is_some_and(|s| {
            let old = (
                std::mem::replace(&mut s.hover, hover),
                std::mem::replace(&mut s.hint, hint),
            );
            old != (hover, hint)
        })
    });
    if changed {
        render(hwnd);
    }
}

/// Puts the window where `kind` goes at its size; gives the scale of that monitor.
fn move_to(hwnd: HWND, kind: ToastKind, title: &str, sub: &str) -> f32 {
    let (x, y, w, h, scale) = place(kind, title, sub);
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
    scale
}

/// A status line without buttons.
pub fn message(title: String, sub: String, error: bool) {
    let kind = ToastKind::Message { error };
    show(None, kind, title, sub, Box::new(|_, _| {}));
}

/// A short confirmation: a dot and a word.
pub fn pill(title: String) {
    show(
        None,
        ToastKind::Pill,
        title,
        String::new(),
        Box::new(|_, _| {}),
    );
}

/// «Not now»: one line and the key that helps, if any.
pub fn warn(title: String, key: String) {
    show(None, ToastKind::Warn, title, key, Box::new(|_, _| {}));
}

/// «Not now» while recording: said on screen, kept out of the video.
pub fn warn_recording(title: String, key: String) {
    warn(title, key);
    let _ = unsafe { SetWindowDisplayAffinity(HWND_TOAST.get(), WDA_EXCLUDEFROMCAPTURE) };
}

/// Work of `export`: its percent and cancel; `img` is the frame of the video card it came from.
pub fn progress(img: Option<Image>, title: String, sub: String) {
    progress_with(
        img,
        title,
        sub,
        Box::new(|action, _| {
            if action == ToastAction::Cancel {
                crate::export::CANCEL.store(true, Ordering::Relaxed);
            }
        }),
        Work::Export,
    );
}

/// The same card for other work, which cancels in its own way.
pub fn progress_with(
    img: Option<Image>,
    title: String,
    sub: String,
    on_click: OnClick,
    work: Work,
) {
    crate::export::PROGRESS.store(0, Ordering::Relaxed);
    let kind = ToastKind::Progress {
        pct: None,
        clip: img.is_some(),
    };
    show_work(img, kind, title, sub, on_click, work);
}

pub fn is_open() -> bool {
    STATE.with(|s| s.borrow().is_some())
}

/// Takes the notification away: nothing of Snapling goes into a recording.
pub fn close() {
    PARKED.take();
    hide(HWND_TOAST.get());
}

fn hide(hwnd: HWND) {
    unsafe {
        let _ = KillTimer(Some(hwnd), 1);
        let _ = KillTimer(Some(hwnd), 2);
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
    STATE.with(|s| *s.borrow_mut() = None);
}

/// «⋯» of a video: opens or closes the folder and path rows.
fn toggle_more(hwnd: HWND) {
    let geo = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let s = s.as_mut()?;
        if let ToastKind::Video { more, .. } = &mut s.kind {
            *more = !*more;
        }
        Some((s.kind, s.title.clone(), s.sub.clone()))
    });
    if let Some((kind, title, sub)) = geo {
        let mut r = RECT::default();
        let _ = unsafe { GetWindowRect(hwnd, &mut r) };
        let (work, scale) = under_point(POINT {
            x: r.left,
            y: r.top,
        });
        let (w, h) = toast_size(scale, kind, &title, &sub);
        let open = matches!(kind, ToastKind::Video { more: true, .. });
        let base = STATE.with_borrow_mut(|s| {
            let s = s.as_mut()?;
            if open {
                s.top = Some(r.top);
            }
            s.top
        });
        let y = base
            .unwrap_or(r.top)
            .min(work.bottom - h as i32)
            .max(work.top);
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                r.left,
                y,
                w as i32,
                h as i32,
                SWP_NOACTIVATE,
            );
        }
        STATE.with(|s| {
            if let Some(s) = s.borrow_mut().as_mut() {
                s.scale = scale;
            }
        });
        render(hwnd);
    }
}

/// Percent of the running export into a progress card.
fn poll_progress(hwnd: HWND) {
    let now = crate::export::PROGRESS.load(Ordering::Relaxed);
    let now = (now > 0).then_some(now);
    let changed = STATE.with(|s| {
        s.borrow_mut().as_mut().is_some_and(|s| match &mut s.kind {
            ToastKind::Progress { pct, .. } => std::mem::replace(pct, now) != now,
            _ => false,
        })
    });
    if changed {
        render(hwnd);
    }
}

/// Puts a freshly drawn transparent buffer on a layered window.
pub(crate) fn blit(hwnd: HWND, w: u32, h: u32, draw: impl FnOnce(&mut tiny_skia::PixmapMut<'_>)) {
    blit_at(hwnd, None, w, h, draw);
}

/// Moves the window to `at` with its new picture, in one step.
pub(crate) fn blit_at(
    hwnd: HWND,
    at: Option<(i32, i32)>,
    w: u32,
    h: u32,
    draw: impl FnOnce(&mut tiny_skia::PixmapMut<'_>),
) {
    let at = at.map(|(x, y)| POINT { x, y });
    let bmi = BITMAPINFO {
        bmiHeader: dib_header(w, -(h as i32)),
        ..Default::default()
    };
    let Some(len) = (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(4))
    else {
        return;
    };
    if w == 0 || h == 0 {
        return;
    }
    let mut bits = std::ptr::null_mut();
    unsafe {
        let Ok(bmp) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            return;
        };
        if bits.is_null() {
            let _ = DeleteObject(bmp.into());
            return;
        }
        let buf = std::slice::from_raw_parts_mut(bits.cast::<u8>(), len);
        if let Some(mut pm) = tiny_skia::PixmapMut::from_bytes(buf, w, h) {
            draw(&mut pm);
        }
        let dc = CreateCompatibleDC(None);
        let old = SelectObject(dc, bmp.into());
        let size = SIZE {
            cx: w as i32,
            cy: h as i32,
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        let _ = UpdateLayeredWindow(
            hwnd,
            None,
            at.as_ref().map(std::ptr::from_ref),
            Some(&size),
            Some(dc),
            Some(&POINT::default()),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
        let _ = DeleteObject(bmp.into());
    }
}

fn render(hwnd: HWND) {
    STATE.with(|st| {
        let st = st.borrow();
        let Some(s) = st.as_ref() else { return };
        let (w, h) = toast_size(s.scale, s.kind, &s.title, &s.sub);
        blit(hwnd, w, h, |pm| {
            let toast = Toast {
                scale: s.scale,
                title: &s.title,
                sub: if s.hint {
                    snapling_core::i18n::t("Тяните в чат или папку")
                } else {
                    &s.sub
                },
                shot: s.img.as_ref().map(|i| (&i.bgra[..], i.width, i.height)),
                hover: s.hover,
                kind: s.kind,
            };
            draw_toast(pm, &toast);
        });
    });
}

fn action_at(lp: LPARAM) -> Option<ToastAction> {
    let p = crate::lparam_point(lp);
    let (scale, kind) = STATE.with(|s| s.borrow().as_ref().map(|s| (s.scale, s.kind)))?;
    toast_at(scale, kind, p)
}

fn cursor_pos() -> POINT {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    p
}

pub(crate) fn cursor_inside(hwnd: HWND) -> bool {
    let (mut p, mut r) = (POINT::default(), RECT::default());
    unsafe {
        let _ = GetCursorPos(&mut p);
        let _ = GetWindowRect(hwnd, &mut r);
    }
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONDOWN => {
            let mut r = RECT::default();
            unsafe {
                let _ = GetWindowRect(hwnd, &mut r);
                SetCapture(hwnd);
            }
            let corner = POINT {
                x: r.left,
                y: r.top,
            };
            DRAG.set(Some((cursor_pos(), corner, false)));
        }
        WM_MOUSEMOVE if DRAG.get().is_some() => {
            if let Some((from, corner, moved)) = DRAG.get() {
                let now = cursor_pos();
                let (dx, dy) = (now.x - from.x, now.y - from.y);
                let start = snapling_core::selection::Point {
                    x: from.x - corner.x,
                    y: from.y - corner.y,
                };
                if !moved && dx.abs() + dy.abs() > 4 && on_picture(start) {
                    DRAG.set(None);
                    let _ = unsafe { ReleaseCapture() };
                    drag_out(hwnd);
                    return LRESULT(0);
                }
                if moved || dx.abs() + dy.abs() > 4 {
                    DRAG.set(Some((from, corner, true)));
                    unsafe {
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            corner.x + dx,
                            corner.y + dy,
                            0,
                            0,
                            SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER,
                        );
                    }
                }
            }
        }
        WM_MOUSEMOVE => {
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = unsafe { TrackMouseEvent(&mut track) };
            set_hover(hwnd, action_at(lp), on_picture(crate::lparam_point(lp)));
        }
        // The full life again after the pointer leaves.
        WM_MOUSELEAVE => {
            set_hover(hwnd, None, false);
            if let Some(kind) = STATE.with(|s| s.borrow().as_ref().map(|s| s.kind)) {
                arm(hwnd, kind);
            }
        }
        WM_TIMER if wp.0 == 2 => poll_progress(hwnd),
        // Stays while the pointer is on it, so a button is never pulled away.
        WM_TIMER if !cursor_inside(hwnd) => {
            hide(hwnd);
            resume(hwnd);
        }
        WM_TIMER => {}
        WM_LBUTTONUP => {
            let _ = unsafe { ReleaseCapture() };
            if let Some((_, _, true)) = DRAG.take() {
                let mut r = RECT::default();
                let _ = unsafe { GetWindowRect(hwnd, &mut r) };
                let at = [r.left, r.top];
                MOVED.set(Some(at));
                if let Ok(mut p) = PLACE.lock() {
                    *p = (Corner::Free, p.1, Some(at));
                }
                STATE.with_borrow_mut(|s| {
                    if let Some(s) = s {
                        s.top = None;
                    }
                });
                return LRESULT(0);
            }
            let action = action_at(lp);
            // A slip past the buttons does not close what has a cross or a cancel button.
            let waits = STATE.with(|s| {
                let s = s.borrow();
                matches!(
                    s.as_ref().map(|s| s.kind),
                    Some(
                        ToastKind::Progress { .. }
                            | ToastKind::NotCopied
                            | ToastKind::Deleted
                            | ToastKind::Uploaded
                            | ToastKind::Error { .. }
                            | ToastKind::Memory(_)
                    )
                )
            });
            if waits && action.is_none() {
                return LRESULT(0);
            }
            if action == Some(ToastAction::More) {
                toggle_more(hwnd);
                return LRESULT(0);
            }
            let taken = STATE.with(|s| s.borrow_mut().take());
            unsafe {
                let _ = KillTimer(Some(hwnd), 1);
                let _ = KillTimer(Some(hwnd), 2);
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            if let (Some(a), Some(s)) = (action, taken) {
                (s.on_click)(a, s.img);
            }
            resume(hwnd);
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}

/// Same rule as the overlay: not visible in screen sharing when asked.
pub fn set_hidden_from_capture(hide: bool) {
    HIDDEN.store(hide, Ordering::Relaxed);
    let mode = if hide {
        WDA_EXCLUDEFROMCAPTURE
    } else {
        WDA_NONE
    };
    let _ = unsafe { SetWindowDisplayAffinity(HWND_TOAST.get(), mode) };
}
