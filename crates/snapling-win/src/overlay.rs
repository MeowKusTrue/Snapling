//! Fullscreen region-selection overlay over the virtual screen: the Win32 window and the blits.
//! Everything it does is in `snapling_scene::session`; this file feeds it events and adds what
//! only Windows knows: monitors, windows and their elements through UI Automation.

use crate::{Image, dib_header, lparam_point, targets, uia};
use snapling_core::annotate::{BlurStyle, DrawStyle, Element};
use snapling_core::color::ColorFormat;
use snapling_core::i18n::t;
use snapling_core::selection::{Point, Rect};
use snapling_scene::live::{Found, LangsFn, ReadFn};
use snapling_scene::session::{Key, Lookup, Mods, Options, Pointer, Session, Shot, Step};
pub use snapling_scene::session::{Outcome, Prefs};
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use windows::Win32::Foundation::{HGLOBAL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BITMAPINFO, BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, EndPaint, GdiFlush, GetMonitorInfoW, HBITMAP, HDC, InvalidateRect,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, PAINTSTRUCT, SRCCOPY, SelectObject,
};
use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_BACK, VK_CONTROL,
    VK_DELETE, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_LWIN, VK_MENU, VK_RETURN, VK_RIGHT, VK_RWIN,
    VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CreateWindowExW, DefWindowProcW, GetCursorPos, HWND_TOPMOST, IDC_CROSS, IDC_HAND,
    IDC_IBEAM, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, KillTimer,
    LoadCursorW, PostMessageW, RegisterClassW, SW_HIDE, SW_SHOW, SWP_NOACTIVATE, SetCursor,
    SetCursorPos, SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, WM_ACTIVATE, WM_CHAR,
    WM_CLOSE, WM_ERASEBKGND, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDBLCLK, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONDBLCLK,
    WM_RBUTTONDOWN, WM_SETCURSOR, WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCWSTR, w};

type Done = Box<dyn FnOnce(Option<(Image, Outcome)>)>;
type Layers = (Vec<u8>, Vec<Element>);

struct State {
    session: Session,
    origin: (i32, i32),
    width: u32,
    height: u32,
    back: HBITMAP,
    back_bits: *mut u8,
    /// Area of the last drawn decorations, to clear them on the next frame.
    decor: Option<Rect>,
    /// Window handles, in the order of `Options::targets`.
    windows: Vec<isize>,
    chain_seq: u64,
    /// Ticket of the newest selection read, unique across openings.
    lookup_ticket: u64,
    /// The session's number of that read.
    lookup_seq: u64,
    prefs: Prefs,
    on_done: Option<Done>,
}

const WM_UIA: u32 = 0x8000 + 1;
const WM_LOOKUP: u32 = 0x8000 + 2;

/// What reads a finished selection and serves the panel of its translation.
#[derive(Clone, Copy)]
pub struct Reader {
    pub read: ReadFn,
    /// Fills the language menu.
    pub langs: LangsFn,
    /// Puts the translated text on the clipboard.
    pub copy: fn(&str) -> bool,
    /// Ends the download on screen.
    pub stop_fetch: fn(),
}
static LOOKUP: std::sync::OnceLock<Reader> = std::sync::OnceLock::new();
/// Reports not shown yet: ticket, session request and what was found.
static LOOKED: std::sync::Mutex<Vec<(u64, u64, Found)>> = std::sync::Mutex::new(Vec::new());
/// Ticket the open overlay waits for; 0: none.
static WANTED: AtomicU64 = AtomicU64::new(0);
static WORKER: std::sync::OnceLock<Sender<(isize, u64, Lookup)>> = std::sync::OnceLock::new();
/// Unique across overlay openings, so a late worker reply cannot enter a new session.
static NEXT_UIA_REQUEST: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static HWND_OVERLAY: Cell<HWND> = Cell::new(HWND::default());
    /// `[capture] instant_copy`.
    static INSTANT: Cell<bool> = const { Cell::new(false) };
    /// `[capture] loupe`.
    static LOUPE: Cell<bool> = const { Cell::new(true) };
    /// Color settings a new overlay starts with.
    static COLOR: Cell<(bool, ColorFormat)> = const { Cell::new((false, ColorFormat::Hex)) };
    /// `[capture] translate`.
    static TRANSLATE: Cell<(bool, &'static str)> = const { Cell::new((false, "ru")) };
    /// `[capture] rail`.
    static RAIL: Cell<Option<Point>> = const { Cell::new(None) };
    /// Told about what the panels changed, to keep it for the next time.
    static ON_PREFS: Cell<Option<fn(Prefs)>> = const { Cell::new(None) };
    /// `[blur]`, the brush a new overlay starts with.
    static BLUR: Cell<BlurStyle> = const {
        Cell::new(BlurStyle {
            gauss: false,
            strength: 0,
        })
    };
    /// `[draw]`.
    static STYLE: Cell<DrawStyle> = const {
        Cell::new(DrawStyle::NEW)
    };
    static ON_STRETCH: Cell<Option<fn(usize)>> = const { Cell::new(None) };
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    static LAYERS: Cell<Option<Layers>> = const { Cell::new(None) };
    static UIA: RefCell<Option<Sender<uia::Request>>> = const { RefCell::new(None) };
}

fn rect_from(r: RECT, origin: (i32, i32)) -> Rect {
    Rect {
        left: r.left - origin.0,
        top: r.top - origin.1,
        width: r.right - r.left,
        height: r.bottom - r.top,
    }
}

/// The clean picture and the drawings of the last `Outcome::Edit`; `None`: nothing drawn apart.
pub fn take_layers() -> Option<(Vec<u8>, Vec<Element>)> {
    LAYERS.take()
}

/// Sends what the session wants looked up, and what changed in the panels.
fn pump(s: &mut State) {
    if let Some(ask) = s.session.take_ask() {
        let hwnd = s.windows[ask.window];
        if ask.entered {
            s.session.set_app(crate::app_name_of(hwnd));
        }
        s.chain_seq = NEXT_UIA_REQUEST.fetch_add(1, Ordering::Relaxed);
        let mouse = s.session.mouse();
        let req = uia::Request {
            seq: s.chain_seq,
            hwnd,
            point: POINT {
                x: mouse.x + s.origin.0,
                y: mouse.y + s.origin.1,
            },
        };
        UIA.with(|u| u.borrow().as_ref().map(|tx| tx.send(req)));
    }
    let look = s.session.take_lookup();
    if s.lookup_seq != s.session.lookup_seq() {
        s.lookup_seq = s.session.lookup_seq();
        WANTED.store(0, Ordering::Relaxed);
    }
    if let Some(look) = look
        && let Some(Reader { read, .. }) = LOOKUP.get().copied()
    {
        let ticket = NEXT_UIA_REQUEST.fetch_add(1, Ordering::Relaxed);
        s.lookup_ticket = ticket;
        WANTED.store(ticket, Ordering::Relaxed);
        let hwnd = HWND_OVERLAY.get().0 as isize;
        let tx = WORKER.get_or_init(|| {
            let (tx, rx) = std::sync::mpsc::channel::<(isize, u64, Lookup)>();
            std::thread::spawn(move || {
                while let Ok(mut req) = rx.recv() {
                    while let Ok(newer) = rx.try_recv() {
                        req = newer;
                    }
                    let (hwnd, ticket, look) = req;
                    let stale = || WANTED.load(Ordering::Relaxed) != ticket;
                    if stale() {
                        continue;
                    }
                    let tell = |found| {
                        if let Ok(mut all) = LOOKED.lock() {
                            all.push((ticket, look.seq, found));
                        }
                        let _ = unsafe {
                            PostMessageW(Some(HWND(hwnd as _)), WM_LOOKUP, WPARAM(0), LPARAM(0))
                        };
                    };
                    read(&look, &tell, &stale);
                }
            });
            tx
        });
        let _ = tx.send((hwnd, ticket, look));
    }
    if let Some(left) = s.session.warning_left() {
        // Past the end: a timer may fire a tick early.
        let ms = left.as_millis() as u32 + 50;
        unsafe { SetTimer(Some(HWND_OVERLAY.get()), 1, ms, None) };
    }
    let prefs = s.session.prefs();
    if prefs != s.prefs && !s.session.adjusting() {
        s.prefs = prefs;
        if let Some(sink) = ON_PREFS.get() {
            sink(prefs);
        }
    }
}

/// Merges only the newest reply for the currently open overlay and its hovered window.
fn apply_uia() -> bool {
    let Some((hwnd, seq, rects)) = uia::RESULT.lock().ok().and_then(|mut r| r.take()) else {
        return false;
    };
    with(|s| {
        if seq != s.chain_seq {
            return false;
        }
        let Some(window) = s.windows.iter().position(|w| *w == hwnd) else {
            return false;
        };
        let origin = s.origin;
        let rects = rects.into_iter().map(|r| rect_from(r, origin)).collect();
        s.session.add_levels(window, rects)
    })
    .unwrap_or(false)
}

fn apply_lookup() -> bool {
    let all = LOOKED.lock().map(|mut l| std::mem::take(&mut *l));
    let all = all.unwrap_or_default();
    with(|s| {
        let mine = all.into_iter().filter(|l| l.0 == s.lookup_ticket);
        let (seqs, found): (Vec<u64>, Vec<Found>) = mine.map(|(_, seq, f)| (seq, f)).unzip();
        seqs.first()
            .is_some_and(|&seq| s.session.set_lookup(seq, found))
    })
    .unwrap_or(false)
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.borrow_mut().as_mut().map(f))
}

pub fn is_open() -> bool {
    STATE.with(|s| s.borrow().is_some())
}

/// Registers the class and creates the hidden window once, so `show` is instant.
pub fn init() -> Result<(), String> {
    unsafe {
        let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let class = w!("SnaplingOverlay");
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: class,
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            return Err("RegisterClassW".into());
        }
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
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
        .map_err(|e| format!("CreateWindowExW: {e}"))?;
        HWND_OVERLAY.set(hwnd);
        UIA.with(|u| *u.borrow_mut() = Some(uia::spawn(hwnd.0 as isize, WM_UIA)));
    }
    Ok(())
}

fn dib(width: u32, height: u32) -> Result<(HBITMAP, *mut u8), String> {
    let bmi = BITMAPINFO {
        bmiHeader: dib_header(width, -(height as i32)),
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    let bmp = unsafe { CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) }
        .map_err(|e| format!("CreateDIBSection: {e}"))?;
    Ok((bmp, bits.cast()))
}

/// Shows the frozen frame; `on_done` gets the cropped region, or `None` on cancel.
pub fn show(
    img: Image,
    auto: Option<Outcome>,
    on_done: impl FnOnce(Option<(Image, Outcome)>) + 'static,
) -> Result<(), String> {
    let hwnd = HWND_OVERLAY.get();
    if hwnd.is_invalid() || is_open() {
        return Err(t("overlay недоступен").into());
    }
    let (back, back_bits) = dib(img.width, img.height)?;
    let (x, y, w, h) = (img.x, img.y, img.width as i32, img.height as i32);
    let (windows, rects): (Vec<isize>, Vec<(Rect, String)>) = targets::windows()
        .into_iter()
        .map(|(id, r)| (id, (rect_from(r, (x, y)), String::new())))
        .unzip();
    let monitors = targets::monitors()
        .into_iter()
        .map(|r| {
            let r = rect_from(r, (x, y));
            let center = Point {
                x: r.left + r.width / 2,
                y: r.top + r.height / 2,
            };
            (r, monitor_scale((x, y), center))
        })
        .collect();
    let mut cursor = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut cursor);
    }
    let (picker, color_format) = COLOR.get();
    let opts = Options {
        scale: 1.0,
        auto,
        instant: INSTANT.get(),
        loupe: LOUPE.get(),
        picker,
        color_format,
        blur: BLUR.get(),
        style: STYLE.get(),
        on_stretch: ON_STRETCH.get(),
        targets: rects,
        monitors,
        mouse: Point {
            x: cursor.x - x,
            y: cursor.y - y,
        },
        rail_at: RAIL.get(),
        translate: TRANSLATE.get().0,
        target: TRANSLATE.get().1,
        langs: LOOKUP.get().map(|l| l.langs),
        copy_text: LOOKUP.get().map(|l| l.copy),
        stop_fetch: LOOKUP.get().map(|l| l.stop_fetch),
        follow: LOOKUP.get().is_some(),
    };
    let shot = Shot {
        x,
        y,
        width: img.width,
        height: img.height,
        bgra: img.bgra,
    };
    let session = Session::new(shot, opts);
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            prefs: session.prefs(),
            session,
            origin: (x, y),
            width: img.width,
            height: img.height,
            back,
            back_bits,
            decor: None,
            windows,
            chain_seq: 0,
            lookup_ticket: 0,
            lookup_seq: 0,
            on_done: Some(Box::new(on_done)),
        })
    });
    RETAKEN.set(0);
    crate::live_area::suspend(true);
    with(pump);
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
        let _ = InvalidateRect(Some(hwnd), None, false);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
    }
    Ok(())
}

thread_local! {
    static HIGH_HALF: Cell<u16> = const { Cell::new(0) };
    static RETAKEN: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Alt+Tab or Win closes the overlay; a window that pops up by itself does not.
fn lost_focus(hwnd: HWND) {
    // Hiding the window deactivates it too.
    if !is_open() {
        return;
    }
    let held = |k: u16| unsafe { GetAsyncKeyState(k as i32) } < 0;
    let user = [VK_MENU, VK_LWIN, VK_RWIN].iter().any(|k| held(k.0));
    // The key may be let go in another window.
    if with(|s| s.session.peek(false)) == Some(true) {
        invalidate(hwnd, true);
    }
    let tries = RETAKEN.get();
    if !user && tries >= 5 {
        // Another program keeps taking the keyboard: the mouse still works, and a click brings
        // the keys back.
        with(|s| s.session.set_away(true));
        return invalidate(hwnd, true);
    }
    if user {
        // Drawings are not thrown away unasked: the overlay waits to be clicked again.
        if with(|s| s.session.has_marks()) != Some(true) {
            return finish(hwnd, None);
        }
        // The button may be let go in another window.
        with(|s| {
            s.session.release();
            s.session.set_away(true);
        });
        unsafe {
            let _ = ReleaseCapture();
        }
        return invalidate(hwnd, true);
    }
    RETAKEN.set(tries + 1);
    unsafe {
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
    }
}

/// The capture hotkey over an open overlay: it may be waiting for the keyboard after Alt+Tab.
pub fn refocus() {
    let hwnd = HWND_OVERLAY.get();
    unsafe {
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
    }
}

fn finish(hwnd: HWND, out: Option<Outcome>) {
    WANTED.store(0, Ordering::Relaxed);
    RETAKEN.set(0);
    let Some(mut s) = STATE.with(|st| st.borrow_mut().take()) else {
        return;
    };
    snapling_scene::drop_cache();
    LAYERS.set(None);
    let prefs = s.session.prefs();
    if prefs != s.prefs
        && let Some(sink) = ON_PREFS.get()
    {
        sink(prefs);
    }
    let result = out.and_then(|out| {
        let shot = s.session.result(out)?;
        if out == Outcome::Edit {
            LAYERS.set(s.session.layers());
        }
        let img = Image {
            x: shot.x,
            y: shot.y,
            width: shot.width,
            height: shot.height,
            bgra: shot.bgra,
        };
        Some((img, out))
    });
    unsafe {
        let _ = ReleaseCapture();
        let _ = ShowWindow(hwnd, SW_HIDE);
        let _ = DeleteObject(s.back.into());
    }
    crate::live_area::suspend(false);
    if let Some(cb) = s.on_done {
        cb(result);
    }
}

/// What a step of the session asks of the window; `true`: the overlay goes on.
fn step(hwnd: HWND, step: Step) -> bool {
    match step {
        Step::Stay => return true,
        Step::Cancel => finish(hwnd, None),
        Step::Done(out) => finish(hwnd, Some(out)),
    }
    false
}

/// DPI scale of the monitor at `p`.
fn monitor_scale(origin: (i32, i32), p: Point) -> f32 {
    unsafe {
        let hmon = MonitorFromPoint(
            POINT {
                x: p.x + origin.0,
                y: p.y + origin.1,
            },
            MONITOR_DEFAULTTONEAREST,
        );
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(hmon, &mut mi);
        let (mut dx, mut dy) = (96, 96);
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        dx as f32 / 96.0
    }
}

fn to_rect(r: Rect) -> RECT {
    RECT {
        left: r.left,
        top: r.top,
        right: r.right(),
        bottom: r.bottom(),
    }
}

fn from_rect(r: RECT) -> Rect {
    rect_from(r, (0, 0))
}

fn union(a: RECT, b: RECT) -> RECT {
    if a.right <= a.left {
        return b;
    }
    RECT {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    }
}

/// Repaints the old and the new decoration areas only (`full`: everything).
// ponytail: a full blit per mouse move while drawing; track the shape's box if it ever lags.
fn invalidate(hwnd: HWND, full: bool) {
    let areas = with(|s| {
        let wide = s.session.repaint_all();
        (s.decor, s.session.scene_bounds(), wide)
    });
    unsafe {
        match areas {
            Some((old, new, wide)) if !full && !wide => {
                for r in [old, new].into_iter().flatten() {
                    let _ = InvalidateRect(Some(hwnd), Some(&to_rect(r)), false);
                }
            }
            _ => {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
    }
}

fn paint(hwnd: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        with(|s| draw(s, hdc, ps.rcPaint));
        let _ = EndPaint(hwnd, &ps);
    }
}

/// The session draws into the back buffer, the changed part goes to the screen.
unsafe fn draw(s: &mut State, hdc: HDC, clip: RECT) {
    let len = s.width as usize * s.height as usize * 4;
    unsafe {
        let _ = GdiFlush();
        let bits = std::slice::from_raw_parts_mut(s.back_bits, len);
        let area = to_rect(s.session.render_area(bits, from_rect(clip)));
        let r = union(clip, area);
        let back = CreateCompatibleDC(Some(hdc));
        let old = SelectObject(back, s.back.into());
        let _ = BitBlt(
            hdc,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            Some(back),
            r.left,
            r.top,
            SRCCOPY,
        );
        SelectObject(back, old);
        let _ = DeleteDC(back);
    }
    s.decor = s.session.drawn_bounds();
}

fn mods() -> Mods {
    let down = |k: u16| unsafe { GetKeyState(k as i32) < 0 };
    Mods {
        shift: down(VK_SHIFT.0),
        ctrl: down(VK_CONTROL.0),
    }
}

fn set_cursor() {
    let id = with(|s| match s.session.cursor() {
        Pointer::Cross => IDC_CROSS,
        Pointer::Hand => IDC_HAND,
        Pointer::Move => IDC_SIZEALL,
        Pointer::Text => IDC_IBEAM,
        Pointer::ResizeNwSe => IDC_SIZENWSE,
        Pointer::ResizeNeSw => IDC_SIZENESW,
        Pointer::ResizeEw => IDC_SIZEWE,
        Pointer::ResizeNs => IDC_SIZENS,
    })
    .unwrap_or(IDC_CROSS);
    unsafe {
        if let Ok(c) = LoadCursorW(None, PCWSTR(id.0)) {
            SetCursor(Some(c));
        }
    }
}

/// The key by its place, so shortcuts work on any keyboard layout. Typed text comes by `WM_CHAR`.
fn key_of(vk: u16) -> Option<Key> {
    match vk {
        v if v == VK_ESCAPE.0 => Some(Key::Escape),
        v if v == VK_RETURN.0 => Some(Key::Enter),
        v if v == VK_BACK.0 => Some(Key::Backspace),
        v if v == VK_DELETE.0 => Some(Key::Delete),
        v if v == VK_LEFT.0 => Some(Key::Left),
        v if v == VK_RIGHT.0 => Some(Key::Right),
        v if v == VK_UP.0 => Some(Key::Up),
        v if v == VK_DOWN.0 => Some(Key::Down),
        0x30..=0x39 | 0x41..=0x5A => Some(Key::Char((vk as u8 as char).to_ascii_lowercase())),
        _ => None,
    }
}

/// Text on the clipboard, if any.
fn clipboard_text(hwnd: HWND) -> Option<String> {
    unsafe {
        OpenClipboard(Some(hwnd)).ok()?;
        let text = GetClipboardData(u32::from(CF_UNICODETEXT.0))
            .ok()
            .and_then(|data| {
                let mem = HGLOBAL(data.0);
                let at = GlobalLock(mem).cast::<u16>();
                if at.is_null() {
                    return None;
                }
                let all = std::slice::from_raw_parts(at, GlobalSize(mem) / 2);
                let end = all.iter().position(|&c| c == 0).unwrap_or(all.len());
                let text = String::from_utf16_lossy(&all[..end]);
                let _ = GlobalUnlock(mem);
                Some(text)
            });
        let _ = CloseClipboard();
        text
    }
}

fn key_down(hwnd: HWND, vk: u16) {
    let typing = with(|s| s.session.typing()) == Some(true);
    if typing && vk == u16::from(b'V') && mods().ctrl {
        if let Some(text) = clipboard_text(hwnd) {
            with(|s| s.session.paste(&text));
            invalidate(hwnd, false);
        }
        return;
    }
    let key = key_of(vk).filter(|k| !typing || !matches!(k, Key::Char(_)));
    let Some(key) = key else { return };
    let m = mods();
    let Some(done) = with(|s| s.session.key(key, m)) else {
        return;
    };
    if matches!(key, Key::Left | Key::Right | Key::Up | Key::Down)
        && let Some((p, (x, y))) = with(|s| (s.session.mouse(), s.origin))
    {
        unsafe {
            let _ = SetCursorPos(p.x + x, p.y + y);
        }
    }
    if step(hwnd, done) {
        invalidate(hwnd, true);
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let res = handle(hwnd, msg, wp, lp);
    if matches!(
        msg,
        WM_LBUTTONDOWN
            | WM_LBUTTONDBLCLK
            | WM_MOUSEMOVE
            | WM_LBUTTONUP
            | WM_RBUTTONDOWN
            | WM_RBUTTONDBLCLK
            | WM_MBUTTONDOWN
            | WM_MBUTTONDBLCLK
            | WM_CLOSE
            | WM_KEYDOWN
    ) {
        with(pump);
    }
    res
}

fn handle(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => paint(hwnd),
        WM_ERASEBKGND => return LRESULT(1),
        WM_SETCURSOR => {
            set_cursor();
            return LRESULT(1);
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (p, m) = (lparam_point(lp), mods());
            let double = msg == WM_LBUTTONDBLCLK;
            let pressed = with(|s| {
                if double {
                    s.session.double_click(p, m)
                } else {
                    s.session.press(p, m)
                }
            });
            if let Some(done) = pressed
                && step(hwnd, done)
            {
                unsafe { SetCapture(hwnd) };
                invalidate(hwnd, false);
            }
        }
        WM_MOUSEMOVE => {
            let (p, m) = (lparam_point(lp), mods());
            if with(|s| s.session.moved(p, m)) == Some(true) {
                invalidate(hwnd, false);
            }
        }
        WM_LBUTTONUP => {
            let done = with(|s| s.session.release());
            unsafe {
                let _ = ReleaseCapture();
            }
            if let Some(done) = done
                && step(hwnd, done)
            {
                invalidate(hwnd, true);
            }
        }
        // The first press takes the selection back, the next one closes.
        WM_RBUTTONDOWN | WM_RBUTTONDBLCLK | WM_MBUTTONDOWN | WM_MBUTTONDBLCLK => {
            if let Some(done) = with(|s| s.session.cancel_click())
                && step(hwnd, done)
            {
                unsafe {
                    let _ = ReleaseCapture();
                }
                invalidate(hwnd, true);
            }
        }
        WM_CLOSE => {
            if let Some(done) = with(|s| s.session.close())
                && step(hwnd, done)
            {
                invalidate(hwnd, true);
            }
        }
        WM_TIMER => {
            let _ = unsafe { KillTimer(Some(hwnd), 1) };
            invalidate(hwnd, true);
        }
        WM_MOUSEWHEEL => {
            let outward = ((wp.0 >> 16) & 0xFFFF) as u16 as i16 > 0;
            if with(|s| s.session.scroll(outward)) == Some(true) {
                invalidate(hwnd, false);
            }
        }
        WM_LOOKUP => {
            if apply_lookup() {
                invalidate(hwnd, true);
            }
        }
        WM_UIA => {
            if apply_uia() {
                invalidate(hwnd, false);
            }
        }
        WM_ACTIVATE if wp.0 & 0xFFFF == 0 => lost_focus(hwnd),
        WM_ACTIVATE => {
            if with(|s| s.session.set_away(false)) == Some(true) {
                invalidate(hwnd, true);
            }
            return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
        }
        WM_CHAR => {
            // UTF-16: an emoji comes as two messages, the high half first.
            let unit = wp.0 as u16;
            if (0xD800..0xDC00).contains(&unit) {
                HIGH_HALF.set(unit);
                return LRESULT(0);
            }
            let high = HIGH_HALF.replace(0);
            let ch = if (0xDC00..0xE000).contains(&unit) {
                char::decode_utf16([high, unit]).next().and_then(Result::ok)
            } else {
                char::from_u32(u32::from(unit))
            };
            let ch = ch.filter(|c| !c.is_control());
            let typed = ch.and_then(|c| {
                with(|s| {
                    let on = s.session.typing();
                    if on {
                        s.session.key(Key::Char(c), Mods::default());
                    }
                    on
                })
            });
            if typed == Some(true) {
                invalidate(hwnd, false);
            }
        }
        WM_KEYDOWN | WM_KEYUP => {
            let down = msg == WM_KEYDOWN;
            let vk = wp.0 as u16;
            if vk == VK_TAB.0 {
                if with(|s| s.session.peek(down)) == Some(true) {
                    invalidate(hwnd, true);
                }
            } else if vk == VK_SPACE.0 {
                with(|s| s.session.set_pan(down));
            } else if vk == VK_SHIFT.0 {
                with(|s| s.session.shift(down));
                invalidate(hwnd, false);
            } else if down {
                // A held key must not answer the «press again» plate by itself.
                let held = lp.0 & (1 << 30) != 0;
                if held && (vk == VK_ESCAPE.0 || vk == u16::from(b'I') || vk == u16::from(b'C')) {
                    return LRESULT(0);
                }
                key_down(hwnd, vk);
            }
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}

/// Starting style of the blur brush.
pub fn set_blur(gauss: bool, strength: u8) {
    BLUR.set(BlurStyle { gauss, strength });
}

/// Look of the shapes a new overlay draws.
/// Returns the one before.
pub fn set_style(style: DrawStyle) -> DrawStyle {
    STYLE.replace(style)
}

/// Plays the sound of a selection growing, `None`: silent.
pub fn set_stretch(play: Option<fn(usize)>) {
    ON_STRETCH.set(play);
}

/// Eyedropper and color format a new overlay starts with.
pub fn set_color(picker: bool, format: ColorFormat) {
    COLOR.set((picker, format));
}

/// Live translation of the selection a new overlay starts with.
pub fn set_translate(on: bool, target: &'static str) {
    TRANSLATE.set((on, target));
}

pub fn on_lookup(reader: Reader) {
    let _ = LOOKUP.set(reader);
}

pub(crate) fn reader() -> Option<Reader> {
    LOOKUP.get().copied()
}

/// Language code a new translation goes to.
pub(crate) fn target() -> &'static str {
    TRANSLATE.get().1
}

/// Where the tool rail opens, on the desktop.
pub fn set_rail(at: Option<Point>) {
    RAIL.set(at);
}

/// Called with the panel settings whenever they change.
pub fn on_prefs(sink: fn(Prefs)) {
    ON_PREFS.set(Some(sink));
}

/// Format of a picked color.
pub fn color_format() -> ColorFormat {
    COLOR.get().1
}

/// Magnifier at the cursor while aiming.
pub fn set_loupe(on: bool) {
    LOUPE.set(on);
}

/// Selecting copies and closes at once, skipping the action toolbar.
pub fn set_instant_copy(on: bool) {
    INSTANT.set(on);
}

/// Hides the overlay from screen sharing and recording (Discord, OBS, Teams) while it stays
/// visible to the user. Windows 10 2004+; older systems return an error.
pub fn set_hidden_from_capture(hide: bool) -> Result<(), String> {
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
    };
    let hwnd = HWND_OVERLAY.get();
    if hwnd.is_invalid() {
        return Err(t("overlay не создан").into());
    }
    let mode = if hide {
        WDA_EXCLUDEFROMCAPTURE
    } else {
        WDA_NONE
    };
    crate::toast::set_hidden_from_capture(hide);
    unsafe { SetWindowDisplayAffinity(hwnd, mode) }.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    /// `cargo test --release -p snapling-win bench_copy -- --ignored --nocapture`: what a shot
    /// costs on the way to the clipboard, the clipboard call itself excluded.
    #[test]
    #[ignore]
    fn bench_copy() {
        let (w, h) = (1920u32, 1080u32);
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        for (i, px) in bgra.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (i as u32 % w, i as u32 / w);
            let v = ((x * 7 + y * 13) ^ (x * y / 64)) as u8;
            *px = [v, v / 2, 255 - v, 255];
        }
        let t0 = std::time::Instant::now();
        let mut flipped = vec![0u8; bgra.len()];
        for (out, src) in flipped
            .chunks_exact_mut(w as usize * 4)
            .zip(bgra.chunks_exact(w as usize * 4).rev())
        {
            out.copy_from_slice(src);
        }
        let dib = t0.elapsed();
        let t0 = std::time::Instant::now();
        let png = snapling_core::storage::encode_png(&bgra, w, h).unwrap();
        println!(
            "dib {dib:?}, png {:?} ({} KB)",
            t0.elapsed(),
            png.len() / 1024
        );
        assert_ne!(std::hint::black_box(&flipped)[0], 1);
    }
}

#[cfg(test)]
mod live {
    use super::*;
    use std::rc::Rc;
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, PostMessageW,
    };

    /// Issue #1: a drag in the real window with the picker left on. Run it on a desktop of its own;
    /// the report goes to `SNAP_OUT`.
    #[test]
    #[ignore]
    fn drag_with_picker_live() {
        init().unwrap();
        let mut report = String::new();
        for auto in [None, Some(Outcome::Scroll)] {
            set_color(true, ColorFormat::Hex);
            let img = Image {
                x: 0,
                y: 0,
                width: 1600,
                height: 900,
                bgra: vec![90; 1600 * 900 * 4],
            };
            let got = Rc::new(Cell::new(None));
            let put = got.clone();
            show(img, auto, move |r| {
                put.set(Some(r.map(|r| (r.1, r.0.width, r.0.height))))
            })
            .unwrap();
            let hwnd = HWND_OVERLAY.get();
            let mut open = Vec::new();
            for (msg, x, y) in [
                (WM_LBUTTONDOWN, 300, 300),
                (WM_MOUSEMOVE, 500, 400),
                (WM_MOUSEMOVE, 900, 600),
                (WM_LBUTTONUP, 900, 600),
            ] {
                let lp = LPARAM((y << 16 | x) as isize);
                unsafe { PostMessageW(Some(hwnd), msg, WPARAM(1), lp) }.unwrap();
                let until = std::time::Instant::now() + std::time::Duration::from_millis(150);
                while std::time::Instant::now() < until {
                    let mut m = MSG::default();
                    while unsafe { PeekMessageW(&mut m, None, 0, 0, PM_REMOVE) }.as_bool() {
                        unsafe { DispatchMessageW(&m) };
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                open.push(is_open());
            }
            report += &format!(
                "{auto:?}: open after press, move, move, release {open:?}, got {:?}\n",
                got.take()
            );
            finish(hwnd, None);
        }
        std::fs::write(std::env::var("SNAP_OUT").unwrap(), report).unwrap();
    }
}
