//! Click rings and a key pill drawn onto recorded frames. A thread with its own low-level hooks
//! collects clicks and keys; the recorder paints them with Direct2D on a copy of each frame.
//! The hooks never swallow input.

use crate::webcam::Webcam;
use snapling_core::config::{Corner, KeysMode, Record, WebcamShape};
use snapling_core::hotkey::Hotkey;
use snapling_core::keys::{Key, Mods, Typed};
use snapling_core::selection::Rect;
use snapling_core::zoom::View;
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F,
    D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_BRUSH_PROPERTIES1, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_NONE,
    D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_INTERPOLATION_MODE_LINEAR, D2D1_ROUNDED_RECT, D2D1CreateFactory, ID2D1Bitmap1,
    ID2D1BitmapBrush1, ID2D1DeviceContext, ID2D1Factory1, ID2D1SolidColorBrush, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_TEXTURE2D_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VPIV_DIMENSION_TEXTURE2D,
    ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D, ID3D11VideoDevice,
    ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorInputView,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGISurface};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation, IUIAutomationElement};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, GetKeyboardLayout, HKL, MAPVK_VK_TO_CHAR, MapVirtualKeyExW,
    ToUnicodeEx,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, KBDLLHOOKSTRUCT,
    MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, SetWindowsHookExW,
    UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MBUTTONDOWN,
    WM_QUIT, WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_USER,
};
use windows::core::Interface;
use windows_numerics::{Matrix3x2, Vector2};

const RING: Duration = Duration::from_millis(450);
const DOT: Duration = Duration::from_millis(150);
const SHOWN: Duration = Duration::from_millis(1600);
const FADE: Duration = Duration::from_millis(250);
const MAX_CLICKS: usize = 8;

#[derive(Clone, Copy)]
struct Click {
    x: i32,
    y: i32,
    button: u8,
    at: Instant,
}

pub(crate) struct State {
    clicks: Vec<Click>,
    typed: Typed,
    last_key: Option<Instant>,
    /// How many times everything typed was dropped.
    forgotten: u32,
    /// What may be drawn: `typed` once the field it went to is known to be no password.
    shown: Option<(Typed, Instant)>,
    mode: KeysMode,
    track_clicks: bool,
    zoom: bool,
    click: Option<(i32, i32)>,
    caps: bool,
}

pub(crate) struct Fx {
    state: Arc<Mutex<State>>,
    thread: u32,
    join: Option<std::thread::JoinHandle<()>>,
    /// Ends the thread that looks for password fields.
    over: Arc<AtomicBool>,
}

thread_local! {
    static HOOKED: RefCell<Option<Arc<Mutex<State>>>> = const { RefCell::new(None) };
}

fn with_state(f: impl FnOnce(&mut State)) {
    HOOKED.with(|h| {
        if let Some(s) = h.borrow().as_ref()
            && let Ok(mut g) = s.lock()
        {
            f(&mut g);
        }
    });
}

unsafe extern "system" fn mouse_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 {
        let button = match wp.0 as u32 {
            WM_LBUTTONDOWN => 0,
            WM_RBUTTONDOWN => 1,
            WM_MBUTTONDOWN => 2,
            _ => 255,
        };
        if button < 3 {
            let pt = unsafe { (*(lp.0 as *const MSLLHOOKSTRUCT)).pt };
            with_state(|s| {
                if s.zoom {
                    s.click = Some((pt.x, pt.y));
                }
                if s.track_clicks {
                    let now = Instant::now();
                    s.clicks.retain(|c| now.duration_since(c.at) < RING);
                    if s.clicks.len() >= MAX_CLICKS {
                        s.clicks.remove(0);
                    }
                    s.clicks.push(Click {
                        x: pt.x,
                        y: pt.y,
                        button,
                        at: now,
                    });
                }
            });
        }
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

fn held(vk: i32) -> bool {
    unsafe { GetAsyncKeyState(vk) < 0 }
}

fn named(vk: u32) -> Option<String> {
    let n = match vk {
        0x1B => "Esc",
        0x0D => "Enter",
        0x09 => "Tab",
        0x08 => "Backspace",
        0x2E => "Delete",
        0x2D => "Insert",
        0x24 => "Home",
        0x23 => "End",
        0x21 => "PgUp",
        0x22 => "PgDn",
        0x25 => "←",
        0x26 => "↑",
        0x27 => "→",
        0x28 => "↓",
        0x2C => "PrtScn",
        0x70..=0x87 => return Some(format!("F{}", vk - 0x6F)),
        _ => return None,
    };
    Some(n.to_string())
}

fn layout() -> HKL {
    unsafe { GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), None)) }
}

fn mapped_char(vk: u32, layout: HKL) -> Option<char> {
    let c = unsafe { MapVirtualKeyExW(vk, MAPVK_VK_TO_CHAR, Some(layout)) } & 0x7FFF;
    char::from_u32(c).filter(|c| !c.is_control())
}

fn unicode_char(vk: u32, scan: u32, m: Mods, altgr: bool, caps: bool, layout: HKL) -> Option<char> {
    let mut state = [0u8; 256];
    if m.shift {
        state[0x10] = 0x80;
    }
    if caps {
        state[0x14] = 1;
    }
    if altgr {
        for i in [0x11, 0x12, 0xA2, 0xA5] {
            state[i] = 0x80;
        }
    }
    let mut buf = [0u16; 4];
    let n = unsafe { ToUnicodeEx(vk, scan, &state, &mut buf, 4, Some(layout)) };
    if n <= 0 {
        return None;
    }
    char::decode_utf16(buf[..n as usize].iter().copied())
        .next()
        .and_then(Result::ok)
        .filter(|c| !c.is_control())
}

unsafe extern "system" fn key_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && matches!(wp.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN) {
        let k = unsafe { *(lp.0 as *const KBDLLHOOKSTRUCT) };
        with_state(|s| {
            if k.vkCode == 0x14 {
                s.caps = !s.caps;
            }
            if s.mode == KeysMode::Off
                || matches!(k.vkCode, 0x10..=0x12 | 0x14 | 0x5B | 0x5C | 0xA0..=0xA5)
            {
                return;
            }
            let now = Instant::now();
            if s.last_key
                .is_some_and(|t| now.duration_since(t) > SHOWN + FADE)
            {
                s.typed.reset();
            }
            let mut m = Mods {
                ctrl: held(0x11),
                alt: held(0x12),
                shift: held(0x10),
                win: held(0x5B) || held(0x5C),
            };
            let key = match named(k.vkCode) {
                Some(n) => Key::Named(n),
                None => {
                    if matches!(k.vkCode, 0x60..=0x69) && m.alt && !m.ctrl && !m.win {
                        return;
                    }
                    let lay = layout();
                    let mut ch = None;
                    if m.ctrl && m.alt && held(0xA5) {
                        ch = unicode_char(k.vkCode, k.scanCode, m, true, s.caps, lay);
                        if ch.is_some() {
                            m.ctrl = false;
                            m.alt = false;
                        }
                    }
                    let shortcut = m.ctrl || m.alt || m.win;
                    if ch.is_none() {
                        if s.mode != KeysMode::All && !shortcut {
                            return;
                        }
                        ch = if shortcut {
                            mapped_char(k.vkCode, lay)
                        } else {
                            unicode_char(k.vkCode, k.scanCode, m, false, s.caps, lay)
                        };
                    }
                    match ch {
                        Some(c) => Key::Char(c),
                        None => return,
                    }
                }
            };
            if s.typed.press(s.mode, m, key) {
                s.last_key = Some(now);
            }
        });
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

/// The focused field and whether it is for a password; `None`: the program does not say.
fn focused(uia: &IUIAutomation) -> Option<(IUIAutomationElement, bool)> {
    let field = unsafe { uia.GetFocusedElement() }.ok()?;
    let secret = unsafe { field.CurrentIsPassword() }.ok()?.as_bool();
    Some((field, secret))
}

/// Lets the keys through to the picture once the field they went to has been looked at. Outside
/// the hook: another program answers here, and it may be slow.
fn watch_fields(state: &Mutex<State>, over: &AtomicBool) {
    const LOOK: Duration = Duration::from_millis(30);
    const IDLE: Duration = Duration::from_millis(200);
    let uia: Option<IUIAutomation> = unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()
    };
    let mut asked = Instant::now();
    let mut before = uia.as_ref().and_then(focused);
    while !over.load(Ordering::Relaxed) {
        std::thread::sleep(LOOK);
        let Ok((new, forgotten)) = state.lock().map(|s| {
            let fresh = s.last_key.filter(|at| {
                let shown = s.shown.as_ref().is_some_and(|(_, t)| t == at);
                !shown && !s.typed.text.is_empty()
            });
            (fresh.map(|at| (s.typed.clone(), at)), s.forgotten)
        }) else {
            return;
        };
        // Browsers describe their fields only after someone has asked for a while.
        if new.is_none() && asked.elapsed() < IDLE {
            continue;
        }
        asked = Instant::now();
        let now = uia.as_ref().and_then(focused);
        let field = match (&uia, &before, &now) {
            (_, _, Some((_, true))) => Field::Secret,
            (Some(u), Some((a, false)), Some((b, false)))
                if unsafe { u.CompareElements(a, b) }.is_ok_and(|same| same.as_bool()) =>
            {
                Field::Plain
            }
            _ => Field::Unknown,
        };
        before = now;
        let Ok(mut s) = state.lock() else { return };
        s.settle(new, field, forgotten);
    }
}

/// Where the keys since the last look went.
#[derive(Clone, Copy, PartialEq)]
enum Field {
    Secret,
    /// The same field before the keys and after them, and it is not for a password.
    Plain,
    /// The program does not say, or the focus has moved: the letters may belong to a password.
    Unknown,
}

impl State {
    /// `new`: the keys taken before the look, when `forgotten` was read.
    fn settle(&mut self, new: Option<(Typed, Instant)>, field: Field, forgotten: u32) {
        match field {
            Field::Secret => return self.forget(),
            // Kept, they would come out with the next letter in an open field.
            Field::Unknown if self.typed.is_typing() => {
                self.typed.reset();
                self.last_key = None;
            }
            _ => {}
        }
        if let Some((typed, at)) = new
            && self.forgotten == forgotten
            && (field == Field::Plain || !typed.is_typing())
        {
            self.shown = Some((typed, at));
        }
    }

    fn forget(&mut self) {
        self.typed.reset();
        self.last_key = None;
        self.shown = None;
        self.forgotten += 1;
    }
}

impl State {
    /// The keys on screen now and how solid they are.
    fn keys(&self, now: Instant) -> Option<(&Typed, f32)> {
        let (typed, at) = self.shown.as_ref()?;
        let el = now.duration_since(*at);
        if el < SHOWN {
            Some((typed, 1.0))
        } else if el < SHOWN + FADE {
            let out = (el - SHOWN).as_secs_f32() / FADE.as_secs_f32();
            Some((typed, 1.0 - out))
        } else {
            None
        }
    }
}

/// Height of the letters on a frame `h` high.
fn key_px(h: f32) -> f32 {
    (h * 0.022).max(16.0)
}

/// The keys on frames in memory, for a GIF.
#[derive(Default)]
pub(crate) struct KeyStamp {
    text: String,
    pic: Option<(Vec<u8>, u32, u32)>,
}

impl KeyStamp {
    /// `shrink`: how many times smaller the frame gets in the file.
    pub(crate) fn draw(&mut self, fx: &Fx, frame: &mut [u8], w: u32, h: u32, shrink: f32) {
        let alpha = {
            let Ok(s) = fx.state.lock() else { return };
            let Some((typed, alpha)) = s.keys(Instant::now()) else {
                return;
            };
            if self.text != typed.text {
                let px = key_px(h as f32).max(16.0 * shrink);
                self.pic = snapling_scene::draw_keys(&typed.caps(), typed.is_typing(), px);
                self.text.clone_from(&typed.text);
            }
            alpha
        };
        if let Some((pic, pw, ph)) = &self.pic {
            stamp(frame, (w, h), pic, (*pw, *ph), alpha);
        }
    }
}

/// Lays a premultiplied picture on the bottom middle of a frame; what does not fit is cut.
fn stamp(frame: &mut [u8], (w, h): (u32, u32), pic: &[u8], (pw, ph): (u32, u32), alpha: f32) {
    let left = (i64::from(w) - i64::from(pw)) / 2;
    let top = (f64::from(h) * 0.94) as i64 - i64::from(ph);
    let a = (alpha * 256.0) as u32;
    for (y, row) in pic.chunks_exact(pw as usize * 4).enumerate() {
        let fy = top + y as i64;
        if fy < 0 || fy >= i64::from(h) {
            continue;
        }
        for (x, px) in row.as_chunks::<4>().0.iter().enumerate() {
            let fx = left + x as i64;
            if fx < 0 || fx >= i64::from(w) || px[3] == 0 {
                continue;
            }
            let at = (fy as usize * w as usize + fx as usize) * 4;
            let keep = 255 - ((u32::from(px[3]) * a) >> 8);
            for c in 0..3 {
                let under = u32::from(frame[at + c]) * keep / 255;
                frame[at + c] = (under + ((u32::from(px[c]) * a) >> 8)).min(255) as u8;
            }
        }
    }
}

/// The app's own combos from the user's config, read once; they are not shown on the video.
fn own_hotkeys() -> Vec<Hotkey> {
    use snapling_core::config::{Action, Config, Hotkeys};
    let portable = std::env::current_exe().ok().and_then(|exe| {
        let dir = exe.parent()?;
        dir.join("portable.txt")
            .is_file()
            .then(|| dir.join("data").join("config.toml"))
    });
    let cfg = portable
        .or_else(|| {
            let dir = std::path::PathBuf::from(std::env::var_os("APPDATA")?);
            Some(dir.join("Snapling").join("config.toml"))
        })
        .filter(|p| p.exists())
        .and_then(|p| Config::load_or_create(&p).ok());
    let keys = cfg.map_or_else(Hotkeys::default, |c| c.hotkeys);
    Action::ALL
        .iter()
        .filter_map(|a| Hotkey::parse(keys.combo(*a)).ok())
        .collect()
}

impl Fx {
    /// `None` when the thread did not start. Always on, for hidden programs added mid-recording.
    /// A hook is set only for what is wanted.
    pub(crate) fn start(rec: &Record) -> Option<Self> {
        let (want_keys, want_mouse) = (rec.keys != KeysMode::Off, rec.clicks || rec.zoom);
        let state = Arc::new(Mutex::new(State {
            clicks: Vec::with_capacity(MAX_CLICKS),
            typed: Typed::hiding(own_hotkeys()),
            last_key: None,
            forgotten: 0,
            shown: None,
            mode: rec.keys,
            track_clicks: rec.clicks,
            zoom: rec.zoom,
            click: None,
            caps: unsafe { GetKeyState(0x14) } & 1 != 0,
        }));
        let mine = state.clone();
        #[cfg(test)]
        {
            *TEST_LAST.lock().unwrap() = Some(state.clone());
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let join = std::thread::spawn(move || unsafe {
            HOOKED.with(|h| *h.borrow_mut() = Some(mine));
            let keys = want_keys
                .then(|| SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_proc), None, 0).ok())
                .flatten();
            let mouse = want_mouse
                .then(|| SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), None, 0).ok())
                .flatten();
            let mut msg = MSG::default();
            let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
            let _ = tx.send(windows::Win32::System::Threading::GetCurrentThreadId());
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {}
            for h in [keys, mouse].into_iter().flatten() {
                let _ = UnhookWindowsHookEx(h);
            }
        });
        let thread = rx.recv().ok()?;
        let over = Arc::new(AtomicBool::new(false));
        if want_keys {
            let (state, over) = (state.clone(), over.clone());
            std::thread::spawn(move || watch_fields(&state, &over));
        }
        Some(Self {
            state,
            thread,
            join: Some(join),
            over,
        })
    }

    /// Forgets clicks and text, e.g. while the recording is paused.
    pub(crate) fn clear(&self) {
        if let Ok(mut s) = self.state.lock() {
            s.clicks.clear();
            s.click = None;
            s.forget();
        }
    }

    /// Painter is unavailable: keep only the clicks for the zoom camera.
    pub(crate) fn zoom_only(&self) {
        if let Ok(mut s) = self.state.lock() {
            s.track_clicks = false;
            s.mode = KeysMode::Off;
            s.clicks.clear();
            s.forget();
        }
    }

    /// The newest click since the last call, in screen pixels.
    pub(crate) fn take_click(&self) -> Option<(i32, i32)> {
        self.state.lock().ok().and_then(|mut s| s.click.take())
    }

    pub(crate) fn shared(&self) -> Arc<Mutex<State>> {
        self.state.clone()
    }
}

impl Drop for Fx {
    fn drop(&mut self) {
        self.over.store(true, Ordering::Relaxed);
        let _ = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn color(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

fn ring_color(button: u8) -> (f32, f32, f32) {
    match button {
        0 => (1.0, 0.784, 0.239),
        1 => (0.302, 0.639, 1.0),
        _ => (0.298, 0.851, 0.392),
    }
}

/// The part of a `fw`×`fh` frame the video processor shows for `v`, whole pixels.
pub(crate) fn view_rect(v: View, fw: i32, fh: i32) -> RECT {
    let (rw, rh) = (
        (v.w.round() as i32).clamp(2, fw),
        (v.h.round() as i32).clamp(2, fh),
    );
    let (left, top) = (
        (v.x.round() as i32).min(fw - rw),
        (v.y.round() as i32).min(fh - rh),
    );
    RECT {
        left,
        top,
        right: left + rw,
        bottom: top + rh,
    }
}

/// The webcam picture: where it goes and what is on the GPU now.
pub(crate) struct Cam {
    cam: Arc<Webcam>,
    seen: Cell<u64>,
    shot: RefCell<Option<(ID2D1Bitmap1, ID2D1BitmapBrush1, u32, u32)>>,
    corner: Corner,
    size: f32,
    shape: WebcamShape,
    mirror: bool,
    border: bool,
}

impl Cam {
    pub(crate) fn new(cam: Arc<Webcam>, rec: &Record) -> Self {
        Self {
            cam,
            seen: Cell::new(0),
            shot: RefCell::new(None),
            corner: rec.webcam_corner,
            size: rec.webcam_size.clamp(10, 50) as f32,
            shape: rec.shape(),
            mirror: rec.webcam_mirror,
            border: rec.webcam_border,
        }
    }
}

/// Paints the overlay on a copy of the held frame and gives the video processor that copy.
pub(crate) struct Painter {
    state: Arc<Mutex<State>>,
    d2d: ID2D1DeviceContext,
    brush: ID2D1SolidColorBrush,
    mt: ID3D11Multithread,
    comp: ID3D11Texture2D,
    pub(crate) view: ID3D11VideoProcessorInputView,
    origin: (i32, i32),
    scale: f32,
    size: (f32, f32),
    /// The keys drawn last: their text, picture and its size.
    keys: RefCell<Option<(String, ID2D1Bitmap1, f32, f32)>>,
    pub(crate) cam: Option<Cam>,
}

impl Painter {
    pub(crate) fn new(
        state: Arc<Mutex<State>>,
        device: &ID3D11Device,
        video: &ID3D11VideoDevice,
        vp_enum: &ID3D11VideoProcessorEnumerator,
        desc: &D3D11_TEXTURE2D_DESC,
        origin: (i32, i32),
        dpi: u32,
    ) -> windows::core::Result<Self> {
        let mut comp = None;
        unsafe { device.CreateTexture2D(desc, None, Some(&mut comp)) }?;
        let comp = comp.ok_or_else(windows::core::Error::empty)?;
        let view_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        let mut view = None;
        unsafe {
            video.CreateVideoProcessorInputView(&comp, vp_enum, &view_desc, Some(&mut view))
        }?;
        let view = view.ok_or_else(windows::core::Error::empty)?;

        let factory: ID2D1Factory1 =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }?;
        let d2d_device = unsafe { factory.CreateDevice(&device.cast::<IDXGIDevice>()?) }?;
        let d2d = unsafe { d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE) }?;
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        let bitmap = unsafe {
            d2d.CreateBitmapFromDxgiSurface(&comp.cast::<IDXGISurface>()?, Some(&props))
        }?;
        unsafe { d2d.SetTarget(&bitmap) };
        let brush = unsafe { d2d.CreateSolidColorBrush(&color(1.0, 1.0, 1.0, 1.0), None) }?;

        Ok(Self {
            mt: device.cast::<ID3D11Multithread>()?,
            state,
            d2d,
            brush,
            comp,
            view,
            origin,
            scale: dpi as f32 / 96.0,
            size: (desc.Width as f32, desc.Height as f32),
            keys: RefCell::new(None),
            cam: None,
        })
    }

    /// Draws what is visible now: `Some(false)` when nothing is, then `held` goes to the encoder
    /// as is. `None` when hidden windows could not be covered: the frame must not be encoded.
    pub(crate) fn apply(
        &self,
        ctx: &ID3D11DeviceContext,
        held: &ID3D11Texture2D,
        view: Option<View>,
    ) -> Option<bool> {
        let now = Instant::now();
        let area = Rect {
            left: self.origin.0,
            top: self.origin.1,
            width: self.size.0 as i32,
            height: self.size.1 as i32,
        };
        let mut hidden = crate::hide::rects();
        hidden.retain(|h| h.intersect(area).is_some());
        let mut rings = [None; MAX_CLICKS];
        let mut key_alpha = 0.0f32;
        let mut fresh = None;
        if let Ok(mut s) = self.state.lock() {
            s.clicks.retain(|c| now.duration_since(c.at) < RING);
            for (slot, c) in rings.iter_mut().zip(&s.clicks) {
                *slot = Some(*c);
            }
            if let Some((typed, alpha)) = s.keys(now) {
                key_alpha = alpha;
                if self.keys.borrow().as_ref().map(|k| &k.0) != Some(&typed.text) {
                    fresh = Some(typed.clone());
                }
            }
        }
        if let Some(typed) = fresh {
            *self.keys.borrow_mut() = self.key_picture(&typed);
        }
        let cam = self.cam.as_ref().filter(|c| c.cam.has_frame());
        if key_alpha <= 0.0 && rings[0].is_none() && cam.is_none() && hidden.is_empty() {
            return Some(false);
        }
        unsafe {
            self.mt.Enter();
            ctx.CopyResource(&self.comp, held);
            if let Some(c) = cam {
                self.upload(c);
            }
            self.d2d.BeginDraw();
            let [b, g, r, _] = crate::hide::FILL.map(|c| f32::from(c) / 255.0);
            self.brush.SetColor(&color(r, g, b, 1.0));
            for h in &hidden {
                let (x, y) = (
                    (h.left - self.origin.0) as f32,
                    (h.top - self.origin.1) as f32,
                );
                self.d2d.FillRectangle(
                    &D2D_RECT_F {
                        left: x,
                        top: y,
                        right: x + h.width as f32,
                        bottom: y + h.height as f32,
                    },
                    &self.brush,
                );
            }
            if let Some(c) = cam {
                self.draw_cam(c, view);
            }
            for c in rings.iter().flatten() {
                self.ring(c, now);
            }
            if key_alpha > 0.0 {
                if let Some(v) = view {
                    let s = v.w / self.size.0;
                    let (ax, ay) = (self.size.0 / 2.0, self.size.1 * 0.94);
                    self.d2d.SetTransform(&Matrix3x2 {
                        M11: s,
                        M12: 0.0,
                        M21: 0.0,
                        M22: s,
                        M31: v.x + v.w / 2.0 - s * ax,
                        M32: v.y + v.h * 0.94 - s * ay,
                    });
                }
                self.pill(key_alpha);
                self.d2d.SetTransform(&Matrix3x2::identity());
            }
            let ok = self.d2d.EndDraw(None, None).is_ok();
            self.mt.Leave();
            if ok {
                Some(true)
            } else if hidden.is_empty() {
                Some(false)
            } else {
                None
            }
        }
    }

    fn upload(&self, c: &Cam) {
        c.cam.with_new(&c.seen, |f| {
            let mut shot = c.shot.borrow_mut();
            if let Some((bitmap, _, w, h)) = shot.as_ref()
                && (*w, *h) == (f.w, f.h)
            {
                let _ = unsafe { bitmap.CopyFromMemory(None, f.bgra.as_ptr().cast(), f.w * 4) };
                return;
            }
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                ..Default::default()
            };
            let brush_props = D2D1_BITMAP_BRUSH_PROPERTIES1 {
                extendModeX: D2D1_EXTEND_MODE_CLAMP,
                extendModeY: D2D1_EXTEND_MODE_CLAMP,
                interpolationMode: D2D1_INTERPOLATION_MODE_LINEAR,
            };
            *shot = unsafe {
                self.d2d.CreateBitmap(
                    D2D_SIZE_U {
                        width: f.w,
                        height: f.h,
                    },
                    Some(f.bgra.as_ptr().cast()),
                    f.w * 4,
                    &props,
                )
            }
            .ok()
            .and_then(|b| {
                let brush =
                    unsafe { self.d2d.CreateBitmapBrush(&b, Some(&brush_props), None) }.ok()?;
                Some((b, brush, f.w, f.h))
            });
        });
    }

    /// Mirrored, cropped to fill the shape, in a corner of what the video shows.
    fn draw_cam(&self, c: &Cam, view: Option<View>) {
        let shot = c.shot.borrow();
        let Some((_, brush, fw, fh)) = shot.as_ref() else {
            return;
        };
        let (fw, fh) = (*fw as f32, *fh as f32);
        let (w, h) = self.size;
        let margin = h * 0.025;
        let ratio = if matches!(c.shape, WebcamShape::Circle | WebcamShape::Square) {
            1.0
        } else {
            4.0 / 3.0
        };
        let side = (h * c.size / 100.0)
            .min((w - 2.0 * margin) / ratio)
            .min(h - 2.0 * margin);
        let (dw, dh) = (side * ratio, side);
        let x0 = match c.corner {
            Corner::BottomLeft | Corner::TopLeft => margin,
            _ => w - margin - dw,
        };
        let y0 = match c.corner {
            Corner::TopLeft | Corner::TopRight => margin,
            _ => h - margin - dh,
        };
        let (cw, ch) = if fw / fh > dw / dh {
            (fh * dw / dh, fh)
        } else {
            (fw, fw * dh / dw)
        };
        let k = dw / cw;
        let world = view.map_or_else(Matrix3x2::identity, |v| {
            let r = view_rect(v, w as i32, h as i32);
            Matrix3x2 {
                M11: (r.right - r.left) as f32 / w,
                M12: 0.0,
                M21: 0.0,
                M22: (r.bottom - r.top) as f32 / h,
                M31: r.left as f32,
                M32: r.top as f32,
            }
        });
        unsafe {
            self.d2d.SetTransform(&world);
            let (sx, left) = if c.mirror {
                (-k, x0 + dw + (fw - cw) / 2.0 * k)
            } else {
                (k, x0 - (fw - cw) / 2.0 * k)
            };
            brush.SetTransform(&Matrix3x2 {
                M11: sx,
                M12: 0.0,
                M21: 0.0,
                M22: k,
                M31: left,
                M32: y0 - (fh - ch) / 2.0 * k,
            });
            let rect = D2D_RECT_F {
                left: x0,
                top: y0,
                right: x0 + dw,
                bottom: y0 + dh,
            };
            let ellipse = D2D1_ELLIPSE {
                point: Vector2::new(x0 + dw / 2.0, y0 + dh / 2.0),
                radiusX: dw / 2.0,
                radiusY: dh / 2.0,
            };
            let round = D2D1_ROUNDED_RECT {
                rect,
                radiusX: dh * 0.12,
                radiusY: dh * 0.12,
            };
            match c.shape {
                WebcamShape::Circle => self.d2d.FillEllipse(&ellipse, brush),
                WebcamShape::Rounded => self.d2d.FillRoundedRectangle(&round, brush),
                _ => self.d2d.FillRectangle(&rect, brush),
            }
            if c.border {
                self.brush.SetColor(&color(1.0, 1.0, 1.0, 0.7));
                let none = None::<&ID2D1StrokeStyle>;
                match c.shape {
                    WebcamShape::Circle => self.d2d.DrawEllipse(&ellipse, &self.brush, 2.0, none),
                    WebcamShape::Rounded => {
                        self.d2d
                            .DrawRoundedRectangle(&round, &self.brush, 2.0, none)
                    }
                    _ => self.d2d.DrawRectangle(&rect, &self.brush, 2.0, none),
                }
            }
            self.d2d.SetTransform(&Matrix3x2::identity());
        }
    }

    fn key_picture(&self, typed: &Typed) -> Option<(String, ID2D1Bitmap1, f32, f32)> {
        let px = key_px(self.size.1);
        let (pic, w, h) = snapling_scene::draw_keys(&typed.caps(), typed.is_typing(), px)?;
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
            ..Default::default()
        };
        let size = D2D_SIZE_U {
            width: w,
            height: h,
        };
        let data = Some(pic.as_ptr().cast());
        let bitmap = unsafe { self.d2d.CreateBitmap(size, data, w * 4, &props) }.ok()?;
        Some((typed.text.clone(), bitmap, w as f32, h as f32))
    }

    unsafe fn ring(&self, c: &Click, now: Instant) {
        let el = now.duration_since(c.at);
        let k = (el.as_secs_f32() / RING.as_secs_f32()).min(1.0);
        let (r, g, b) = ring_color(c.button);
        let at = Vector2::new((c.x - self.origin.0) as f32, (c.y - self.origin.1) as f32);
        let radius = (6.0 + 22.0 * k) * self.scale;
        unsafe {
            self.brush.SetColor(&color(r, g, b, 0.9 * (1.0 - k)));
            self.d2d.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: at,
                    radiusX: radius,
                    radiusY: radius,
                },
                &self.brush,
                3.0 * self.scale,
                None::<&ID2D1StrokeStyle>,
            );
            if el < DOT {
                let dot = 4.0 * self.scale;
                self.brush.SetColor(&color(r, g, b, 0.9));
                self.d2d.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: at,
                        radiusX: dot,
                        radiusY: dot,
                    },
                    &self.brush,
                );
            }
        }
    }

    unsafe fn pill(&self, alpha: f32) {
        let keys = self.keys.borrow();
        let Some((_, bitmap, w, h)) = keys.as_ref() else {
            return;
        };
        let bottom = self.size.1 * 0.94;
        let left = ((self.size.0 - w) / 2.0).round();
        let top = (bottom - h).round();
        let rect = D2D_RECT_F {
            left,
            top,
            right: left + w,
            bottom: top + h,
        };
        let mode = D2D1_INTERPOLATION_MODE_LINEAR;
        unsafe {
            self.d2d
                .DrawBitmap(bitmap, Some(&rect), alpha, mode, None, None);
        }
    }
}

#[cfg(test)]
static TEST_LAST: Mutex<Option<Arc<Mutex<State>>>> = Mutex::new(None);

#[cfg(test)]
mod live {
    use super::*;
    use snapling_core::config::RecordFormat;

    /// `cargo test --release -p snapling-win input_fx_live -- --ignored --nocapture`: 3 s at
    /// 1280x720 with a fake left and right click and typed text at 1 s; frame at 1.2 s is saved.
    #[test]
    #[ignore]
    fn input_fx_live() {
        let path = std::env::temp_dir().join("snapling-fx.mp4");
        let rec = Record {
            format: RecordFormat::Mp4,
            fps: 60,
            max_seconds: 3,
            system_audio: false,
            mic: false,
            clicks: true,
            keys: KeysMode::All,
            ..Record::default()
        };
        let area = snapling_core::selection::Rect {
            left: 0,
            top: 0,
            width: 1280,
            height: 720,
        };
        crate::record::start_media().unwrap();
        let _media = crate::record::MediaGuard;
        let (mix, _) = crate::audio::Mixer::start(crate::audio::SystemSound::Off, false);
        let flags = crate::record::Flags::default();
        let poke = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(1000));
            let s = TEST_LAST.lock().unwrap().clone().expect("fx not started");
            let mut g = s.lock().unwrap();
            let now = Instant::now();
            g.clicks.push(Click {
                x: 400,
                y: 300,
                button: 0,
                at: now,
            });
            g.clicks.push(Click {
                x: 800,
                y: 300,
                button: 1,
                at: now,
            });
            let m = snapling_core::keys::Mods {
                ctrl: true,
                alt: false,
                shift: true,
                win: false,
            };
            g.typed
                .press(KeysMode::All, m, snapling_core::keys::Key::Char('s'));
            g.last_key = Some(now);
            // As if the focused field had been looked at.
            g.shown = Some((g.typed.clone(), now));
        });
        let res = crate::gpu_rec::record(
            area,
            &rec,
            crate::gpu_rec::Dest::File(&path),
            &flags,
            &mix,
            60,
            false,
        );
        poke.join().unwrap();
        assert!(res.is_ok(), "record failed");
        println!("file {}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_land_on_a_frame_and_fade() {
        let caps = ["Ctrl".to_string(), "S".to_string()];
        let (pic, pw, ph) = snapling_scene::draw_keys(&caps, false, 20.0).unwrap();
        let mut frame = vec![200u8; 400 * 300 * 4];
        stamp(&mut frame, (400, 300), &pic, (pw, ph), 1.0);
        let at = |x: usize, y: usize| frame[(y * 400 + x) * 4];
        assert_eq!(at(5, 5), 200, "only the plate changes");
        assert!(at(200, 282 - ph as usize + 3) < 80, "the plate is dark");
        // Wider than the frame: cut, not a crash.
        let mut small = vec![200u8; 40 * 20 * 4];
        stamp(&mut small, (40, 20), &pic, (pw, ph), 0.5);
        assert!(small.iter().any(|b| *b != 200));
    }

    #[test]
    fn letters_of_a_password_never_come_out() {
        let mut s = State {
            clicks: Vec::new(),
            typed: Typed::hiding(Vec::new()),
            last_key: None,
            forgotten: 0,
            shown: None,
            mode: KeysMode::All,
            track_clicks: false,
            zoom: false,
            click: None,
            caps: false,
        };
        let press = |s: &mut State, c: char| {
            s.typed.press(KeysMode::All, Mods::default(), Key::Char(c));
            s.last_key = Some(Instant::now());
            Some((s.typed.clone(), s.last_key.unwrap()))
        };
        // The program is silent, or the focus has left the field: nothing is kept for later.
        let new = press(&mut s, 'p');
        s.settle(new, Field::Unknown, 0);
        assert!(s.shown.is_none());
        let new = press(&mut s, 'a');
        s.settle(new, Field::Plain, 0);
        assert_eq!(s.shown.as_ref().unwrap().0.text, "a");
        // Forgotten while the program was answering.
        let new = press(&mut s, 'b');
        s.forget();
        s.settle(new, Field::Plain, 0);
        assert!(s.shown.is_none());
        let new = press(&mut s, 'x');
        s.settle(new, Field::Secret, 1);
        assert!(s.shown.is_none() && s.typed.text.is_empty());
    }
}
