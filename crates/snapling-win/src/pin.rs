//! A shot pinned over all windows, in the tray process. Dragged by any point, the wheel scales
//! it, Ctrl+wheel changes opacity, Ctrl+C copies the opaque original. An orange outline frames
//! it; on hover a toolbar copies, cycles opacity and closes; the bottom-right corner resizes.

use crate::{Image, copy_image, dib_header, lparam_point, style_window};
use snapling_core::pin::{opacity_cycle, opacity_pct, opacity_step};
use snapling_scene::{PIN_EDGE, draw_pin_chrome, pin_button};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BITMAPINFO, BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, EndPaint, GdiFlush, GetMonitorInfoW, HALFTONE, InvalidateRect,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromPoint, PAINTSTRUCT,
    SRCCOPY, ScreenToClient, SelectObject, SetStretchBltMode, StretchDIBits,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, TrackMouseEvent, VK_CONTROL, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    FindWindowExW, GetClientRect, GetCursorPos, GetMessageW, GetWindowRect, HTBOTTOMRIGHT,
    HTCAPTION, HTCLIENT, HWND_TOPMOST, IDC_ARROW, IDC_SIZEALL, KillTimer, LWA_ALPHA, LoadCursorW,
    MSG, PostQuitMessage, RegisterClassW, SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER,
    SetCursor, SetLayeredWindowAttributes, SetTimer, SetWindowPos, ShowWindow, TranslateMessage,
    WM_DESTROY, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST,
    WM_NCLBUTTONDBLCLK, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WM_NCRBUTTONDOWN, WM_PAINT, WM_SETCURSOR,
    WM_SIZING, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    WindowFromPoint,
};
use windows::core::w;

const MIN_SCALE: f32 = 0.2;
const MAX_SCALE: f32 = 4.0;
const WHEEL_STEP: f32 = 1.1;
/// Bottom-right resize zone at scale 1.
const CORNER: f32 = 14.0;

struct Pin {
    img: Image,
    scale: f32,
    opacity: u8,
    hover: bool,
    /// Just copied, or failed to: a badge says which for a moment.
    copied: Option<bool>,
}

thread_local! {
    static PINS: RefCell<HashMap<isize, Pin>> = RefCell::new(HashMap::new());
    static REGISTERED: Cell<bool> = const { Cell::new(false) };
    /// A process of its own: it ends with its last pin.
    static ALONE: Cell<bool> = const { Cell::new(false) };
}

/// Scale after one wheel step.
fn scaled(scale: f32, up: bool) -> f32 {
    let k = if up { WHEEL_STEP } else { 1.0 / WHEEL_STEP };
    // A long shot fitted to the screen may start below the limit.
    (scale * k).clamp(MIN_SCALE.min(scale), MAX_SCALE)
}

fn dpi(hwnd: HWND) -> f32 {
    unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0
}

fn edge(hwnd: HWND) -> i32 {
    (PIN_EDGE * dpi(hwnd)).round() as i32
}

fn client(hwnd: HWND) -> RECT {
    let mut rc = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut rc) };
    rc
}

/// A pinned picture is on the screen, of this process or another one.
pub fn any() -> bool {
    unsafe { windows::Win32::UI::WindowsAndMessaging::FindWindowW(w!("SnaplingPin"), None) }.is_ok()
}

/// Scale at which `w` × `h` fits into `aw` × `ah`, never above one.
fn fitted(w: i32, h: i32, aw: i32, ah: i32) -> f32 {
    (aw as f32 / w as f32).min(ah as f32 / h as f32).min(1.0)
}

/// Another pin, of any process, has its top-left corner right there.
fn taken(own: HWND, left: i32, top: i32) -> bool {
    let mut after = None;
    while let Ok(other) = unsafe { FindWindowExW(None, after, w!("SnaplingPin"), None) } {
        let mut r = RECT::default();
        if other != own
            && unsafe { GetWindowRect(other, &mut r) }.is_ok()
            && (r.left, r.top) == (left, top)
        {
            return true;
        }
        after = Some(other);
    }
    false
}

/// Where the picture goes and at what scale: its own place if all of it is on the screen there,
/// else fitted into the work area; never exactly over another pin.
fn place(hwnd: HWND, mut x: i32, mut y: i32, w: i32, h: i32) -> (i32, i32, f32) {
    let e = edge(hwnd);
    let on_screen = [
        (x, y),
        (x + w - 1, y),
        (x, y + h - 1),
        (x + w - 1, y + h - 1),
    ]
    .into_iter()
    .all(|(x, y)| !unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONULL) }.is_invalid());
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let monitor = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
    let mut scale = 1.0;
    if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        let a = info.rcWork;
        let (aw, ah) = (a.right - a.left - 2 * e, a.bottom - a.top - 2 * e);
        let too_big = w > info.rcMonitor.right - info.rcMonitor.left
            || h > info.rcMonitor.bottom - info.rcMonitor.top;
        if too_big || !on_screen {
            scale = fitted(w, h, aw, ah);
            let (sw, sh) = ((w as f32 * scale) as i32, (h as f32 * scale) as i32);
            x = x.min(a.right - e - sw).max(a.left + e);
            y = y.min(a.bottom - e - sh).max(a.top + e);
        }
    }
    let step = (24.0 * dpi(hwnd)) as i32;
    for _ in 0..20 {
        if !taken(hwnd, x - e, y - e) {
            break;
        }
        (x, y) = (x + step, y + step);
    }
    (x, y, scale)
}

pub fn show(mut img: Image) -> Result<(), String> {
    // Outside a freeform selection the pin shows white, as the clipboard does.
    for px in img.bgra.as_chunks_mut::<4>().0 {
        if px[3] == 0 {
            *px = [255; 4];
        }
    }
    let (x, y, w, h) = (img.x, img.y, img.width as i32, img.height as i32);
    unsafe {
        let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let class = w!("SnaplingPin");
        if !REGISTERED.replace(true) {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: hinst.into(),
                lpszClassName: class,
                style: CS_HREDRAW | CS_VREDRAW,
                hCursor: LoadCursorW(None, IDC_SIZEALL).unwrap_or_default(),
                ..Default::default()
            };
            if RegisterClassW(&wc) == 0 {
                return Err("RegisterClassW".into());
            }
        }
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            class,
            w!("Snapling"),
            WS_POPUP,
            x,
            y,
            w,
            h,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("CreateWindowExW: {e}"))?;
        let (x, y, scale) = place(hwnd, x, y, w, h);
        let (w, h) = ((w as f32 * scale) as i32, (h as f32 * scale) as i32);
        PINS.with(|p| {
            p.borrow_mut().insert(
                hwnd.0 as isize,
                Pin {
                    img,
                    scale,
                    opacity: 255,
                    hover: false,
                    copied: None,
                },
            )
        });
        let e = edge(hwnd);
        let flags = SWP_NOZORDER | SWP_NOACTIVATE;
        let _ = SetWindowPos(hwnd, None, x - e, y - e, w + 2 * e, h + 2 * e, flags);
        SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA).map_err(|e| e.to_string())?;
        style_window(hwnd.0 as isize);
        let _ = ShowWindow(hwnd, SW_SHOW);
    }
    Ok(())
}

/// Pins `img` and keeps this process alive until the pin is closed.
pub fn run_alone(img: Image) -> Result<(), String> {
    ALONE.set(true);
    show(img)?;
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

/// The image scaled into the outline, then the outline and the toolbar over it.
fn paint(hwnd: HWND) {
    let (s, e) = (dpi(hwnd), edge(hwnd));
    let rc = client(hwnd);
    let (w, h) = (rc.right, rc.bottom);
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        PINS.with(|p| {
            let p = p.borrow();
            let Some(pin) = p.get(&(hwnd.0 as isize)) else {
                return;
            };
            if w <= 0 || h <= 0 {
                return;
            }
            let bmi = BITMAPINFO {
                bmiHeader: dib_header(w as u32, -h),
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let Ok(bmp) = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                return;
            };
            let mem = CreateCompatibleDC(Some(hdc));
            let old = SelectObject(mem, bmp.into());
            let (iw, ih) = (pin.img.width as i32, pin.img.height as i32);
            let src = BITMAPINFO {
                bmiHeader: dib_header(pin.img.width, -ih),
                ..Default::default()
            };
            SetStretchBltMode(mem, HALFTONE);
            StretchDIBits(
                mem,
                e,
                e,
                w - 2 * e,
                h - 2 * e,
                0,
                0,
                iw,
                ih,
                Some(pin.img.bgra.as_ptr().cast()),
                &src,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            let _ = GdiFlush();
            if !bits.is_null() {
                let len = w as usize * h as usize * 4;
                let buf = std::slice::from_raw_parts_mut(bits.cast::<u8>(), len);
                if let Some(mut pm) = tiny_skia::PixmapMut::from_bytes(buf, w as u32, h as u32) {
                    let pct = pin.hover.then(|| opacity_pct(pin.opacity));
                    draw_pin_chrome(&mut pm, pct, s);
                    if let Some(ok) = pin.copied {
                        badge(&mut pm, ok, s);
                    }
                }
            }
            let _ = BitBlt(hdc, 0, 0, w, h, Some(mem), 0, 0, SRCCOPY);
            SelectObject(mem, old);
            let _ = DeleteDC(mem);
            let _ = DeleteObject(bmp.into());
        });
        let _ = EndPaint(hwnd, &ps);
    }
}

/// A check or a cross in the middle. The bits are BGRA, so red and blue are swapped.
fn badge(pm: &mut tiny_skia::PixmapMut<'_>, ok: bool, s: f32) {
    let (cx, cy) = (pm.width() as f32 / 2.0, pm.height() as f32 / 2.0);
    let id = tiny_skia::Transform::identity();
    let mut paint = tiny_skia::Paint::default();
    if ok {
        paint.set_color_rgba8(74, 163, 22, 255);
    } else {
        paint.set_color_rgba8(38, 38, 220, 255);
    }
    if let Some(p) = tiny_skia::PathBuilder::from_circle(cx, cy, 18.0 * s) {
        pm.fill_path(&p, &paint, tiny_skia::FillRule::Winding, id, None);
    }
    let lines: &[&[(f32, f32)]] = if ok {
        &[&[(-8.0, 0.0), (-2.0, 6.0), (8.0, -5.0)]]
    } else {
        &[&[(-6.0, -6.0), (6.0, 6.0)], &[(6.0, -6.0), (-6.0, 6.0)]]
    };
    let mut pb = tiny_skia::PathBuilder::new();
    for line in lines {
        for (i, &(x, y)) in line.iter().enumerate() {
            let (x, y) = (cx + x * s, cy + y * s);
            if i == 0 {
                pb.move_to(x, y);
            } else {
                pb.line_to(x, y);
            }
        }
    }
    paint.set_color_rgba8(255, 255, 255, 255);
    let stroke = tiny_skia::Stroke {
        width: 3.0 * s,
        ..Default::default()
    };
    if let Some(p) = pb.finish() {
        pm.stroke_path(&p, &paint, &stroke, id, None);
    }
}

fn set_opacity(hwnd: HWND, next: impl FnOnce(u8) -> u8) {
    PINS.with(|p| {
        if let Some(pin) = p.borrow_mut().get_mut(&(hwnd.0 as isize)) {
            pin.opacity = next(pin.opacity);
            let alpha = pin.opacity;
            let _ = unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA) };
        }
    });
    let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
}

fn copy(hwnd: HWND) {
    PINS.with(|p| {
        // The clipboard may send messages back here: only a shared borrow while it works.
        let done = p
            .borrow()
            .get(&(hwnd.0 as isize))
            .map(|pin| copy_image(&pin.img));
        if let Some(pin) = p.borrow_mut().get_mut(&(hwnd.0 as isize)) {
            pin.copied = done.map(|d| d.is_ok());
        }
    });
    unsafe {
        SetTimer(Some(hwnd), 1, 1200, None);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn set_hover(hwnd: HWND, on: bool) {
    let changed = PINS.with(|p| {
        p.borrow_mut()
            .get_mut(&(hwnd.0 as isize))
            .is_some_and(|pin| std::mem::replace(&mut pin.hover, on) != on)
    });
    if changed {
        let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
    }
}

/// Toolbar buttons take clicks, the corner resizes, the rest drags.
fn hit(hwnd: HWND, lp: LPARAM) -> u32 {
    let p = lparam_point(lp);
    let mut pt = POINT { x: p.x, y: p.y };
    let _ = unsafe { ScreenToClient(hwnd, &mut pt) };
    let rc = client(hwnd);
    let s = dpi(hwnd);
    let corner = (CORNER * s) as i32;
    if pin_button(rc.right as f32, s, pt.x as f32, pt.y as f32).is_some() {
        HTCLIENT
    } else if pt.x >= rc.right - corner && pt.y >= rc.bottom - corner {
        HTBOTTOMRIGHT
    } else {
        HTCAPTION
    }
}

/// Corner drag keeps the aspect ratio and the wheel limits.
fn sizing(hwnd: HWND, r: &mut RECT) {
    let e = edge(hwnd);
    PINS.with(|p| {
        if let Some(pin) = p.borrow_mut().get_mut(&(hwnd.0 as isize)) {
            let (iw, ih) = (pin.img.width as f32, pin.img.height as f32);
            let kx = (r.right - r.left - 2 * e) as f32 / iw;
            let ky = (r.bottom - r.top - 2 * e) as f32 / ih;
            pin.scale = kx.max(ky).clamp(MIN_SCALE.min(pin.scale), MAX_SCALE);
            r.right = r.left + (iw * pin.scale) as i32 + 2 * e;
            r.bottom = r.top + (ih * pin.scale) as i32 + 2 * e;
        }
    });
}

fn wheel(hwnd: HWND, up: bool) {
    if unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0 {
        set_opacity(hwnd, |a| opacity_step(a, up));
        return;
    }
    let e = edge(hwnd);
    let size = PINS.with(|p| {
        let mut p = p.borrow_mut();
        let pin = p.get_mut(&(hwnd.0 as isize))?;
        pin.scale = scaled(pin.scale, up);
        let side = |v: u32| (v as f32 * pin.scale) as i32;
        Some((side(pin.img.width) + 2 * e, side(pin.img.height) + 2 * e))
    });
    if let Some((w, h)) = size {
        unsafe {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, w, h, SWP_NOMOVE);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => return LRESULT(hit(hwnd, lp) as isize),
        WM_SETCURSOR if (lp.0 & 0xFFFF) as u32 == HTCLIENT => {
            let _ = unsafe { SetCursor(LoadCursorW(None, IDC_ARROW).ok()) };
            return LRESULT(1);
        }
        WM_SIZING => {
            sizing(hwnd, unsafe { &mut *(lp.0 as *mut RECT) });
            return LRESULT(1);
        }
        WM_MOUSEMOVE | WM_NCMOUSEMOVE => {
            set_hover(hwnd, true);
            let mut flags = TME_LEAVE;
            if msg == WM_NCMOUSEMOVE {
                flags |= TME_NONCLIENT;
            }
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: flags,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = unsafe { TrackMouseEvent(&mut track) };
        }
        // Between the toolbar and the rest the window gets a leave too, so check the cursor.
        WM_MOUSELEAVE | WM_NCMOUSELEAVE => {
            let mut pt = POINT::default();
            let _ = unsafe { GetCursorPos(&mut pt) };
            if unsafe { WindowFromPoint(pt) } != hwnd {
                set_hover(hwnd, false);
            }
        }
        WM_LBUTTONUP => {
            let p = lparam_point(lp);
            match pin_button(client(hwnd).right as f32, dpi(hwnd), p.x as f32, p.y as f32) {
                Some(0) => copy(hwnd),
                Some(1) => set_opacity(hwnd, opacity_cycle),
                Some(_) => {
                    let _ = unsafe { DestroyWindow(hwnd) };
                }
                None => {}
            }
        }
        WM_TIMER => {
            let _ = unsafe { KillTimer(Some(hwnd), 1) };
            PINS.with(|p| {
                if let Some(pin) = p.borrow_mut().get_mut(&(hwnd.0 as isize)) {
                    pin.copied = None;
                }
            });
            let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
        }
        WM_PAINT => paint(hwnd),
        WM_MOUSEWHEEL => wheel(hwnd, ((wp.0 >> 16) & 0xFFFF) as u16 as i16 > 0),
        WM_NCLBUTTONDBLCLK | WM_NCRBUTTONDOWN => {
            let _ = unsafe { DestroyWindow(hwnd) };
        }
        WM_KEYDOWN if wp.0 as u16 == VK_ESCAPE.0 => {
            let _ = unsafe { DestroyWindow(hwnd) };
        }
        WM_KEYDOWN if wp.0 == 0x43 && unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0 => {
            copy(hwnd);
        }
        WM_DESTROY => {
            let empty = PINS.with(|p| {
                let mut p = p.borrow_mut();
                p.remove(&(hwnd.0 as isize));
                p.is_empty()
            });
            if empty && ALONE.get() {
                unsafe { PostQuitMessage(0) };
            }
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wheel_stops_at_the_limits() {
        assert!(scaled(1.0, true) > 1.0);
        assert!(scaled(1.0, false) < 1.0);
        assert_eq!(scaled(MAX_SCALE, true), MAX_SCALE);
        assert_eq!(scaled(MIN_SCALE, false), MIN_SCALE);
    }
}
