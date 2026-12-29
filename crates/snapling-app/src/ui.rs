//! Shared look of the egui windows, from `assets/design/*.dc.html`: tokens, fonts, controls and
//! the borderless window frame (own title bar, drag, resize).

use eframe::egui::{
    self, Align, Color32, CornerRadius, CursorIcon, FontData, FontDefinitions, FontFamily, FontId,
    Frame, Id, Layout, Margin, Pos2, Rect, ResizeDirection, Response, RichText, Sense, Stroke,
    StrokeKind, TextureHandle, TextureOptions, Theme, ThemePreference, Ui, Vec2, ViewportBuilder,
    ViewportCommand, Visuals, vec2,
};
use egui_phosphor::regular as icon;
use snapling_core::config::{self, Config};
use snapling_core::i18n::t;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub const ACCENT: Color32 = Color32::from_rgb(0xFF, 0x8A, 0x1F);
const ACCENT_HOVER: Color32 = Color32::from_rgb(0xFF, 0x9D, 0x42);
const SWITCH_ON: Color32 = Color32::from_rgb(0xFF, 0x8A, 0x1F);
const SWITCH_KNOB: Color32 = Color32::from_rgb(0x14, 0x14, 0x16);
const CLOSE_HOVER: Color32 = Color32::from_rgb(0xC4, 0x2B, 0x1C);
pub const RESIZE_EDGE: f32 = 6.0;

pub const BTN_S: f32 = 32.0;
pub const BTN_L: f32 = 40.0;
pub const TEXT_XS: f32 = 12.0;
pub const TEXT_S: f32 = 14.0;
pub const TEXT_M: f32 = 16.0;
pub const TEXT_L: f32 = 20.0;
pub const TEXT_XL: f32 = 24.0;

fn btn_h(h: f32) -> f32 {
    if h >= 36.0 { BTN_L } else { BTN_S }
}

pub fn focus_ring(ui: &Ui, r: &Response, rect: Rect, radius: f32) {
    if r.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(1.0),
            radius,
            Stroke::new(2.0, ACCENT_HOVER),
            StrokeKind::Outside,
        );
    }
}

/// Colors of one theme.
#[derive(Clone, Copy)]
pub struct Pal {
    /// Window behind the panels.
    pub bg: Color32,
    /// Content panel.
    pub main: Color32,
    /// Cards and fields.
    pub card: Color32,
    pub line: Color32,
    pub text: Color32,
    pub muted: Color32,
    /// Icons and quiet text on buttons.
    pub soft: Color32,
    /// Tinted button: fill and text.
    pub tone: Color32,
    pub tone_text: Color32,
    pub ghost: Color32,
    pub well: Color32,
    pub warn: Color32,
    pub warn_bg: Color32,
    pub ok: Color32,
}

const DARK: Pal = Pal {
    bg: Color32::from_rgb(0x11, 0x11, 0x13),
    main: Color32::from_rgb(0x18, 0x18, 0x1B),
    card: Color32::from_rgb(0x1F, 0x1F, 0x23),
    line: Color32::from_rgb(0x2A, 0x2A, 0x2F),
    text: Color32::from_rgb(0xED, 0xED, 0xEF),
    muted: Color32::from_rgb(0x8B, 0x8B, 0x93),
    soft: Color32::from_rgb(0xA1, 0xA1, 0xA8),
    tone: Color32::from_rgb(0x23, 0x23, 0x27),
    tone_text: Color32::from_rgb(0xED, 0xED, 0xEF),
    ghost: Color32::from_rgb(0x2E, 0x2E, 0x34),
    well: Color32::from_rgb(0x14, 0x14, 0x16),
    warn: Color32::from_rgb(0xFF, 0xB0, 0x66),
    warn_bg: Color32::from_rgb(0x2E, 0x21, 0x16),
    ok: Color32::from_rgb(0x46, 0xC0, 0x8A),
};

const LIGHT: Pal = Pal {
    bg: Color32::from_rgb(0xF4, 0xF4, 0xF5),
    main: Color32::from_rgb(0xFA, 0xFA, 0xFA),
    card: Color32::WHITE,
    line: Color32::from_rgb(0xE4, 0xE4, 0xE7),
    text: Color32::from_rgb(0x18, 0x18, 0x1B),
    muted: Color32::from_rgb(0x5B, 0x5B, 0x63),
    soft: Color32::from_rgb(0x3F, 0x3F, 0x46),
    tone: Color32::from_rgb(0xEC, 0xEC, 0xEE),
    tone_text: Color32::from_rgb(0x18, 0x18, 0x1B),
    ghost: Color32::from_rgb(0xE4, 0xE4, 0xE7),
    well: Color32::from_rgb(0xEF, 0xEF, 0xF1),
    warn: Color32::from_rgb(0xA3, 0x4A, 0x00),
    warn_bg: Color32::from_rgb(0xFD, 0xEB, 0xD8),
    ok: Color32::from_rgb(0x17, 0x7A, 0x5B),
};

const BLACK: Pal = Pal {
    bg: Color32::BLACK,
    main: Color32::BLACK,
    card: Color32::from_rgb(0x0C, 0x0C, 0x0D),
    line: Color32::from_rgb(0x24, 0x24, 0x27),
    tone: Color32::from_rgb(0x1A, 0x1A, 0x1D),
    ghost: Color32::from_rgb(0x1E, 0x1E, 0x22),
    well: Color32::from_rgb(0x08, 0x08, 0x09),
    warn_bg: Color32::from_rgb(0x24, 0x19, 0x10),
    ..DARK
};

/// `Theme::Black` is egui's dark theme with these colors.
static PURE_BLACK: AtomicBool = AtomicBool::new(false);

pub fn pal(ctx: &egui::Context) -> Pal {
    match ctx.theme() {
        Theme::Dark if PURE_BLACK.load(Ordering::Relaxed) => BLACK,
        Theme::Dark => DARK,
        Theme::Light => LIGHT,
    }
}

/// The user's extra language files.
pub fn language_dir() -> std::path::PathBuf {
    crate::app_dir("APPDATA").join("i18n")
}

/// The family of an installed font for egui. A family added now can be drawn from the next frame
/// on, so the first call answers with the bundled one.
// ponytail: only the font's own glyphs while typing; the saved shape falls back per glyph.
pub fn shot_family(ctx: &egui::Context, family: &str) -> FontFamily {
    use egui::epaint::text::{FontData, FontInsert, FontPriority, InsertFontFamily};
    let bundled = FontFamily::Name("shot".into());
    let Some((bytes, index)) = snapling_core::fonts::data(family) else {
        return bundled;
    };
    let own = FontFamily::Name(family.into());
    let known = ctx.fonts(|f| f.families().contains(&own));
    if known {
        return own;
    }
    let mut data = FontData::from_static(bytes);
    data.index = index;
    ctx.add_font(FontInsert::new(
        family,
        data,
        vec![InsertFontFamily {
            family: own,
            priority: FontPriority::Highest,
        }],
    ));
    ctx.request_repaint();
    bundled
}

pub fn apply_language(code: &str) {
    #[cfg(windows)]
    let system = snapling_win::ui_language();
    #[cfg(not(windows))]
    let system = snapling_unix::ui_language();
    snapling_core::i18n::set(code, system, &language_dir());
}

pub fn config_path() -> std::path::PathBuf {
    crate::app_dir("APPDATA").join("config.toml")
}

pub fn set_theme(ctx: &egui::Context, theme: config::Theme) {
    let black = theme == config::Theme::Black;
    PURE_BLACK.store(black, Ordering::Relaxed);
    ctx.set_visuals_of(
        Theme::Dark,
        visuals(Theme::Dark, if black { BLACK } else { DARK }),
    );
    ctx.set_theme(match theme {
        config::Theme::System => ThemePreference::System,
        config::Theme::Dark | config::Theme::Black => ThemePreference::Dark,
        config::Theme::Light => ThemePreference::Light,
    });
}

fn visuals(theme: Theme, p: Pal) -> Visuals {
    let mut v = match theme {
        Theme::Dark => Visuals::dark(),
        Theme::Light => Visuals::light(),
    };
    v.panel_fill = p.main;
    v.window_fill = p.card;
    v.extreme_bg_color = p.well;
    v.faint_bg_color = p.card;
    v.override_text_color = Some(p.text);
    v.window_corner_radius = CornerRadius::same(14);
    v.menu_corner_radius = CornerRadius::same(10);
    v.window_stroke = Stroke::new(1.0, p.line);
    v.slider_trailing_fill = true;
    v.handle_shape = egui::style::HandleShape::Circle;
    v.hyperlink_color = if theme == Theme::Dark {
        Color32::from_rgb(0xFF, 0xB0, 0x66)
    } else {
        Color32::from_rgb(0xB8, 0x52, 0x0A)
    };
    v.selection.bg_fill = ACCENT.gamma_multiply(0.55);
    v.selection.stroke = Stroke::new(1.5, ACCENT_HOVER);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.line);
    for (w, fill) in [
        (&mut v.widgets.inactive, p.ghost),
        (&mut v.widgets.hovered, p.tone),
        (&mut v.widgets.active, p.tone),
        (&mut v.widgets.open, p.tone),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.bg_stroke = Stroke::NONE;
        w.fg_stroke = Stroke::new(1.0, p.text);
        w.corner_radius = CornerRadius::same(9);
        w.expansion = 0.0;
    }
    v
}

/// Fonts, tokens, saved theme, native corners. Called once per window.
pub fn init(cc: &eframe::CreationContext<'_>) {
    let ctx = &cc.egui_ctx;
    #[cfg(debug_assertions)]
    if let Some(hand) = Hand::from_env() {
        ctx.add_plugin(hand);
    }
    let mut fonts = FontDefinitions::default();
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    for (name, bytes) in [
        ("Inter", snapling_scene::FONT_REGULAR),
        ("InterSemi", snapling_scene::FONT_SEMIBOLD),
        ("Mono", snapling_scene::FONT_MONO),
    ] {
        fonts
            .font_data
            .insert(name.into(), Arc::new(FontData::from_static(bytes)));
    }
    // Icons get a family of their own: Inter has other glyphs at the same private-use codes,
    // and Phosphor has empty Latin letters, so neither can go first for both.
    let list = fonts.families.entry(FontFamily::Proportional).or_default();
    list.retain(|f| f != "phosphor");
    list.insert(0, "Inter".into());
    let fallback = list.clone();
    for (name, first) in [("semi", "InterSemi"), ("mono", "Mono")] {
        let mut l = vec![first.to_string()];
        l.extend(fallback.iter().cloned());
        fonts.families.insert(FontFamily::Name(name.into()), l);
    }
    fonts
        .families
        .insert(FontFamily::Name("icon".into()), vec!["phosphor".into()]);
    fonts
        .families
        .insert(FontFamily::Name("shot".into()), vec!["Ubuntu-Light".into()]);
    ctx.set_fonts(fonts);
    ctx.set_visuals_of(Theme::Light, visuals(Theme::Light, LIGHT));
    ctx.all_styles_mut(|s| {
        s.spacing.button_padding = vec2(12.0, 7.0);
        s.spacing.item_spacing = vec2(8.0, 8.0);
        s.interaction.selectable_labels = false;
        for (t, size) in [
            (egui::TextStyle::Body, TEXT_S),
            (egui::TextStyle::Button, TEXT_S),
            (egui::TextStyle::Small, TEXT_XS),
        ] {
            if let Some(f) = s.text_styles.get_mut(&t) {
                f.size = size;
            }
        }
    });
    let cfg = Config::load_or_create(&config_path()).unwrap_or_default();
    set_theme(ctx, cfg.ui.theme);
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(h) = cc.window_handle()
            && let RawWindowHandle::Win32(w) = h.as_raw()
        {
            snapling_win::style_window(w.hwnd.get());
            if cfg.privacy.hide_windows {
                snapling_win::exclude_from_capture(w.hwnd.get());
            }
        }
    }
}

/// Debug builds: plays the file `SNAP_MOUSE` as mouse input, one line a frame: `m x y` moves,
/// `d` presses, `u` releases, `s dy` scrolls, `w` waits. The file is emptied when taken, so more can follow.
#[cfg(all(debug_assertions, windows))]
pub fn scripted_mouse(ctx: &egui::Context, raw: &mut egui::RawInput) {
    use std::collections::VecDeque;
    static LEFT: std::sync::Mutex<(VecDeque<String>, egui::Pos2)> =
        std::sync::Mutex::new((VecDeque::new(), egui::Pos2::ZERO));
    let Some(path) = std::env::var_os("SNAP_MOUSE") else {
        return;
    };
    ctx.request_repaint();
    let Ok(mut left) = LEFT.lock() else { return };
    if left.0.is_empty()
        && let Ok(text) = std::fs::read_to_string(&path)
        && !text.is_empty()
    {
        let _ = std::fs::write(&path, "");
        left.0 = text.lines().map(str::to_owned).collect();
    }
    raw.focused = true;
    raw.events.retain(|e| {
        !matches!(
            e,
            egui::Event::PointerGone
                | egui::Event::PointerMoved(_)
                | egui::Event::WindowFocused(false)
        )
    });
    let Some(line) = left.0.pop_front() else {
        return;
    };
    let mut part = line.split(' ');
    match part.next() {
        Some("m") => {
            let mut num = || part.next().and_then(|v| v.parse().ok()).unwrap_or(0.0);
            left.1 = egui::pos2(num(), num());
            raw.events.push(egui::Event::PointerMoved(left.1));
        }
        Some("s") => raw.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, part.next().and_then(|v| v.parse().ok()).unwrap_or(0.0)),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        }),
        Some(k @ ("d" | "u")) => raw.events.push(egui::Event::PointerButton {
            pos: left.1,
            button: egui::PointerButton::Primary,
            pressed: k == "d",
            modifiers: egui::Modifiers::NONE,
        }),
        _ => {}
    }
}

/// Tells the tray that closing this window loses work, so an update waits.
pub fn set_busy(on: bool) {
    #[cfg(windows)]
    {
        use std::cell::RefCell;
        thread_local!(static MARK: RefCell<Option<snapling_win::Busy>> = const { RefCell::new(None) });
        MARK.with_borrow_mut(|m| {
            if on != m.is_some() {
                *m = if on { snapling_win::Busy::mark() } else { None };
            }
        });
    }
    #[cfg(not(windows))]
    let _ = on;
}

/// Debug builds: `SNAP_CLICKS="1:200,80 1.5:r300,200 2:m40,40 2.5:kEscape"` clicks, right-clicks,
/// moves and presses keys inside the window at those seconds; the real mouse is left alone.
/// `d` and `u` press and let go, for a drag.
#[cfg(debug_assertions)]
struct Hand(std::collections::VecDeque<(f64, char, String)>);

#[cfg(debug_assertions)]
impl Hand {
    fn from_env() -> Option<Self> {
        let all = std::env::var("SNAP_CLICKS").ok()?;
        let one = |s: &str| {
            let (at, what) = s.split_once(':')?;
            let kind = what.chars().next().filter(|c| c.is_alphabetic());
            let rest = what.trim_start_matches(|c| Some(c) == kind);
            Some((at.parse().ok()?, kind.unwrap_or('l'), rest.to_string()))
        };
        Some(Self(all.split_whitespace().filter_map(one).collect()))
    }
}

#[cfg(debug_assertions)]
impl egui::Plugin for Hand {
    fn debug_name(&self) -> &'static str {
        "hand"
    }

    fn input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        use egui::{Event, PointerButton as Button};
        input
            .events
            .retain(|e| !matches!(e, Event::PointerMoved(_) | Event::PointerGone));
        ctx.request_repaint();
        let now = ctx.input(|i| i.time);
        if self.0.front().is_none_or(|s| s.0 > now) {
            return;
        }
        let Some((at, kind, rest)) = self.0.pop_front() else {
            return;
        };
        let modifiers = egui::Modifiers::NONE;
        if kind == 'k' {
            let key = egui::Key::from_name(&rest).expect("SNAP_CLICKS key");
            for pressed in [true, false] {
                input.events.push(Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers,
                });
            }
            if rest.len() == 1 {
                input.events.push(Event::Text(rest.to_lowercase()));
            }
            return;
        }
        let (x, y) = rest.split_once(',').expect("SNAP_CLICKS x,y");
        let pos = Pos2::new(x.parse().expect("x"), y.parse().expect("y"));
        input.events.push(Event::PointerMoved(pos));
        let mut press = |button, pressed| {
            input.events.push(Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers,
            });
        };
        match kind {
            'l' | 'd' => press(Button::Primary, true),
            'u' => press(Button::Primary, false),
            'r' => press(Button::Secondary, true),
            'R' => press(Button::Secondary, false),
            _ => {}
        }
        // Let go in a pass of its own, like a hand does.
        if matches!(kind, 'l' | 'r') {
            let up = if kind == 'l' { 'u' } else { 'R' };
            self.0.push_front((at, up, rest));
        }
    }
}

/// Debug builds: `SNAP_PREVIEW=<dir>/<name>` saves the window to `<name>.png` after two seconds
/// (or `SNAP_AFTER`) and exits. Needs no focus and sends no input.
#[cfg(debug_assertions)]
pub fn preview(ctx: &egui::Context) {
    let Some(path) = std::env::var_os("SNAP_PREVIEW") else {
        return;
    };
    ctx.request_repaint();
    let id = Id::new("preview-asked");
    let after = std::env::var("SNAP_AFTER").ok();
    let after = after.and_then(|s| s.parse().ok()).unwrap_or(2.0);
    if ctx.input(|i| i.time) > after && !ctx.data(|d| d.get_temp::<bool>(id).unwrap_or(false)) {
        ctx.data_mut(|d| d.insert_temp(id, true));
        ctx.send_viewport_cmd(ViewportCommand::Screenshot(egui::UserData::default()));
    }
    let shot = ctx.input(|i| {
        i.events.iter().find_map(|e| match e {
            egui::Event::Screenshot { image, .. } => Some(image.clone()),
            _ => None,
        })
    });
    if let Some(img) = shot {
        let path = std::path::PathBuf::from(path);
        let bgra: Vec<u8> = img
            .pixels
            .iter()
            .flat_map(|c| [c.b(), c.g(), c.r(), 255])
            .collect();
        let [w, h] = img.size.map(|v| v as u32);
        let dir = path.parent().unwrap_or(std::path::Path::new("."));
        let name = std::path::PathBuf::from(path.file_name().unwrap_or_default());
        let res = snapling_core::storage::save_bgra(
            &bgra,
            w,
            h,
            dir,
            &name,
            snapling_core::config::Format::Png,
            90,
        );
        eprintln!("preview: {res:?}");
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }
}

#[cfg(not(debug_assertions))]
pub fn preview(_: &egui::Context) {}

pub fn semi(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semi".into()))
}

pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("mono".into()))
}

/// Phosphor glyphs (`egui_phosphor::regular`).
pub fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icon".into()))
}

/// Borderless window with the Frame Spark icon.
pub fn viewport(title: &str, size: [f32; 2], min: [f32; 2]) -> ViewportBuilder {
    ViewportBuilder::default()
        .with_title(title)
        .with_decorations(false)
        .with_inner_size(size)
        .with_min_inner_size(min)
        .with_icon(egui::IconData {
            rgba: crate::icon::frame_spark(64, [0xFF, 0xFF, 0xFF], [0xFF, 0x8A, 0x1F]),
            width: 64,
            height: 64,
        })
}

fn state_path() -> std::path::PathBuf {
    crate::app_dir(if cfg!(windows) {
        "LOCALAPPDATA"
    } else {
        "STATE"
    })
    .join("windows.txt")
}

/// Numbers saved under `key` in `windows.txt`, one `key n n n` line each.
pub fn state_get(key: &str) -> Vec<f32> {
    let text = std::fs::read_to_string(state_path()).unwrap_or_default();
    text.lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix(' '))
        .map(|v| {
            v.split(' ')
                .filter_map(|n| n.parse::<f32>().ok())
                .filter(|n| n.is_finite())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(windows)]
fn on_screen(x: f32, y: f32, ppp: f32) -> bool {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromPoint};
    let pt = POINT {
        x: (x * ppp) as i32,
        y: (y * ppp) as i32,
    };
    !unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONULL) }.is_invalid()
}

#[cfg(not(windows))]
fn on_screen(_: f32, _: f32, _: f32) -> bool {
    false
}

/// Work area of the monitor under the cursor in points: x, y, w, h, scale.
#[cfg(windows)]
pub fn work_area_at_cursor() -> Option<(f32, f32, f32, f32, f32)> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    };
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    unsafe {
        let mut pt = POINT::default();
        GetCursorPos(&mut pt).ok()?;
        let m = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(m, &mut info).as_bool() {
            return None;
        }
        let (mut dx, mut _dy) = (96, 96);
        GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut _dy).ok()?;
        let s = dx as f32 / 96.0;
        let r = info.rcWork;
        Some((
            r.left as f32 / s,
            r.top as f32 / s,
            (r.right - r.left) as f32 / s,
            (r.bottom - r.top) as f32 / s,
            s,
        ))
    }
}

#[cfg(not(windows))]
pub fn work_area_at_cursor() -> Option<(f32, f32, f32, f32, f32)> {
    None
}

pub fn state_get_str(key: &str) -> Option<String> {
    let text = std::fs::read_to_string(state_path()).unwrap_or_default();
    text.lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix(' '))
        .map(str::to_string)
}

pub fn state_set(key: &str, values: &[f32]) {
    let nums: Vec<String> = values.iter().map(|v| v.to_string()).collect();
    state_set_str(key, &nums.join(" "));
}

pub fn state_set_str(key: &str, value: &str) {
    let path = state_path();
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let mut out: String = old
        .lines()
        .filter(|l| !l.starts_with(&format!("{key} ")))
        .map(|l| format!("{l}\n"))
        .collect();
    out.push_str(&format!("{key} {value}\n"));
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_file_name(format!("windows.txt.{}.tmp", std::process::id()));
    if std::fs::write(&tmp, out).is_ok() && std::fs::rename(&tmp, &path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Like `viewport`, with the size and position the window had when it was last closed.
pub fn viewport_saved(key: &str, title: &str, size: [f32; 2], min: [f32; 2]) -> ViewportBuilder {
    let v = state_get(key);
    let mut b = viewport(title, size, min);
    if let [w, h, rest @ ..] = v.as_slice()
        && (min[0]..=16384.0).contains(w)
        && (min[1]..=16384.0).contains(h)
    {
        b = b.with_inner_size([*w, *h]);
        if let [x, y, ppp] = rest
            && *ppp > 0.0
            && on_screen(*x, *y, *ppp)
        {
            b = b.with_position([*x, *y]);
        }
    }
    b
}

/// Saves the window rectangle under `key` once it changes and no button is held.
pub fn remember_window(ctx: &egui::Context, key: &str) {
    let (inner, outer, ppp, held) = ctx.input(|i| {
        let v = i.viewport();
        (
            v.inner_rect,
            v.outer_rect,
            v.native_pixels_per_point.unwrap_or(1.0),
            i.pointer.any_down() || v.maximized == Some(true) || v.minimized == Some(true),
        )
    });
    let (Some(inner), Some(outer)) = (inner, outer) else {
        return;
    };
    let now = [
        inner.width().round(),
        inner.height().round(),
        outer.min.x.round(),
        outer.min.y.round(),
        ppp,
    ];
    if held || now.iter().any(|n| !n.is_finite()) || now[0] > 16384.0 || now[1] > 16384.0 {
        return;
    }
    let id = Id::new(("window-state", key));
    let last = ctx.data(|d| d.get_temp::<[f32; 5]>(id));
    if last != Some(now) {
        ctx.data_mut(|d| d.insert_temp(id, now));
        if last.is_some() {
            state_set(key, &now);
        }
    }
}

/// A result requested by the user is raised once; completed background work never steals focus.
pub fn focus_result(ctx: &egui::Context, frame: &eframe::Frame) {
    ctx.send_viewport_cmd(ViewportCommand::Focus);
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(h) = frame.window_handle()
            && let RawWindowHandle::Win32(w) = h.as_raw()
        {
            let hwnd = windows::Win32::Foundation::HWND(w.hwnd.get() as *mut _);
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(hwnd) };
        }
    }
    #[cfg(not(windows))]
    let _ = frame;
}

fn maximized(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.viewport().maximized == Some(true))
}

/// Window edges work no matter what is drawn under the pointer.
fn resize_edges(ctx: &egui::Context) {
    if maximized(ctx) {
        return;
    }
    let Some(p) = ctx.input(|i| i.pointer.hover_pos()) else {
        return;
    };
    let r = ctx.content_rect();
    let e = RESIZE_EDGE;
    let (w, n) = (p.x < r.min.x + e, p.y < r.min.y + e);
    let (east, s) = (p.x > r.max.x - e, p.y > r.max.y - e);
    let (dir, cursor) = match (w, east, n, s) {
        (true, _, true, _) => (ResizeDirection::NorthWest, CursorIcon::ResizeNwSe),
        (_, true, _, true) => (ResizeDirection::SouthEast, CursorIcon::ResizeNwSe),
        (true, _, _, true) => (ResizeDirection::SouthWest, CursorIcon::ResizeNeSw),
        (_, true, true, _) => (ResizeDirection::NorthEast, CursorIcon::ResizeNeSw),
        (true, ..) => (ResizeDirection::West, CursorIcon::ResizeHorizontal),
        (_, true, ..) => (ResizeDirection::East, CursorIcon::ResizeHorizontal),
        (_, _, true, _) => (ResizeDirection::North, CursorIcon::ResizeVertical),
        (_, _, _, true) => (ResizeDirection::South, CursorIcon::ResizeVertical),
        _ => return,
    };
    ctx.set_cursor_icon(cursor);
    if ctx.input(|i| i.pointer.primary_pressed()) {
        ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
    }
}

/// Drag = move the window, double click = maximize. Call before the widgets on top of `rect`.
pub fn drag_area(ui: &mut Ui, rect: Rect) {
    let ctx = ui.ctx().clone();
    let bar = ui.interact(rect, Id::new("window-drag"), Sense::click_and_drag());
    if bar.double_clicked() {
        ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized(&ctx)));
    } else if bar.drag_started_by(egui::PointerButton::Primary) {
        ctx.send_viewport_cmd(ViewportCommand::StartDrag);
    }
}

fn logo(ctx: &egui::Context) -> TextureHandle {
    let dark = ctx.theme() == Theme::Dark;
    let id = Id::new(("frame-spark", dark));
    if let Some(t) = ctx.data(|d| d.get_temp::<TextureHandle>(id)) {
        return t;
    }
    let rgba = crate::icon::frame_spark(
        64,
        if dark {
            [0xED, 0xED, 0xEF]
        } else {
            [0x18, 0x18, 0x1B]
        },
        [0xFF, 0x8A, 0x1F],
    );
    let img = egui::ColorImage::from_rgba_unmultiplied([64, 64], &rgba);
    let tex = ctx.load_texture("frame-spark", img, TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
    tex
}

pub fn draw_logo(ui: &mut Ui, size: f32) {
    let tex = logo(ui.ctx());
    ui.image((tex.id(), Vec2::splat(size)));
}

fn caption_button(ui: &mut Ui, glyph: &str, hover: Color32, tip: &str) -> Response {
    let height = ui.available_height();
    let (rect, r) = ui.allocate_exact_size(vec2(46.0, height), Sense::click());
    let p = pal(ui.ctx());
    if r.hovered() {
        ui.painter().rect_filled(rect, 0.0, hover);
    }
    let color = if r.hovered() && hover == CLOSE_HOVER {
        Color32::WHITE
    } else {
        p.soft
    };
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        glyph,
        icon_font(15.0),
        color,
    );
    r.on_hover_text(tip)
}

/// The same three as quiet icon buttons, for a floating top bar.
pub fn window_buttons(ui: &mut Ui, size: f32) {
    let ctx = ui.ctx().clone();
    if ghost_icon(ui, icon::X, size, t("Закрыть")).clicked() {
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }
    let max = maximized(&ctx);
    let (glyph, tip) = if max {
        (icon::CORNERS_IN, t("Восстановить"))
    } else {
        (icon::SQUARE, t("Развернуть"))
    };
    if ghost_icon(ui, glyph, size, tip).clicked() {
        ctx.send_viewport_cmd(ViewportCommand::Maximized(!max));
    }
    if ghost_icon(ui, icon::MINUS, size, t("Свернуть")).clicked() {
        ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
    }
}

/// Minimize, maximize, close, right to left. Works inside a right-to-left layout.
pub fn caption_buttons(ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let p = pal(&ctx);
    ui.spacing_mut().item_spacing.x = 0.0;
    if caption_button(ui, icon::X, CLOSE_HOVER, t("Закрыть")).clicked() {
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }
    let max = maximized(&ctx);
    let (glyph, tip) = if max {
        (icon::CORNERS_IN, t("Восстановить"))
    } else {
        (icon::SQUARE, t("Развернуть"))
    };
    if caption_button(ui, glyph, p.ghost, tip).clicked() {
        ctx.send_viewport_cmd(ViewportCommand::Maximized(!max));
    }
    if caption_button(ui, icon::MINUS, p.ghost, t("Свернуть")).clicked() {
        ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
    }
}

/// Window title bar: logo, title, window buttons (settings).
pub fn title_bar(ui: &mut Ui, title: &str) {
    let ctx = ui.ctx().clone();
    resize_edges(&ctx);
    let p = pal(&ctx);
    egui::Panel::top("title-bar")
        .exact_size(44.0)
        .show_separator_line(false)
        .frame(Frame::new().fill(p.bg))
        .show(ui, |ui| {
            drag_area(ui, ui.max_rect());
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add_space(16.0);
                draw_logo(ui, 16.0);
                ui.label(RichText::new(title).size(TEXT_S).color(p.soft));
                ui.with_layout(Layout::right_to_left(Align::Center), caption_buttons);
            });
        });
}

/// For windows whose header is part of the content (history, text): only the resize edges.
pub fn frame_edges(ctx: &egui::Context) {
    resize_edges(ctx);
}

/// Line of a menu: the glyph from the icon font, then the name.
pub fn menu_row(ui: &mut Ui, glyph: &str, name: &str) -> Response {
    ui.spacing_mut().item_spacing.y = 2.0;
    let p = pal(ui.ctx());
    let color = if ui.is_enabled() {
        p.text
    } else {
        p.muted.gamma_multiply(0.6)
    };
    let label = ui
        .painter()
        .layout_no_wrap(name.to_string(), FontId::proportional(TEXT_S), color);
    let wide = (label.size().x + 46.0).max(ui.min_rect().width());
    let (rect, r) = ui.allocate_exact_size(vec2(wide, 30.0), Sense::click());
    if ui.is_enabled() && (r.hovered() || r.has_focus()) {
        ui.painter().rect_filled(rect, 7.0, p.ghost);
    }
    ui.painter().text(
        Pos2::new(rect.left() + 18.0, rect.center().y),
        egui::Align2::CENTER_CENTER,
        glyph,
        icon_font(TEXT_M),
        color,
    );
    let at = Pos2::new(rect.left() + 36.0, rect.center().y - label.size().y / 2.0);
    ui.painter().galley(at, label, color);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), name));
    r
}

/// Accent button.
pub fn primary(ui: &mut Ui, text: &str, width: Option<f32>, height: f32) -> Response {
    filled(ui, text, width, height, true)
}

/// Blue-tinted secondary button.
pub fn tone(ui: &mut Ui, text: &str, width: Option<f32>, height: f32) -> Response {
    filled(ui, text, width, height, false)
}

fn filled(ui: &mut Ui, text: &str, width: Option<f32>, height: f32, main: bool) -> Response {
    let p = pal(ui.ctx());
    let height = btn_h(height);
    let font = semi(TEXT_S);
    let dark = ui.visuals().dark_mode;
    let color = match (main, dark) {
        (false, _) => p.tone_text,
        (true, true) => p.well,
        (true, false) => Color32::WHITE,
    };
    let galley = ui.painter().layout_no_wrap(text.into(), font, color);
    let w = width.unwrap_or(galley.size().x + 28.0);
    let (rect, r) = ui.allocate_exact_size(vec2(w, height), Sense::click());
    let on = ui.is_enabled();
    let base = if main { p.text } else { p.tone };
    let fill = match (on, r.hovered()) {
        (false, _) => base.gamma_multiply(0.45),
        (true, true) if main => {
            if dark {
                Color32::WHITE
            } else {
                p.soft
            }
        }
        (true, true) => p.ghost,
        _ => base,
    };
    // Pressed buttons shrink a little: scale(.97) in the design.
    let t = ui
        .ctx()
        .animate_bool_with_time(r.id, r.is_pointer_button_down_on(), 0.1);
    let rect = rect.shrink2(rect.size() * 0.015 * t);
    ui.painter().rect_filled(rect, 10.0, fill);
    let tint = if on { color } else { color.gamma_multiply(0.5) };
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, tint);
    focus_ring(ui, &r, rect, 10.0);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, on, text));
    r
}

/// Quiet button of a given width.
pub fn ghost_text_w(ui: &mut Ui, text: &str, width: f32, height: f32) -> Response {
    let p = pal(ui.ctx());
    let (rect, r) = ui.allocate_exact_size(vec2(width, btn_h(height)), Sense::click());
    ui.painter()
        .rect_filled(rect, 10.0, if r.hovered() { p.line } else { p.ghost });
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        text,
        FontId::proportional(TEXT_S),
        p.text,
    );
    focus_ring(ui, &r, rect, 10.0);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, text));
    r
}

pub fn ghost_text(ui: &mut Ui, text: &str, height: f32) -> Response {
    let p = pal(ui.ctx());
    let g = ui
        .painter()
        .layout_no_wrap(text.into(), FontId::proportional(TEXT_S), p.text);
    let (rect, r) = ui.allocate_exact_size(vec2(g.size().x + 28.0, btn_h(height)), Sense::click());
    if r.hovered() {
        ui.painter().rect_filled(rect, 10.0, p.ghost);
    }
    ui.painter()
        .galley(rect.center() - g.size() / 2.0, g, p.text);
    focus_ring(ui, &r, rect, 10.0);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, text));
    r
}

/// Four orange crop corners (7 px, 1.5 px) inside `rect`: the mark of the active item.
pub fn crop_corners(painter: &egui::Painter, rect: Rect) {
    let s = Stroke::new(1.5, ACCENT);
    let r = rect.shrink(0.75);
    for (c, dx, dy) in [
        (r.left_top(), 1.0, 1.0),
        (r.right_top(), -1.0, 1.0),
        (r.left_bottom(), 1.0, -1.0),
        (r.right_bottom(), -1.0, -1.0),
    ] {
        painter.line_segment([c, c + vec2(7.0 * dx, 0.0)], s);
        painter.line_segment([c, c + vec2(0.0, 7.0 * dy)], s);
    }
}

/// Key cap: mono 12, ghost fill, radius 4.
pub fn keycap(ui: &mut Ui, text: &str) {
    let p = pal(ui.ctx());
    let g = ui
        .painter()
        .layout_no_wrap(text.into(), mono(TEXT_XS), p.soft);
    let (rect, _) = ui.allocate_exact_size(g.size() + vec2(12.0, 2.0), Sense::hover());
    ui.painter().rect_filled(rect, 4.0, p.ghost);
    ui.painter()
        .galley(rect.center() - g.size() / 2.0, g, p.soft);
}

/// Tool button of a vertical rail: blue when active, dim when disabled.
pub fn rail_button(ui: &mut Ui, glyph: &str, on: bool, enabled: bool, tip: &str) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(36.0), sense);
    let p = pal(ui.ctx());
    if on {
        ui.painter().rect_filled(rect, 8.0, p.tone);
        crop_corners(ui.painter(), rect);
    } else if r.hovered() && enabled {
        ui.painter().rect_filled(rect, 8.0, p.tone);
    }
    let color = match (on, enabled) {
        (true, _) => p.tone_text,
        (_, true) => p.soft,
        _ => p.muted.gamma_multiply(0.5),
    };
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        glyph,
        icon_font(TEXT_M),
        color,
    );
    focus_ring(ui, &r, rect, 8.0);
    r.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, enabled, on, tip));
    r.on_hover_text(tip)
}

/// Quiet round-cornered icon button.
pub fn ghost_icon(ui: &mut Ui, glyph: &str, size: f32, tip: &str) -> Response {
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(btn_h(size)), Sense::click());
    let p = pal(ui.ctx());
    if r.hovered() {
        ui.painter().rect_filled(rect, 10.0, p.ghost);
    }
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        glyph,
        icon_font(TEXT_M),
        p.muted,
    );
    focus_ring(ui, &r, rect, 10.0);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, tip));
    r.on_hover_text(tip)
}

/// iOS-style switch, 42×26 with a 20 px knob.
pub fn toggle(ui: &mut Ui, on: &mut bool) -> Response {
    let (rect, mut r) = ui.allocate_exact_size(vec2(42.0, 26.0), Sense::click());
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    let t = ui.ctx().animate_bool_responsive(r.id, *on);
    let p = pal(ui.ctx());
    let off = p.ghost.lerp_to_gamma(p.muted, 0.35);
    ui.painter()
        .rect_filled(rect, 13.0, off.lerp_to_gamma(SWITCH_ON, t));
    let x = egui::lerp((rect.left() + 13.0)..=(rect.right() - 13.0), t);
    let c = Pos2::new(x, rect.center().y);
    ui.painter()
        .circle_filled(c, 8.0, p.text.lerp_to_gamma(SWITCH_KNOB, t));
    focus_ring(ui, &r, rect, 13.0);
    let on = *on;
    r.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, on, ""));
    r
}

/// Segmented control. Returns the picked index when it changes.
pub fn segmented(ui: &mut Ui, items: &[&str], selected: usize, height: f32) -> Option<usize> {
    segmented_w(ui, items, selected, height, None)
}

/// Same, stretched to a total `width`.
pub fn segmented_w(
    ui: &mut Ui,
    items: &[&str],
    selected: usize,
    height: f32,
    width: Option<f32>,
) -> Option<usize> {
    let p = pal(ui.ctx());
    let height = btn_h(height);
    let galleys: Vec<_> = items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let (font, color) = if i == selected {
                (semi(TEXT_S), p.text)
            } else {
                (FontId::proportional(TEXT_S), p.muted)
            };
            ui.painter().layout_no_wrap(item.to_string(), font, color)
        })
        .collect();
    let text: f32 = galleys.iter().map(|g| g.size().x).sum();
    // Too narrow: first less padding, then more lines.
    let n = items.len() as f32;
    let room = ui.available_width() - 6.0;
    let wrap = width.is_none() && text + 8.0 * n > room;
    let inner = width.map_or((text + 28.0 * n).min(room), |w| w - 6.0);
    let extra = if wrap { 20.0 } else { (inner - text) / n };
    let (mut x, mut y, mut widest) = (0.0, 0.0, 0.0_f32);
    let cells: Vec<Rect> = galleys
        .iter()
        .map(|g| {
            let w = g.size().x + extra;
            if wrap && x > 0.0 && x + w > room {
                (x, y) = (0.0, y + height);
            }
            let cell = Rect::from_min_size(Pos2::new(x, y), vec2(w, height));
            x += w;
            widest = widest.max(x);
            cell
        })
        .collect();
    let size = vec2(if wrap { widest } else { inner } + 6.0, y + height + 6.0);
    let (rect, whole) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, 10.0, p.well);
    let mut picked = None;
    for (i, (g, cell)) in galleys.into_iter().zip(cells).enumerate() {
        let cell = cell.translate(rect.min.to_vec2() + vec2(3.0, 3.0));
        let r = ui.interact(cell, whole.id.with(i), Sense::click());
        if i == selected {
            ui.painter().rect_filled(cell, 8.0, p.ghost);
        }
        let color = if i == selected { p.text } else { p.muted };
        ui.painter()
            .galley(cell.center() - g.size() / 2.0, g, color);
        focus_ring(ui, &r, cell, 8.0);
        r.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, i == selected, items[i])
        });
        if r.clicked() && i != selected {
            picked = Some(i);
        }
    }
    picked
}

/// Card with a hairline, like every group of rows in the design.
pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = pal(ui.ctx());
    Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(12)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            add(ui)
        })
        .inner
}

/// A row of a card: text on the left, control on the right. When the control leaves the text
/// too little room, it moves under the text instead of running off the card.
pub fn row(ui: &mut Ui, title: &str, hint: &str, add: impl FnOnce(&mut Ui)) {
    let p = pal(ui.ctx());
    let id = ui.id().with(("row-control", title));
    // Lists and sliders sit in a line `interact_size` high: a shorter line than the control
    // drops it below the label.
    let add = |ui: &mut Ui| {
        ui.spacing_mut().interact_size.y = BTN_S;
        add(ui)
    };
    Frame::new()
        .inner_margin(Margin::symmetric(16, 9))
        .show(ui, |ui| {
            let control: f32 = ui.data(|d| d.get_temp(id)).unwrap_or(0.0);
            let label = |ui: &mut Ui| {
                if hint.is_empty() {
                    short(ui, RichText::new(title));
                } else {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        short(ui, RichText::new(title));
                        wrapped(ui, RichText::new(hint).size(TEXT_XS).color(p.muted));
                    });
                }
            };
            let measured = if control + 200.0 > ui.available_width() && control > 0.0 {
                ui.vertical(|ui| {
                    label(ui);
                    ui.add_space(8.0);
                    ui.horizontal(|ui| ui.scope(add).response.rect.width())
                        .inner
                })
                .inner
            } else {
                let height = if hint.is_empty() { 34.0 } else { 40.0 };
                let size = vec2(ui.available_width(), height);
                ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
                    let w = ui.scope(add).response.rect.width();
                    ui.with_layout(Layout::left_to_right(Align::Center), label);
                    w
                })
                .inner
            };
            if (measured - control).abs() > 0.5 {
                ui.data_mut(|d| d.insert_temp(id, measured));
                ui.ctx().request_repaint();
            }
        });
}

/// One line of text, cut with an ellipsis when it does not fit.
pub fn short(ui: &mut Ui, text: RichText) -> Response {
    ui.add(egui::Label::new(text).truncate())
}

/// Text that wraps onto more lines instead of being cut.
pub fn wrapped(ui: &mut Ui, text: RichText) -> Response {
    ui.add(egui::Label::new(text).wrap())
}

/// Hairline between rows, indented like the design.
pub fn divider(ui: &mut Ui) {
    let p = pal(ui.ctx());
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(
        (r.left() + 16.0)..=r.right(),
        r.center().y,
        Stroke::new(1.0, p.line),
    );
}

pub fn heading(ui: &mut Ui, text: &str, size: f32) {
    ui.label(RichText::new(text).font(semi(size)));
}

/// Small grey caption above a card.
pub fn caption(ui: &mut Ui, text: &str) {
    let p = pal(ui.ctx());
    ui.horizontal(|ui| {
        ui.add_space(4.0);
        ui.label(RichText::new(text).size(TEXT_XS).color(p.muted));
    });
}

/// Round icon button that comes alive under the pointer: it turns by `turn` radians and grows
/// by `grow` points.
pub fn live_icon(ui: &mut Ui, glyph: &str, tip: &str, turn: f32, grow: f32) -> Response {
    let (rect, r) = ui.allocate_exact_size(vec2(BTN_L, BTN_L), Sense::click());
    let p = pal(ui.ctx());
    let t = ui
        .ctx()
        .animate_bool_with_time(r.id.with("live"), r.hovered(), 0.2);
    let eased = 1.0 - (1.0 - t).powi(3);
    ui.painter()
        .rect_filled(rect, 19.0, p.ghost.gamma_multiply(eased));
    let color = p.soft.lerp_to_gamma(p.text, eased);
    let galley =
        ui.painter()
            .layout_no_wrap(glyph.to_string(), icon_font(20.0 + grow * eased), color);
    let at = rect.center() - galley.size() / 2.0;
    let shape = egui::epaint::TextShape::new(at, galley, color)
        .with_angle_and_anchor(turn * eased, egui::Align2::CENTER_CENTER);
    ui.painter().add(shape);
    r.on_hover_text(tip)
}

/// Bar and words of a running download; keeps the window repainting while it lasts.
pub fn download_bar(ui: &mut Ui, progress: &snapling_translate::Progress) {
    let p = pal(ui.ctx());
    ui.spacing_mut().item_spacing.y = 4.0;
    if let Some(part) = progress.ratio() {
        ui.add(
            egui::ProgressBar::new(part)
                .desired_height(6.0)
                .fill(ACCENT),
        );
    }
    short(
        ui,
        RichText::new(progress.text()).size(TEXT_XS).color(p.muted),
    );
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(200));
}

/// `download_bar` of `width` in the middle of the line, its text centered under it.
pub fn centered_download(ui: &mut Ui, progress: &snapling_translate::Progress, width: f32) {
    let width = width.min(ui.available_width());
    let left = ui.max_rect().center().x - width / 2.0;
    let rect = Rect::from_min_size(
        egui::pos2(left, ui.cursor().top()),
        vec2(width, f32::INFINITY),
    );
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Center)),
        |ui| download_bar(ui, progress),
    );
}

/// Placeholder of something still loading: a calm pulse, the frames only while it is on screen.
pub fn skeleton(ui: &Ui, rect: Rect, radius: f32) {
    let ctx = ui.ctx();
    let p = pal(ctx);
    let phase = (ctx.input(|i| i.time) * 2.4).sin() as f32 * 0.5 + 0.5;
    let fill = p.ghost.gamma_multiply(0.45 + 0.55 * phase);
    ui.painter().rect_filled(rect, radius, fill);
    ctx.request_repaint_after(std::time::Duration::from_millis(33));
}

/// Hairline on top of an image or a field.
pub fn outline(ui: &Ui, rect: Rect, radius: f32) {
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, pal(ui.ctx()).line),
        StrokeKind::Inside,
    );
}
