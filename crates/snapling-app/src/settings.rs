//! Settings window, its own process (`snapling --settings`). Every change goes straight into
//! config.toml, comments kept; the tray picks it up by mtime, like a hand edit.

use crate::history_ui::{History, Wish};
use crate::ui::{self, caption, card, divider, row, segmented, toggle};
use eframe::egui::{self, Align, Color32, Frame, Layout, Margin, RichText, Sense, TextEdit, vec2};
use egui_phosphor::regular as icon;
use snapling_core::color::ColorFormat;
use snapling_core::config::{
    Action, AppAudio, Config, Corner, Encoder, Engine, Format, Hotkeys, KeysMode, Online,
    PanelSide, RecordFormat, Scale, SelectSound, SoundCfg, SoundPack, Theme, TrayIcon, UploadHost,
    WebcamShape,
};
use snapling_core::hotkey::{self, Hotkey};
use snapling_core::i18n;
use snapling_core::i18n::{n, t, tf};
use snapling_core::preset::Preset;
use snapling_core::sound::Sound;
use snapling_core::storage;
use snapling_translate::Progress;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

pub struct MonitorOpt {
    pub n: u32,
    pub label: String,
    pub size: (u32, u32),
    pub primary: bool,
}

/// What the replay takes from the system when it starts now.
#[cfg(windows)]
fn replay_plan(
    rec: &snapling_core::config::Record,
    rep: &snapling_core::config::ReplayCfg,
    monitors: &[MonitorOpt],
) -> (Option<snapling_core::fmp4::Fit>, u64) {
    let size = monitors
        .iter()
        .find(|m| {
            if rec.monitor == 0 {
                m.primary
            } else {
                m.n == rec.monitor
            }
        })
        .or_else(|| monitors.iter().find(|m| m.primary))
        .map_or((1920, 1080), |m| m.size);
    // The running replay gives its memory back before the next one starts.
    let free = snapling_win::mem::free()
        .saturating_add(u64::from(snapling_win::replay_ui::taken_mb()) << 20);
    let rate = snapling_core::fmp4::replay_rate(size, rec, rep.fps);
    (snapling_core::fmp4::replay_fit(rate, rep, free), free)
}

/// The line under the length of the replay, and the warning when memory is short.
#[cfg(windows)]
fn replay_words(
    rec: &snapling_core::config::Record,
    rep: &snapling_core::config::ReplayCfg,
    monitors: &[MonitorOpt],
) -> (String, Option<String>) {
    use snapling_win::mem::size;
    let (fit, free) = replay_plan(rec, rep, monitors);
    let have = || tf("Свободно {n}.", &[("n", &size(free))]);
    let Some(fit) = fit else {
        let text = t("Повтору не хватит даже на 15 секунд, он не включится.");
        return (String::new(), Some(format!("{} {text}", have())));
    };
    let span = crate::app_win::length(fit.seconds);
    let mut hint = tf("Займёт {n} сразу при включении", &[("n", &size(fit.bytes))]);
    if fit.short {
        let text = tf(
            "На всю длину не хватит, повтор будет хранить последние {n}.",
            &[("n", &span)],
        );
        return (hint, Some(format!("{} {text}", have())));
    }
    if fit.seconds < rep.seconds {
        hint = tf(
            "{hint}. Из-за лимита поместится {n}",
            &[("hint", &hint), ("n", &span)],
        );
    }
    (hint, None)
}

fn record_summary(ui: &mut egui::Ui, rec: &snapling_core::config::Record, monitors: &[MonitorOpt]) {
    use snapling_core::config::Encoder;
    let p = ui::pal(ui.ctx());
    let size = monitors
        .iter()
        .find(|m| {
            if rec.monitor == 0 {
                m.primary
            } else {
                m.n == rec.monitor
            }
        })
        .or_else(|| monitors.iter().find(|m| m.primary))
        .map_or((1920, 1080), |m| m.size);
    let (w, h) = snapling_core::fmp4::out_size(size.0, size.1, rec.scale);
    let mp4 = rec.format == RecordFormat::Mp4;
    let busy = u64::from(rec.fps.min(60) + rec.fps.saturating_sub(60) / 2);
    let bits = ((u64::from(w) * u64::from(h) * busy) << rec.quality.min(2)) / 10;
    let per_second = if rec.video_mbps > 0 {
        u64::from(rec.video_mbps.min(200)) * 125_000
    } else {
        bits.clamp(500_000, 80_000_000) / 8
    };
    let mb = per_second * 60 / 1_000_000;
    let video = if !mp4 {
        "GIF".to_string()
    } else {
        let enc = match rec.encoder {
            Encoder::Auto => t("авто"),
            Encoder::Hardware => t("видеокарта"),
            Encoder::Software => t("процессор"),
        };
        format!("H.264 · {enc}")
    };
    let sound = match (mp4 && rec.system_audio, mp4 && rec.mic) {
        (true, true) => t("Система + микрофон").to_string(),
        (true, false) => t("Система").to_string(),
        (false, true) => t("Микрофон").to_string(),
        _ => t("Без звука").to_string(),
    };
    Frame::new()
        .fill(p.bg)
        .stroke(egui::Stroke::new(1.0, p.line))
        .corner_radius(12)
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 24.0;
                if ui.available_width() >= 264.0 + 24.0 + 332.0 {
                    let (rect, _) = ui.allocate_exact_size(vec2(264.0, 148.0), Sense::hover());
                    let paint = ui.painter();
                    paint.rect_filled(rect, 6.0, Color32::from_rgb(0x26, 0x26, 0x2B));
                    let at = |x: f32, y: f32, w: f32, h: f32| {
                        egui::Rect::from_min_size(rect.min + vec2(x, y), vec2(w, h))
                    };
                    for (r, c) in [
                        (at(14.0, 14.0, 120.0, 86.0), 0x34),
                        (at(150.0, 30.0, 100.0, 96.0), 0x3B),
                    ] {
                        paint.rect_filled(r, 4.0, Color32::from_gray(c));
                    }
                    paint.rect_filled(rect, 6.0, Color32::from_black_alpha(140));
                    let area = at(60.0, 22.0, 150.0, 92.0);
                    paint.rect_stroke(
                        area,
                        0.0,
                        egui::Stroke::new(1.0, ui::ACCENT.gamma_multiply(0.5)),
                        egui::StrokeKind::Inside,
                    );
                    ui::crop_corners(paint, area);
                    paint.text(
                        area.left_bottom() + vec2(0.0, 4.0),
                        egui::Align2::LEFT_TOP,
                        format!("{w} × {h}"),
                        ui::mono(11.0),
                        Color32::from_rgb(0xFF, 0xB0, 0x66),
                    );
                }
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing = vec2(32.0, 16.0);
                    let cell = |ui: &mut egui::Ui, name: &str, value: String, big: bool| {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 4.0;
                            ui.label(RichText::new(name).size(ui::TEXT_XS).color(p.muted));
                            let (font, color) = if big {
                                (ui::mono(ui::TEXT_L), p.text)
                            } else {
                                (egui::FontId::proportional(ui::TEXT_S), p.soft)
                            };
                            ui.add(
                                egui::Label::new(RichText::new(value).font(font).color(color))
                                    .extend(),
                            );
                        });
                    };
                    egui::Grid::new("record-summary")
                        .spacing(vec2(32.0, 16.0))
                        .min_col_width(150.0)
                        .show(ui, |ui| {
                            cell(ui, t("Кадров в секунду"), rec.fps.to_string(), true);
                            let size = if mp4 {
                                tf("≈ {n} МБ/мин", &[("n", &mb)])
                            } else {
                                "—".to_string()
                            };
                            cell(ui, t("Объём"), size, mp4);
                            ui.end_row();
                            cell(ui, t("Видео"), video, false);
                            cell(ui, t("Звук"), sound, false);
                        });
                });
            });
        });
}

type Devices = Vec<(String, String)>;

fn device_row(
    ui: &mut egui::Ui,
    store: &mut Store,
    (title, hint, salt, key): (&str, &str, &str, &str),
    list: Option<&[(String, String)]>,
    now: &mut String,
) {
    let known = list.is_some();
    let list = list.unwrap_or_default();
    row(ui, title, hint, |ui| {
        let shown = list.iter().find(|d| d.1 == *now).map_or(
            if now.is_empty() {
                t("По умолчанию")
            } else if !known {
                t("Ищу…")
            } else {
                t("Не найдено")
            },
            |d| d.0.as_str(),
        );
        egui::ComboBox::from_id_salt(salt)
            .selected_text(shown)
            .width(300.0)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(now.is_empty(), t("По умолчанию"))
                    .clicked()
                {
                    now.clear();
                    store.set("audio", key, "");
                }
                for (name, id) in list {
                    if ui.selectable_label(*now == *id, name).clicked() {
                        *now = id.clone();
                        store.set("audio", key, id.as_str());
                    }
                }
            });
    });
}

pub struct Hooks {
    pub warn: fn(&str),
    pub autostart: fn() -> bool,
    pub set_autostart: fn(bool) -> Result<(), String>,
    pub pick_folder: fn() -> Option<String>,
    /// Catches the keyboard while a combo is recorded.
    pub record_keys: fn(bool),
    pub recorded_combo: fn() -> Option<String>,
    pub hotkey_free: fn(&Hotkey) -> bool,
    pub autostart_blocked: fn() -> bool,
    /// Windows gives PrtScn to its own screen capture.
    pub snipping_owns: fn() -> bool,
    pub free_printscreen: fn() -> Result<(), String>,
    /// Win+Shift+S: `Some(true)` it hangs, `Some(false)` it is off with nothing wrong.
    pub snip_trouble: fn() -> Option<bool>,
    pub turn_snip: fn(bool) -> Result<(), String>,
    pub models: PathBuf,
    /// Only installations with a supported replacement mechanism can self-update.
    pub can_update: bool,
    pub gallery: fn() -> crate::history_ui::Hooks,
    /// Starts the downloaded installer and closes Snapling.
    pub run_update: fn(&Path) -> Result<(), String>,
    /// Proxies of online translation by priority, kept in Credential Manager: they may hold a password.
    pub get_proxies: fn() -> Vec<String>,
    /// Saves the list normalized; empty lines are dropped.
    pub set_proxies: fn(&[String]) -> Result<Vec<String>, String>,
    /// API key of an online service; an empty value deletes it.
    pub get_key: fn(Online) -> Option<String>,
    pub set_key: fn(Online, &str) -> Result<(), String>,
    /// Any named secret in the same store; an empty value deletes it.
    pub get_secret: fn(&str) -> Option<String>,
    pub set_secret: fn(&str, &str) -> Result<(), String>,
    pub reserved: fn(&Hotkey) -> Option<&'static str>,
    pub open: fn(&Path),
    pub log: PathBuf,
    /// Folder used when `[save] dir` is empty.
    pub default_dir: fn() -> Option<PathBuf>,
    pub pick_wav: fn() -> Option<String>,
    pub pick_toml: fn() -> Option<String>,
    pub save_toml: fn() -> Option<PathBuf>,
    /// Plays one sound as these settings would.
    pub preview: fn(&SoundCfg, Sound) -> Result<(), String>,
    pub monitors: fn() -> Vec<MonitorOpt>,
    /// Programs that play sound now.
    pub audio_apps: fn() -> Vec<String>,
    /// Programs with a visible window now.
    pub window_apps: fn() -> Vec<String>,
    /// Cameras as (name, symbolic link).
    pub webcams: fn() -> Vec<(String, String)>,
    /// Active sound endpoints as (name, id); `true` = speakers, `false` = microphones.
    pub audio_devices: fn(bool) -> Vec<(String, String)>,
}

/// What the app window opens on.
#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    Settings,
    Gallery,
    Welcome,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tab {
    Capture,
    Hotkeys,
    Record,
    Audio,
    Replay,
    Text,
    Notify,
    General,
    Privacy,
    About,
}

const TABS: [(Tab, &str, &str); 10] = [
    (Tab::Capture, icon::CORNERS_OUT, n("Снимки")),
    (Tab::Hotkeys, icon::KEYBOARD, n("Горячие клавиши")),
    (Tab::Record, icon::VIDEO_CAMERA, n("Запись")),
    (Tab::Audio, icon::SPEAKER_HIGH, n("Звук и камера")),
    (Tab::Replay, icon::GAME_CONTROLLER, n("Повтор")),
    (Tab::Text, icon::TRANSLATE, n("Текст и перевод")),
    (Tab::Notify, icon::BELL, n("Уведомления и звуки")),
    (Tab::General, icon::GEAR_SIX, n("Основные")),
    (Tab::Privacy, icon::SHIELD_CHECK, n("Приватность и сеть")),
    (Tab::About, icon::INFO, n("О программе")),
];

const NAV_GROUPS: [(usize, &str); 3] = [(0, n("Захват")), (5, n("Текст")), (6, n("Программа"))];
/// Narrowest the settings panel gets by dragging its edge.
const PANEL_MIN: f32 = 640.0;

/// Frame rates offered for video; the monitor's refresh rate caps them when recording.
const FPS: &[u32] = &[
    15, 24, 30, 48, 60, 75, 90, 100, 120, 144, 165, 180, 200, 240, 288, 360,
];

/// Keys drawn on a recording: none, combos or everything typed.
fn keys_row(ui: &mut egui::Ui, store: &mut Store, rec: &mut snapling_core::config::Record) {
    let hint = if rec.keys == KeysMode::All {
        t("Видно всё, что печатаете. Поля с паролем скрываются, если программа их помечает.")
    } else {
        t("Нажатые клавиши внизу кадра, в MP4 и GIF.")
    };
    row(ui, t("Клавиши на записи"), hint, |ui| {
        let all = [KeysMode::Off, KeysMode::Shortcuts, KeysMode::All];
        let now = all.iter().position(|k| *k == rec.keys).unwrap_or(0);
        let items = [t("Выкл"), t("Сочетания"), t("Все")];
        if let Some(i) = segmented(ui, &items, now, 30.0) {
            rec.keys = all[i];
            store.set("record", "keys", all[i].key());
        }
    });
}

/// Few choices: a segmented row; many: a list, so the row never outgrows the page.
fn fps_pick(ui: &mut egui::Ui, salt: &str, all: &[u32], now: u32) -> Option<u32> {
    if all.len() <= 4 {
        let names: Vec<String> = all.iter().map(u32::to_string).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let at = all.iter().position(|v| *v == now).unwrap_or(usize::MAX);
        return segmented(ui, &names, at, 30.0).map(|i| all[i]);
    }
    let mut picked = None;
    egui::ComboBox::from_id_salt(salt)
        .selected_text(format!("{now} {}", t("к/с")))
        .width(120.0)
        .show_ui(ui, |ui| {
            for v in all {
                if ui
                    .selectable_label(*v == now, format!("{v} {}", t("к/с")))
                    .clicked()
                {
                    picked = Some(*v);
                }
            }
        });
    picked
}
const REPO: &str = "https://github.com/MeowKusTrue/Snapling";
/// The first key press with its modifiers, as a combo `Hotkey::parse` takes; modifiers alone and
/// keys without a hotkey name are skipped.
fn egui_combo(events: &[egui::Event]) -> Option<String> {
    events.iter().find_map(|e| {
        let egui::Event::Key {
            key,
            pressed: true,
            repeat: false,
            modifiers,
            ..
        } = e
        else {
            return None;
        };
        let name = match key.name() {
            "Equals" => "Equal",
            "Backtick" => "Backquote",
            "OpenBracket" => "BracketLeft",
            "CloseBracket" => "BracketRight",
            n => n,
        };
        let mut combo = String::new();
        for (on, m) in [
            (modifiers.ctrl, "Ctrl+"),
            (modifiers.alt, "Alt+"),
            (modifiers.shift, "Shift+"),
        ] {
            if on {
                combo.push_str(m);
            }
        }
        combo.push_str(name);
        Hotkey::parse(&combo).ok().map(|hk| hk.to_string())
    })
}

fn model_state(installed: bool, mb: u32) -> String {
    if installed {
        tf("Скачано · {0} МБ на диске", &[("0", &mb)])
    } else {
        tf("Не скачано · {0} МБ", &[("0", &mb)])
    }
}

const RECORD_LIMIT: std::time::Duration = std::time::Duration::from_secs(20);

pub fn run(hooks: Hooks, page: Page) {
    let welcome = page == Page::Welcome;
    let path = ui::config_path();
    let cfg = match Config::load_or_create(&path) {
        Ok(c) => c,
        Err(e) => return (hooks.warn)(&tf("Ошибка в config.toml.\n{e}", &[("e", &e)])),
    };
    if let Some(notice) = Config::take_notice() {
        (hooks.warn)(&notice);
    }
    let options = eframe::NativeOptions {
        viewport: if welcome {
            ui::viewport("Snapling", [600.0, 640.0], [480.0, 480.0])
        } else {
            ui::viewport_saved("settings", "Snapling", [1040.0, 700.0], [860.0, 520.0])
        },
        ..Default::default()
    };
    let warn = hooks.warn;
    let res = eframe::run_native(
        "Snapling settings",
        options,
        Box::new(move |cc| {
            ui::init(cc);
            let ctx = cc.egui_ctx.clone();
            #[cfg(windows)]
            if !welcome && let Some(dir) = path.parent() {
                let ctx = ctx.clone();
                snapling_win::watch_page(dir, move || {
                    ASKED.store(true, std::sync::atomic::Ordering::Relaxed);
                    ctx.request_repaint();
                });
            }
            Ok(Box::new(Settings::new(path, cfg, hooks, page, ctx)))
        }),
    );
    crate::history_ui::finish();
    if let Err(e) = res {
        warn(&tf("Окно настроек не запустилось.\n{e}", &[("e", &e)]));
    }
}

/// Chooses the page for the window: the gallery or the settings, on `tab` when there is one.
/// `true`: a window is already open and shows it.
#[cfg(windows)]
pub fn show_page(gallery: bool, tab: Option<&str>) -> bool {
    if let Some(tab) = tab {
        ui::state_set_str("settings_tab_key", tab);
    }
    ui::state_set_str("ask_page", if gallery { "gallery" } else { "settings" });
    ui::config_path()
        .parent()
        .is_some_and(snapling_win::ask_page)
}

/// The tray asks for another page.
#[cfg(windows)]
static ASKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `SNAP_TAB=<0-9>` opens that tab in debug builds, for `ui::preview`.
fn first_tab() -> Tab {
    let preview = cfg!(debug_assertions)
        .then(|| std::env::var("SNAP_TAB").ok()?.parse::<usize>().ok())
        .flatten()
        .and_then(|i| TABS.get(i));
    let saved = || {
        let key = ui::state_get_str("settings_tab_key")?;
        let key = match key.as_str() {
            "Ocr" | "Translate" | "Models" => "Text",
            "Effects" => "Record",
            k => k,
        };
        TABS.iter().find(|t| format!("{:?}", t.0) == key)
    };
    preview.or_else(saved).map_or(Tab::Capture, |t| t.0)
}

/// Writes keys and remembers the last failure for the status line.
struct Store {
    path: PathBuf,
    error: String,
}

impl Store {
    fn set(&mut self, section: &str, key: &str, value: impl Into<toml::Value>) {
        self.error = Config::update(&self.path, section, key, value)
            .err()
            .unwrap_or_default();
    }

    fn set_many(&mut self, section: &str, pairs: &[(&str, toml::Value)]) {
        self.error = Config::update_many(&self.path, section, pairs)
            .err()
            .unwrap_or_default();
    }
}

/// A device list asked in a thread: the last answer stays while the next one is on the way.
#[derive(Default)]
struct Polled<T> {
    value: Option<(T, std::time::Instant)>,
    rx: Option<std::sync::mpsc::Receiver<T>>,
}

impl<T: Send + 'static> Polled<T> {
    fn refresh(
        &mut self,
        ctx: &egui::Context,
        stale: bool,
        work: impl FnOnce() -> T + Send + 'static,
    ) {
        if let Some(v) = self.rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.value = Some((v, std::time::Instant::now()));
            self.rx = None;
        } else if stale && self.rx.is_none() {
            let (tx, rx) = channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(work());
                ctx.request_repaint();
            });
            self.rx = Some(rx);
        }
    }
}

struct Settings {
    ctx: egui::Context,
    /// Made on the first visit: it starts threads and reads the whole history.
    gallery: Option<History>,
    cfg: Config,
    store: Store,
    hooks: Hooks,
    tab: Tab,
    /// Picks that hide text fields: applied after the page, so those still save on lost focus.
    next_tab: Option<Tab>,
    next_online: Option<(Online, &'static str)>,
    next_host: Option<(UploadHost, &'static str)>,
    /// A widget had keyboard focus last frame: Esc only drops it.
    had_focus: bool,
    /// The window was in front last frame.
    in_front: bool,
    /// Settings were just imported: the old ones can be brought back.
    imported: bool,
    /// The settings panel is out over the gallery.
    panel_open: bool,
    /// Opens after the first frame, so a window started on settings slides them in too.
    panel_opening: bool,
    panel_width: f32,
    welcome: bool,
    autostart: bool,
    snip: Option<bool>,
    /// Action being recorded, since when, and whether the window has had focus since.
    recording: Option<(Action, std::time::Instant, bool)>,
    /// Why the last pressed combo was refused.
    refused: Option<(Action, String)>,
    proxies: Vec<String>,
    /// Service, whether a key is stored for it, and the key being typed.
    key: (Online, bool, String),
    /// Same for the secret of the upload host.
    secret: (UploadHost, bool, String),
    /// Programs offered for `[app_audio] exe`; read again each time the list opens.
    audio_apps: Option<Vec<String>>,
    /// Programs offered for `[privacy] hide_apps`; read again each time the list opens.
    window_apps: Option<Vec<String>>,
    /// Cameras, listed once when the options first show.
    webcams: Polled<Vec<(String, String)>>,
    audio_devs: Polled<(Devices, Devices)>,
    #[cfg(windows)]
    meter: Option<Meter>,
    /// Row of the model being downloaded and its result.
    fetching: Option<(String, Receiver<Result<(), String>>)>,
    fetched: Arc<Progress>,
    /// Update check under way and what it said.
    update: Option<Receiver<UpdateReply>>,
    update_text: String,
    update_page: Option<String>,
    /// Installer to fetch, and the running download.
    update_setup: Option<(String, String)>,
    #[cfg(windows)]
    update_found: Option<snapling_translate::Release>,
    /// Combos given up in this window: the tray may still hold them for a moment.
    given_up: Vec<Hotkey>,
    installing: Option<Receiver<Result<(), String>>>,
    installed: Arc<Progress>,
}

#[cfg(windows)]
struct Meter {
    inner: snapling_win::audio::Meter,
    ids: (String, String),
    level: [f32; 2],
    err: [Option<String>; 2],
    /// Time of the last reading, and the numbers with the time they were written at.
    read: f64,
    said: ([f32; 2], f64),
}

/// A level that jumps up at once and falls 26 dB a second, however often it is read.
#[cfg(windows)]
fn fall(level: f32, peak: f32, secs: f32) -> f32 {
    peak.max(level * 10f32.powf(-1.3 * secs))
}

#[cfg(windows)]
fn levels_card(ui: &mut egui::Ui, meter: &mut Option<Meter>, output: &str, input: &str, mic: bool) {
    let p = ui::pal(ui.ctx());
    if meter
        .as_ref()
        .is_none_or(|m| m.ids.0 != output || m.ids.1 != input)
    {
        *meter = Some(Meter {
            inner: snapling_win::audio::Meter::start(output, input),
            ids: (output.to_string(), input.to_string()),
            level: [0.0; 2],
            err: [None, None],
            read: 0.0,
            said: ([0.0; 2], 0.0),
        });
    }
    let Some(m) = meter.as_mut() else { return };
    let now = ui.input(|i| i.time);
    let secs = (now - std::mem::replace(&mut m.read, now)).clamp(0.0, 1.0) as f32;
    for (i, peak) in m.inner.peaks().into_iter().enumerate() {
        match peak {
            Ok(v) => {
                m.level[i] = fall(m.level[i], v, secs);
                m.err[i] = None;
            }
            Err(e) => {
                m.level[i] = 0.0;
                m.err[i] = Some(e);
            }
        }
    }
    // The numbers are read by eye: a new one four times a second.
    if now - m.said.1 >= 0.25 {
        m.said = (m.level, now);
    }
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(33));
    let off = if ui.visuals().dark_mode {
        egui::Color32::from_rgb(0x2A, 0x2A, 0x2F)
    } else {
        p.line
    };
    let rows = [
        (t("Система"), String::new()),
        (
            t("Микрофон"),
            if mic {
                String::new()
            } else {
                t("выключен для записи").to_string()
            },
        ),
    ];
    card(ui, |ui| {
        for (i, (title, hint)) in rows.iter().enumerate() {
            if i > 0 {
                divider(ui);
            }
            row(ui, title, hint, |ui| {
                if let Some(e) = &m.err[i] {
                    ui.label(RichText::new(e).size(ui::TEXT_XS).color(p.warn));
                    return;
                }
                let db = |v: f32| (v > 0.001).then(|| 20.0 * v.log10());
                let text = db(m.said.0[i]).map_or("—".to_string(), |d| {
                    format!(
                        "{} {}",
                        (d.round() as i32).to_string().replace('-', "−"),
                        t("дБ")
                    )
                });
                let (r, _) = ui.allocate_exact_size(egui::vec2(60.0, 16.0), egui::Sense::hover());
                ui.painter().text(
                    r.right_center(),
                    egui::Align2::RIGHT_CENTER,
                    text,
                    ui::mono(ui::TEXT_XS),
                    p.muted,
                );
                let on = db(m.level[i]).map_or(0, |d| {
                    ((d + 60.0) / 60.0 * 40.0).round().clamp(0.0, 40.0) as usize
                });
                let (r, _) = ui.allocate_exact_size(egui::vec2(277.0, 16.0), egui::Sense::hover());
                for k in 0..40 {
                    let x = r.left() + k as f32 * 7.0;
                    let seg =
                        egui::Rect::from_min_size(egui::pos2(x, r.top()), egui::vec2(4.0, 16.0));
                    let color = match (k < on, k >= 34) {
                        (false, _) => off,
                        (true, false) => p.soft,
                        (true, true) => ui::ACCENT,
                    };
                    ui.painter().rect_filled(seg, 1.0, color);
                }
            });
        }
    });
}

type UpdateReply = Result<Option<snapling_translate::Release>, String>;

impl Settings {
    fn new(path: PathBuf, cfg: Config, hooks: Hooks, page: Page, ctx: egui::Context) -> Self {
        Self {
            ctx,
            gallery: None,
            panel_width: cfg.ui.panel_width as f32,
            cfg,
            store: Store {
                path,
                error: String::new(),
            },
            autostart: (hooks.autostart)(),
            snip: (hooks.snip_trouble)(),
            proxies: (hooks.get_proxies)(),
            key: (Online::Off, false, String::new()),
            secret: (UploadHost::Off, false, String::new()),
            audio_apps: None,
            window_apps: None,
            webcams: Polled::default(),
            audio_devs: Polled::default(),
            next_tab: None,
            next_online: None,
            next_host: None,
            had_focus: false,
            in_front: true,
            imported: false,
            #[cfg(windows)]
            meter: None,
            hooks,
            tab: first_tab(),
            panel_open: false,
            panel_opening: page == Page::Settings,
            welcome: page == Page::Welcome,
            recording: None,
            refused: None,
            fetching: None,
            fetched: Arc::default(),
            update: None,
            update_text: String::new(),
            update_page: None,
            update_setup: None,
            #[cfg(windows)]
            update_found: None,
            given_up: Vec::new(),
            installing: None,
            installed: Arc::default(),
        }
    }

    fn check_update(&mut self) {
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        let proxy = (self.hooks.get_proxies)();
        std::thread::spawn(move || {
            let _ = tx.send(snapling_translate::latest_release_with_proxy(&proxy));
            ctx.request_repaint();
        });
        self.update = Some(rx);
        self.update_text.clear();
        self.update_page = None;
    }

    fn install_update(&mut self, setup: (String, String)) {
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        let dir = self.hooks.models.join("update");
        self.installed = Arc::default();
        let progress = self.installed.clone();
        let proxy = (self.hooks.get_proxies)();
        let run = self.hooks.run_update;
        #[cfg(windows)]
        let release = self.update_found.clone();
        std::thread::spawn(move || {
            let got =
                snapling_translate::download_setup_with_proxy(&setup, &dir, &progress, &proxy)
                    .and_then(|path| {
                        #[cfg(windows)]
                        if let Some(r) = &release {
                            crate::update_win::leave_news(r);
                        }
                        let done = run(&path);
                        #[cfg(windows)]
                        if done.is_err() {
                            crate::update_win::drop_news();
                        }
                        done
                    });
            let _ = tx.send(got);
            ctx.request_repaint();
        });
        self.installing = Some(rx);
        self.update_text = t("Скачиваю…").into();
    }

    fn nav_row(ui: &mut egui::Ui, glyph: &str, label: &str, on: bool) -> bool {
        let p = ui::pal(ui.ctx());
        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
        let fill = if on {
            p.tone
        } else if r.hovered() {
            p.tone.gamma_multiply(0.6)
        } else {
            Color32::TRANSPARENT
        };
        ui.painter().rect_filled(rect, 8.0, fill);
        if on {
            let bar = egui::Rect::from_center_size(
                egui::pos2(rect.left() + 1.5, rect.center().y),
                vec2(3.0, 16.0),
            );
            ui.painter().rect_filled(bar, 1.5, ui::ACCENT);
        }
        let color = if on { p.tone_text } else { p.soft };
        let font = egui::FontId::proportional(ui::TEXT_S);
        let y = rect.center().y;
        ui.painter().text(
            egui::pos2(rect.left() + 12.0, y),
            egui::Align2::LEFT_CENTER,
            glyph,
            ui::icon_font(16.0),
            if on { ui::ACCENT } else { color },
        );
        ui.painter().text(
            egui::pos2(rect.left() + 38.0, y),
            egui::Align2::LEFT_CENTER,
            label,
            font,
            color,
        );
        ui::focus_ring(ui, &r, rect, 8.0);
        r.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, on, label)
        });
        r.clicked()
    }

    /// The page the tray asked for, in the window already open.
    #[cfg(windows)]
    fn asked_page(&mut self, ctx: &egui::Context) {
        if !ASKED.swap(false, std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        // A field saves its text when it loses the focus.
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        if ui::state_get_str("ask_page").as_deref() == Some("gallery") {
            self.asked_file();
            return self.close_panel();
        }
        self.panel_open = true;
        let tab = first_tab();
        if tab != self.tab {
            self.next_tab = Some(tab);
        }
    }

    /// The file a card asked to show, once.
    fn asked_file(&mut self) {
        let file = ui::state_get_str("ask_file").filter(|f| !f.is_empty());
        if let (Some(file), Some(gallery)) = (file, &mut self.gallery) {
            ui::state_set_str("ask_file", "");
            gallery.open_file(&file);
        }
    }

    /// The tray and the cards change the settings too: they are read again when the window comes
    /// to the front and nothing is being typed.
    fn reread(&mut self, ctx: &egui::Context) {
        let focused = ctx.input(|i| i.viewport().focused != Some(false));
        let gained = focused && !std::mem::replace(&mut self.in_front, focused);
        if !gained || self.recording.is_some() || ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        if let Ok(cfg) = Config::reload(&self.store.path) {
            self.cfg = cfg;
        }
    }

    fn close_panel(&mut self) {
        self.panel_open = false;
        self.stop_recording();
    }

    fn nav(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.y = 2.0;
        let muted = ui::pal(ui.ctx()).muted;
        for (i, (tab, glyph, label)) in TABS.into_iter().enumerate() {
            if let Some((_, group)) = NAV_GROUPS.iter().find(|g| g.0 == i) {
                ui.add_space(18.0);
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    ui.label(RichText::new(t(group)).size(ui::TEXT_XS).color(muted));
                });
                ui.add_space(4.0);
            }
            if Self::nav_row(ui, glyph, t(label), self.tab == tab) {
                self.next_tab = Some(tab);
            }
        }
    }

    fn page(&mut self, ui: &mut egui::Ui) {
        let p = ui::pal(ui.ctx());
        #[cfg(windows)]
        if self.tab != Tab::Audio || ui.ctx().input(|i| i.viewport().focused == Some(false)) {
            self.meter = None;
        }
        let width = ui.max_rect().width();
        // Pinned above the scrolled page, so the close cross never lies on its text.
        let cross_left =
            self.cfg.ui.panel_side == PanelSide::Left && self.cfg.ui.nav_side == PanelSide::Right;
        let title = TABS.iter().find(|x| x.0 == self.tab).map_or("", |x| t(x.2));
        Frame::new()
            .inner_margin(Margin {
                left: if cross_left { 56 } else { 24 },
                right: 56,
                top: 14,
                bottom: 8,
            })
            .show(ui, |ui| ui::heading(ui, title, ui::TEXT_XL));
        if !self.store.error.is_empty() {
            // Side margins keep the text clear of the close button.
            Frame::new()
                .inner_margin(Margin::symmetric(56, 12))
                .show(ui, |ui| {
                    let e = RichText::new(&self.store.error).size(ui::TEXT_S);
                    ui::wrapped(ui, e.color(p.warn));
                });
        }
        egui::ScrollArea::vertical()
            .max_width(width)
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin {
                        left: 24,
                        right: 24,
                        top: 6,
                        bottom: 22,
                    })
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.spacing_mut().item_spacing.y = 14.0;
                        match self.tab {
                            Tab::General => self.general(ui),
                            Tab::Notify => self.notify(ui),
                            Tab::Capture => self.capture(ui),
                            Tab::Record | Tab::Audio | Tab::Replay => self.record_tab(ui),
                            Tab::Hotkeys => self.hotkeys(ui),
                            Tab::Text => {
                                self.ocr_tab(ui);
                                self.translate_tab(ui);
                            }
                            Tab::Privacy => self.privacy(ui),
                            Tab::About => self.about(ui),
                        }
                    });
            });
        self.apply_picks(ui.ctx());
    }

    fn apply_picks(&mut self, ctx: &egui::Context) {
        if let Some(tab) = self.next_tab.take() {
            self.tab = tab;
            ui::state_set_str("settings_tab_key", &format!("{tab:?}"));
            self.stop_recording();
            ctx.request_repaint();
        }
        if let Some((v, key)) = self.next_online.take() {
            self.cfg.translate.online = v;
            self.store.set("translate", "online", key);
            ctx.request_repaint();
        }
        if let Some((v, key)) = self.next_host.take() {
            self.cfg.upload.host = v;
            self.store.set("upload", "host", key);
            ctx.request_repaint();
        }
    }

    /// The panel over the gallery, sliding in from the side of the settings.
    fn panel(&mut self, ctx: &egui::Context) {
        let time = ctx.animate_bool_with_time(egui::Id::new("panel"), self.panel_open, 0.28);
        if time <= 0.0 {
            return;
        }
        let shown = 1.0 - (1.0 - time).powi(3);
        let p = ui::pal(ctx);
        let top = 44.0;
        let full = ctx.content_rect();
        let body = egui::Rect::from_min_max(egui::pos2(full.left(), top), full.max);
        let dim = egui::Area::new(egui::Id::new("panel-dim"))
            .order(egui::Order::Middle)
            .fixed_pos(body.min)
            .show(ctx, |ui| {
                let r = ui.allocate_response(body.size(), Sense::click());
                let a = (150.0 * shown) as u8;
                ui.painter()
                    .rect_filled(body, 0.0, Color32::from_black_alpha(a));
                r
            });
        if dim.inner.clicked() {
            self.close_panel();
        }
        let room = body.width() - 56.0;
        let width = self.panel_width.clamp(PANEL_MIN.min(room), room);
        let left = self.cfg.ui.panel_side == PanelSide::Left;
        let x = if left {
            body.left() - width * (1.0 - shown)
        } else {
            body.right() - width * shown
        };
        egui::Area::new(egui::Id::new("panel"))
            .order(egui::Order::Foreground)
            .constrain(false)
            .fade_in(false)
            .fixed_pos(egui::pos2(x, top))
            .show(ctx, |ui| {
                Frame::new()
                    .fill(p.main)
                    .stroke(egui::Stroke::new(1.0, p.line))
                    .show(ui, |ui| {
                        ui.set_min_size(vec2(width, body.height()));
                        ui.set_max_size(vec2(width, body.height()));
                        let nav_right = self.cfg.ui.nav_side == PanelSide::Right;
                        let all = ui.max_rect();
                        let nav_w = 240.0;
                        let (nav, page) = if nav_right {
                            let x = all.right() - nav_w;
                            (all.with_min_x(x), all.with_max_x(x))
                        } else {
                            let x = all.left() + nav_w;
                            (all.with_max_x(x), all.with_min_x(x))
                        };
                        ui.scope_builder(egui::UiBuilder::new().max_rect(nav), |ui| {
                            Frame::new().inner_margin(10).show(ui, |ui| {
                                ui.set_width(nav_w - 20.0);
                                ui.add_space(40.0);
                                egui::ScrollArea::vertical()
                                    .id_salt("nav")
                                    .show(ui, |ui| self.nav(ui));
                            });
                        });
                        ui.scope_builder(egui::UiBuilder::new().max_rect(page), |ui| {
                            ui.set_clip_rect(page.intersect(ui.clip_rect()));
                            ui.set_height(body.height());
                            ui.set_max_width(page.width());
                            self.page(ui);
                        });
                        let side = 34.0;
                        let cx = if left {
                            all.left() + 10.0
                        } else {
                            all.right() - 10.0 - side
                        };
                        let spot = egui::Rect::from_min_size(
                            egui::pos2(cx, all.top() + 10.0),
                            vec2(side, side),
                        );
                        let close = ui.scope_builder(egui::UiBuilder::new().max_rect(spot), |ui| {
                            ui::ghost_icon(ui, icon::X, side, t("Закрыть")).clicked()
                        });
                        if close.inner {
                            self.close_panel();
                        }
                    });
            });
        if time >= 1.0 {
            self.panel_grip(ctx, if left { x + width } else { x }, body);
        }
    }

    /// The inner edge of the panel: dragging it changes the width, which is kept in the config.
    fn panel_grip(&mut self, ctx: &egui::Context, edge: f32, body: egui::Rect) {
        let left = self.cfg.ui.panel_side == PanelSide::Left;
        let room = body.width() - 56.0;
        let p = ui::pal(ctx);
        let size = vec2(8.0, body.height());
        egui::Area::new(egui::Id::new("panel-grip"))
            .order(egui::Order::Tooltip)
            .constrain(false)
            .fade_in(false)
            .fixed_pos(egui::pos2(edge - size.x / 2.0, body.top()))
            .show(ctx, |ui| {
                let r = ui.allocate_response(size, Sense::drag());
                if r.hovered() || r.dragged() {
                    ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                    let line = egui::Stroke::new(2.0, p.soft);
                    ui.painter().vline(edge, body.y_range(), line);
                }
                if r.dragged() {
                    let moved = r.drag_delta().x;
                    let wider = if left { moved } else { -moved };
                    self.panel_width =
                        (self.panel_width.min(room) + wider).clamp(PANEL_MIN.min(room), room);
                }
                if r.drag_stopped() {
                    self.store
                        .set("ui", "panel_width", self.panel_width.round() as i64);
                }
            });
    }

    fn flag(
        ui: &mut egui::Ui,
        store: &mut Store,
        title: &str,
        hint: &str,
        value: &mut bool,
        key: (&str, &str),
    ) {
        row(ui, title, hint, |ui| {
            if toggle(ui, value).changed() {
                store.set(key.0, key.1, *value);
            }
        });
    }

    fn autostart_row(ui: &mut egui::Ui, hooks: &Hooks, on: &mut bool, store: &mut Store) {
        let hint = if (hooks.autostart_blocked)() {
            t("Выключено в диспетчере задач. Этот переключатель вернёт автозапуск.")
        } else {
            ""
        };
        row(
            ui,
            t("Запускать при входе в систему"),
            hint,
            |ui| {
                if toggle(ui, on).changed()
                    && let Err(e) = (hooks.set_autostart)(*on)
                {
                    store.error = e;
                    *on = (hooks.autostart)();
                }
            },
        );
    }

    fn language_row(ui: &mut egui::Ui, now: &mut String, store: &mut Store) {
        row(ui, t("Язык"), "", |ui| {
            let dir = ui::language_dir();
            let mut all = vec![("auto".to_string(), t("Как в системе").to_string())];
            all.extend(i18n::languages(&dir));
            let shown = all
                .iter()
                .find(|l| l.0 == *now)
                .map_or("", |l| l.1.as_str());
            let mut picked = None;
            egui::ComboBox::from_id_salt("language")
                .selected_text(shown)
                .width(190.0)
                .show_ui(ui, |ui| {
                    for (code, name) in &all {
                        if ui.selectable_label(code == now, name).clicked() {
                            picked = Some(code.clone());
                        }
                    }
                });
            if let Some(code) = picked {
                ui::apply_language(&code);
                store.set("ui", "language", code.clone());
                *now = code;
            }
        });
    }

    fn general(&mut self, ui: &mut egui::Ui) {
        let store = &mut self.store;
        caption(ui, t("Запуск"));
        card(ui, |ui| {
            Self::autostart_row(ui, &self.hooks, &mut self.autostart, store);
            divider(ui);
            Self::language_row(ui, &mut self.cfg.ui.language, store);
        });
        caption(ui, t("Вид"));
        card(ui, |ui| {
            row(ui, t("Тема"), "", |ui| {
                let now = match self.cfg.ui.theme {
                    Theme::System => 0,
                    Theme::Dark => 1,
                    Theme::Light => 2,
                    Theme::Black => 3,
                };
                let items = [t("Системная"), t("Тёмная"), t("Светлая"), t("Чёрная")];
                if let Some(i) = segmented(ui, &items, now, 30.0) {
                    let (t, key) = [
                        (Theme::System, "system"),
                        (Theme::Dark, "dark"),
                        (Theme::Light, "light"),
                        (Theme::Black, "black"),
                    ][i];
                    self.cfg.ui.theme = t;
                    store.set("ui", "theme", key);
                    ui::set_theme(ui.ctx(), t);
                }
            });
            divider(ui);
            row(ui, t("Значок в трее"), "", |ui| {
                let modes = [
                    (TrayIcon::Auto, "auto"),
                    (TrayIcon::White, "white"),
                    (TrayIcon::Black, "black"),
                ];
                let mode = &mut self.cfg.ui.tray_icon;
                let now = modes.iter().position(|m| m.0 == *mode).unwrap_or(0);
                let items = [t("Авто"), t("Белый"), t("Чёрный")];
                if let Some(i) = segmented(ui, &items, now, 30.0) {
                    *mode = modes[i].0;
                    store.set("ui", "tray_icon", modes[i].1);
                }
            });
            divider(ui);
            row(
                ui,
                t("Сторона выезда настроек"),
                "",
                |ui| {
                    let side = &mut self.cfg.ui.panel_side;
                    let items = [t("Слева"), t("Справа")];
                    let now = usize::from(*side == PanelSide::Right);
                    if let Some(i) = segmented(ui, &items, now, 30.0) {
                        *side = [PanelSide::Left, PanelSide::Right][i];
                        store.set("ui", "panel_side", ["left", "right"][i]);
                    }
                },
            );
            divider(ui);
            row(
                ui,
                t("Сторона списка разделов"),
                "",
                |ui| {
                    let side = &mut self.cfg.ui.nav_side;
                    let items = [t("Слева"), t("Справа")];
                    let now = usize::from(*side == PanelSide::Right);
                    if let Some(i) = segmented(ui, &items, now, 30.0) {
                        *side = [PanelSide::Left, PanelSide::Right][i];
                        store.set("ui", "nav_side", ["left", "right"][i]);
                    }
                },
            );
        });
    }

    fn settings_file(&mut self, ui: &mut egui::Ui) {
        let store = &mut self.store;
        let mut imported = None;
        let was_imported = &mut self.imported;
        let before = store.path.with_file_name("config.before-import.toml");
        card(ui, |ui| {
            let hint = t("Ключи API в файл не попадают.");
            row(ui, t("Файл настроек"), hint, |ui| {
                if ui::tone(ui, t("Импорт…"), None, 30.0).clicked()
                    && let Some(file) = (self.hooks.pick_toml)()
                {
                    let done = std::fs::read_to_string(file)
                        .map_err(|e| e.to_string())
                        .and_then(|text| {
                            let cfg = Config::import(&text)?;
                            // A second import must not replace the copy of the own settings.
                            if !*was_imported {
                                std::fs::copy(&store.path, &before).map_err(|e| e.to_string())?;
                            }
                            Config::replace(&store.path, &text)?;
                            Ok(cfg)
                        });
                    match done {
                        Ok(cfg) => {
                            imported = Some(cfg);
                            *was_imported = true;
                            store.error.clear();
                        }
                        Err(e) => store.error = tf("Файл не подошёл: {e}", &[("e", &e)]),
                    }
                }
                if ui::tone(ui, t("Экспорт…"), None, 30.0).clicked()
                    && let Some(to) = (self.hooks.save_toml)()
                    && let Err(e) = std::fs::copy(&store.path, to)
                {
                    store.error = e.to_string();
                }
            });
            if *was_imported {
                divider(ui);
                row(ui, t("Настройки загружены"), "", |ui| {
                    if ui::tone(ui, t("Вернуть прежние"), None, 30.0).clicked() {
                        let done = std::fs::read_to_string(&before)
                            .map_err(|e| e.to_string())
                            .and_then(|text| {
                                let cfg = Config::import(&text)?;
                                Config::replace(&store.path, &text)?;
                                Ok(cfg)
                            });
                        match done {
                            Ok(cfg) => {
                                imported = Some(cfg);
                                *was_imported = false;
                            }
                            Err(e) => store.error = e,
                        }
                    }
                });
            }
        });
        if let Some(cfg) = imported {
            ui::apply_language(&cfg.ui.language);
            ui::set_theme(ui.ctx(), cfg.ui.theme);
            self.cfg = cfg;
        }
    }

    fn notify(&mut self, ui: &mut egui::Ui) {
        let store = &mut self.store;
        caption(ui, t("Уведомление"));
        card(ui, |ui| {
            let title = t("Уведомление после снимка");
            let key = ("capture", "toast");
            Self::flag(ui, store, title, "", &mut self.cfg.capture.toast, key);
            divider(ui);
            row(
                ui,
                t("Положение уведомления"),
                "",
                |ui| {
                    let names = [
                        t("Справа снизу"),
                        t("Слева снизу"),
                        t("Справа сверху"),
                        t("Слева сверху"),
                        t("Своё место (перетащить)"),
                    ];
                    let all = [
                        Corner::BottomRight,
                        Corner::BottomLeft,
                        Corner::TopRight,
                        Corner::TopLeft,
                        Corner::Free,
                    ];
                    let cap = &mut self.cfg.capture;
                    let now = all.iter().position(|c| *c == cap.toast_corner).unwrap_or(0);
                    egui::ComboBox::from_id_salt("toast_corner")
                        .selected_text(names[now])
                        .show_ui(ui, |ui| {
                            for (c, name) in all.iter().zip(names) {
                                if ui.selectable_label(cap.toast_corner == *c, name).clicked() {
                                    cap.toast_corner = *c;
                                    store.set("capture", "toast_corner", c.key());
                                }
                            }
                        });
                },
            );
            // A dropped card stays where it was dropped, on whichever monitor that is.
            let free = self.cfg.capture.toast_corner == Corner::Free;
            divider(ui);
            row(ui, t("Монитор уведомления"), "", |ui| {
                if free {
                    ui.weak(t("Там, куда перетащено"));
                    return;
                }
                let mut all = vec![
                    (-1, t("Где курсор").to_string()),
                    (0, t("Основной").to_string()),
                ];
                all.extend(
                    (self.hooks.monitors)()
                        .iter()
                        .map(|m| (m.n as i32, m.label.clone())),
                );
                let cap = &mut self.cfg.capture;
                let shown = all
                    .iter()
                    .find(|m| m.0 == cap.toast_monitor)
                    .map_or(t("Где курсор"), |m| m.1.as_str());
                egui::ComboBox::from_id_salt("toast_monitor")
                    .selected_text(shown)
                    .width(300.0)
                    .show_ui(ui, |ui| {
                        for (n, name) in &all {
                            if ui.selectable_label(cap.toast_monitor == *n, name).clicked() {
                                cap.toast_monitor = *n;
                                store.set("capture", "toast_monitor", i64::from(*n));
                            }
                        }
                    });
            });
            divider(ui);
            row(ui, t("Сколько показывать, с"), "", |ui| {
                let cap = &mut self.cfg.capture;
                let mut secs = cap.toast_seconds.clamp(2, 60);
                if ui.add(egui::Slider::new(&mut secs, 2..=60)).changed() {
                    cap.toast_seconds = secs;
                    store.set("capture", "toast_seconds", i64::from(secs));
                }
            });
        });
        caption(ui, t("Звуки"));
        card(ui, |ui| {
            let s = &mut self.cfg.sound;
            Self::flag(
                ui,
                store,
                t("Включить звуки"),
                "",
                &mut s.enabled,
                ("sound", "enabled"),
            );
            divider(ui);
            row(ui, t("Набор звуков"), "", |ui| {
                let packs = [
                    (SoundPack::Soft, "soft"),
                    (SoundPack::Real, "real"),
                    (SoundPack::System, "system"),
                    (SoundPack::Bits, "bits"),
                ];
                let now = packs.iter().position(|p| p.0 == s.pack).unwrap_or(0);
                let items = [t("Мягкий"), t("Реалистичный"), t("Системный"), "Bits"];
                if let Some(i) = segmented(ui, &items, now, 30.0) {
                    s.pack = packs[i].0;
                    store.set("sound", "pack", packs[i].1);
                    store.error = (self.hooks.preview)(s, Sound::Capture)
                        .err()
                        .unwrap_or_default();
                }
            });
            divider(ui);
            row(ui, t("Громкость"), "", |ui| {
                ui.spacing_mut().slider_width = 200.0;
                let r = ui.add(egui::Slider::new(&mut s.volume, 0..=100).show_value(false));
                if r.drag_stopped() || (r.changed() && !r.dragged()) {
                    store.set("sound", "volume", i64::from(s.volume));
                }
            });
            divider(ui);
            let title = t("Без звука в играх на весь экран");
            let key = ("sound", "mute_in_games");
            Self::flag(ui, store, title, "", &mut s.mute_in_games, key);
            if cfg!(windows) {
                divider(ui);
                row(
                    ui,
                    t("Звук выделения"),
                    t("Пока тянешь рамку"),
                    |ui| {
                        let kinds = SelectSound::ALL;
                        let now = kinds.iter().position(|k| *k == s.select).unwrap_or(0);
                        let items = [t("Нет"), t("Счётчик"), t("Треск"), t("Резинка")];
                        if let Some(i) = segmented(ui, &items, now, 30.0) {
                            s.select = kinds[i];
                            store.set("sound", "select", kinds[i].key());
                            if kinds[i] != SelectSound::Off {
                                store.error = (self.hooks.preview)(s, Sound::Select)
                                    .err()
                                    .unwrap_or_default();
                            }
                        }
                    },
                );
            }
        });
        caption(ui, t("Свои звуки, файлы WAV"));
        let events = [
            (Sound::Capture, t("Снимок"), "capture_file"),
            (Sound::Copy, t("Копирование"), "copy_file"),
            (Sound::Error, t("Ошибка"), "error_file"),
        ];
        card(ui, |ui| {
            for (i, (event, title, key)) in events.into_iter().enumerate() {
                if i > 0 {
                    divider(ui);
                }
                let s = &mut self.cfg.sound;
                let file = match event {
                    Sound::Capture => &mut s.capture_file,
                    Sound::Copy => &mut s.copy_file,
                    _ => &mut s.error_file,
                };
                let name = std::path::Path::new(file.as_str())
                    .file_name()
                    .map_or(t("Из набора").to_string(), |n| {
                        n.to_string_lossy().into()
                    });
                let (mut clear, mut pick, mut play) = (false, false, false);
                let has_file = !file.is_empty();
                row(ui, title, &name, |ui| {
                    if has_file {
                        clear = ui::ghost_icon(ui, icon::X, 34.0, t("Вернуть звук из набора"))
                            .clicked();
                    }
                    pick = ui::tone(ui, t("Выбрать…"), None, 34.0).clicked();
                    play = ui::ghost_icon(ui, icon::PLAY, 34.0, t("Послушать")).clicked();
                });
                if clear {
                    file.clear();
                    store.set("sound", key, "");
                }
                if pick && let Some(path) = (self.hooks.pick_wav)() {
                    *file = path.clone();
                    store.set("sound", key, path);
                    play = true;
                }
                if play {
                    store.error = (self.hooks.preview)(s, event).err().unwrap_or_default();
                }
            }
        });
    }

    fn folder_card(&mut self, ui: &mut egui::Ui) {
        let p = ui::pal(ui.ctx());
        let dir = self.cfg.save.dir.trim().to_string();
        let resolved = if dir.is_empty() {
            (self.hooks.default_dir)()
        } else {
            Some(PathBuf::from(&dir))
        };
        let problem = match &resolved {
            None => Some(t("Папка «Изображения» не найдена").to_string()),
            Some(d) => storage::shape_error(d),
        };
        card(ui, |ui| {
            Frame::new()
                .inner_margin(Margin {
                    left: 14,
                    right: 8,
                    top: 8,
                    bottom: 8,
                })
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(icon::FOLDER)
                                .font(ui::icon_font(ui::TEXT_L))
                                .color(p.tone_text),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui::tone(ui, t("Открыть"), None, 34.0).clicked()
                                && let Some(d) = &resolved
                            {
                                (self.hooks.open)(d);
                            }
                            if ui::tone(ui, t("Выбрать…"), None, 34.0).clicked()
                                && let Some(d) = (self.hooks.pick_folder)()
                            {
                                self.cfg.save.dir = d.clone();
                                self.store.set("save", "dir", d);
                            }
                            let center = Layout::left_to_right(Align::Center);
                            ui.with_layout(center, |ui| {
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    let shown = resolved
                                        .as_ref()
                                        .map_or(String::new(), |d| d.display().to_string());
                                    ui::short(ui, RichText::new(shown).font(ui::mono(ui::TEXT_S)));
                                    let (text, color) = match &problem {
                                        Some(e) => (e.as_str(), p.warn),
                                        None => (t("Папка подходит"), p.ok),
                                    };
                                    ui::short(
                                        ui,
                                        RichText::new(text).size(ui::TEXT_XS).color(color),
                                    );
                                });
                            });
                        });
                    });
                });
        });
    }

    fn capture(&mut self, ui: &mut egui::Ui) {
        let p = ui::pal(ui.ctx());
        caption(ui, t("Сохранение"));
        self.folder_card(ui);
        let store = &mut self.store;
        let save = &mut self.cfg.save;
        card(ui, |ui| {
            row(ui, t("Формат"), "", |ui| {
                let now = match save.format {
                    Format::Png => 0,
                    Format::Webp => 1,
                    Format::Jpeg => 2,
                };
                if let Some(i) = segmented(ui, &["PNG", "WebP", "JPEG"], now, 30.0) {
                    let (f, key) = [
                        (Format::Png, "png"),
                        (Format::Webp, "webp"),
                        (Format::Jpeg, "jpeg"),
                    ][i];
                    save.format = f;
                    store.set("save", "format", key);
                }
            });
            if save.format == Format::Jpeg {
                divider(ui);
                row(ui, t("Качество JPEG"), "", |ui| {
                    ui.spacing_mut().slider_width = 200.0;
                    let r = ui.add(egui::Slider::new(&mut save.jpeg_quality, 1..=100));
                    if r.drag_stopped() || r.lost_focus() {
                        store.set("save", "jpeg_quality", i64::from(save.jpeg_quality));
                    }
                });
            }
            divider(ui);
            Frame::new()
                .inner_margin(Margin::symmetric(16, 12))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    ui.label(t("Имя файла"));
                    let r = ui.add(
                        TextEdit::singleline(&mut save.name)
                            .font(ui::mono(ui::TEXT_S))
                            .desired_width(f32::INFINITY)
                            .margin(Margin::symmetric(12, 9)),
                    );
                    if r.lost_focus() {
                        store.set("save", "name", save.name.clone());
                    }
                    let sample = storage::Stamp {
                        year: 2026,
                        month: 10,
                        day: 29,
                        hour: 14,
                        minute: 21,
                        second: 7,
                    };
                    let name = storage::render_name(&save.name, sample, "Discord");
                    let shown = format!("{}.{}", name.display(), save.format.ext());
                    ui.label(
                        RichText::new(shown)
                            .font(ui::mono(ui::TEXT_XS))
                            .color(p.muted),
                    );
                });
        });
        caption(ui, t("После снимка"));
        card(ui, |ui| {
            let c = &mut self.cfg.capture;
            Self::flag(
                ui,
                store,
                t("Копировать в буфер"),
                "",
                &mut c.copy,
                ("capture", "copy"),
            );
            divider(ui);
            let key = ("save", "auto_save");
            Self::flag(
                ui,
                store,
                t("Сохранять в папку"),
                "",
                &mut save.auto_save,
                key,
            );
            divider(ui);
            let hint = t(
                "Рядом со снимком из редактора — файл .snapling.json, чтобы потом поправить стрелки и текст.",
            );
            Self::flag(
                ui,
                store,
                t("Сохранять проект для правки"),
                hint,
                &mut save.project,
                ("save", "project"),
            );
            divider(ui);
            let key = ("capture", "open_editor");
            Self::flag(
                ui,
                store,
                t("Открывать редактор"),
                "",
                &mut c.open_editor,
                key,
            );
            divider(ui);
            let key = ("capture", "instant_copy");
            let hint = t("Выделил — скопировано и закрыто, без панели действий.");
            Self::flag(
                ui,
                store,
                t("Сразу копировать без панели"),
                hint,
                &mut c.instant_copy,
                key,
            );
        });
        caption(ui, t("Выделение"));
        card(ui, |ui| {
            let c = &mut self.cfg.capture;
            let key = ("capture", "loupe");
            let hint = t("C копирует HEX под курсором, Shift+C — RGB, стрелки двигают на пиксель.");
            let label = t("Лупа и пипетка в выделении");
            Self::flag(ui, store, label, hint, &mut c.loupe, key);
            divider(ui);
            row(ui, t("Формат цвета"), "", |ui| {
                let items = ColorFormat::ALL.map(ColorFormat::label);
                let now = c.color_format.index();
                if let Some(i) = segmented(ui, &items, now, 30.0) {
                    c.color_format = ColorFormat::ALL[i];
                    store.set("capture", "color_format", c.color_format.key());
                }
            });
            divider(ui);
            let hint = t("Для записи видео — отдельно, во вкладке «Запись».");
            let title = t("Курсор мыши на снимке");
            Self::flag(ui, store, title, hint, &mut c.cursor, ("capture", "cursor"));
            divider(ui);
            row(
                ui,
                t("Снимок с задержкой"),
                t("Пункт в меню трея и своё сочетание"),
                |ui| {
                    let delays = [3, 5, 10];
                    let now = delays.iter().position(|d| *d == c.delay).unwrap_or(0);
                    let items = [t("3 с"), t("5 с"), t("10 с")];
                    if let Some(i) = segmented(ui, &items, now, 30.0) {
                        c.delay = delays[i];
                        store.set("capture", "delay", i64::from(delays[i]));
                    }
                },
            );
        });
        caption(ui, t("Редактор"));
        card(ui, |ui| {
            let b = &mut self.cfg.blur;
            row(ui, t("Размытие кистью"), "", |ui| {
                let items = [t("Кубики"), t("Гаусс")];
                if let Some(i) = segmented(ui, &items, usize::from(b.gauss), 30.0) {
                    b.gauss = i == 1;
                    store.set("blur", "gauss", b.gauss);
                }
            });
            divider(ui);
            row(ui, t("Сила"), "", |ui| {
                let items = [t("Слабая"), t("Средняя"), t("Сильная")];
                if let Some(i) = segmented(ui, &items, usize::from(b.strength.min(2)), 30.0) {
                    b.strength = i as u8;
                    store.set("blur", "strength", i as i64);
                }
            });
        });
    }

    fn stop_recording(&mut self) {
        if self.recording.take().is_some() {
            (self.hooks.record_keys)(false);
        }
    }

    fn start_recording(&mut self, a: Action) {
        self.stop_recording();
        (self.hooks.record_keys)(true);
        self.recording = Some((a, std::time::Instant::now(), false));
    }

    fn poll_recording(&mut self, ctx: &egui::Context) {
        let Some((action, started, had_focus)) = self.recording else {
            return;
        };
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        // The whole keyboard is ours while recording, so it never lasts long and ends when the
        // user goes elsewhere. A window Windows never gave focus to (the panel can open without
        // it) keeps recording: stopping there made every key unbindable.
        if (had_focus && !focused) || started.elapsed() > RECORD_LIMIT {
            return self.stop_recording();
        }
        if focused && !had_focus {
            self.recording = Some((action, started, true));
        }
        // The window's own keys first: the hook was seen not to fire in this process on some
        // systems. The hook still brings what Windows keeps from windows (PrtScn, Win+…).
        let typed = ctx.input(|i| egui_combo(&i.events));
        let Some(combo) = typed.or_else(|| (self.hooks.recorded_combo)()) else {
            return;
        };
        self.stop_recording();
        self.refused = None;
        if combo == "Escape" {
            return;
        }
        let Ok(hk) = Hotkey::parse(&combo) else {
            return;
        };
        let same = Hotkey::parse(self.cfg.hotkeys.combo(action)).is_ok_and(|h| h == hk);
        if same {
            return;
        }
        let why = if let Some(other) = hotkey::taken_by(&self.cfg.hotkeys, action, &hk) {
            Some(tf(
                "{combo} уже на действии «{0}»",
                &[("combo", &combo), ("0", &other.title())],
            ))
        } else if !self.given_up.contains(&hk) && !(self.hooks.hotkey_free)(&hk) {
            Some(tf("{combo} занято другой программой", &[("combo", &combo)]))
        } else {
            None
        };
        if let Some(why) = why {
            self.refused = Some((
                action,
                tf("{why}. Нажми другое, Esc — отмена", &[("why", &why)]),
            ));
            return self.start_recording(action);
        }
        self.give_up(action);
        self.cfg.hotkeys.set_combo(action, combo.clone());
        self.store.set("hotkeys", action.key(), combo);
    }

    fn give_up(&mut self, action: Action) {
        self.given_up
            .extend(Hotkey::parse(self.cfg.hotkeys.combo(action)));
    }

    /// One action with its combo; says whether the combo was pressed and the combo its cross or
    /// reset button asks for.
    fn hotkey_row(
        &self,
        ui: &mut egui::Ui,
        a: Action,
        problems: &[String],
    ) -> (bool, Option<String>) {
        let p = ui::pal(ui.ctx());
        let (mut clicked, mut set) = (false, None);
        let default = Hotkeys::default().combo(a).to_string();
        let problem = problems
            .iter()
            .find(|m| m.starts_with(&format!("«{}»", a.title())));
        let recording = self.recording.is_some_and(|r| r.0 == a);
        let combo = self.cfg.hotkeys.combo(a);
        let label = match (recording, combo.is_empty()) {
            (true, _) => t("Нажми сочетание…"),
            (_, true) => t("Не задано"),
            _ => combo,
        };
        let (fill, text) = if recording {
            (p.tone, p.tone_text)
        } else if problem.is_some() {
            (p.warn_bg, p.warn)
        } else {
            (p.ghost, p.text)
        };
        Frame::new()
            .inner_margin(Margin::symmetric(16, 12))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                let size = vec2(ui.available_width(), 30.0);
                let center = Layout::left_to_right(Align::Center);
                ui.allocate_ui_with_layout(size, center, |ui| {
                    ui.label(a.title());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        // An absent button keeps its place, so the combos stay in one column.
                        let gap = |ui: &mut egui::Ui| {
                            ui.allocate_exact_size(egui::Vec2::splat(ui::BTN_S), Sense::hover());
                        };
                        if combo.is_empty() {
                            gap(ui);
                        } else if ui::ghost_icon(ui, icon::X, 30.0, t("Убрать сочетание")).clicked()
                        {
                            set = Some(String::new());
                        }
                        if combo == default {
                            gap(ui);
                        } else if ui::ghost_icon(
                            ui,
                            icon::ARROW_COUNTER_CLOCKWISE,
                            30.0,
                            t("Вернуть по умолчанию"),
                        )
                        .clicked()
                        {
                            set = Some(default.clone());
                        }
                        let g = ui.painter().layout_no_wrap(
                            label.to_string(),
                            ui::mono(ui::TEXT_S),
                            text,
                        );
                        let size = vec2(g.size().x + 24.0, ui::BTN_S);
                        let (rect, r) = ui.allocate_exact_size(size, Sense::click());
                        ui.painter().rect_filled(rect, 15.0, fill);
                        if recording {
                            ui::outline(ui, rect, 15.0);
                        }
                        ui.painter().galley(rect.center() - g.size() / 2.0, g, text);
                        if r.clicked() {
                            clicked = true;
                        }
                    });
                });
                if let Some((_, why)) = self.refused.as_ref().filter(|r| r.0 == a) {
                    ui.label(RichText::new(why).size(ui::TEXT_XS).color(p.warn));
                } else if let Some(m) = problem {
                    let text = m.split_once(": ").map_or(m.as_str(), |(_, t)| t);
                    ui.label(RichText::new(text).size(ui::TEXT_XS).color(p.warn));
                }
            });
        (clicked, set)
    }

    fn record_tab(&mut self, ui: &mut egui::Ui) {
        let monitors = (self.hooks.monitors)();
        let store = &mut self.store;
        let rec = &mut self.cfg.record;
        let rep = &mut self.cfg.replay;
        let app = &mut self.cfg.app_audio;
        let cam = &mut self.cfg.webcam;
        let (cams_hook, cams) = (self.hooks.webcams, &mut self.webcams);
        let (list_hook, apps) = (self.hooks.audio_apps, &mut self.audio_apps);
        let (devs_hook, devs) = (self.hooks.audio_devices, &mut self.audio_devs);
        let audio = &mut self.cfg.audio;
        #[cfg(windows)]
        let meter = &mut self.meter;
        let tab = self.tab;
        if tab == Tab::Record {
            record_summary(ui, rec, &monitors);
            caption(ui, t("Пресеты"));
            card(ui, |ui| {
                row(
                    ui,
                    t("Быстрая настройка"),
                    t("Формат, звук, клики и качество одним нажатием."),
                    |ui| {
                        let titles: Vec<&str> = Preset::ALL.iter().map(|p| p.title()).collect();
                        let now = Preset::ALL.iter().position(|p| p.matches(rec));
                        if let Some(i) = segmented(ui, &titles, now.unwrap_or(usize::MAX), 30.0) {
                            store.set_many("record", &Preset::ALL[i].pairs(*rec));
                            Preset::ALL[i].apply(rec);
                        }
                    },
                );
            });
            caption(ui, t("Видео"));
            card(ui, |ui| {
                let hint = if rec.format == RecordFormat::Gif {
                    t(
                        "Можно вставить куда угодно, но файл больше и цветов меньше. До 960 пикселей.",
                    )
                } else {
                    t(
                        "Меньше весит и чётче, запись в полном размере. Подходит для длинных роликов.",
                    )
                };
                row(ui, t("Формат"), hint, |ui| {
                    let now = usize::from(rec.format == RecordFormat::Mp4);
                    if let Some(i) = segmented(ui, &["GIF", "MP4"], now, 30.0) {
                        rec.format = [RecordFormat::Gif, RecordFormat::Mp4][i];
                        store.set("record", "format", rec.format.extension());
                        if rec.format == RecordFormat::Gif && rec.fps > 30 {
                            rec.fps = 30;
                            store.set("record", "fps", 30_i64);
                        }
                    }
                });
                divider(ui);
                row(
                    ui,
                    t("Кадров в секунду"),
                    t("Больше — плавнее, но файл тяжелее."),
                    |ui| {
                        let all: &[u32] = if rec.format == RecordFormat::Gif {
                            &[10, 15, 30]
                        } else {
                            FPS
                        };
                        if let Some(v) = fps_pick(ui, "record_fps", all, rec.fps) {
                            rec.fps = v;
                            store.set("record", "fps", i64::from(v));
                        }
                    },
                );
                // The replay is always MP4, so these act with GIF too.
                divider(ui);
                row(
                    ui,
                    t("Качество"),
                    t("Выше: чётче мелкий текст, но файл больше. Для MP4 и повтора."),
                    |ui| {
                        let items = [t("Низкое"), t("Среднее"), t("Высокое")];
                        let now = usize::from(rec.quality.min(2));
                        if let Some(i) = segmented(ui, &items, now, 30.0) {
                            rec.quality = i as u8;
                            store.set("record", "quality", i as i64);
                        }
                    },
                );
                divider(ui);
                row(
                    ui,
                    t("Разрешение"),
                    t("Больше исходного не растягивается. Для MP4 и повтора."),
                    |ui| {
                        egui::ComboBox::from_id_salt("record_scale")
                            .selected_text(rec.scale.title())
                            .width(190.0)
                            .show_ui(ui, |ui| {
                                for s in Scale::ALL {
                                    if ui.selectable_label(rec.scale == s, s.title()).clicked() {
                                        rec.scale = s;
                                        store.set("record", "scale", s.key());
                                    }
                                }
                            });
                    },
                );
                divider(ui);
                row(
                    ui,
                    t("Монитор"),
                    t("Для записи всего экрана и повтора."),
                    |ui| {
                        let mut all = vec![(0, t("Основной").to_string())];
                        all.extend(monitors.iter().map(|m| (m.n, m.label.clone())));
                        let shown = all
                            .iter()
                            .find(|m| m.0 == rec.monitor)
                            .map_or(t("Основной"), |m| m.1.as_str());
                        egui::ComboBox::from_id_salt("record_monitor")
                            .selected_text(shown)
                            .width(300.0)
                            .show_ui(ui, |ui| {
                                for (n, name) in &all {
                                    if ui.selectable_label(rec.monitor == *n, name).clicked() {
                                        rec.monitor = *n;
                                        store.set("record", "monitor", i64::from(*n));
                                    }
                                }
                            });
                    },
                );
                divider(ui);
                let studio = rec.studio;
                ui.add_enabled_ui(!studio, |ui| {
                    Self::flag(
                        ui,
                        store,
                        t("Курсор мыши в видео"),
                        if studio {
                            t("Настраивается в студии")
                        } else {
                            ""
                        },
                        &mut rec.cursor,
                        ("record", "cursor"),
                    );
                });
                divider(ui);
                Self::flag(
                    ui,
                    store,
                    t("Тонмаппинг HDR → SDR"),
                    t("Для мониторов с HDR в Windows: запись и скриншоты без тусклых цветов."),
                    &mut rec.hdr_tonemap,
                    ("record", "hdr_tonemap"),
                );
            });
            caption(ui, t("Поведение"));
            card(ui, |ui| {
                let hint = if rec.max_seconds == 0 {
                    t("Запись идёт, пока не нажмёшь стоп.")
                } else {
                    t("Запись закончится сама.")
                };
                row(ui, t("Останавливать"), hint, |ui| {
                    // A value set by a preset or by hand is shown as it is.
                    let mut all = vec![0, 10, 60, 120, 300];
                    if !all.contains(&rec.max_seconds) {
                        all.push(rec.max_seconds);
                        all.sort_unstable();
                    }
                    let now = all.iter().position(|v| *v == rec.max_seconds).unwrap_or(0);
                    let names: Vec<String> = all
                        .iter()
                        .map(|&v| match v {
                            0 => t("Вручную").to_string(),
                            v if v.is_multiple_of(60) => tf("{n} мин", &[("n", &(v / 60))]),
                            v => tf("{n} с", &[("n", &v)]),
                        })
                        .collect();
                    let items: Vec<&str> = names.iter().map(String::as_str).collect();
                    if let Some(i) = segmented(ui, &items, now, 30.0) {
                        rec.max_seconds = all[i];
                        store.set("record", "max_seconds", i64::from(all[i]));
                    }
                });
                divider(ui);
                row(
                    ui,
                    t("Отсчёт перед началом"),
                    t("Успеть открыть нужное окно."),
                    |ui| {
                        let all = [0, 3, 5];
                        let now = all.iter().position(|v| *v == rec.countdown).unwrap_or(0);
                        let items = [t("Нет"), t("3 с"), t("5 с")];
                        if let Some(i) = segmented(ui, &items, now, 30.0) {
                            rec.countdown = all[i];
                            store.set("record", "countdown", i64::from(all[i]));
                        }
                    },
                );
            });
        }
        if tab == Tab::Audio && cfg!(windows) {
            let stale = devs
                .value
                .as_ref()
                .is_none_or(|d| d.1.elapsed() > std::time::Duration::from_secs(3));
            devs.refresh(ui.ctx(), stale, move || (devs_hook(true), devs_hook(false)));
            let (outs, ins) = devs
                .value
                .as_ref()
                .map_or((None, None), |d| (Some(&d.0.0[..]), Some(&d.0.1[..])));
            caption(ui, t("Устройства"));
            card(ui, |ui| {
                let hint = t("Не влияет на звук отдельной программы: он берётся напрямую у неё.");
                let names = (t("Вывод (системный звук)"), hint, "audio_output", "output");
                device_row(ui, store, names, outs, &mut audio.output);
                divider(ui);
                let names = (
                    t("Микрофон"),
                    t("Для записи и повтора."),
                    "audio_input",
                    "input",
                );
                device_row(ui, store, names, ins, &mut audio.input);
                divider(ui);
                Self::flag(
                    ui,
                    store,
                    t("Моно-микрофон"),
                    t("Микрофон пишется в один канал и звучит одинаково в обоих ушах"),
                    &mut audio.mic_mono,
                    ("audio", "mic_mono"),
                );
            });
        }
        #[cfg(windows)]
        if tab == Tab::Audio {
            caption(ui, t("Уровни сейчас"));
            levels_card(ui, meter, &audio.output, &audio.input, rec.mic);
        }
        if tab == Tab::Audio {
            caption(ui, t("Звук"));
            card(ui, |ui| {
                Self::flag(
                    ui,
                    store,
                    t("Системный звук"),
                    t("То, что играет в колонках или наушниках. Для MP4 и повтора."),
                    &mut rec.system_audio,
                    ("record", "system_audio"),
                );
                if rec.system_audio {
                    divider(ui);
                    row(
                        ui,
                        t("Чей звук"),
                        t(
                            "Звук одной программы или всего, кроме неё. Нужна Windows 10 2004 или новее.",
                        ),
                        |ui| {
                            let items = [
                                t("Весь звук"),
                                t("Только приложение"),
                                t("Кроме приложения"),
                            ];
                            let now = [AppAudio::All, AppAudio::Only, AppAudio::Except]
                                .iter()
                                .position(|m| *m == rec.app_audio)
                                .unwrap_or(0);
                            if let Some(i) = segmented(ui, &items, now, 30.0) {
                                rec.app_audio =
                                    [AppAudio::All, AppAudio::Only, AppAudio::Except][i];
                                store.set("record", "app_audio", rec.app_audio.key());
                            }
                        },
                    );
                    if rec.app_audio != AppAudio::All {
                        divider(ui);
                        row(
                            ui,
                            t("Программа"),
                            t("Имя файла, например chrome.exe."),
                            |ui| {
                                let list = egui::ComboBox::from_id_salt("app_audio_exe")
                                    .selected_text("")
                                    .width(24.0)
                                    .show_ui(ui, |ui| {
                                        for name in apps.get_or_insert_with(list_hook) {
                                            if ui
                                                .selectable_label(app.exe == *name, name.as_str())
                                                .clicked()
                                            {
                                                app.exe = name.clone();
                                                store.set("app_audio", "exe", app.exe.as_str());
                                            }
                                        }
                                    });
                                if list.inner.is_none() {
                                    *apps = None;
                                }
                                let edit = ui.add(
                                    egui::TextEdit::singleline(&mut app.exe).desired_width(190.0),
                                );
                                if edit.lost_focus() {
                                    store.set("app_audio", "exe", app.exe.trim());
                                }
                            },
                        );
                    }
                }
                divider(ui);
                Self::flag(
                    ui,
                    store,
                    t("Микрофон"),
                    t(
                        "Тот, что выбран в «Устройствах». Только для MP4, у повтора свой переключатель.",
                    ),
                    &mut rec.mic,
                    ("record", "mic"),
                );
                divider(ui);
                Self::flag(
                    ui,
                    store,
                    t("Отдельные дорожки звука"),
                    t("Дорожка 1 — общий звук, 2 — система, 3 — микрофон. Только для MP4."),
                    &mut rec.split_audio,
                    ("record", "split_audio"),
                );
            });
        }
        if tab == Tab::Record && rec.format != RecordFormat::Mp4 {
            caption(ui, t("Эффекты"));
            if cfg!(windows) {
                card(ui, |ui| keys_row(ui, store, rec));
            }
            ui.label(t("Остальные эффекты работают только в MP4."));
        }
        if tab == Tab::Record && rec.format == RecordFormat::Mp4 {
            caption(ui, t("Эффекты"));
            card(ui, |ui| {
                if cfg!(windows) {
                    Self::flag(
                        ui,
                        store,
                        t("Студийная запись: курсор и зум потом в редакторе"),
                        t(
                            "Файл пишется без курсора. Курсор, зум и фон добавляются при сохранении в окне «Обрезать», оно откроется после записи.",
                        ),
                        &mut rec.studio,
                        ("record", "studio"),
                    );
                    divider(ui);
                }
                let studio = rec.studio;
                ui.add_enabled_ui(!studio, |ui| {
                    Self::flag(
                        ui,
                        store,
                        t("Подсветка кликов"),
                        if studio {
                            t("Настраивается в студии")
                        } else {
                            t("Кольцо вокруг курсора при нажатии кнопки мыши.")
                        },
                        &mut rec.clicks,
                        ("record", "clicks"),
                    );
                    divider(ui);
                    keys_row(ui, store, rec);
                    divider(ui);
                    Self::flag(
                        ui,
                        store,
                        t("Авто-зум к кликам"),
                        t("Кадр плавно приближается к клику и следует за курсором."),
                        &mut rec.zoom,
                        ("record", "zoom"),
                    );
                    if rec.zoom {
                        divider(ui);
                        row(ui, t("Увеличение"), "", |ui| {
                            let r = ui.add(
                                egui::Slider::new(&mut rec.zoom_level, 1.25..=4.0)
                                    .step_by(0.25)
                                    .suffix("×"),
                            );
                            if r.drag_stopped() || (r.changed() && !r.dragged()) {
                                store.set("record", "zoom_level", f64::from(rec.zoom_level));
                            }
                        });
                    }
                });
            });
        }
        if tab == Tab::Audio && cfg!(windows) {
            caption(ui, t("Веб-камера"));
            if rec.format != RecordFormat::Mp4 {
                ui.label(t("Камера попадает только в MP4, с GIF не работает."));
            }
            card(ui, |ui| {
                let studio = rec.studio;
                ui.add_enabled_ui(!studio, |ui| {
                    Self::flag(
                        ui,
                        store,
                        t("Веб-камера"),
                        if studio {
                            t("Настраивается в студии")
                        } else {
                            t("Картинка с камеры в углу кадра. Камера включается только на время записи.")
                        },
                        &mut rec.webcam,
                        ("record", "webcam"),
                    );
                });
                divider(ui);
                Self::flag(
                    ui,
                    store,
                    t("Отдельным файлом"),
                    t("Чистое видео камеры рядом с записью — удобно для монтажа"),
                    &mut rec.webcam_file,
                    ("record", "webcam_file"),
                );
                if rec.webcam || rec.webcam_file {
                    let stale = cams.value.as_ref().is_none_or(|c| {
                        c.0.is_empty() && c.1.elapsed() > std::time::Duration::from_secs(3)
                    });
                    cams.refresh(ui.ctx(), stale, cams_hook);
                    let asked = cams.value.is_some();
                    let list = cams.value.as_ref().map_or(&[][..], |c| c.0.as_slice());
                    divider(ui);
                    {
                        row(ui, t("Камера"), "", |ui| {
                            if list.is_empty() {
                                ui.weak(if asked {
                                    t("Камера не найдена")
                                } else {
                                    t("Ищу…")
                                });
                                return;
                            }
                            let shown = list
                                .iter()
                                .find(|c| c.1 == cam.device)
                                .unwrap_or(&list[0])
                                .0
                                .as_str();
                            egui::ComboBox::from_id_salt("webcam_device")
                                .selected_text(shown)
                                .width(300.0)
                                .show_ui(ui, |ui| {
                                    for (name, link) in list.iter() {
                                        if ui.selectable_label(cam.device == *link, name).clicked()
                                        {
                                            cam.device = link.clone();
                                            store.set("webcam", "device", link.as_str());
                                        }
                                    }
                                });
                        });
                    }
                    if rec.webcam {
                        divider(ui);
                        row(ui, t("Угол"), "", |ui| {
                            let names = [
                                t("Справа снизу"),
                                t("Слева снизу"),
                                t("Справа сверху"),
                                t("Слева сверху"),
                            ];
                            let now = Corner::ALL
                                .iter()
                                .position(|c| *c == rec.webcam_corner)
                                .unwrap_or(0);
                            egui::ComboBox::from_id_salt("webcam_corner")
                                .selected_text(names[now])
                                .show_ui(ui, |ui| {
                                    for (c, name) in Corner::ALL.iter().zip(names) {
                                        if ui
                                            .selectable_label(rec.webcam_corner == *c, name)
                                            .clicked()
                                        {
                                            rec.webcam_corner = *c;
                                            store.set("record", "webcam_corner", c.key());
                                        }
                                    }
                                });
                        });
                        divider(ui);
                        row(ui, t("Размер"), "", |ui| {
                            let r = ui
                                .add(egui::Slider::new(&mut rec.webcam_size, 10..=50).suffix(" %"));
                            if r.drag_stopped() || (r.changed() && !r.dragged()) {
                                store.set("record", "webcam_size", i64::from(rec.webcam_size));
                            }
                        });
                        divider(ui);
                        row(ui, t("Форма"), "", |ui| {
                            let items = [
                                t("Прямоугольник"),
                                t("Скруглённая"),
                                t("Круг"),
                                t("Квадрат"),
                            ];
                            let now = WebcamShape::ALL
                                .iter()
                                .position(|s| *s == rec.shape())
                                .unwrap_or(2);
                            if let Some(i) = segmented(ui, &items, now, 30.0) {
                                let s = WebcamShape::ALL[i];
                                rec.webcam_shape = Some(s);
                                store.set("record", "webcam_shape", s.key());
                            }
                        });
                        divider(ui);
                        Self::flag(
                            ui,
                            store,
                            t("Зеркало"),
                            "",
                            &mut rec.webcam_mirror,
                            ("record", "webcam_mirror"),
                        );
                        divider(ui);
                        Self::flag(
                            ui,
                            store,
                            t("Рамка"),
                            "",
                            &mut rec.webcam_border,
                            ("record", "webcam_border"),
                        );
                    }
                }
            });
        }
        if tab == Tab::Record && cfg!(windows) {
            egui::CollapsingHeader::new(t("Расширенные"))
                .default_open(false)
                .show(ui, |ui| {
                    card(ui, |ui| {
                        row(
                            ui,
                            t("Битрейт видео, Мбит/с"),
                            t("Авто: по качеству. Для MP4 и повтора."),
                            |ui| {
                                let all = [0, 5, 10, 20, 40, 80];
                                let now = all.iter().position(|v| *v == rec.video_mbps);
                                let items = [t("Авто"), "5", "10", "20", "40", "80"];
                                if let Some(i) =
                                    segmented(ui, &items, now.unwrap_or(usize::MAX), 30.0)
                                {
                                    rec.video_mbps = all[i];
                                    store.set("record", "video_mbps", i64::from(all[i]));
                                }
                            },
                        );
                        divider(ui);
                        row(
                            ui,
                            t("Ключевой кадр раз в, с"),
                            t("Чаще: точнее перемотка, но файл больше. Только для MP4, не для повтора."),
                            |ui| {
                                let all = [0, 1, 2, 5, 10];
                                let now = all.iter().position(|v| *v == rec.keyframe_secs);
                                let items = [t("Авто"), "1", "2", "5", "10"];
                                if let Some(i) =
                                    segmented(ui, &items, now.unwrap_or(usize::MAX), 30.0)
                                {
                                    rec.keyframe_secs = all[i];
                                    store.set("record", "keyframe_secs", i64::from(all[i]));
                                }
                            },
                        );
                        divider(ui);
                        row(ui, t("Битрейт звука, кбит/с"), t("Для MP4 и повтора."), |ui| {
                            let all = [96, 128, 160, 192];
                            let now = all.iter().position(|v| *v == rec.audio_kbps);
                            let items = ["96", "128", "160", "192"];
                            if let Some(i) = segmented(ui, &items, now.unwrap_or(usize::MAX), 30.0)
                            {
                                rec.audio_kbps = all[i];
                                store.set("record", "audio_kbps", i64::from(all[i]));
                            }
                        });
                        divider(ui);
                        row(
                            ui,
                            t("Кодировщик"),
                            t("«Видеокарта»: без неё запись не начнётся. Для MP4 и повтора."),
                            |ui| {
                                let now = Encoder::ALL
                                    .iter()
                                    .position(|e| *e == rec.encoder)
                                    .unwrap_or(0);
                                let items = [t("Авто"), t("Видеокарта"), t("Процессор")];
                                if let Some(i) = segmented(ui, &items, now, 30.0) {
                                    rec.encoder = Encoder::ALL[i];
                                    store.set("record", "encoder", rec.encoder.key());
                                }
                            },
                        );
                        divider(ui);
                        row(
                            ui,
                            t("Сжатая копия, МБ"),
                            t("Предел для «Клип в буфер» и GIF. Окно «Сжать» начинает с него и запоминает последний выбор."),
                            |ui| {
                                let all = [8, 10, 25, 50];
                                let now = all.iter().position(|v| *v == rec.share_mb);
                                let items = ["8", "10", "25", "50"];
                                if let Some(i) =
                                    segmented(ui, &items, now.unwrap_or(usize::MAX), 30.0)
                                {
                                    rec.share_mb = all[i];
                                    store.set("record", "share_mb", i64::from(all[i]));
                                }
                            },
                        );
                    });
                });
        }
        if tab == Tab::Replay {
            if cfg!(windows) {
                ui.label(
                    RichText::new(t("Битрейт берётся из «Запись» → «Расширенные»."))
                        .size(ui::TEXT_S)
                        .color(ui::pal(ui.ctx()).muted),
                );
            }
            caption(ui, t("Повтор"));
            card(ui, |ui| {
                Self::flag(
                    ui,
                    store,
                    t("Повтор экрана"),
                    t(
                        "Последние секунды экрана хранятся в памяти и сохраняются по горячей клавише.",
                    ),
                    &mut rep.enabled,
                    ("replay", "enabled"),
                );
                if cfg!(windows) {
                    divider(ui);
                    Self::flag(
                        ui,
                        store,
                        t("Включать повтор в играх"),
                        t(
                            "Повтор пишется, пока в фокусе полноэкранная игра, и выключается через минуту после выхода.",
                        ),
                        &mut rep.auto_games,
                        ("replay", "auto_games"),
                    );
                    divider(ui);
                    Self::flag(
                        ui,
                        store,
                        t("Значок поверх экрана"),
                        t(
                            "Точка, пока пишется повтор. Наведи — появится «Сохранить». Тащи мышью куда удобно. В играх на весь экран скрыт. В запись и скриншоты не попадает.",
                        ),
                        &mut rep.badge,
                        ("replay", "badge"),
                    );
                    if rep.badge {
                        divider(ui);
                        row(ui, t("Размер значка"), "", |ui| {
                            let all = [100, 125, 150, 200];
                            let now = all.iter().position(|v| *v == rep.badge_size);
                            let items = ["100%", "125%", "150%", "200%"];
                            if let Some(i) = segmented(ui, &items, now.unwrap_or(usize::MAX), 30.0)
                            {
                                rep.badge_size = all[i];
                                store.set("replay", "badge_size", i64::from(all[i]));
                            }
                        });
                    }
                }
                if rep.enabled || (cfg!(windows) && rep.auto_games) {
                    divider(ui);
                    #[cfg(windows)]
                    let (hint, low) = replay_words(rec, rep, &monitors);
                    #[cfg(not(windows))]
                    let (hint, low) = (String::new(), None::<String>);
                    row(ui, t("Длина"), &hint, |ui| {
                        let all = [15, 30, 60, 120, 300, 600, 1800];
                        let now = all.iter().position(|v| *v == rep.seconds).unwrap_or(2);
                        let items = [
                            t("15 с"),
                            t("30 с"),
                            t("1 мин"),
                            t("2 мин"),
                            t("5 мин"),
                            t("10 мин"),
                            t("30 мин"),
                        ];
                        if let Some(i) = segmented(ui, &items, now, 30.0) {
                            rep.seconds = all[i];
                            store.set("replay", "seconds", i64::from(all[i]));
                        }
                    });
                    if let Some(low) = low {
                        let p = ui::pal(ui.ctx());
                        Frame::new()
                            .fill(p.warn_bg)
                            .corner_radius(8)
                            .inner_margin(Margin::symmetric(14, 10))
                            .outer_margin(Margin::symmetric(16, 8))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.colored_label(p.warn, low);
                            });
                    }
                    if cfg!(windows) {
                        divider(ui);
                        row(
                            ui,
                            t("Лимит памяти, МБ"),
                            t("Больше этого повтор не займёт."),
                            |ui| {
                                let all = [256, 512, 1024, 2048, 4096];
                                let now = all.iter().position(|v| *v == rep.max_mb);
                                let items = ["256", "512", "1024", "2048", "4096"];
                                if let Some(i) =
                                    segmented(ui, &items, now.unwrap_or(usize::MAX), 30.0)
                                {
                                    rep.max_mb = all[i];
                                    store.set("replay", "max_mb", i64::from(all[i]));
                                }
                            },
                        );
                    }
                    divider(ui);
                    row(ui, t("Кадров в секунду"), "", |ui| {
                        if let Some(v) = fps_pick(ui, "replay_fps", FPS, rep.fps) {
                            rep.fps = v;
                            store.set("replay", "fps", i64::from(v));
                        }
                    });
                    divider(ui);
                    Self::flag(
                        ui,
                        store,
                        t("Микрофон в повторе"),
                        t("Системный звук берётся из настроек записи."),
                        &mut rep.mic,
                        ("replay", "mic"),
                    );
                }
            });
        }
        if tab == Tab::Record {
            ui.label(
                RichText::new(t(
                    "Звук пишется только в MP4. Рамка, время и окна Snapling в файл не попадают. \
                 Пауза и удаление — кнопки рядом со временем; удалённую запись можно вернуть с карточки.",
                ))
                .size(ui::TEXT_S)
                .color(ui::pal(ui.ctx()).muted),
            );
        }
    }

    fn hotkey_pressed(&mut self, click: Option<Action>, set: Option<(Action, String)>) {
        if let Some(a) = click {
            self.refused = None;
            self.start_recording(a);
        }
        if let Some((a, combo)) = set {
            self.stop_recording();
            self.give_up(a);
            self.cfg.hotkeys.set_combo(a, combo.clone());
            self.store.set("hotkeys", a.key(), combo);
        }
    }

    fn hotkeys(&mut self, ui: &mut egui::Ui) {
        let p = ui::pal(ui.ctx());
        self.snipping_card(ui);
        self.snip_card(ui);
        #[cfg(target_os = "linux")]
        if snapling_unix::kde_wayland() {
            ui.label(t(
                "KDE/Wayland: сочетания регистрирует работающий трей Snapling. Введи, например, Ctrl+Shift+S. Изменения применяются после выхода из поля; конфликты и отказы KDE показываются уведомлением. Занятые клавиши других приложений не перехватываются.",
            ));
            card(ui, |ui| {
                for a in Action::ALL {
                    if snapling_unix::kde_keys::action_flag(a).is_none() {
                        ui.label(tf(
                            "{a} — пока не поддерживается в KDE/Wayland",
                            &[("a", &a.title())],
                        ));
                        continue;
                    }
                    row(ui, a.title(), "", |ui| {
                        let mut combo = self.cfg.hotkeys.combo(a).to_string();
                        let edit = ui.text_edit_singleline(&mut combo);
                        if edit.changed() {
                            self.cfg.hotkeys.set_combo(a, combo.clone());
                        }
                        if edit.lost_focus() {
                            if combo.trim().is_empty() || Hotkey::parse(&combo).is_ok() {
                                self.store.set("hotkeys", a.key(), combo);
                            } else {
                                self.store.error =
                                    tf("{a}: неверное сочетание", &[("a", &a.title())]);
                            }
                        }
                    });
                }
            });
            return;
        }
        if cfg!(not(windows)) {
            ui.label(RichText::new(t(
                "Здесь сочетания задаются в самой системе: привяжи клавишу к команде. Для Hyprland: bind = , Print, exec, snapling --region",
            )).color(p.muted));
            for flag in [
                "--region",
                "--screen",
                "--delay",
                "--record",
                "--save-replay",
                "--long",
                "--ocr",
                "--ocr-translate",
            ] {
                ui.label(RichText::new(format!("snapling {flag}")).font(ui::mono(ui::TEXT_S)));
            }
            return;
        }
        let (_, problems) = hotkey::check(&self.cfg.hotkeys, self.hooks.reserved);
        let mut click = None;
        let mut set = None;
        let replay_off = !self.cfg.replay.enabled && !self.cfg.replay.auto_games;
        let mut enable = false;
        card(ui, |ui| {
            for (i, a) in Action::ALL.into_iter().enumerate() {
                if i > 0 {
                    divider(ui);
                }
                let (clicked, combo) = self.hotkey_row(ui, a, &problems);
                if clicked {
                    click = Some(a);
                }
                if let Some(combo) = combo {
                    set = Some((a, combo));
                }
                if replay_off && matches!(a, Action::SaveReplay | Action::ShareClip) {
                    row(
                        ui,
                        t("Работает, когда включён повтор"),
                        "",
                        |ui| {
                            enable |= ui::tone(ui, t("Включить"), None, 30.0).clicked();
                        },
                    );
                }
            }
        });
        if enable {
            self.cfg.replay.enabled = true;
            self.store.set("replay", "enabled", true);
        }
        self.hotkey_pressed(click, set);
        ui.label(
            RichText::new(t(
                "Нажми на сочетание, затем нужные клавиши: Windows и другие программы на них \
                 не среагируют. Esc — отмена. Какая программа заняла сочетание, Windows не \
                 сообщает — Snapling покажет сам конфликт.",
            ))
            .size(ui::TEXT_S)
            .color(p.muted),
        );
    }

    /// Shown while Windows keeps PrtScn for itself and an action wants it.
    fn snipping_card(&mut self, ui: &mut egui::Ui) {
        let p = ui::pal(ui.ctx());
        let wanted = Action::ALL
            .into_iter()
            .any(|a| Hotkey::parse(self.cfg.hotkeys.combo(a)) == Hotkey::parse("PrintScreen"));
        if !wanted || !(self.hooks.snipping_owns)() {
            return;
        }
        Frame::new()
            .fill(p.warn_bg)
            .corner_radius(14)
            .inner_margin(14)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 10.0;
                ui.label(
                    RichText::new(t(
                        "PrtScn сейчас открывает «Ножницы» Windows, снимок по нему не сработает.",
                    ))
                    .color(p.warn),
                );
                if ui::tone(ui, t("Исправить"), None, 34.0).clicked()
                    && let Err(e) = (self.hooks.free_printscreen)()
                {
                    self.store.error = e;
                }
            });
    }

    /// Win+Shift+S without the Snipping Tool behind it hangs the mouse.
    fn snip_card(&mut self, ui: &mut egui::Ui) {
        let Some(hangs) = self.snip else { return };
        // Off by the user's own hand, not by ours.
        if !hangs && !self.cfg.ui.asked_snip {
            return;
        }
        let p = ui::pal(ui.ctx());
        let (text, button) = if hangs {
            (
                n(
                    "Win+Shift+S может подвесить мышь на 2 минуты: в Windows нет приложения «Ножницы». \
                 Вместе с этим сочетанием отключится поиск по Win+S. Подействует после перезагрузки.",
                ),
                n("Отключить Win+Shift+S"),
            )
        } else {
            (
                n(
                    "Win+Shift+S и Win+S отключены в Windows. Возврат подействует после перезагрузки.",
                ),
                n("Вернуть"),
            )
        };
        Frame::new()
            .fill(p.warn_bg)
            .corner_radius(14)
            .inner_margin(14)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 10.0;
                ui.label(RichText::new(t(text)).color(p.warn));
                if ui::tone(ui, t(button), None, 34.0).clicked() {
                    if let Err(e) = (self.hooks.turn_snip)(hangs) {
                        self.store.error = e;
                    }
                    self.snip = (self.hooks.snip_trouble)();
                }
            });
    }

    /// First run: what matters before the first shot, on one screen.
    fn welcome(&mut self, ui: &mut egui::Ui) {
        let p = ui::pal(ui.ctx());
        ui::heading(ui, t("Snapling уже работает"), ui::TEXT_XL);
        ui.label(
            RichText::new(t(
                "Он живёт в трее, рядом с часами. Проверь три вещи, остальное есть в настройках.",
            ))
            .color(p.soft),
        );
        card(ui, |ui| {
            Self::language_row(ui, &mut self.cfg.ui.language, &mut self.store);
        });
        let a = Action::CaptureRegion;
        let (_, problems) = hotkey::check(&self.cfg.hotkeys, self.hooks.reserved);
        caption(ui, t("Сочетание для снимка"));
        let (clicked, combo) = card(ui, |ui| self.hotkey_row(ui, a, &problems));
        self.hotkey_pressed(clicked.then_some(a), combo.map(|c| (a, c)));
        self.snipping_card(ui);
        self.snip_card(ui);
        caption(ui, t("Папка снимков"));
        self.folder_card(ui);
        card(ui, |ui| {
            Self::autostart_row(ui, &self.hooks, &mut self.autostart, &mut self.store);
        });
        if ui::primary(ui, t("Готово"), Some(ui.available_width()), 42.0).clicked() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn ocr_tab(&mut self, ui: &mut egui::Ui) {
        use snapling_translate::paddle;
        let p = ui::pal(ui.ctx());
        caption(ui, t("Распознавание"));
        let root = self.hooks.models.clone();
        let installed = paddle::installed(&root);
        let paddle_on = !cfg!(windows) || self.cfg.ocr.engine == Engine::Paddle;
        let mut action: Option<(Option<snapling_translate::Lang>, bool)> = None;
        card(ui, |ui| {
            if cfg!(windows) {
                let hint = t(
                    "Windows — встроенный, быстрый. PaddleOCR — запасной, если Windows плохо читает.",
                );
                row(ui, t("Движок"), hint, |ui| {
                    let e = &mut self.cfg.ocr.engine;
                    let items = [Engine::Windows.name(), Engine::Paddle.name()];
                    if let Some(i) = segmented(ui, &items, usize::from(*e == Engine::Paddle), 30.0)
                    {
                        *e = [Engine::Windows, Engine::Paddle][i];
                        self.store.set("ocr", "engine", ["windows", "paddle"][i]);
                    }
                });
                divider(ui);
            }
            // Live translation reads with it, whatever reads the text.
            let hint = model_state(installed, paddle::DOWNLOAD_MB);
            row(ui, t("Модель PaddleOCR"), &hint, |ui| {
                if let Some(remove) = self.model_button(ui, paddle::FOLDER, installed) {
                    action = Some((None, remove));
                }
            });
            divider(ui);
            let title = t("Показывать окно с текстом");
            let hint = t("После распознавания. Текст в любом случае попадает в буфер.");
            let v = &mut self.cfg.ocr.panel;
            Self::flag(ui, &mut self.store, title, hint, v, ("ocr", "panel"));
            divider(ui);
            row(ui, t("Языки текста"), "", |ui| {
                let lang = &mut self.cfg.ocr.language;
                let now = match lang.as_str() {
                    "ru" => 1,
                    "en" => 2,
                    _ => 0,
                };
                let items = [t("Как в Windows"), t("Русский"), t("Английский")];
                if let Some(i) = segmented(ui, &items, now, 30.0) {
                    *lang = ["auto", "ru", "en"][i].to_string();
                    self.store.set("ocr", "language", lang.clone());
                }
            });
        });
        if paddle_on && !installed {
            ui.label(
                RichText::new(t(
                    "Модель скачается сама при первом распознавании, нужен интернет.",
                ))
                .size(ui::TEXT_S)
                .color(p.warn),
            );
        }
        let ctx = ui.ctx().clone();
        self.model_action(&ctx, &root, action);
    }

    fn translate_tab(&mut self, ui: &mut egui::Ui) {
        use snapling_translate::{DIRECTIONS, LANGS, lang_name};
        let p = ui::pal(ui.ctx());
        caption(ui, t("Перевод"));
        ui::card(ui, |ui| {
            let hint = t(
                "Текст в выделении сразу переводится поверх, снимок не нужен. В выделении включается клавишей T.",
            );
            Self::flag(
                ui,
                &mut self.store,
                t("Перевод в выделении"),
                hint,
                &mut self.cfg.capture.translate,
                ("capture", "translate"),
            );
        });
        let root = self.hooks.models.clone();
        let mut action: Option<(Option<snapling_translate::Lang>, bool)> = None;
        let used: u32 = DIRECTIONS
            .iter()
            .filter(|d| d.installed(&root))
            .map(|d| d.mb)
            .sum();
        caption(ui, t("Как переводить"));
        let online = self.cfg.translate.online;
        let by_button = t(
            "Появится кнопка в окне перевода. Текст уходит только по ней, первый раз \
                     Snapling спросит.",
        );
        let paid = t(
            "Платно, свой API-ключ. Текст уходит только по кнопке, первый раз Snapling \
                     спросит.",
        );
        let opts = [
            (
                Online::Off,
                t("На этом компьютере"),
                t("Без интернета. Нужно скачать языки ниже."),
                p.soft,
                "off",
            ),
            (
                Online::Mymemory,
                t("MyMemory, без ключа"),
                t(
                    "Бесплатно, около 5000 символов в день, скачивать ничего не нужно. Текст уходит \
                     на сервер MyMemory по кнопке, первый раз Snapling спросит. Личное не отправляй.",
                ),
                p.warn,
                "mymemory",
            ),
            (
                Online::Deepl,
                t("DeepL, онлайн"),
                by_button,
                p.warn,
                "deepl",
            ),
            (Online::Yandex, t("Яндекс, онлайн"), paid, p.warn, "yandex"),
            (Online::Google, t("Google, онлайн"), paid, p.warn, "google"),
        ];
        for (g, group) in [&opts[..1], &opts[1..2], &opts[2..]]
            .into_iter()
            .enumerate()
        {
            if g == 2 {
                ui.add_space(8.0);
            }
            if g == 1 {
                caption(ui, t("Через интернет"));
            }
            // Side by side they are of one height: the tallest of the last frame.
            let id = egui::Id::new(("online-tall", g));
            let tall: f32 = ui.data(|d| d.get_temp(id)).unwrap_or(0.0);
            let mut most = 0.0_f32;
            ui.columns(group.len(), |cols| {
                for (ui, &(v, title, note, color, key)) in cols.iter_mut().zip(group) {
                    let on = online == v;
                    let r = Frame::new()
                        .fill(if on { p.tone } else { p.card })
                        .stroke(egui::Stroke::new(
                            if on { 1.5 } else { 1.0 },
                            if on { ui::ACCENT } else { p.line },
                        ))
                        .corner_radius(14)
                        .inner_margin(16)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.spacing_mut().item_spacing.y = 8.0;
                            let dot = if on { icon::RADIO_BUTTON } else { icon::CIRCLE };
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(dot).font(ui::icon_font(ui::TEXT_L)));
                                ui.label(RichText::new(title).font(ui::semi(ui::TEXT_S)));
                            });
                            ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                                ui.label(RichText::new(note).size(ui::TEXT_XS).color(color));
                            });
                            if group.len() > 1 {
                                most = most.max(ui.min_rect().height());
                                ui.expand_to_include_y(ui.min_rect().top() + tall);
                            }
                        })
                        .response;
                    if r.interact(Sense::click()).clicked() && !on {
                        self.next_online = Some((v, key));
                    }
                }
            });
            if most != tall {
                ui.data_mut(|d| d.insert_temp(id, most));
                ui.ctx().request_repaint();
            }
        }
        if online == Online::Off {
            caption(ui, t("Языки"));
            ui.label(
                RichText::new(t(
                    "Скачай язык, с которого или на который переводишь. Перевод с немецкого на \
                     русский требует двух языков: немецкого и русского, он идёт через английский.",
                ))
                .size(ui::TEXT_S)
                .color(p.muted),
            );
            card(ui, |ui| {
                let langs = LANGS
                    .iter()
                    .filter(|l| l.0 != "en")
                    .filter(|l| DIRECTIONS.iter().any(|d| d.from == l.0 || d.to == l.0));
                for (i, (code, _)) in langs.enumerate() {
                    if i > 0 {
                        divider(ui);
                    }
                    let dirs: Vec<_> = DIRECTIONS
                        .iter()
                        .filter(|d| d.from == *code || d.to == *code)
                        .collect();
                    let mb: u32 = dirs.iter().map(|d| d.mb).sum();
                    let installed = dirs.iter().all(|d| d.installed(&root));
                    let way = if dirs.len() == 2 {
                        t("с английским в обе стороны")
                    } else {
                        t("только на английский")
                    };
                    let hint = format!("{}, {way}", model_state(installed, mb));
                    row(ui, lang_name(code), &hint, |ui| {
                        if let Some(remove) = self.model_button(ui, code, installed) {
                            action = Some((Some(code), remove));
                        }
                    });
                }
            });
            ui.label(
                RichText::new(tf("Занято на диске: {0} МБ", &[("0", &used)]))
                    .size(ui::TEXT_S)
                    .color(p.soft),
            );
            ui.label(
                RichText::new(t("Перевод на этом компьютере делает OPUS-MT."))
                    .size(ui::TEXT_XS)
                    .color(p.muted),
            );
        } else {
            if online.needs_key() {
                self.key_field(ui, online);
            }
            let note = if used > 0 {
                tf(
                    "Для онлайн-перевода языки не нужны. Скачанные языки занимают {0} МБ.",
                    &[("0", &used)],
                )
            } else {
                t("Для онлайн-перевода языки скачивать не нужно.").to_string()
            };
            ui.label(RichText::new(note).size(ui::TEXT_S).color(p.muted));
        }
        let ctx = ui.ctx().clone();
        self.model_action(&ctx, &root, action);
    }

    fn proxies(&mut self, ui: &mut egui::Ui) {
        let p = ui::pal(ui.ctx());
        ui.scope(|ui| {
            let (mut remove, mut save) = (None, false);
            for (i, line) in self.proxies.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    let r = ui.add(
                        TextEdit::singleline(line)
                            .font(ui::mono(ui::TEXT_S))
                            .password(true)
                            .hint_text("127.0.0.1:1080 · socks5://… · host:port:user:pass")
                            .desired_width(ui.available_width() - 48.0)
                            .margin(Margin::symmetric(12, 9)),
                    );
                    save |= r.lost_focus();
                    if ui::tone(ui, "×", Some(36.0), ui::BTN_S).clicked() {
                        remove = Some(i);
                    }
                });
            }
            if let Some(i) = remove {
                self.proxies.remove(i);
                save = true;
            }
            if save {
                match (self.hooks.set_proxies)(&self.proxies) {
                    Ok(list) => {
                        self.proxies = list;
                        self.store.error.clear();
                    }
                    Err(e) => self.store.error = e,
                }
            }
            if ui::tone(ui, t("Добавить прокси"), None, ui::BTN_S).clicked() {
                self.proxies.push(String::new());
            }
            ui.label(
                RichText::new(t(
                    "Для онлайн-перевода и скачивания языков и моделей. Вставь как есть: \
                     host:port, с логином через @ или двоеточия, ссылку t.me/socks — приведу \
                     к нужному виду сам. Без схемы — http. Хранится там же, где ключ. Пусто — \
                     без прокси. Если прокси не отвечает, берётся следующий по списку.",
                ))
                .size(ui::TEXT_S)
                .color(p.muted),
            );
        });
    }

    fn privacy(&mut self, ui: &mut egui::Ui) {
        let p = ui::pal(ui.ctx());
        Frame::new()
            .fill(p.ok.gamma_multiply(0.12))
            .stroke(egui::Stroke::new(1.0, p.ok.gamma_multiply(0.35)))
            .corner_radius(14)
            .inner_margin(16)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(icon::SHIELD_CHECK)
                            .font(ui::icon_font(ui::TEXT_XL))
                            .color(p.ok),
                    );
                    ui.label(t(
                        "В сеть ходят только онлайн-перевод, скачивание языков, моделей и музыки, \
                         проверка обновлений (её можно выключить в «О программе») и загрузка снимка \
                         по кнопке «Ссылка».",
                    ));
                });
            });
        let (store, pr) = (&mut self.store, &mut self.cfg.privacy);
        caption(ui, t("Что скрывать"));
        card(ui, |ui| {
            let title = t("Прятать окна Snapling");
            let hint = t(
                "Редактор, настройки, галерея не попадут ни в чужие записи, ни в снимки самого \
                 Snapling. Открытые окна обновятся после перезапуска.",
            );
            Self::flag(
                ui,
                store,
                title,
                hint,
                &mut pr.hide_windows,
                ("privacy", "hide_windows"),
            );
            divider(ui);
            let title = t("Скрывать рамку и уведомления от записи экрана (Discord, OBS)");
            let hint =
                t("Рамка выделения, уведомления и панель записи не видны в Discord, OBS и Teams.");
            let v = &mut pr.hide_from_capture;
            Self::flag(ui, store, title, hint, v, ("privacy", "hide_from_capture"));
            divider(ui);
            let (list_hook, pick) = (self.hooks.window_apps, &mut self.window_apps);
            let apps = &mut pr.hide_apps;
            let hint = t(
                "Окна этих программ закрываются на скриншотах и записи. Системные уведомления \
                 Windows скрыть нельзя.",
            );
            row(ui, t("Скрытые программы"), hint, |ui| {
                let list = egui::ComboBox::from_id_salt("hide_apps")
                    .selected_text(t("Добавить"))
                    .show_ui(ui, |ui| {
                        for name in pick.get_or_insert_with(list_hook) {
                            let known = apps.iter().any(|a| a.eq_ignore_ascii_case(name));
                            if !known && ui.selectable_label(false, name.as_str()).clicked() {
                                apps.push(name.clone());
                                store.set("privacy", "hide_apps", apps.clone());
                            }
                        }
                    });
                if list.inner.is_none() {
                    *pick = None;
                }
            });
            let mut gone = None;
            for (i, a) in apps.iter().enumerate() {
                divider(ui);
                row(ui, a, "", |ui| {
                    if ui::ghost_icon(ui, icon::X, 30.0, t("Убрать")).clicked() {
                        gone = Some(i);
                    }
                });
            }
            if let Some(i) = gone {
                apps.remove(i);
                store.set("privacy", "hide_apps", apps.clone());
            }
        });
        caption(ui, t("Галерея"));
        card(ui, |ui| {
            row(
                ui,
                t("Хранить записи галереи"),
                "",
                |ui| {
                    let days = [0, 30, 90];
                    let keep = &mut self.cfg.history.keep_days;
                    let now = days.iter().position(|d| d == keep).unwrap_or(0);
                    let items = [t("Всегда"), t("30 дней"), t("90 дней")];
                    if let Some(i) = segmented(ui, &items, now, 30.0) {
                        *keep = days[i];
                        store.set("history", "keep_days", i64::from(days[i]));
                    }
                },
            );
            if self.cfg.history.keep_days > 0 {
                divider(ui);
                let title = t("Удалять и файлы снимков");
                let hint =
                    t("Когда срок вышел, файл уходит в корзину. Иначе он остаётся на диске.");
                let v = &mut self.cfg.history.delete_files;
                Self::flag(ui, store, title, hint, v, ("history", "delete_files"));
            }
        });
        self.upload(ui);
        caption(ui, t("Сеть"));
        self.proxies(ui);
    }

    fn upload(&mut self, ui: &mut egui::Ui) {
        caption(ui, t("Загрузка снимков"));
        let (store, up) = (&mut self.store, &mut self.cfg.upload);
        card(ui, |ui| {
            let hint = t("Кнопка «Ссылка» в уведомлении загружает снимок и копирует ссылку.");
            row(ui, t("Куда загружать"), hint, |ui| {
                let hosts = [UploadHost::Off, UploadHost::Imgur, UploadHost::Custom];
                let items = [t("Выключено"), "Imgur", t("Свой сервер")];
                let now = hosts.iter().position(|h| *h == up.host).unwrap_or(0);
                if let Some(i) = segmented(ui, &items, now, 30.0) {
                    self.next_host = Some((hosts[i], ["off", "imgur", "custom"][i]));
                }
            });
            if up.host == UploadHost::Custom {
                let fields = [
                    (t("Адрес"), &mut up.url, "url"),
                    (t("Поле файла"), &mut up.field, "field"),
                    (t("Путь к ссылке в ответе"), &mut up.link_path, "link_path"),
                ];
                for (title, value, key) in fields {
                    divider(ui);
                    row(ui, title, "", |ui| {
                        let r = ui.add(
                            TextEdit::singleline(&mut *value)
                                .font(ui::mono(ui::TEXT_S))
                                .desired_width(280.0)
                                .margin(Margin::symmetric(12, 9)),
                        );
                        if r.lost_focus() {
                            store.set("upload", key, value.trim().to_string());
                        }
                    });
                }
            }
        });
        let host = self.cfg.upload.host;
        if host != UploadHost::Off {
            card(ui, |ui| self.secret_field(ui, host));
        }
    }

    fn secret_field(&mut self, ui: &mut egui::Ui, host: UploadHost) {
        let p = ui::pal(ui.ctx());
        if self.secret.0 != host {
            let stored = (self.hooks.get_secret)(host.secret()).is_some();
            self.secret = (host, stored, String::new());
        }
        let (hint, empty) = if host == UploadHost::Imgur {
            (
                t("Client-ID своего приложения Imgur: api.imgur.com/oauth2/addclient"),
                "Client-ID",
            )
        } else {
            (
                t("Токен сервера уходит в заголовке Authorization: Bearer. Можно не задавать."),
                t("Токен"),
            )
        };
        ui.label(RichText::new(hint).size(ui::TEXT_S).color(p.muted));
        ui.horizontal(|ui| {
            let r = ui.add(
                TextEdit::singleline(&mut self.secret.2)
                    .font(ui::mono(ui::TEXT_S))
                    .password(true)
                    .hint_text(if self.secret.1 {
                        "••••••••"
                    } else {
                        empty
                    })
                    .desired_width(ui.available_width() - 150.0)
                    .margin(Margin::symmetric(12, 9)),
            );
            if r.lost_focus() && !self.secret.2.trim().is_empty() {
                match (self.hooks.set_secret)(host.secret(), self.secret.2.trim()) {
                    Ok(()) => {
                        self.secret = (host, true, String::new());
                        self.store.error.clear();
                    }
                    Err(e) => self.store.error = e,
                }
            }
            if self.secret.1 && ui::tone(ui, t("Удалить ключ"), None, ui::BTN_S).clicked()
            {
                match (self.hooks.set_secret)(host.secret(), "") {
                    Ok(()) => self.secret.1 = false,
                    Err(e) => self.store.error = e,
                }
            }
        });
    }

    fn about(&mut self, ui: &mut egui::Ui) {
        let p = ui::pal(ui.ctx());
        ui.vertical_centered(|ui| {
            ui.add_space(24.0);
            ui::draw_logo(ui, 88.0);
            ui.label(RichText::new("Snapling").font(ui::semi(ui::TEXT_XL)));
            let version = tf("Версия {0} · MIT", &[("0", &snapling_core::VERSION)]);
            ui.label(RichText::new(version).size(ui::TEXT_S).color(p.muted));
            ui.add_space(4.0);
            ui.set_max_width(440.0);
            ui.label(
                RichText::new(t(
                    "Основано на идеях и коде EiSen (MIT, © 2026 Tran Trong Thuc). \
                     Шрифты Inter и JetBrains Mono — OFL. Иконки Phosphor — MIT.",
                ))
                .size(ui::TEXT_S)
                .color(p.soft),
            );
            ui.add_space(4.0);
            if ui::tone(ui, t("Открыть лог"), None, 38.0).clicked() {
                (self.hooks.open)(&self.hooks.log);
            }
            ui.add_space(8.0);
            ui.label(
                RichText::new(t(
                    "Нравится Snapling? Поставь звёздочку на GitHub, это очень помогает.",
                ))
                .color(p.soft),
            );
            ui.horizontal(|ui| {
                let width = 200.0;
                ui.add_space((ui.available_width() - width * 2.0 - 8.0).max(0.0) / 2.0);
                if ui::primary(ui, t("Звёздочка на GitHub"), Some(width), 38.0).clicked()
                {
                    (self.hooks.open)(Path::new(REPO));
                }
                if ui::tone(ui, t("Поделиться с другом"), Some(width), 38.0).clicked()
                {
                    let text = tf(
                        "Попробуй Snapling, скриншоты с текстом и переводом: {0}",
                        &[("0", &REPO)],
                    );
                    ui.ctx().copy_text(text);
                    self.update_text = t("Ссылка скопирована, отправь её другу").into();
                }
            });
            ui.add_space(8.0);
            ui.label(RichText::new(t("Обновления")).size(ui::TEXT_XS).color(p.muted));
            ui.scope(|ui| {
                ui.set_max_width(420.0);
                Self::flag(
                    ui,
                    &mut self.store,
                    t("Проверять обновления автоматически"),
                    t("Запрос к GitHub, больше ничего не отправляется"),
                    &mut self.cfg.ui.check_updates,
                    ("ui", "check_updates"),
                );
            });
            #[cfg(windows)]
            if self.hooks.can_update {
                let on = self.cfg.ui.check_updates;
                ui.add_enabled_ui(on, |ui| self.update_mode(ui));
            }
            #[cfg(target_os = "linux")]
            ui.add_enabled_ui(self.cfg.ui.check_updates && self.hooks.can_update, |ui| {
                Self::flag(ui, &mut self.store,
                    t("Автоматически устанавливать при запуске"),
                    t("Только пользовательская установка; открытые редакторы и запись блокируют обновление"),
                    &mut self.cfg.ui.auto_update, ("ui", "auto_update"));
            });
            #[cfg(target_os = "linux")]
            if !self.hooks.can_update {
                ui.label(t("Эта установка обновляется через пакетный менеджер или исходный способ установки."));
            }
            let busy = self.update.is_some();
            let label = if busy {
                t("Проверяю…")
            } else {
                t("Проверить обновления")
            };
            if ui
                .add_enabled_ui(!busy, |ui| ui::tone(ui, label, None, 38.0))
                .inner
                .clicked()
            {
                self.check_update();
            }
            if !self.update_text.is_empty() {
                ui.label(RichText::new(&self.update_text).size(ui::TEXT_S).color(p.muted));
            }
            if self.hooks.can_update
                && let Some(setup) = self.update_setup.clone()
                && self.installing.is_none()
                && ui::primary(ui, t("Скачать и установить"), None, 38.0).clicked()
            {
                self.install_update(setup);
            }
            if self.installing.is_some() {
                ui::centered_download(ui, &self.installed, 280.0);
                if ui::tone(ui, t("Отменить загрузку"), None, 32.0).clicked() {
                    self.installed.cancel();
                }
            }
            if let Some(page) = &self.update_page
                && ui::tone(ui, t("Открыть страницу выпуска"), None, 38.0).clicked()
            {
                (self.hooks.open)(Path::new(page));
            }
        });
        caption(ui, t("Файл настроек"));
        self.settings_file(ui);
    }

    /// What to do with a version that was found.
    #[cfg(windows)]
    fn update_mode(&mut self, ui: &mut egui::Ui) {
        use snapling_core::config::UpdateMode as Mode;
        let modes = [
            (Mode::Notify, "notify", t("Только сообщать")),
            (Mode::Download, "download", t("Скачивать заранее")),
            (Mode::Auto, "auto", t("Ставить самому")),
        ];
        let now = modes.iter().position(|m| m.0 == self.cfg.ui.update_mode);
        let names = modes.map(|m| m.2);
        ui.set_max_width(420.0);
        if let Some(i) = segmented(ui, &names, now.unwrap_or(1), 32.0) {
            self.cfg.ui.update_mode = modes[i].0;
            self.store.set("ui", "update_mode", modes[i].1);
        }
        let hint = match self.cfg.ui.update_mode {
            Mode::Notify => t("Всплывашка с новостями в углу, скачивание по кнопке."),
            Mode::Download => {
                t("Файл качается в фоне, всплывашка в углу сразу предлагает перезапуск.")
            }
            Mode::Auto => t("Когда компьютер простаивает 10 минут и окна Snapling закрыты."),
        };
        let muted = ui::pal(ui.ctx()).muted;
        ui::wrapped(ui, RichText::new(hint).size(ui::TEXT_XS).color(muted));
        ui.add_space(8.0);
    }

    fn poll_jobs(&mut self) {
        if let Some(reply) = self.update.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.update = None;
            self.update_text = match reply {
                Ok(Some(r)) if snapling_translate::is_newer(&r.tag, snapling_core::VERSION) => {
                    let portable =
                        std::env::current_exe().is_ok_and(|e| crate::portable_dir(&e).is_some());
                    let r = if portable { r.for_portable() } else { r };
                    #[cfg(windows)]
                    {
                        self.update_found = Some(r.clone());
                    }
                    self.update_page = r
                        .page
                        .starts_with("https://github.com/MeowKusTrue/Snapling/releases/")
                        .then_some(r.page);
                    self.update_setup = if cfg!(target_os = "linux") {
                        r.linux
                    } else {
                        r.setup
                    };
                    tf("Есть версия {0}", &[("0", &r.tag)])
                }
                Ok(Some(_)) => t("Установлена последняя версия").into(),
                Ok(None) => t("Выпусков пока нет").into(),
                Err(e) => e,
            };
        }
        if let Some(done) = self.installing.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.installing = None;
            self.update_text = match done {
                Ok(()) => String::new(),
                Err(e) => tf("Не получилось: {e}", &[("e", &e)]),
            };
        }
        if let Some(done) = self.fetching.as_ref().and_then(|f| f.1.try_recv().ok()) {
            self.fetching = None;
            if let Err(e) = done {
                self.store.error = e;
            }
        }
    }

    fn start_fetch(
        &mut self,
        ctx: &egui::Context,
        id: &str,
        files: usize,
        work: impl FnOnce(&Path, &Progress) -> Result<(), String> + Send + 'static,
    ) {
        let (tx, rx) = channel();
        let models = self.hooks.models.clone();
        let ctx = ctx.clone();
        self.fetched = Arc::default();
        self.fetched.plan(files);
        let progress = self.fetched.clone();
        std::thread::spawn(move || {
            let _ = tx.send(work(&models, &progress));
            ctx.request_repaint();
        });
        self.fetching = Some((id.to_string(), rx));
        self.store.error.clear();
    }

    /// Download or Remove of one row, by whether its files are there.
    fn model_button(&self, ui: &mut egui::Ui, id: &str, installed: bool) -> Option<bool> {
        if self.fetching.as_ref().is_some_and(|f| f.0 == id) {
            ui.vertical(|ui| {
                ui.set_width(250.0);
                ui::download_bar(ui, &self.fetched);
            });
            return None;
        }
        let label = if installed {
            t("Удалить")
        } else {
            t("Скачать")
        };
        let free = self.fetching.is_none();
        let r = ui.add_enabled_ui(free, |ui| ui::tone(ui, label, None, 30.0));
        r.inner.clicked().then_some(installed)
    }

    fn key_field(&mut self, ui: &mut egui::Ui, service: Online) {
        let p = ui::pal(ui.ctx());
        if self.key.0 != service {
            self.key = (
                service,
                (self.hooks.get_key)(service).is_some(),
                String::new(),
            );
        }
        ui.label(
            RichText::new(crate::translate_ui::key_hint(service))
                .size(ui::TEXT_S)
                .color(p.muted),
        );
        ui.horizontal(|ui| {
            let r = ui.add(
                TextEdit::singleline(&mut self.key.2)
                    .font(ui::mono(ui::TEXT_S))
                    .password(true)
                    .hint_text(if self.key.1 {
                        "••••••••"
                    } else {
                        t("Ключ API")
                    })
                    .desired_width(ui.available_width() - 150.0)
                    .margin(Margin::symmetric(12, 9)),
            );
            if r.lost_focus() && !self.key.2.trim().is_empty() {
                match (self.hooks.set_key)(service, self.key.2.trim()) {
                    Ok(()) => {
                        self.key = (service, true, String::new());
                        self.store.error.clear();
                    }
                    Err(e) => self.store.error = e,
                }
            }
            if self.key.1 && ui::tone(ui, t("Удалить ключ"), None, ui::BTN_S).clicked() {
                match (self.hooks.set_key)(service, "") {
                    Ok(()) => self.key.1 = false,
                    Err(e) => self.store.error = e,
                }
            }
        });
        let stored = if cfg!(windows) {
            t("Ключ хранится в диспетчере учётных данных Windows, не попадает в логи и config.")
        } else {
            t("Ключ хранится в системном хранилище ключей, не попадает в логи и config.")
        };
        ui.label(RichText::new(stored).size(ui::TEXT_XS).color(p.muted));
    }

    fn model_action(
        &mut self,
        ctx: &egui::Context,
        root: &Path,
        action: Option<(Option<snapling_translate::Lang>, bool)>,
    ) {
        use snapling_translate::{DIRECTIONS, paddle};
        match action {
            Some((None, false)) => {
                let via = (self.hooks.get_proxies)();
                let files = paddle::FILES.len();
                self.start_fetch(ctx, paddle::FOLDER, files, move |models, progress| {
                    paddle::download(models, &via, progress)
                });
            }
            Some((None, true)) => {
                let _ = std::fs::remove_dir_all(root.join(paddle::FOLDER));
            }
            Some((Some(code), false)) => {
                let via = (self.hooks.get_proxies)();
                let of_code = |d: &&snapling_translate::Direction| d.from == code || d.to == code;
                let files =
                    DIRECTIONS.iter().filter(of_code).count() * snapling_translate::FILES.len();
                self.start_fetch(ctx, code, files, move |models, progress| {
                    DIRECTIONS
                        .iter()
                        .filter(|d| d.from == code || d.to == code)
                        .try_for_each(|d| snapling_translate::download(models, d, &via, progress))
                });
            }
            Some((Some(code), true)) => {
                for d in DIRECTIONS.iter().filter(|d| d.from == code || d.to == code) {
                    let _ = std::fs::remove_dir_all(root.join(d.model()));
                }
            }
            None => {}
        }
    }
}

impl eframe::App for Settings {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        ui::preview(&ctx);
        // A field saves its text when it loses the focus: it gets that frame before closing.
        if ctx.input(|i| i.viewport().close_requested())
            && let Some(id) = ctx.memory(|m| m.focused())
        {
            ctx.memory_mut(|m| m.surrender_focus(id));
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if !self.welcome {
            ui::remember_window(&ctx, "settings");
        }
        self.reread(&ctx);
        #[cfg(windows)]
        self.asked_page(&ctx);
        self.poll_recording(&ctx);
        self.poll_jobs();
        // egui drops focus and closes lists on Esc by itself; the window stays for that press.
        if self.recording.is_none()
            && !self.had_focus
            && !egui::Popup::is_any_open(&ctx)
            && ctx.input(|i| i.key_pressed(egui::Key::Escape))
        {
            let big = self.gallery.as_ref().is_some_and(History::is_big);
            if self.panel_open {
                self.close_panel();
            } else if !big {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        let p = ui::pal(&ctx);
        if self.welcome {
            ui::title_bar(ui, "Snapling");
            egui::CentralPanel::default()
                .frame(Frame::new().fill(p.main))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        Frame::new()
                            .inner_margin(Margin {
                                left: 28,
                                right: 28,
                                top: 12,
                                bottom: 24,
                            })
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.spacing_mut().item_spacing.y = 12.0;
                                self.welcome(ui);
                                if !self.store.error.is_empty() {
                                    let e = &self.store.error;
                                    ui.label(RichText::new(e).size(ui::TEXT_S).color(p.warn));
                                }
                            });
                    });
                });
            self.had_focus = ctx.memory(|m| m.focused().is_some());
            return;
        }
        ui::title_bar(ui, "Snapling");
        let (hooks, open, ctx2) = (self.hooks.gallery, self.hooks.open, self.ctx.clone());
        let active = !self.panel_open;
        let left = self.cfg.ui.panel_side == PanelSide::Left;
        if self.gallery.is_none() {
            self.gallery = Some(History::new(hooks(), open, ctx2.clone()));
            self.asked_file();
        }
        let gallery = self
            .gallery
            .get_or_insert_with(|| History::new(hooks(), open, ctx2));
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg))
            .show(ui, |ui| gallery.show(ui, active, left));
        match gallery.wish() {
            Some(Wish::Settings) => {
                self.tab = Tab::Capture;
                self.panel_open = true;
            }
            Some(Wish::Upload) => {
                self.tab = Tab::Privacy;
                self.panel_open = true;
            }
            Some(Wish::About) => {
                self.tab = Tab::About;
                self.panel_open = true;
            }
            None => {}
        }
        self.panel(&ctx);
        self.panel_open |= std::mem::take(&mut self.panel_opening);
        self.had_focus = ctx.memory(|m| m.focused().is_some());
    }
}

#[cfg(test)]
mod tests {
    use super::egui::{Event, Key, Modifiers};
    use super::egui_combo;

    fn press(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_level_falls_the_same_at_any_frame_rate() {
        let run = |fps: u32| (0..fps).fold(0.5, |v, _| super::fall(v, 0.0, 1.0 / fps as f32));
        assert!((run(20) - run(1000)).abs() < 1e-3);
        assert!(run(60) < 0.03, "gone in about a second");
        assert_eq!(super::fall(0.1, 0.4, 0.01), 0.4, "up at once");
    }

    #[test]
    fn window_keys_become_combos() {
        let none = Modifiers::NONE;
        assert_eq!(egui_combo(&[press(Key::F5, none)]).as_deref(), Some("F5"));
        assert_eq!(
            egui_combo(&[press(Key::PageUp, none)]).as_deref(),
            Some("PageUp")
        );
        assert_eq!(
            egui_combo(&[press(Key::ArrowLeft, none)]).as_deref(),
            Some("Left")
        );
        let ctrl_shift = Modifiers {
            ctrl: true,
            shift: true,
            ..none
        };
        assert_eq!(
            egui_combo(&[press(Key::K, ctrl_shift)]).as_deref(),
            Some("Ctrl+Shift+K")
        );
        assert_eq!(
            egui_combo(&[press(Key::Equals, none)]).as_deref(),
            Some("Equal")
        );
        assert_eq!(egui_combo(&[]), None);
    }

    /// Turns the page of an open window: `SNAP_PAGE=<gallery or a tab> cargo test -p snapling-app
    /// show_page_live -- --ignored` with `APPDATA` and `LOCALAPPDATA` of that copy.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn show_page_live() {
        let page = std::env::var("SNAP_PAGE").expect("SNAP_PAGE");
        let gallery = page == "gallery";
        assert!(super::show_page(
            gallery,
            (!gallery).then_some(page.as_str())
        ));
    }
}
