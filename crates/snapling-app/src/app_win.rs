use crate::app_dir;
use snapling_core::config::{
    Action, AppAudio, Config, Engine, Format, Record as RecordCfg, RecordFormat, ReplayCfg, Save,
    Scale, SoundCfg, Theme, TrayIcon, UploadHost,
};
use snapling_core::fmp4::{Fit, replay_fit};
use snapling_core::hotkey::{self, Hotkey};
use snapling_core::i18n::{t, tf};
use snapling_core::preset::Preset;
use snapling_core::selection::{Point, Rect};
use snapling_core::sound::{self, Sound};
use snapling_core::table;
use snapling_core::{annotate, history, mem, storage};
use snapling_scene::{LastKind, MemoryCard, MenuIcon, MenuRow, MenuThumb, ToastAction, ToastKind};
use snapling_win::overlay::Outcome;
use snapling_win::rec_ui::Ask;
use snapling_win::record::Recording;
use snapling_win::replay::{Replay, Results};
use snapling_win::replay_ui::BadgeAsk;
use snapling_win::toast::Work;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, SystemTime};
use tracing::{error, info, warn};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, MSG, PostQuitMessage, SetTimer, TranslateMessage, WM_HOTKEY,
    WM_TIMER,
};

const DEEPL_PROXY: &str = "DeepLProxy";

pub(crate) fn proxies() -> Vec<String> {
    snapling_win::secret::get(DEEPL_PROXY)
        .and_then(|s| snapling_translate::proxy_list(&s).ok())
        .unwrap_or_default()
}

fn set_proxies(list: &[String]) -> Result<Vec<String>, String> {
    let list = snapling_translate::normalize_proxies(list)?;
    if list.is_empty() {
        snapling_win::secret::delete(DEEPL_PROXY);
        return Ok(list);
    }
    snapling_win::secret::set(DEEPL_PROXY, &list.join("\n")).map(|()| list)
}

fn set_secret(name: &str, key: &str) -> Result<(), String> {
    if key.is_empty() {
        snapling_win::secret::delete(name);
        return Ok(());
    }
    snapling_win::secret::set(name, key)
}
const LOG_MAX_BYTES: u64 = 5 * 1024 * 1024;
const CONFIG_POLL_MS: u32 = 400;

/// Result of a long shot, from its thread.
type LongDone = (Result<Option<snapling_win::Image>, String>, String);
static LONG_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static LONG_SHOT: Mutex<Option<LongDone>> = Mutex::new(None);
/// What «Compress» or «GIF» made: the file, its size, whether it is a GIF, the second a GIF was
/// cut at, the size asked for.
struct Exported {
    /// What it was made of.
    src: PathBuf,
    path: PathBuf,
    bytes: u64,
    gif: bool,
    cut: Option<u32>,
    mb: u32,
    /// «Клип в буфер»: the result goes to the clipboard.
    share: bool,
    /// Sampled frames that show personal data.
    private: usize,
    /// First frame of the result, made off the UI thread.
    frame: Option<Frame>,
}

/// Of ~6 frames across the video, how many show personal data. 0 when the local OCR model is
/// not installed: it is never downloaded for this.
fn private_frames(src: &Path) -> usize {
    use snapling_translate::paddle as engine;
    const N: usize = 6;
    let models = models_dir();
    if !engine::installed(&models) {
        return 0;
    }
    let Ok(secs) = snapling_win::export::duration(src) else {
        return 0;
    };
    let Ok(mut preview) = snapling_win::export::Preview::open(src, 1920) else {
        return 0;
    };
    (0..N)
        .filter(|i| {
            let Ok((w, h, mut px)) = preview.frame(secs * (*i as f64 + 0.5) / N as f64) else {
                return false;
            };
            for p in px.as_chunks_mut::<4>().0 {
                p.swap(0, 2);
            }
            engine::recognize_boxes(&models, &px, w, h, &|| false)
                .is_ok_and(|l| !snapling_core::private::find(&l).is_empty())
        })
        .count()
}

fn is_mp4(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
}

/// Why an export failed, its source, and whether it was a GIF and for sharing.
type ExportFailed = (String, PathBuf, bool, bool);
static EXPORTS: Mutex<Vec<Result<Exported, ExportFailed>>> = Mutex::new(Vec::new());
static EXPORT_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Link of the last upload, from its thread; `true`: it was cancelled too late.
static UPLOADED: Mutex<Option<(Result<String, String>, bool)>> = Mutex::new(None);

thread_local! {
    /// Last confirmed region in screen coordinates, for "repeat region".
    static LAST_REGION: Cell<Option<Rect>> = const { Cell::new(None) };
    /// Validated save folder (created lazily on first save) and its settings; `None` = saving off.
    static SAVE: RefCell<Option<(PathBuf, Save)>> = const { RefCell::new(None) };
}

/// Tray windows: at most one of each.
#[derive(Default)]
struct Window {
    child: Option<std::process::Child>,
    /// A page the window did not take: it was just starting or closing.
    again: Option<(bool, Option<&'static str>, Instant)>,
}

impl Window {
    fn open(&mut self, flag: &str) {
        if let Some(c) = &mut self.child
            && matches!(c.try_wait(), Ok(None))
        {
            snapling_win::focus_app_window(Some(c.id()));
            return;
        }
        self.start(flag);
    }

    /// The gallery and the settings share one window: the open one changes its page.
    fn show(&mut self, gallery: bool, tab: Option<&'static str>) {
        self.again = None;
        if !self.turn(gallery, tab) {
            self.again = Some((gallery, tab, Instant::now()));
        }
    }

    fn retry(&mut self) {
        if let Some((gallery, tab, since)) = self.again
            && (self.turn(gallery, tab) || since.elapsed().as_secs() >= 5)
        {
            self.again = None;
        }
    }

    fn turn(&mut self, gallery: bool, tab: Option<&str>) -> bool {
        let shown = crate::settings::show_page(gallery, tab);
        let alive = |c: &mut std::process::Child| matches!(c.try_wait(), Ok(None));
        let own = self.child.as_mut().and_then(|c| alive(c).then(|| c.id()));
        // Without `own` it was left by a tray that has restarted since.
        if shown || own.is_some() {
            snapling_win::focus_app_window(own) && shown
        } else {
            self.start(if gallery { "--gallery" } else { "--settings" });
            true
        }
    }

    fn start(&mut self, flag: &str) {
        let started = std::env::current_exe()
            .and_then(|exe| std::process::Command::new(exe).arg(flag).spawn());
        match started {
            Ok(c) => self.child = Some(c),
            Err(e) => {
                error!("{flag}: {e}");
                snapling_win::warn(&tf("Не удалось открыть окно.\n{e}", &[("e", &e)]));
            }
        }
    }
}

/// Sound settings and pre-rendered WAVs; read from the saver thread too.
type Wavs = [&'static [u8]; 6];
static SOUND: Mutex<Option<(SoundCfg, Wavs)>> = Mutex::new(None);

thread_local! {
    /// `[capture] copy`: clipboard for hotkey captures (Enter in the overlay always copies).
    static COPY_ON_CAPTURE: Cell<bool> = const { Cell::new(true) };
    /// The language problem check ran at least once.
    static CHECKED_OCR: Cell<bool> = const { Cell::new(false) };
    static ASKED_SNIP: Cell<bool> = const { Cell::new(false) };
    /// PrtScn is ours in the settings, but the Snipping Tool takes it: a question to ask.
    static ASK_PRTSCN: Cell<bool> = const { Cell::new(false) };
    static ASK_WIN_SHIFT_S: Cell<bool> = const { Cell::new(false) };
    static HAS_PRTSCN: Cell<bool> = const { Cell::new(false) };
    static QUITTING: Cell<bool> = const { Cell::new(false) };
    /// `[capture] toast`.
    static TOAST: Cell<bool> = const { Cell::new(true) };
    /// `[capture] open_editor`.
    static EDITOR_ON_CAPTURE: Cell<bool> = const { Cell::new(false) };
    /// `[ocr] language`.
    static OCR_LANG: RefCell<String> = RefCell::new("auto".into());
    /// `[ocr] engine = "paddle"`.
    static OCR_PADDLE: Cell<bool> = const { Cell::new(false) };
    /// `[record]`.
    static RECORD: Cell<RecordCfg> = Cell::new(RecordCfg::default());
    /// Hotkey that starts and stops a recording, for «stop the recording first».
    static REC_KEY: RefCell<String> = const { RefCell::new(String::new()) };
    /// Area and app of a recording waiting for its countdown.
    static WAITING: RefCell<Option<(Rect, String, Instant)>> = const { RefCell::new(None) };
    /// The running recording and the app it started in.
    static RECORDING: RefCell<Option<(Recording, String)>> = const { RefCell::new(None) };
    /// The running screen replay.
    static REPLAY: RefCell<Option<Replay>> = const { RefCell::new(None) };
    /// Save results of the replay, kept across its restarts.
    static REPLAY_RESULTS: Results = Results::default();
    /// What the replay was started with; a change restarts it.
    static REPLAY_KEY: RefCell<Option<ReplayKey>> = const { RefCell::new(None) };
    /// End of the replay before: the next one waits for its memory.
    static STOPPING: Cell<Option<std::thread::JoinHandle<()>>> = const { Cell::new(None) };
    /// What the running replay got from the system.
    static REPLAY_FIT: Cell<Option<Fit>> = const { Cell::new(None) };
    /// What «Try again» of a failed shot repeats.
    static LAST_ACTION: Cell<Option<Action>> = const { Cell::new(None) };
    /// A card asked for the settings window, on this tab.
    static ASK_SETTINGS: Cell<Option<&'static str>> = const { Cell::new(None) };
    /// A card asked for the gallery on this file.
    static ASK_FILE: Cell<Option<PathBuf>> = const { Cell::new(None) };
    /// The replay runs because a game is in front, not because `[replay] enabled`.
    static GAME_ON: Cell<bool> = const { Cell::new(false) };
    /// When the game left the front; the replay stops 10 s later.
    static GAME_LEFT: Cell<Option<Instant>> = const { Cell::new(None) };
    /// The next saved replay goes to the clipboard.
    static SHARE_PATHS: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    /// The user switched the replay off in a game: no auto mode until the game is gone.
    static GAME_SNOOZE: Cell<bool> = const { Cell::new(false) };
    /// Monitor the auto replay records: the one the game was on.
    static GAME_MON: Cell<u32> = const { Cell::new(0) };
    /// Mark times: of the running recording and of the replay buffer.
    static MARKS_REC: RefCell<RecMarks> = RefCell::new(RecMarks::default());
    static MARKS_REPLAY: RefCell<Vec<Instant>> = const { RefCell::new(Vec::new()) };
    /// `[capture] delay`.
    static DELAY: Cell<u32> = const { Cell::new(3) };
    /// `[ocr] panel`.
    static OCR_PANEL: Cell<bool> = const { Cell::new(true) };
    static SHOT_CURSOR: Cell<bool> = const { Cell::new(false) };
    /// What the last warning listed: the same problems are not shown again on every reload.
    static REPORTED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static BUSY_KEYS: RefCell<Vec<(Action, Hotkey)>> = const { RefCell::new(Vec::new()) };
}

/// Marks of the running recording, in recording time (pauses do not count).
#[derive(Default)]
struct RecMarks {
    file: PathBuf,
    began: Option<Instant>,
    paused_at: Option<Instant>,
    paused: std::time::Duration,
    at: Vec<std::time::Duration>,
}

impl RecMarks {
    fn pause(&mut self, on: bool) {
        if on {
            self.paused_at = Some(Instant::now());
        } else if let Some(at) = self.paused_at.take() {
            self.paused += at.elapsed();
        }
    }
}

type ReplayKey = (
    bool,
    u8,
    bool,
    AppAudio,
    String,
    Scale,
    u32,
    (
        u32,
        u32,
        snapling_core::config::Encoder,
        String,
        String,
        bool,
    ),
    ReplayCfg,
    bool,
);

fn play(s: Sound) {
    let Some((cfg, wavs)) = SOUND.lock().ok().and_then(|g| g.clone()) else {
        return;
    };
    if !cfg.enabled || (cfg.mute_in_games && snapling_win::fullscreen_game()) {
        return;
    }
    let i = match s {
        Sound::Capture => 0,
        Sound::Copy => 1,
        Sound::Error => 2,
        Sound::ReplayOn => 3,
        Sound::ReplayOff => 4,
        Sound::ReplaySave => 5,
        Sound::Select => return,
    };
    snapling_win::play_wav(wavs[i]);
}

/// Grains of `[sound] select`, built by `apply_sound`.
static SELECT_WAVS: Mutex<Vec<&'static [u8]>> = Mutex::new(Vec::new());

fn stretch_sound(level: usize) {
    let muted = SOUND.lock().is_ok_and(|s| {
        s.as_ref()
            .is_some_and(|(c, _)| c.mute_in_games && snapling_win::fullscreen_game())
    });
    if muted {
        return;
    }
    if let Ok(wavs) = SELECT_WAVS.lock()
        && let Some(w) = wavs.get(level).or(wavs.last())
    {
        snapling_win::play_wav(w);
    }
}

/// Returns problems with the user's own files; those events fall back to the pack.
fn apply_sound(cfg: &SoundCfg) -> Vec<String> {
    let Ok(mut current) = SOUND.lock() else {
        return Vec::new();
    };
    let same = |c: &SoundCfg| {
        (
            c.volume,
            c.pack,
            &c.capture_file,
            &c.copy_file,
            &c.error_file,
        ) == (
            cfg.volume,
            cfg.pack,
            &cfg.capture_file,
            &cfg.copy_file,
            &cfg.error_file,
        )
    };
    let changed = current.as_ref().is_none_or(|(c, _)| !same(c));
    let grains_changed = current
        .as_ref()
        .is_none_or(|(c, _)| (c.select, c.volume) != (cfg.select, cfg.volume));
    if grains_changed && let Ok(mut grains) = SELECT_WAVS.lock() {
        // Same leak as the packs below: PlaySound may still be reading the old buffers.
        *grains = sound::select_wavs(cfg.select, cfg.volume)
            .unwrap_or_default()
            .into_iter()
            .map(|w| &*Box::leak(w.into_boxed_slice()))
            .collect();
    }
    let audible = cfg.enabled && cfg.select != snapling_core::config::SelectSound::Off;
    snapling_win::overlay::set_stretch(audible.then_some(stretch_sound as fn(usize)));
    let mut problems = Vec::new();
    let wavs = match current.take() {
        Some((_, w)) if !changed => w,
        // ponytail: leaks ~40 KB per volume change (PlaySound reads the buffer after returning);
        // free old buffers after PlaySound(NULL) if volume becomes a live slider.
        _ => [
            Sound::Capture,
            Sound::Copy,
            Sound::Error,
            Sound::ReplayOn,
            Sound::ReplayOff,
            Sound::ReplaySave,
        ]
        .map(|s| {
            let wav = sound::load(cfg, s).unwrap_or_else(|e| {
                problems.push(tf("Звук: {e}", &[("e", &e)]));
                sound::wav(cfg.pack, s, cfg.volume)
            });
            &*Box::leak(wav.into_boxed_slice())
        }),
    };
    *current = Some((cfg.clone(), wavs));
    problems
}

/// Of the tray and of every window: a panic there must leave a trace and a word too.
pub(crate) fn init_log() {
    let dir = app_dir("LOCALAPPDATA");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("snapling.log");
    let too_big = std::fs::metadata(&path).is_ok_and(|m| m.len() > LOG_MAX_BYTES);
    if too_big {
        let _ = std::fs::File::create(&path);
    }
    // Only ever appended to: several processes write here.
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path);
    if let Ok(file) = file {
        crate::crash::set_log(&file);
        tracing_subscriber::fmt()
            .with_writer(std::sync::Mutex::new(file))
            .init();
    }
    crate::crash::watch_exceptions();
    std::panic::set_hook(Box::new(|p| {
        let thread = std::thread::current();
        let trace = std::backtrace::Backtrace::force_capture();
        error!(
            "panic in thread {}: {p}\n{trace}",
            thread.name().unwrap_or("?")
        );
        // It ends the process: without a word the tray icon would just be gone.
        if cfg!(panic = "abort")
            && let Ok(exe) = std::env::current_exe()
        {
            let tray = std::env::args_os().len() == 1;
            let mode = if tray { "crash-tray" } else { "crash-window" };
            let _ = std::process::Command::new(exe)
                .args(["--oom", mode])
                .spawn();
        }
    }));
}

pub(crate) fn is_recording() -> bool {
    RECORDING.with(|r| r.borrow().is_some())
}

/// The newest shot or recording of the history whose file is still there.
fn last_made() -> Option<(history::Entry, LastKind)> {
    history::load(&history_file())
        .into_iter()
        .rev()
        .find_map(|e| {
            let p = Path::new(&e.path);
            let kind = LastKind::of(p).filter(|_| p.is_file())?;
            Some((e, kind))
        })
}

fn age(time: &str) -> String {
    let now = history::time_string(snapling_win::local_stamp());
    let minute = |s: &str| {
        let part = |r| s.get(r).and_then(|v: &str| v.parse::<i64>().ok());
        part(11..13).unwrap_or(0) * 60 + part(14..16).unwrap_or(0)
    };
    let m = history::days_ago(time, &now).unwrap_or(0) * 1440 + minute(&now) - minute(time);
    match m {
        ..1 => t("только что").to_string(),
        1..60 => tf("{n} мин назад", &[("n", &m)]),
        60..1440 => tf("{n} ч назад", &[("n", &(m / 60))]),
        _ => tf("{n} дн назад", &[("n", &(m / 1440))]),
    }
}

/// Path, mtime and picture of the last shot in the menu.
type LastThumb = Option<(
    PathBuf,
    Option<SystemTime>,
    Option<std::sync::Arc<MenuThumb>>,
)>;
static LAST_THUMB: Mutex<LastThumb> = Mutex::new(None);

/// The cached picture; a new one is made on a thread and shows with the next refresh.
fn menu_thumb(path: &Path) -> Option<std::sync::Arc<MenuThumb>> {
    let at = modified(path);
    let mut cache = LAST_THUMB.lock().ok()?;
    if let Some((p, m, thumb)) = cache.as_ref()
        && p == path
        && *m == at
    {
        return thumb.clone();
    }
    *cache = Some((path.to_path_buf(), at, None));
    let path = path.to_path_buf();
    std::thread::spawn(move || {
        let thumb = small_shot(&path).map(std::sync::Arc::new);
        if let Ok(mut cache) = LAST_THUMB.lock()
            && let Some(c) = cache.as_mut()
            && c.0 == path
        {
            c.2 = thumb;
        }
    });
    None
}

/// The middle of the picture at 128x80.
fn small_shot(path: &Path) -> Option<MenuThumb> {
    let (rgba, w, h) = if is_mp4(path) {
        let (w, h, mut px, _) = frame_of_width(path, 320)?;
        for p in px.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
        }
        (px, w, h)
    } else {
        storage::thumbnail(path, 320).ok()?
    };
    let (cw, ch) = (w.min(h * 8 / 5).max(1), h.min(w * 5 / 8).max(1));
    let (left, top) = ((w - cw) / 2, (h - ch) / 2);
    let mut cut = Vec::with_capacity((cw * ch * 4) as usize);
    for y in top..top + ch {
        let from = ((y * w + left) * 4) as usize;
        cut.extend_from_slice(&rgba[from..from + (cw * 4) as usize]);
    }
    let mut bgra = snapling_core::ocr::resize(&cut, cw, ch, 128, 80);
    for p in bgra.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
        let a = u16::from(p[3]);
        for c in &mut p[..3] {
            *c = (u16::from(*c) * a / 255) as u8;
        }
    }
    Some(MenuThumb {
        bgra,
        width: 128,
        height: 80,
    })
}

/// A click on the last shot or recording of the menu.
fn last_action(what: MenuIcon) {
    let Some((e, kind)) = last_made() else {
        return play(Sound::Error);
    };
    let path = Path::new(&e.path);
    let hooks = history_hooks();
    let done = match what {
        MenuIcon::LastPlay => {
            open_path(path);
            Ok(())
        }
        MenuIcon::LastCut => {
            open_video("--cut", Some(path.to_path_buf()));
            Ok(())
        }
        MenuIcon::LastFolder => {
            select_in_explorer(path);
            Ok(())
        }
        MenuIcon::LastCopy if kind == LastKind::Shot => {
            (hooks.copy_image)(path).map(|()| play(Sound::Copy))
        }
        // Areas set in the studio are not in the file until it is saved there.
        MenuIcon::LastCopy
            if kind == LastKind::Video
                && !snapling_core::track::load(path).is_ok_and(|a| a.is_empty()) =>
        {
            play(Sound::Error);
            notify_warn(t("Размытие ещё не в файле. Сохрани видео в студии"), "");
            open_video("--cut", Some(path.to_path_buf()));
            Ok(())
        }
        MenuIcon::LastCopy => snapling_win::copy_file(path).map(|()| play(Sound::Copy)),
        MenuIcon::LastEdit => (hooks.edit)(path, &e.app),
        MenuIcon::LastPin => (hooks.pin)(path),
        _ => load_image(path).map(|img| translate(&img)),
    };
    if let Err(err) = done {
        error!("last shot: {err}");
        play(Sound::Error);
        snapling_win::warn(&err);
    }
}

/// «5 минут», «45 с» or «1 мин 30 с».
fn replay_length(secs: u32) -> String {
    let (m, s) = (secs / 60, secs % 60);
    if m == 0 {
        return tf("{n} с", &[("n", &s)]);
    }
    if s != 0 {
        return tf("{m} мин {s} с", &[("m", &m), ("s", &s)]);
    }
    match (m % 10, m % 100) {
        (1, n) if n != 11 => tf("{n} минута", &[("n", &m)]),
        (2..=4, n) if !(12..=14).contains(&n) => tf("{n} минуты", &[("n", &m)]),
        _ => tf("{n} минут", &[("n", &m)]),
    }
}

fn menu_rows(cfg: &Config, recording: bool, open: bool) -> Vec<MenuRow> {
    let keys = |a: Action| cfg.hotkeys.combo(a).trim().replace("PrintScreen", "PrtScn");
    let item = |i, title: &str, k: String| MenuRow::Item(i, title.to_string(), k);
    let r = cfg.record;
    let opt = |c, s: &str, on| MenuRow::Opt(c, s.to_string(), on);
    let quality = [t("Низкое"), t("Среднее"), t("Высокое")][usize::from(r.quality.min(2))];
    if open {
        let mut rows = vec![
            item(MenuIcon::RecordOpts, t("Параметры записи"), "‹".to_string()),
            MenuRow::Line,
        ];
        rows.extend(
            Preset::ALL
                .iter()
                .zip(20u8..)
                .map(|(p, code)| opt(code, p.title(), p.matches(&r))),
        );
        rows.push(MenuRow::Line);
        rows.extend([
            opt(0, "GIF", r.format == RecordFormat::Gif),
            opt(1, "MP4", r.format == RecordFormat::Mp4),
            opt(2, "15 fps", r.fps == 15),
            opt(3, "30 fps", r.fps == 30),
        ]);
        // A GIF has at most 30.
        if r.format == RecordFormat::Mp4 {
            rows.push(opt(4, "60 fps", r.fps == 60));
        }
        rows.extend([
            opt(5, &format!("{}: {quality}", t("Качество")), false),
            opt(8, t("Системный звук"), r.system_audio),
            opt(9, t("Микрофон"), r.mic),
            opt(13, t("Моно-микрофон"), cfg.audio.mic_mono),
            opt(10, t("Все настройки записи…"), false),
        ]);
        return rows;
    }
    let replay = replay_running();
    let status = if recording {
        t("Идёт запись")
    } else if replay && GAME_ON.get() {
        t("Игровой режим")
    } else if replay {
        t("Повтор пишется")
    } else {
        ""
    };
    let mut rows = vec![MenuRow::Head(status.to_string(), recording)];
    if recording {
        rows.push(MARKS_REC.with_borrow(|m| {
            let secs = m.began.map_or(0, |b| {
                let end = m.paused_at.unwrap_or_else(Instant::now);
                end.saturating_duration_since(b)
                    .saturating_sub(m.paused)
                    .as_secs()
            });
            let time = match secs / 3600 {
                0 => format!("{:02}:{:02}", secs / 60, secs % 60),
                h => format!("{h}:{:02}:{:02}", secs / 60 % 60, secs % 60),
            };
            let bytes = std::fs::metadata(&m.file).map_or(0, |f| f.len());
            let size = if bytes == 0 {
                String::new()
            } else {
                file_size(bytes)
            };
            let pause = if m.paused_at.is_some() {
                t("Продолжить")
            } else {
                t("Пауза")
            };
            let names = [t("Остановить"), pause, t("Удалить")].map(str::to_string);
            MenuRow::Card(time, size, names)
        }));
    } else {
        if let Some((text, button)) = crate::update_win::menu_line() {
            rows.push(MenuRow::Update(text, button));
        }
        if let Some((e, kind)) = last_made() {
            rows.push(MenuRow::Last(
                t("Последний").to_string(),
                age(&e.time),
                menu_thumb(Path::new(&e.path)),
                kind,
            ));
        }
    }
    let tile = |i, title: &str, a: Action| (i, title.to_string(), keys(a));
    rows.push(MenuRow::Tiles(vec![
        tile(MenuIcon::Region, t("Область"), Action::CaptureRegion),
        tile(MenuIcon::Window, t("Окно"), Action::CaptureWindow),
        tile(MenuIcon::Screen, t("Экран"), Action::CaptureScreen),
    ]));
    if !recording {
        let gif = r.format == RecordFormat::Gif;
        rows.extend([
            MenuRow::Delay(t("С задержкой").to_string(), cfg.capture.delay),
            item(
                MenuIcon::Repeat,
                t("Та же область"),
                keys(Action::RepeatRegion),
            ),
            item(
                MenuIcon::Scroll,
                t("Длинный снимок"),
                keys(Action::LongShot),
            ),
            MenuRow::Line,
            MenuRow::Format(t("Запись области").to_string(), gif),
            MenuRow::More(
                MenuIcon::RecordScreen,
                t("Запись экрана").to_string(),
                keys(Action::RecordScreen),
            ),
            MenuRow::Chips(
                [
                    (t("Звук").to_string(), r.system_audio),
                    (t("Микр.").to_string(), r.mic),
                    (t("Камера").to_string(), r.webcam),
                ],
                gif,
            ),
        ]);
    }
    let secs = cfg.replay.seconds;
    let length = replay_length(secs);
    rows.push(MenuRow::Line);
    rows.push(MenuRow::Switch(
        MenuIcon::Replay,
        tf("Повтор, {t}", &[("t", &length)]),
        replay,
    ));
    if replay {
        let save = if secs == 60 {
            t("Сохранить последнюю минуту").to_string()
        } else {
            tf("Сохранить последние {t}", &[("t", &length)])
        };
        rows.push(MenuRow::Button(MenuIcon::SaveReplay, save));
    }
    let foot = |i, title: &str| (i, title.to_string());
    rows.extend([
        MenuRow::Line,
        item(
            MenuIcon::Text,
            t("Скопировать текст"),
            keys(Action::RecognizeText),
        ),
        item(
            MenuIcon::Translate,
            t("Перевести"),
            keys(Action::TranslateText),
        ),
        MenuRow::Line,
        MenuRow::Foot(vec![
            foot(MenuIcon::History, t("Галерея")),
            foot(MenuIcon::Folder, t("Папка")),
            foot(MenuIcon::Settings, t("Настройки")),
            foot(MenuIcon::Quit, t("Выход")),
        ]),
    ]);
    rows
}

fn file_size(bytes: u64) -> String {
    let mb = bytes as f64 / 1e6;
    let mb = if mb < 10.0 {
        format!("{mb:.1}")
    } else {
        format!("{mb:.0}")
    };
    tf("{0} МБ", &[("0", &mb)])
}

/// «0:42 · 4.2 МБ».
fn clip_facts(file: &Path, secs: u32) -> String {
    let bytes = std::fs::metadata(file).map_or(0, |m| m.len());
    format!("{}:{:02} · {}", secs / 60, secs % 60, file_size(bytes))
}

/// Writes one option of the tray's recording group; `cfg` follows at once.
fn set_record_option(cfg: &mut Config, code: u8) {
    let path = crate::ui::config_path();
    let r = cfg.record;
    let res = match code {
        // A GIF has at most 30 fps here.
        0 if r.fps > 30 => Config::update_many(
            &path,
            "record",
            &[("format", "gif".into()), ("fps", 30i64.into())],
        ),
        0 => Config::update(&path, "record", "format", "gif"),
        1 => Config::update(&path, "record", "format", "mp4"),
        2 => Config::update(&path, "record", "fps", 15i64),
        3 => Config::update(&path, "record", "fps", 30i64),
        4 => Config::update(&path, "record", "fps", 60i64),
        5 => Config::update(
            &path,
            "record",
            "quality",
            i64::from((r.quality.min(2) + 1) % 3),
        ),
        8 => Config::update(&path, "record", "system_audio", !r.system_audio),
        9 => Config::update(&path, "record", "mic", !r.mic),
        13 => Config::update(&path, "audio", "mic_mono", !cfg.audio.mic_mono),
        14 => Config::update(&path, "record", "webcam", !r.webcam),
        20..=23 => Config::update_many(
            &path,
            "record",
            &Preset::ALL[usize::from(code - 20)].pairs(r),
        ),
        _ => return,
    };
    match res {
        Ok(()) => {
            if let Ok(new) = Config::load_or_create(&path) {
                cfg.record = new.record;
                cfg.audio = new.audio;
                snapling_win::audio::set_mic_mono(cfg.audio.mic_mono);
                RECORD.set(cfg.record);
            }
        }
        Err(e) => warn!("config: {e}"),
    }
}

fn menu_light(cfg: &Config) -> bool {
    match cfg.ui.theme {
        Theme::Light => true,
        Theme::Dark | Theme::Black => false,
        Theme::System => snapling_win::taskbar_is_light(),
    }
}

/// White mark for a dark panel, near-black for a light one, like the brand mark.
fn tray_white(mode: TrayIcon) -> bool {
    match mode {
        TrayIcon::Auto => !snapling_win::taskbar_is_light(),
        TrayIcon::White => true,
        TrayIcon::Black => false,
    }
}

/// `update`: a version waits, an orange dot; the red one of the replay goes first.
fn tray_icon(white: bool, dot: bool, update: bool) -> Icon {
    const N: u32 = 32;
    let frame = if white { [0xFF; 3] } else { [0x1A; 3] };
    let mut rgba = crate::icon::frame_spark(N, frame, [0xFF, 0x8A, 0x1F]);
    if dot || update {
        let c = if dot {
            [0xE5, 0x39, 0x35, 0xFF]
        } else {
            [0xFF, 0x8A, 0x1F, 0xFF]
        };
        for y in 0..N {
            for x in 0..N {
                let (dx, dy) = (x as i32 - 24, y as i32 - 24);
                if dx * dx + dy * dy <= 49 {
                    let at = ((y * N + x) * 4) as usize;
                    rgba[at..at + 4].copy_from_slice(&c);
                }
            }
        }
    }
    Icon::from_rgba(rgba, N, N).expect("valid icon")
}

/// Whether the image is on the clipboard now.
fn copy(img: &snapling_win::Image, t0: Instant) -> bool {
    match snapling_win::copy_image(img) {
        Ok(()) => {
            info!(
                "copied {}x{} in {} ms",
                img.width,
                img.height,
                t0.elapsed().as_millis()
            );
            true
        }
        Err(e) => {
            error!("clipboard: {e}");
            play(Sound::Error);
            false
        }
    }
}

fn history_file() -> PathBuf {
    app_dir("LOCALAPPDATA").join("history.jsonl")
}

/// Where a shot was written, once the worker is done; the notification reads it on a click.
type Saved = std::sync::Arc<std::sync::Mutex<Option<PathBuf>>>;

/// Encodes and writes on a worker thread so PNG of a 4K screen never blocks the UI.
fn save_async(img: snapling_win::Image, app: String, kind: &'static str, slot: Saved) {
    let Some((dir, cfg)) = SAVE.with(|s| s.borrow().clone()) else {
        warn!("save skipped: no valid folder");
        let e = t("Сохранение отключено — проверь папку в настройках.").to_string();
        let shot = Unsaved {
            img,
            app,
            kind,
            slot,
            e,
        };
        UNSAVED.lock().unwrap_or_else(|e| e.into_inner()).push(shot);
        return snapling_win::record::wake(snapling_win::record::this_thread());
    };
    let stamp = snapling_win::local_stamp();
    let tray = snapling_win::record::this_thread();
    wait_on_exit(std::thread::spawn(move || {
        let t0 = Instant::now();
        let name = storage::render_name(&cfg.name, stamp, &app);
        let saved = storage::prepare_dir(&dir).and_then(|d| {
            storage::save_bgra(
                &img.bgra,
                img.width,
                img.height,
                &d,
                &name,
                cfg.format,
                cfg.jpeg_quality,
            )
        });
        match saved {
            Ok(path) => {
                if let Ok(mut slot) = slot.lock() {
                    *slot = Some(path.clone());
                }
                info!(
                    "saved {} in {} ms",
                    path.display(),
                    t0.elapsed().as_millis()
                );
                let entry = history::Entry::new(
                    history::time_string(stamp),
                    &path.to_string_lossy(),
                    (img.width, img.height),
                    &app,
                    kind,
                    "",
                );
                if let Err(e) = history::append(&history_file(), &entry) {
                    warn!("history: {e}");
                }
                SAVE_WORKS.store(true, Ordering::Relaxed);
                snapling_win::record::wake(tray);
            }
            Err(e) => {
                error!("save: {e}");
                let shot = Unsaved {
                    img,
                    app,
                    kind,
                    slot,
                    e,
                };
                UNSAVED.lock().unwrap_or_else(|e| e.into_inner()).push(shot);
                snapling_win::record::wake(tray);
            }
        }
    }));
}

/// A shot whose file could not be written.
struct Unsaved {
    img: snapling_win::Image,
    app: String,
    kind: &'static str,
    slot: Saved,
    e: String,
}

static UNSAVED: Mutex<Vec<Unsaved>> = Mutex::new(Vec::new());

thread_local! {
    /// Kept until they are on the disk: another card may take the place of theirs.
    static UNSAVED_HELD: RefCell<Vec<Unsaved>> = const { RefCell::new(Vec::new()) };
}
thread_local! {
    /// The shots now on their way are old ones: they leave the clipboard alone.
    static SAVING_AGAIN: Cell<bool> = const { Cell::new(false) };
}
/// The disk takes files again.
static SAVE_WORKS: AtomicBool = AtomicBool::new(false);
const UNSAVED_MAX: usize = 5;

fn save_again() {
    let held = UNSAVED_HELD.take();
    SAVING_AGAIN.set(!held.is_empty());
    for s in held {
        save_async(s.img, s.app, s.kind, s.slot);
    }
}

/// The shots that did not get to the disk: the last on the clipboard, all on a card that tries
/// again; the next shot that gets there takes them along.
fn poll_unsaved() {
    if SAVE_WORKS.swap(false, Ordering::Relaxed) {
        save_again();
    }
    let failed = std::mem::take(&mut *UNSAVED.lock().unwrap_or_else(|e| e.into_inner()));
    let Some(last) = failed.last() else { return };
    play(Sound::Error);
    let again = SAVING_AGAIN.replace(false);
    let title = if !again && copy(&last.img, Instant::now()) {
        t("Снимок не сохранился, но он в буфере")
    } else {
        t("Снимок не сохранился")
    };
    let sub = plain_error(&last.e);
    let shown = thumb(snapling_win::Image {
        bgra: last.img.bgra.clone(),
        ..last.img
    });
    UNSAVED_HELD.with_borrow_mut(|held| {
        held.extend(failed);
        let extra = held.len().saturating_sub(UNSAVED_MAX);
        if extra > 0 {
            warn!("{extra} unsaved shots dropped");
            held.drain(..extra);
        }
    });
    snapling_win::toast::show(
        Some(shown),
        ToastKind::Error { retry: true },
        title.to_string(),
        sub,
        Box::new(|action, _| match action {
            ToastAction::Retry => save_again(),
            ToastAction::Log => open_path(&app_dir("LOCALAPPDATA").join("snapling.log")),
            _ => {}
        }),
    );
}

/// Shutter sound, copy (if enabled or `force_copy`), then save when `auto_save` is on.
fn deliver(
    img: snapling_win::Image,
    t0: Instant,
    app: String,
    kind: &'static str,
    force_copy: bool,
) {
    play(Sound::Capture);
    let wanted = force_copy || COPY_ON_CAPTURE.get();
    let copied = wanted && copy(&img, t0);
    let auto_save = SAVE.with(|s| s.borrow().as_ref().is_some_and(|(_, c)| c.auto_save));
    let saved = Saved::default();
    // Nowhere else to be found: the card comes whatever the settings say.
    let lost = wanted && !copied && !auto_save && !EDITOR_ON_CAPTURE.get();
    if lost || TOAST.get() && !EDITOR_ON_CAPTURE.get() && !snapling_win::fullscreen_game() {
        let saved = auto_save.then(|| saved.clone());
        if wanted && !copied {
            let shot = snapling_win::Image {
                bgra: img.bgra.clone(),
                ..img
            };
            not_copied(shot, app.clone(), saved);
        } else {
            notify(&img, &app, copied, saved, None, None);
        }
    }
    match (auto_save, EDITOR_ON_CAPTURE.get()) {
        (true, true) => {
            let copy = snapling_win::Image {
                bgra: img.bgra.clone(),
                ..img
            };
            save_async(copy, app.clone(), kind, saved);
            open_editor(img, app);
        }
        (true, false) => save_async(img, app, kind, saved),
        (false, true) => open_editor(img, app),
        (false, false) => {}
    }
}

/// The clipboard was busy: the card keeps the shot until it gets there or is closed.
fn not_copied(img: snapling_win::Image, app: String, saved: Option<Saved>) {
    snapling_win::toast::show(
        Some(img),
        ToastKind::NotCopied,
        t("Не скопировалось").to_string(),
        t("Буфер занят другой программой").to_string(),
        Box::new(move |action, img| {
            let Some(img) = img.filter(|_| action == ToastAction::Retry) else {
                return;
            };
            if copy(&img, Instant::now()) {
                play(Sound::Copy);
                notify(&img, &app, true, saved, None, None);
            } else {
                not_copied(img, app, saved);
            }
        }),
    );
}

/// Notification with the shot; its buttons get the image, so nothing stays behind after it.
/// `saved`: the file the shot is being written to; `note`: title and line of what went wrong with
/// a recording; `video`: seconds of a recorded MP4.
fn notify(
    img: &snapling_win::Image,
    app: &str,
    copied: bool,
    saved: Option<Saved>,
    note: Option<(&str, String)>,
    video: Option<u32>,
) {
    let shot = snapling_win::Image {
        bgra: img.bgra.clone(),
        ..*img
    };
    let noted = note.is_some();
    let title = if let Some((title, _)) = &note {
        *title
    } else if video.is_some() && copied {
        t("Клип в буфере")
    } else if video.is_some() {
        t("Запись сохранена")
    } else if copied {
        t("Снимок скопирован")
    } else {
        t("Снимок готов")
    };
    let sub = match &note {
        Some((_, sub)) => sub.clone(),
        None if app.is_empty() => format!("{} × {}", img.width, img.height),
        None => format!("{app} · {} × {}", img.width, img.height),
    };
    let app = app.to_string();
    let file = saved.is_some();
    let path = move || saved.as_ref().and_then(|s| s.lock().ok()?.clone());
    let source = path.clone();
    let (kind, sub) = match (video, path()) {
        (Some(secs), Some(p)) => {
            let kind = video_kind(&p, copied && !noted, Some(secs), noted);
            (kind, if noted { sub } else { file_name(&p) })
        }
        _ => (ToastKind::Shot { file }, sub),
    };
    snapling_win::toast::show(
        Some(shot),
        kind,
        title.to_string(),
        sub,
        Box::new(move |action, img| match action {
            ToastAction::Compress => open_video("--shrink", path()),
            ToastAction::Gif => export_video(path(), true, false, img.map(thumb)),
            ToastAction::Cut => open_video("--cut", path()),
            ToastAction::Open => ASK_FILE.set(path()),
            ToastAction::Editor => {
                if let Some(img) = img {
                    open_editor(img, app);
                }
            }
            ToastAction::Text => {
                if let Some(img) = img {
                    recognize(img);
                }
            }
            ToastAction::Translate => {
                if let Some(img) = img {
                    translate(&img);
                }
            }
            ToastAction::Pin => {
                if let Some(Err(e)) = img.map(snapling_win::pin::show) {
                    error!("pin: {e}");
                    play(Sound::Error);
                }
            }
            ToastAction::Link => {
                if let Some(img) = img {
                    share_link(img);
                }
            }
            ToastAction::Folder => match path() {
                Some(p) => select_in_explorer(&p),
                None => open_shots_folder(),
            },
            ToastAction::CopyPath => match path() {
                Some(p) => copy_path(&p),
                None => snapling_win::warn(t("Файл ещё не сохранён.")),
            },
            _ => {}
        }),
    );
    snapling_win::toast::draggable(Box::new(move |img| source().or_else(|| drag_copy(img?))));
}

/// A shot that is saved nowhere, as a file to drag out; the folder is emptied at the next start.
fn drag_copy(img: &snapling_win::Image) -> Option<PathBuf> {
    let now = history::time_string(snapling_win::local_stamp()).replace(':', "-");
    let dir = edit_dir();
    let name = PathBuf::from(format!("Snapling {now}"));
    std::fs::create_dir_all(&dir)
        .map_err(|e| e.to_string())
        .and_then(|()| {
            storage::save_bgra(
                &img.bgra,
                img.width,
                img.height,
                &dir,
                &name,
                snapling_core::config::Format::Png,
                90,
            )
        })
        .inspect_err(|e| warn!("drag: {e}"))
        .ok()
}

/// Where an upload goes, without a path or a login.
fn upload_host(up: &snapling_core::config::Upload) -> String {
    if up.host == UploadHost::Imgur {
        return "imgur.com".into();
    }
    let rest = up.url.split_once("://").map_or(up.url.as_str(), |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    host.rsplit('@').next().unwrap_or("").to_string()
}

/// The first upload asks; `false`: the user said no.
fn upload_allowed(up: &snapling_core::config::Upload) -> bool {
    if up.asked {
        return true;
    }
    if !snapling_win::ask(&tf(
        "Загрузить снимок в интернет? Файл уйдёт на {h}. Ссылку сможет открыть любой, у кого она есть.",
        &[("h", &upload_host(up))],
    )) {
        return false;
    }
    if let Err(e) = Config::update(&crate::ui::config_path(), "upload", "asked", true) {
        warn!("config: {e}");
    }
    true
}

/// Encodes and uploads; `watch` gets the percent sent and stops it with `false`. Blocks.
fn send_shot(
    img: &snapling_win::Image,
    up: &snapling_core::config::Upload,
    watch: &mut dyn FnMut(u8) -> bool,
) -> Result<String, String> {
    let host = upload_host(up);
    let secret = snapling_win::secret::get(up.host.secret());
    let res = storage::encode_png(&img.bgra, img.width, img.height).and_then(|png| {
        snapling_translate::upload::upload(&png, up, secret.as_deref(), &proxies(), watch)
    });
    match &res {
        Ok(_) => info!("upload {host}: ok"),
        Err(e) => warn!("upload {host}: {e}"),
    }
    res
}

/// «Ссылка»: asks once, uploads on a worker thread; `poll_upload` shows the result.
fn share_link(img: snapling_win::Image) {
    let Ok(up) = Config::load_or_create(&crate::ui::config_path()).map(|c| c.upload) else {
        return play(Sound::Error);
    };
    if up.host == UploadHost::Off {
        notify_warn(t("Сначала выбери, куда загружать"), "");
        return ASK_SETTINGS.set(Some("Privacy"));
    }
    if !upload_allowed(&up) {
        return;
    }
    let cancel = std::sync::Arc::new(AtomicBool::new(false));
    let cancelled = cancel.clone();
    snapling_win::toast::progress_with(
        None,
        t("Загружаю…").to_string(),
        upload_host(&up),
        Box::new(move |action, _| {
            if action == ToastAction::Cancel {
                cancel.store(true, Ordering::Relaxed);
            }
        }),
        Work::Upload,
    );
    let thread = snapling_win::record::this_thread();
    std::thread::spawn(move || {
        let res = send_shot(&img, &up, &mut |pct| {
            // The percent is shared with the video export, whose card then is the one shown.
            if !EXPORT_BUSY.load(Ordering::Relaxed) {
                snapling_win::export::PROGRESS.store(pct, Ordering::Relaxed);
            }
            !cancelled.load(Ordering::Relaxed)
        });
        let late = cancelled.load(Ordering::Relaxed);
        if late && res.is_err() {
            return info!("upload cancelled");
        }
        *UPLOADED.lock().unwrap_or_else(|e| e.into_inner()) = Some((res, late));
        snapling_win::record::wake(thread);
    });
}

fn poll_upload() {
    let Some((res, late)) = UPLOADED.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return;
    };
    snapling_win::toast::progress_done(Work::Upload);
    // The shot is public although «Cancel» was pressed: say so, copy only on a press.
    if late && let Ok(url) = &res {
        play(Sound::Error);
        let url = url.clone();
        return snapling_win::toast::show(
            None,
            ToastKind::Uploaded,
            t("Уже загружено").to_string(),
            url.clone(),
            Box::new(move |action, _| {
                if action == ToastAction::Retry {
                    match snapling_win::copy_text(&url) {
                        Ok(()) => snapling_win::toast::pill(t("Ссылка скопирована").to_string()),
                        Err(e) => snapling_win::warn(&e),
                    }
                }
            }),
        );
    }
    match res.and_then(|url| snapling_win::copy_text(&url)) {
        Ok(()) => {
            play(Sound::Copy);
            snapling_win::toast::pill(t("Ссылка скопирована").to_string());
        }
        Err(e) => {
            play(Sound::Error);
            snapling_win::toast::show(
                None,
                ToastKind::Error { retry: false },
                t("Не удалось загрузить снимок").to_string(),
                e,
                Box::new(|action, _| {
                    if action == ToastAction::Log {
                        open_path(&app_dir("LOCALAPPDATA").join("snapling.log"));
                    }
                }),
            );
        }
    }
}

/// Path to the clipboard, said by a pill.
fn copy_path(p: &Path) {
    match snapling_win::copy_text(&p.to_string_lossy()) {
        Ok(()) => {
            play(Sound::Copy);
            snapling_win::toast::pill(t("Путь скопирован").to_string());
        }
        Err(e) => snapling_win::warn(&e),
    }
}

/// A small copy of a frame for a notification.
fn thumb(img: snapling_win::Image) -> snapling_win::Image {
    let w = img.width.min(256);
    let h = (u64::from(img.height) * u64::from(w) / u64::from(img.width.max(1))).max(1) as u32;
    if w == img.width {
        return img;
    }
    snapling_win::Image {
        bgra: snapling_core::ocr::resize(&img.bgra, img.width, img.height, w, h),
        width: w,
        height: h,
        ..img
    }
}

/// Card of a saved MP4: its size and length.
fn video_kind(file: &Path, clip: bool, secs: Option<u32>, warn: bool) -> ToastKind {
    ToastKind::Video {
        clip,
        bytes: std::fs::metadata(file).map_or(0, |m| m.len()),
        secs,
        more: false,
        warn,
    }
}

/// Explorer with the file selected.
pub(crate) fn select_in_explorer(path: &Path) {
    use std::os::windows::process::CommandExt;
    let arg = format!("/select,\"{}\"", path.display());
    let _ = std::process::Command::new("explorer").raw_arg(arg).spawn();
}

fn open_shots_folder() {
    let dir = SAVE.with(|s| s.borrow().as_ref().map(|(d, _)| d.clone()));
    match dir.map(|d| storage::prepare_dir(&d)) {
        Some(Ok(d)) => open_path(&d),
        Some(Err(e)) => snapling_win::warn(&e),
        None => snapling_win::warn(t("Сохранение отключено — проверь папку в настройках.")),
    }
}

/// OCR without a saved file still lands in the history: its text can be searched and copied.
fn remember_text(img: &snapling_win::Image, text: &str) {
    let entry = history::Entry::new(
        history::time_string(snapling_win::local_stamp()),
        "",
        (img.width, img.height),
        "",
        "ocr",
        text,
    );
    if let Err(e) = history::append(&history_file(), &entry) {
        warn!("history: {e}");
    }
}

fn edit_dir() -> PathBuf {
    app_dir("LOCALAPPDATA").join("edit")
}

pub(crate) fn models_dir() -> PathBuf {
    app_dir("LOCALAPPDATA").join("models")
}

fn read_text(img: &snapling_win::Image, lang: &str, paddle: bool) -> Result<String, String> {
    read_words(img, lang, paddle).map(|r| r.0)
}

/// Text of a shot and the places of its words. Missing PaddleOCR model → asks before downloading; refused → Windows OCR.
fn read_words(
    img: &snapling_win::Image,
    lang: &str,
    paddle: bool,
) -> Result<(String, Vec<table::Word>), String> {
    use snapling_translate::paddle as engine;
    let models = models_dir();
    let windows = || snapling_win::ocr::recognize(&img.bgra, img.width, img.height, lang);
    // Windows without its OCR language: PaddleOCR instead of an error.
    let paddle = paddle || snapling_win::ocr::language_problem(lang).is_some();
    if !paddle {
        return windows();
    }
    // The user asked for text: the model (~11 MB, once) comes without a question.
    if !engine::installed(&models) {
        info!("model download: {}", engine::FOLDER);
        let progress = snapling_translate::Progress::default();
        engine::download(&models, &proxies(), &progress)?;
    }
    engine::recognize(&models, &img.bgra, img.width, img.height)
}

/// The shot in a window of its own with the translation on it.
fn translate(img: &snapling_win::Image) {
    if let Err(e) = crate::photo_ui::spawn(&img.bgra, img.width, img.height) {
        error!("translate window: {e}");
        snapling_win::warn(&tf("Не удалось открыть окно перевода.\n{e}", &[("e", &e)]));
    }
}

/// The text window process; it deletes the files after reading. `table`: the same text as cells.
fn text_window(text: &str, mode: &str, table: Option<&str>) {
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let path = edit_dir().join(format!("{nanos}.txt"));
    let started = std::fs::create_dir_all(edit_dir())
        .and_then(|()| std::fs::write(&path, text))
        .and_then(|()| table.map_or(Ok(()), |t| std::fs::write(path.with_extension("tsv"), t)))
        .and_then(|()| std::env::current_exe())
        .and_then(|exe| std::process::Command::new(exe).arg(mode).arg(&path).spawn());
    if let Err(e) = started {
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("tsv"));
        error!("translate window: {e}");
        snapling_win::warn(&tf(
            "Не удалось открыть окно перевода.
{e}",
            &[("e", &e)],
        ));
    }
}

/// Clipboard and models folder for the translation window process.
pub fn text_hooks() -> crate::translate_ui::Hooks {
    let cfg = Config::load_or_create(&crate::ui::config_path()).unwrap_or_default();
    crate::translate_ui::Hooks {
        spelling: snapling_win::spelling::check,
        copy_text: snapling_win::copy_text,
        warn: snapling_win::warn_wait,
        models: models_dir(),
        online: cfg.translate.online,
        target: cfg.translate.target.clone(),
        engine: cfg.ocr.engine.name(),
        get_key: |s| snapling_win::secret::get(s.name()),
        set_key: |s, k| snapling_win::secret::set(s.name(), k),
        get_proxy: proxies,
    }
}

/// Hands the shot to a separate editor process through a raw file it deletes after reading.
fn open_editor(img: snapling_win::Image, app: String) {
    open_editor_with(img, app, Vec::new(), false);
}

fn open_editor_with(
    img: snapling_win::Image,
    app: String,
    elements: Vec<annotate::Element>,
    unsaved: bool,
) {
    std::thread::spawn(move || {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = edit_dir().join(format!("{nanos}.raw"));
        let started = std::fs::create_dir_all(edit_dir())
            .and_then(|()| annotate::write_elements(&path, &elements))
            .and_then(|()| annotate::write_raw(&path, &img.bgra, img.width, img.height, &app))
            .and_then(|()| std::env::current_exe())
            .and_then(|exe| {
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(
                        windows::Win32::UI::WindowsAndMessaging::ASFW_ANY,
                    );
                }
                let mut editor = std::process::Command::new(exe);
                editor.arg("--edit").arg(&path);
                if unsaved {
                    editor.env(crate::editor::UNSAVED_ENV, "1");
                }
                editor.spawn()
            });
        match started {
            Ok(_) => info!("editor: {}x{}", img.width, img.height),
            Err(e) => {
                let _ = std::fs::remove_file(&path);
                let _ = std::fs::remove_file(annotate::doc_path(&path));
                error!("editor: {e}");
                play(Sound::Error);
                snapling_win::warn(&tf("Не удалось открыть редактор.\n{e}", &[("e", &e)]));
            }
        }
    });
}

fn remember_edit(path: &Path, width: u32, height: u32, app: &str) {
    let entry = history::Entry::new(
        history::time_string(snapling_win::local_stamp()),
        &path.to_string_lossy(),
        (width, height),
        app,
        "edit",
        "",
    );
    let _ = history::append(&history_file(), &entry);
}

/// Clipboard and save folder for the editor process (reads config.toml itself).
pub fn editor_hooks() -> crate::editor::Hooks {
    crate::editor::Hooks {
        copy: |bgra, w, h| {
            snapling_win::copy_image(&snapling_win::Image {
                x: 0,
                y: 0,
                width: w,
                height: h,
                bgra: bgra.to_vec(),
            })
        },
        save: |bgra, w, h, app| {
            let cfg = Config::load_or_create(&crate::ui::config_path())?.save;
            let stamp = snapling_win::local_stamp();
            let dir = storage::prepare_dir(&save_dir(&cfg)?)?;
            let name = storage::render_name(&cfg.name, stamp, app);
            let path = storage::save_bgra(bgra, w, h, &dir, &name, cfg.format, cfg.jpeg_quality)?;
            remember_edit(&path, w, h, app);
            Ok(path)
        },
        save_as: |bgra, w, h, app| {
            let cfg = Config::load_or_create(&crate::ui::config_path())?.save;
            let name = storage::render_name(&cfg.name, snapling_win::local_stamp(), app);
            let name = name.file_name().unwrap_or_default().to_string_lossy();
            let Some(path) = snapling_win::save_file_dialog(&name) else {
                return Ok(None);
            };
            let ext = path.extension().unwrap_or_default().to_string_lossy();
            let format = match ext.to_lowercase().as_str() {
                "webp" => Format::Webp,
                "jpg" | "jpeg" => Format::Jpeg,
                _ => Format::Png,
            };
            storage::write_bgra(bgra, w, h, &path, format, cfg.jpeg_quality)?;
            remember_edit(&path, w, h, app);
            Ok(Some(path))
        },
        text: |bgra, width, height| {
            if let Ok(cfg) = Config::load_or_create(&crate::ui::config_path()) {
                OCR_LANG.with(|l| *l.borrow_mut() = cfg.ocr.language.trim().to_string());
                // The editor is its own process: nothing applied the config here.
                OCR_PADDLE.set(cfg.ocr.engine == Engine::Paddle);
            }
            translate(&snapling_win::Image {
                x: 0,
                y: 0,
                width,
                height,
                bgra: bgra.to_vec(),
            });
        },
        translate: |lines| {
            let target = Config::load_or_create(&crate::ui::config_path())
                .map(|c| c.translate.target)
                .unwrap_or_default();
            snapling_translate::translate_lines(&models_dir(), lines, &target, &|| false)
        },
        lines: |bgra, width, height| {
            use snapling_translate::paddle as engine;
            let models = models_dir();
            if !engine::installed(&models) {
                let progress = snapling_translate::Progress::default();
                engine::download(&models, &proxies(), &progress)?;
            }
            engine::recognize_boxes(&models, bgra, width, height, &|| false)
        },
        models: models_dir(),
        warn: snapling_win::warn_wait,
    }
}

pub(crate) fn open_path(path: &Path) {
    let _ = std::process::Command::new("explorer").arg(path).spawn();
}

/// `snapling --pin <file>`: a shot from the gallery pinned on its own.
pub fn run_pin(path: &Path) {
    let res = load_image(path).and_then(|mut img| {
        (img.x, img.y) = (120, 120);
        snapling_win::pin::run_alone(img)
    });
    if let Err(e) = res {
        snapling_win::warn(&e);
    }
}

/// Registry, folder dialog and key polling for the settings process.
pub fn settings_hooks() -> crate::settings::Hooks {
    crate::settings::Hooks {
        warn: snapling_win::warn_wait,
        autostart: snapling_win::autostart,
        set_autostart: snapling_win::set_autostart,
        pick_folder: snapling_win::pick_folder,
        record_keys: snapling_win::record_keys,
        recorded_combo: snapling_win::recorded_combo,
        hotkey_free: snapling_win::hotkey_free,
        autostart_blocked: snapling_win::autostart_blocked,
        snipping_owns: snapling_win::snipping_owns_printscreen,
        free_printscreen: snapling_win::free_printscreen,
        snip_trouble: snapling_win::snip::trouble,
        turn_snip: snapling_win::snip::turn,
        models: models_dir(),
        can_update: true,
        gallery: history_hooks,
        run_update: |setup| {
            if snapling_win::Busy::any() {
                return Err(t(
                    "Есть несохранённая работа или идёт запись. Закончите её и повторите",
                )
                .into());
            }
            run_update(setup, true).inspect_err(|_| {
                // The tray was closed for the installer.
                if let Ok(exe) = std::env::current_exe() {
                    let _ = std::process::Command::new(exe).spawn();
                }
            })
        },
        get_proxies: proxies,
        set_proxies,
        get_key: |s| snapling_win::secret::get(s.name()),
        set_key: |s, k| set_secret(s.name(), k),
        get_secret: snapling_win::secret::get,
        set_secret,
        reserved: hotkey::reserved_on_windows,
        open: open_path,
        log: app_dir("LOCALAPPDATA").join("snapling.log"),
        default_dir: || snapling_win::pictures_dir().map(|p| p.join("Snapling")),
        pick_wav: snapling_win::pick_wav,
        pick_toml: snapling_win::pick_toml,
        save_toml: snapling_win::save_toml,
        preview: |cfg, s| {
            // PlaySound reads the buffer after returning; the window lives seconds to minutes.
            snapling_win::play_wav(Box::leak(sound::load(cfg, s)?.into_boxed_slice()));
            Ok(())
        },
        audio_apps: snapling_win::audio::audio_apps,
        window_apps: snapling_win::hide::running_apps,
        webcams: snapling_win::webcam::cameras,
        audio_devices: snapling_win::audio::audio_devices,
        monitors: || {
            snapling_win::monitor_list()
                .into_iter()
                .map(|m| {
                    let (w, h) = (m.rect.right - m.rect.left, m.rect.bottom - m.rect.top);
                    let label = snapling_core::i18n::tf(
                        "{name} — {w}×{h}, {hz} Гц",
                        &[("name", &m.name), ("w", &w), ("h", &h), ("hz", &m.hz)],
                    );
                    crate::settings::MonitorOpt {
                        n: m.n,
                        label,
                        size: (w as u32, h as u32),
                        primary: m.primary,
                    }
                })
                .collect()
        },
    }
}

pub(crate) fn load_image(path: &Path) -> Result<snapling_win::Image, String> {
    let (bgra, width, height) = storage::load_bgra(path)?;
    Ok(snapling_win::Image {
        x: 0,
        y: 0,
        width,
        height,
        bgra,
    })
}

/// Clipboard, editor and folders for the history process.
pub fn history_hooks() -> crate::history_ui::Hooks {
    crate::history_ui::Hooks {
        file: history_file(),
        now: || history::time_string(snapling_win::local_stamp()),
        copy_image: |path| snapling_win::copy_image(&load_image(path)?),
        copy_text: snapling_win::copy_text,
        copy_file: snapling_win::copy_file,
        drag_file: Some(snapling_win::drag_file),
        edit: |path, app| {
            if let Some(saved) = snapling_core::project::current(path) {
                let exe = std::env::current_exe().map_err(|e| e.to_string())?;
                let started = std::process::Command::new(exe)
                    .arg("--edit")
                    .arg(saved)
                    .spawn();
                return started.map(|_| ()).map_err(|e| e.to_string());
            }
            open_editor(load_image(path)?, app.to_string());
            Ok(())
        },
        reveal: select_in_explorer,
        pin: |path| {
            let started = std::env::current_exe().and_then(|exe| {
                std::process::Command::new(exe)
                    .arg("--pin")
                    .arg(path)
                    .spawn()
            });
            started.map(|_| ()).map_err(|e| e.to_string())
        },
        recognize: |path| {
            let cfg = Config::load_or_create(&crate::ui::config_path())?;
            let paddle = cfg.ocr.engine == Engine::Paddle;
            read_text(&load_image(path)?, cfg.ocr.language.trim(), paddle)
        },
        link: Some(|path| {
            let up = Config::load_or_create(&crate::ui::config_path())?.upload;
            if up.host == UploadHost::Off {
                return Err(t("Загрузка выключена").into());
            }
            if !upload_allowed(&up) {
                return Ok(None);
            }
            send_shot(&load_image(path)?, &up, &mut |_| true).map(Some)
        }),
        link_on: || {
            Config::load_or_create(&crate::ui::config_path())
                .is_ok_and(|c| c.upload.host != UploadHost::Off)
        },
        export: Some(|src| {
            let _busy = snapling_win::Busy::mark();
            snapling_win::export::CANCEL.store(false, Ordering::Relaxed);
            let dst = storage::unique(src.with_extension("gif"));
            snapling_win::export::to_gif(src, &dst, share_mb()).map(|done| done.0)
        }),
        trash: snapling_win::to_recycle_bin,
        open_folder: || {
            let cfg = Config::load_or_create(&crate::ui::config_path());
            match cfg.and_then(|c| storage::prepare_dir(&save_dir(&c.save)?)) {
                Ok(d) => open_path(&d),
                Err(e) => snapling_win::warn(&e),
            }
        },
    }
}

/// `[record] share_mb` as the file has it now.
fn share_mb() -> u32 {
    let cfg = Config::load_or_create(&crate::ui::config_path()).unwrap_or_default();
    cfg.record.share_mb.max(1)
}

fn capture_failed(e: String) {
    error!("capture: {e}");
    play(Sound::Error);
    if let Some(why) = mem::details(&e) {
        // Taken now: the card stays while other actions come and go.
        let again = LAST_ACTION.get();
        return notify_memory(
            MemoryCard::Failed,
            t("Скриншот не сделан: не хватает памяти"),
            why,
            move || {
                if let Some(a) = again {
                    run_action(a);
                }
            },
        );
    }
    notify_error(t("Не удалось сделать снимок"), &e, false);
}

fn grab_screen() -> Result<snapling_win::Image, String> {
    let mut img = snapling_win::capture_virtual_screen(SHOT_CURSOR.get())?;
    let tonemap = RECORD.get().hdr_tonemap;
    let game = snapling_win::fullscreen_game();
    if tonemap && let Err(e) = snapling_win::dup::overlay_hdr_monitors(&mut img, game) {
        warn!("hdr capture: {e}");
    }
    if game && let Err(e) = snapling_win::dup::overlay_foreground_monitor(&mut img, tonemap) {
        warn!("game capture: {e}");
    }
    // Last: the frames of the graphics card show the hidden windows again.
    snapling_win::hide::cover(&mut img.bgra, img.width, img.height, (img.x, img.y));
    Ok(img)
}

/// Grabs all monitors and delivers `screen_rect` of it, or everything when `None`.
fn capture_rect(screen_rect: Option<Rect>, kind: &'static str) {
    let app = snapling_win::foreground_app_name();
    let t0 = Instant::now();
    let img = match grab_screen() {
        Ok(img) => img,
        Err(e) => return capture_failed(e),
    };
    let Some(r) = screen_rect else {
        return deliver(img, t0, app, kind, false);
    };
    let local = Rect {
        left: r.left - img.x,
        top: r.top - img.y,
        ..r
    };
    match img.crop(local) {
        Some(part) => deliver(part, t0, app, kind, false),
        None => {
            warn!("region {r:?} is off screen");
            capture_region(None);
        }
    }
}

/// A fullscreen game gets no overlay: the action takes the whole monitor.
fn capture_in_game(auto: Option<Outcome>) {
    let n = match auto {
        Some(Outcome::Record) => RECORD.get().monitor,
        _ => snapling_win::foreground_monitor(),
    };
    match (auto, snapling_win::monitor_area(n)) {
        (Some(Outcome::Record), Some(area)) => start_area(area, "screen".into()),
        (Some(o @ (Outcome::Text | Outcome::Translate)), Some(area)) => {
            let img = match grab_screen() {
                Ok(img) => img,
                Err(e) => return capture_failed(e),
            };
            let local = Rect {
                left: area.left - img.x,
                top: area.top - img.y,
                ..area
            };
            match img.crop(local) {
                Some(part) if o == Outcome::Text => recognize(part),
                Some(part) => translate(&part),
                None => play(Sound::Error),
            }
        }
        (Some(_), _) => {
            play(Sound::Error);
            notify_warn(t("В полноэкранной игре это не работает"), "");
        }
        (None, _) => capture_rect(None, "screen"),
    }
}

/// Selection overlay; `auto` runs that action as soon as something is selected.
fn capture_region(auto: Option<Outcome>) {
    if snapling_win::overlay::is_open() {
        snapling_win::overlay::refocus();
        return;
    }
    if snapling_win::fullscreen_game() {
        info!("game mode: fullscreen app, capture without overlay");
        return capture_in_game(auto);
    }
    let app = snapling_win::foreground_app_name();
    let t0 = Instant::now();
    let img = match grab_screen() {
        Ok(img) => img,
        Err(e) => return capture_failed(e),
    };
    let grab = t0.elapsed().as_millis();
    let shown = snapling_win::overlay::show(img, auto, move |res| {
        let Some((img, outcome)) = res else { return };
        let format = match outcome {
            Outcome::Color => Some(snapling_win::overlay::color_format()),
            Outcome::ColorAs(f) => Some(f),
            _ => None,
        };
        if let Some(format) = format {
            let text = snapling_scene::color_text(&img.bgra, format);
            info!("color {text}");
            return match snapling_win::copy_text(&text) {
                Ok(()) => {
                    play(Sound::Copy);
                    snapling_win::toast::pill(tf("{c} скопирован", &[("c", &text)]));
                }
                Err(e) => {
                    error!("clipboard: {e}");
                    play(Sound::Error);
                }
            };
        }
        LAST_REGION.set(Some(Rect {
            left: img.x,
            top: img.y,
            width: img.width as i32,
            height: img.height as i32,
        }));
        info!("selection {outcome:?} {}x{}", img.width, img.height);
        match outcome {
            Outcome::Copy => deliver(img, Instant::now(), app, "region", true),
            Outcome::Save if SAVE.with(|s| s.borrow().is_none()) => {
                play(Sound::Error);
                let text = t("Сохранение отключено — проверь папку в настройках.");
                if copy(&img, Instant::now()) {
                    snapling_win::warn(&format!("{text}\n{}", t("Снимок скопирован")));
                } else {
                    snapling_win::warn(text);
                    not_copied(img, app, None);
                }
            }
            Outcome::Save => {
                play(Sound::Capture);
                save_async(img, app, "region", Saved::default());
            }
            Outcome::Edit => {
                play(Sound::Capture);
                // The editor counts the shot as saved then and closes without a question.
                let unsaved = SAVE.with(|s| s.borrow().is_none());
                if SAVE.with(|s| s.borrow().as_ref().is_some_and(|(_, c)| c.auto_save)) {
                    let copy = snapling_win::Image {
                        bgra: img.bgra.clone(),
                        ..img
                    };
                    save_async(copy, app.clone(), "region", Saved::default());
                }
                let (bgra, elements) = match snapling_win::overlay::take_layers() {
                    Some(layers) => layers,
                    None => (img.bgra.clone(), Vec::new()),
                };
                open_editor_with(snapling_win::Image { bgra, ..img }, app, elements, unsaved);
            }
            Outcome::Qr => {
                std::thread::spawn(move || {
                    if let Err(e) = crate::qr_ui::spawn(&img.bgra, img.width, img.height) {
                        snapling_win::warn(&e);
                    }
                });
            }
            Outcome::Text => recognize(img),
            Outcome::Translate => translate(&img),
            Outcome::Pin => {
                play(Sound::Capture);
                if let Err(e) = snapling_win::pin::show(img) {
                    error!("pin: {e}");
                    play(Sound::Error);
                }
            }
            Outcome::Record => start_recording(img, app),
            Outcome::Scroll => start_long_shot(&img, app),
            Outcome::Follow => {
                if let Err(e) = snapling_win::live_area::start(area_of(&img)) {
                    error!("live area: {e}");
                    play(Sound::Error);
                    snapling_win::warn(&e);
                }
            }
            Outcome::Color | Outcome::ColorAs(_) => {}
        }
    });
    match shown {
        Ok(()) => info!(
            "overlay: grab {grab} ms, shown {} ms",
            t0.elapsed().as_millis()
        ),
        Err(e) => capture_failed(e),
    }
}

/// Saves next to the shots, under the usual name with the extension of the format.
fn record_path(app: &str, extension: &str) -> Result<PathBuf, String> {
    let (dir, cfg) = SAVE
        .with(|s| s.borrow().clone())
        .ok_or(t("Сохранение отключено — проверь папку в настройках."))?;
    let name = storage::render_name(&cfg.name, snapling_win::local_stamp(), app);
    let path = storage::prepare_dir(&dir)?.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let wanted = storage::with_ext(&path, extension);
    loop {
        let p = storage::unique(wanted.clone());
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&p)
        {
            Ok(_) => return Ok(p),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("{}: {e}", p.display())),
        }
    }
}

fn area_of(img: &snapling_win::Image) -> Rect {
    Rect {
        left: img.x,
        top: img.y,
        width: img.width as i32,
        height: img.height as i32,
    }
}

/// Hotkey id the countdown sends to begin a recording.
const RECORD_GO: i32 = 90;

/// Starts now or after the countdown of the settings.
fn start_recording(img: snapling_win::Image, app: String) {
    start_area(area_of(&img), app);
}

fn start_area(area: Rect, app: String) {
    if recording_busy() {
        return play(Sound::Error);
    }
    snapling_win::toast::close();
    snapling_win::update_ui::close();
    let wait = RECORD.get().countdown;
    if wait == 0 {
        return begin_recording(area, app);
    }
    WAITING.with(|w| *w.borrow_mut() = Some((area, app, Instant::now())));
    if !snapling_win::countdown::start(wait, RECORD_GO, true, || {
        WAITING.with(|w| *w.borrow_mut() = None);
    }) {
        WAITING.with(|w| *w.borrow_mut() = None);
        play(Sound::Error);
    }
}

/// The live translation as text, with the overlay still open.
fn copy_live(text: &str) -> bool {
    let done = snapling_win::copy_text(text);
    if let Err(e) = &done {
        error!("copy translation: {e}");
    }
    play(if done.is_ok() {
        Sound::Copy
    } else {
        Sound::Error
    });
    done.is_ok()
}

/// Keeps what the overlay panels changed for the next time.
fn save_prefs(p: snapling_win::overlay::Prefs) {
    snapling_win::overlay::set_blur(p.blur.gauss, p.blur.strength);
    let was = snapling_win::overlay::set_style(p.style);
    snapling_win::overlay::set_color(p.color_format);
    snapling_win::overlay::set_rail(p.rail_at);
    snapling_win::overlay::set_translate(p.translate, p.target);
    let path = crate::ui::config_path();
    let Ok(cfg) = Config::load_or_create(&path) else {
        return;
    };
    if cfg.capture.translate != p.translate {
        let _ = Config::update(&path, "capture", "translate", p.translate);
    }
    if snapling_translate::lang_code(&cfg.translate.target) != p.target {
        let _ = Config::update(&path, "translate", "target", p.target);
    }
    if let Some(at) = p.rail_at.filter(|a| cfg.capture.rail != Some([a.x, a.y])) {
        let at = vec![i64::from(at.x), i64::from(at.y)];
        let _ = Config::update(&path, "capture", "rail", at);
    }
    if cfg.capture.color_format != p.color_format {
        let _ = Config::update(&path, "capture", "color_format", p.color_format.key());
    }
    if cfg.blur.gauss != p.blur.gauss {
        let _ = Config::update(&path, "blur", "gauss", p.blur.gauss);
    }
    if cfg.blur.strength != p.blur.strength {
        let _ = Config::update(&path, "blur", "strength", i64::from(p.blur.strength));
    }
    // Against what the overlay began with: an open editor may have changed the file since.
    let was = if cfg.draw.is_old() {
        cfg.draw
    } else {
        was.into()
    };
    let _ = was.store(&path, p.style);
}

pub(crate) fn replay_running() -> bool {
    REPLAY.with(|r| r.borrow().is_some())
}

fn save_replay() -> Option<PathBuf> {
    let started = REPLAY.with(|r| {
        r.borrow()
            .as_ref()
            .map(|run| match record_path("replay", "mp4") {
                Ok(path) => {
                    run.save(path.clone(), MARKS_REPLAY.with_borrow(Vec::clone));
                    Some(path)
                }
                Err(e) => {
                    snapling_win::warn(&e);
                    None
                }
            })
    });
    match started {
        Some(Some(_)) => {
            play(Sound::ReplaySave);
        }
        Some(None) => {}
        None => {
            play(Sound::Error);
            notify_warn(t("Повтор выключен"), "");
        }
    }
    started.flatten()
}

/// A status line without buttons.
fn notify_message(title: &str, sub: &str, error: bool) {
    if snapling_win::fullscreen_game() || is_recording() {
        snapling_win::toast::close();
        return;
    }
    snapling_win::toast::message(title.to_string(), sub.to_string(), error);
}

/// «Not now», with the key that helps when there is one.
fn notify_warn(title: &str, key: &str) {
    if snapling_win::fullscreen_game() || is_recording() {
        snapling_win::toast::close();
        return;
    }
    snapling_win::toast::warn(title.to_string(), key.to_string());
}

/// Not enough memory for something. In a game there is no card, as with any failure.
fn notify_memory(card: MemoryCard, title: &str, sub: &str, again: impl Fn() + 'static) {
    if snapling_win::fullscreen_game() || is_recording() {
        snapling_win::toast::close();
        return;
    }
    snapling_win::toast::show(
        None,
        ToastKind::Memory(card),
        title.to_string(),
        sub.to_string(),
        Box::new(move |action, _| match action {
            ToastAction::Retry => again(),
            ToastAction::Tasks => {
                // Through the shell: the Task Manager asks for more rights than a child gets.
                let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
                open_path(&Path::new(&root).join("System32").join("Taskmgr.exe"));
            }
            ToastAction::Settings => ASK_SETTINGS.set(Some("Replay")),
            _ => {}
        }),
    );
}

/// The replay runs, but shorter than asked.
fn short_replay(fit: Fit) {
    let asked = REPLAY_KEY.with_borrow(|k| k.as_ref().map_or(0, |k| k.8.seconds));
    let title = tf(
        "Повтор короче: {a} из {b}",
        &[("a", &length(fit.seconds)), ("b", &length(asked))],
    );
    let sub = format!(
        "{} {}",
        t("На всю длину не хватило памяти."),
        snapling_win::mem::blame()
    );
    notify_memory(MemoryCard::ShortReplay, &title, sub.trim(), replay_again);
}

fn replay_again() {
    if let Ok(cfg) = Config::load_or_create(&crate::ui::config_path()) {
        // A restart drops what is recorded: only for a longer replay.
        if let Some(fit) = REPLAY_FIT.get().filter(|_| replay_running()) {
            let free = snapling_win::mem::free().saturating_add(fit.bytes);
            if replay_fit(fit.rate, &cfg.replay, free).is_none_or(|f| f.seconds <= fit.seconds) {
                return short_replay(fit);
            }
        }
        REPLAY_KEY.set(None);
        apply_replay(&cfg);
    }
}

/// `2 мин`, `45 с`.
pub(crate) fn length(secs: u32) -> String {
    if secs >= 60 && secs.is_multiple_of(60) {
        tf("{n} мин", &[("n", &(secs / 60))])
    } else {
        tf("{n} с", &[("n", &secs)])
    }
}

/// A real failure in plain words; `raw` stays in the log. `retry`: starts the replay again.
fn notify_error(title: &str, raw: &str, retry: bool) {
    if snapling_win::fullscreen_game() || is_recording() {
        snapling_win::toast::close();
        return;
    }
    let sub = plain_error(raw);
    snapling_win::toast::show(
        None,
        ToastKind::Error { retry },
        title.to_string(),
        sub,
        Box::new(|action, _| match action {
            ToastAction::Retry => replay_again(),
            ToastAction::Log => open_path(&app_dir("LOCALAPPDATA").join("snapling.log")),
            _ => {}
        }),
    );
}

/// What failed, in plain words.
fn plain_error(raw: &str) -> String {
    let low = raw.to_lowercase();
    let any = |keys: &[&str]| keys.iter().any(|k| low.contains(k));
    if any(&["d3d", "dxgi", "device_removed", "device_reset", "887a00"]) {
        t("Видеокарта сбросилась. Обычно помогает перезапуск повтора.").to_string()
    } else if any(&["os error 112)", "os error 39)", "80070070", "80070027"]) {
        t("На диске кончилось место").to_string()
    } else if any(&["os error 5)", "80070005"]) {
        t("Нет доступа к файлу или папке").to_string()
    } else if any(&["os error 2)", "os error 3)", "80070002", "80070003"]) {
        t("Файл не найден").to_string()
    } else {
        let first = raw.lines().next().unwrap_or_default();
        tf("Что-то пошло не так: {e}", &[("e", &first)])
    }
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map_or_else(|| p.to_string_lossy(), |n| n.to_string_lossy())
        .to_string()
}

type Frame = (u32, u32, Vec<u8>, Option<f64>);

fn frame_of(file: &Path) -> Option<Frame> {
    if !is_mp4(file) {
        let (px, w, h) = snapling_core::storage::thumbnail(file, 256).ok()?;
        let mut px = px;
        px.as_chunks_mut::<4>()
            .0
            .iter_mut()
            .for_each(|p| p.swap(0, 2));
        return Some((w, h, px, None));
    }
    frame_of_width(file, 256)
}

fn frame_of_width(file: &Path, width: u32) -> Option<Frame> {
    snapling_win::export::first_frame(file, width)
        .inspect_err(|e| warn!("first frame: {e}"))
        .ok()
}

/// A finished video with its first frame, or a GIF, with its buttons. `clip`: it is on the
/// clipboard; `secs`: its length when known; `note`: what went wrong, instead of the file name.
fn notify_video(
    title: &str,
    file: PathBuf,
    clip: bool,
    secs: Option<u32>,
    frame: Option<Frame>,
    note: Option<String>,
) {
    if snapling_win::fullscreen_game() || is_recording() {
        snapling_win::toast::close();
        return;
    }
    let secs = secs.or_else(|| frame.as_ref()?.3.map(|s| s.round() as u32));
    let img = frame.map(|(width, height, bgra, _)| snapling_win::Image {
        x: 0,
        y: 0,
        width,
        height,
        bgra,
    });
    let kind = if is_mp4(&file) {
        video_kind(&file, clip && note.is_none(), secs, note.is_some())
    } else {
        ToastKind::File {
            warn: note.is_some(),
        }
    };
    let sub = note.unwrap_or_else(|| match secs {
        Some(s) if !is_mp4(&file) => clip_facts(&file, s),
        _ => file_name(&file),
    });
    let source = file.clone();
    snapling_win::toast::show(
        img,
        kind,
        title.to_string(),
        sub,
        Box::new(move |action, img| match action {
            ToastAction::Compress => open_video("--shrink", Some(file.clone())),
            ToastAction::Gif => export_video(Some(file.clone()), true, false, img),
            ToastAction::Cut => open_video("--cut", Some(file.clone())),
            ToastAction::Open => ASK_FILE.set(Some(file.clone())),
            ToastAction::Folder => select_in_explorer(&file),
            ToastAction::CopyPath => copy_path(&file),
            _ => {}
        }),
    );
    snapling_win::toast::draggable(Box::new(move |_| Some(source.clone())));
}

/// Starts, restarts or stops the replay to match the config, and its badge.
fn apply_replay(cfg: &Config) {
    restart_replay(cfg);
    let on = replay_running() && cfg.replay.badge;
    if on {
        let keys = cfg.hotkeys.save_replay.trim();
        let r = &cfg.replay;
        snapling_win::replay_ui::show(r.seconds, keys, r.badge_pos, r.badge_size);
    } else {
        snapling_win::replay_ui::hide();
    }
}

fn restart_replay(cfg: &Config) {
    let mut r = cfg.record;
    if GAME_ON.get() {
        r.monitor = GAME_MON.get();
    }
    snapling_win::audio::set_app_exe(&cfg.app_audio.exe);
    snapling_win::audio::set_devices(&cfg.audio.output, &cfg.audio.input);
    snapling_win::audio::set_mic_mono(cfg.audio.mic_mono);
    snapling_win::webcam::set_device(&cfg.webcam.device);
    snapling_win::hide::set_apps(&cfg.privacy.hide_apps);
    let key = (cfg.replay.enabled || GAME_ON.get()).then_some((
        r.cursor,
        r.quality,
        r.system_audio,
        r.app_audio,
        cfg.app_audio.exe.clone(),
        r.scale,
        r.monitor,
        (
            r.video_mbps,
            r.audio_kbps,
            r.encoder,
            cfg.audio.output.clone(),
            cfg.audio.input.clone(),
            r.hdr_tonemap,
        ),
        ReplayCfg {
            badge: false,
            badge_pos: None,
            badge_size: 0,
            ..cfg.replay
        },
        !cfg.privacy.hide_apps.is_empty(),
    ));
    if REPLAY_KEY.with_borrow(|k| *k == key) {
        return;
    }
    REPLAY_KEY.set(key.clone());
    let was_on = replay_running();
    snapling_win::replay_ui::hide();
    if let Some(old) = REPLAY.with(|x| x.borrow_mut().take()) {
        STOPPING.set(Some(std::thread::spawn(move || old.stop())));
    }
    snapling_win::replay_ui::set_fit(None, 0);
    REPLAY_FIT.set(None);
    if key.is_none() {
        if was_on {
            play(Sound::ReplayOff);
        }
        return;
    }
    if !was_on {
        play(Sound::ReplayOn);
    }
    let results = REPLAY_RESULTS.with(|r| r.clone());
    let run = Replay::start(
        r,
        cfg.replay,
        snapling_win::record::this_thread(),
        results,
        STOPPING.take(),
    );
    REPLAY.with(|x| *x.borrow_mut() = Some(run));
    info!(
        "replay on: {} s, {} fps",
        cfg.replay.seconds, cfg.replay.fps
    );
}

/// `[replay] auto_games`: the replay runs while a game is in front, and 60 s after it leaves.
fn poll_game(cfg: &Config) {
    let allowed = cfg.replay.auto_games && !cfg.replay.enabled;
    let was = GAME_ON.get();
    let front = allowed && snapling_win::game_in_front();
    if !front {
        GAME_SNOOZE.set(false);
    }
    let on = if front && !GAME_SNOOZE.get() {
        GAME_LEFT.set(None);
        if !was {
            GAME_MON.set(snapling_win::foreground_monitor());
        }
        true
    } else if was && allowed {
        let left = GAME_LEFT.get().unwrap_or_else(Instant::now);
        GAME_LEFT.set(Some(left));
        left.elapsed().as_secs() < 60
    } else {
        false
    };
    if on != was {
        GAME_ON.set(on);
        GAME_LEFT.set(None);
        apply_replay(cfg);
    }
}

fn toggle_replay(cfg: &mut Config) {
    if GAME_ON.replace(false) {
        GAME_SNOOZE.set(true);
        GAME_LEFT.set(None);
    }
    let path = crate::ui::config_path();
    let want = !replay_running();
    match Config::update(&path, "replay", "enabled", want) {
        Ok(()) => {
            if let Ok(new) = Config::load_or_create(&path) {
                cfg.replay = new.replay;
                if want {
                    REPLAY_KEY.set(None);
                }
                apply_replay(cfg);
            }
        }
        Err(e) => warn!("config: {e}"),
    }
}

/// The window of `flag` for a saved recording, in a process of its own.
fn open_video(flag: &str, src: Option<PathBuf>) {
    let Some(src) = src else {
        return snapling_win::warn(t("Файл ещё не сохранён."));
    };
    if is_recording() {
        return stop_first();
    }
    if let Err(e) = spawn_window(flag, &src) {
        error!("{flag}: {e}");
        play(Sound::Error);
        snapling_win::warn(&tf("Не удалось открыть окно.\n{e}", &[("e", &e)]));
    }
}

pub(crate) fn spawn_window(flag: &str, file: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut run = std::process::Command::new(exe);
    let started = run.arg(flag).arg(file).spawn();
    started.map(drop).map_err(|e| e.to_string())
}

/// «Not now» of the video buttons, visible while the recording goes on.
fn stop_first() {
    play(Sound::Error);
    if !snapling_win::fullscreen_game() {
        let key = REC_KEY.with_borrow(String::clone);
        snapling_win::toast::warn_recording(t("Сначала останови запись").to_string(), key);
    }
}

/// A free name next to `src` for its copy that fits `mb`.
pub(crate) fn copy_name(src: &Path, ext: &str, mb: Option<u32>) -> PathBuf {
    let stem = src.file_stem().map(|s| s.to_string_lossy().to_string());
    let stem = stem.unwrap_or_default();
    let name = match mb {
        Some(mb) => format!("{stem} ({mb} {}).{ext}", t("МБ")),
        None => format!("{stem} ({}).{ext}", t("сжато")),
    };
    storage::unique(src.with_file_name(name))
}

/// The GIF or the smaller copy of `src` in `dst`: its path, size and the second a GIF was cut at.
/// Blocks.
fn export_file(
    src: &Path,
    dst: &Path,
    gif: bool,
    mb: u32,
) -> Result<(PathBuf, u64, Option<u32>), String> {
    if gif {
        return snapling_win::export::to_gif(src, dst, mb);
    }
    let (path, bytes) = snapling_win::shrink::compress(src, dst, mb)?;
    let _ = std::fs::copy(
        snapling_core::studio::marks_path(src),
        snapling_core::studio::marks_path(&path),
    );
    Ok((path, bytes, None))
}

/// The file as it is will do: small enough, and no blurred area has to go into it.
fn small_enough(src: &Path, mb: u32) -> bool {
    snapling_core::track::load(src).is_ok_and(|a| a.is_empty())
        && std::fs::metadata(src).is_ok_and(|m| snapling_core::export::fits(m.len(), mb))
}

/// «Compress» and «GIF» of a toast: a new file next to `src`, made on a thread of its own.
/// `frame`: the picture of the card it came from, which then shows the progress.
fn export_video(src: Option<PathBuf>, gif: bool, share: bool, frame: Option<snapling_win::Image>) {
    let Some(src) = src else {
        return snapling_win::warn(t("Файл ещё не сохранён."));
    };
    // A clip on its way to the clipboard may not need the encoder.
    if !share && is_recording() {
        return stop_first();
    }
    let mb = RECORD.get().share_mb.max(1);
    let sub = src.to_string_lossy().to_string();
    if !gif && small_enough(&src, mb) {
        if share {
            clip_ready(src.clone());
            let thread = snapling_win::record::this_thread();
            std::thread::spawn(move || warn_private(&src, src.clone(), thread));
            return;
        }
        let title = tf("Файл уже меньше {n} МБ", &[("n", &mb)]);
        return notify_message(&title, &sub, false);
    }
    if is_recording() {
        return stop_first();
    }
    if EXPORT_BUSY.swap(true, std::sync::atomic::Ordering::Relaxed) {
        play(Sound::Error);
        let busy = t("Уже идёт обработка видео");
        if share {
            return clip_failed(src, busy.to_string());
        }
        return notify_warn(busy, "");
    }
    let dst = if gif {
        storage::unique(src.with_extension("gif"))
    } else {
        copy_name(&src, "mp4", Some(mb))
    };
    let title = if gif {
        t("Делаю GIF…").to_string()
    } else {
        tf("Сжимаю до {n} МБ…", &[("n", &mb)])
    };
    snapling_win::export::CANCEL.store(false, std::sync::atomic::Ordering::Relaxed);
    if !snapling_win::fullscreen_game() {
        snapling_win::toast::progress(frame, title, file_name(&src));
    }
    let thread = snapling_win::record::this_thread();
    std::thread::spawn(move || {
        let _busy = snapling_win::Busy::mark();
        let done = export_file(&src, &dst, gif, mb);
        let out = done.as_ref().ok().map(|d| d.0.clone());
        EXPORTS.lock().unwrap_or_else(|e| e.into_inner()).push(
            done.map(|(path, bytes, cut)| Exported {
                frame: frame_of(&path),
                src: src.clone(),
                path,
                bytes,
                gif,
                cut,
                mb,
                share,
                private: 0,
            })
            .map_err(|e| (e, src.clone(), gif, share)),
        );
        EXPORT_BUSY.store(false, std::sync::atomic::Ordering::Relaxed);
        snapling_win::record::wake(thread);
        if let Some(out) = out {
            warn_private(&src, out, thread);
        }
    });
}

/// The clip did not reach the clipboard, but the recording is there: its card says why.
fn clip_failed(src: PathBuf, why: String) {
    let frame = frame_of(&src);
    notify_video(
        t("Клип не попал в буфер"),
        src,
        false,
        None,
        frame,
        Some(why),
    );
}

/// After the file is ready: looks at `src` for personal data and, if found, queues the warning.
fn warn_private(src: &Path, path: PathBuf, thread: u32) {
    let private = std::panic::catch_unwind(|| private_frames(src)).unwrap_or(0);
    if private > 0 {
        EXPORTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Ok(Exported {
                src: src.to_path_buf(),
                path,
                bytes: 0,
                gif: false,
                cut: None,
                mb: 0,
                share: false,
                private,
                frame: None,
            }));
        snapling_win::record::wake(thread);
    }
}

fn clip_ready(path: PathBuf) {
    match snapling_win::copy_file(&path) {
        Ok(()) => {
            play(Sound::Copy);
            let frame = frame_of(&path);
            notify_video(t("Клип в буфере"), path, true, None, frame, None);
        }
        Err(e) => {
            error!("clipboard: {e}");
            play(Sound::Error);
            notify_error(t("Не удалось обработать видео"), &e, false);
        }
    }
}

fn share_clip() {
    if !replay_running() {
        play(Sound::Error);
        notify_warn(t("Повтор выключен"), "");
        info!("share clip: replay is off");
        return;
    }
    if let Some(path) = save_replay() {
        SHARE_PATHS.with_borrow_mut(|v| v.push(path));
    }
}

fn mark() {
    let now = Instant::now();
    let rec = MARKS_REC.with_borrow_mut(|m| {
        let on = m.began.is_some();
        if let Some(began) = m.began {
            let t = m.paused_at.unwrap_or(now).saturating_duration_since(began);
            m.at.push(t.saturating_sub(m.paused));
        }
        on
    });
    let rep = replay_running();
    if rep {
        MARKS_REPLAY.with_borrow_mut(|m| {
            // The longest replay.
            m.retain(|x| x.elapsed().as_secs() < 1800);
            m.push(now);
        });
    }
    play(if rec || rep {
        Sound::Copy
    } else {
        Sound::Error
    });
}

/// A copy made from a card is in the gallery too, with the program and size of its source.
pub(crate) fn remember_export(src: &Path, path: &Path) {
    let file = history_file();
    let from = src.to_string_lossy();
    let entries = history::load(&file);
    let Some(e) = entries.iter().rev().find(|e| e.path == from) else {
        return;
    };
    let now = history::time_string(snapling_win::local_stamp());
    let size = (e.width, e.height);
    let new = history::Entry::new(now, &path.to_string_lossy(), size, &e.app, "record", "");
    if let Err(e) = history::append(&file, &new) {
        warn!("history: {e}");
    }
}

fn poll_exports() {
    let done = std::mem::take(&mut *EXPORTS.lock().unwrap_or_else(|e| e.into_inner()));
    for res in done {
        // The search for personal data comes after the work itself.
        if res.as_ref().map_or(true, |x| x.bytes > 0) {
            snapling_win::toast::progress_done(Work::Export);
        }
        let warn = res.as_ref().ok().filter(|x| x.private > 0);
        let warn = warn.map(|x| (x.path.clone(), x.private));
        if let Ok(x) = res.as_ref()
            && x.bytes > 0
        {
            remember_export(&x.src, &x.path);
        }
        match res {
            Ok(x) if x.bytes == 0 => {}
            Ok(x) if x.share => clip_ready(x.path),
            Ok(x) => {
                info!("export {} bytes: {}", x.bytes, x.path.display());
                play(Sound::Copy);
                let size = format!("{:.1}", x.bytes as f64 / 1e6);
                let over = !x.gif && !snapling_core::export::fits(x.bytes * 10 / 11, x.mb);
                let title = match (x.gif, x.cut) {
                    (true, Some(s)) => tf("GIF готов (обрезан до {n} с)", &[("n", &s)]),
                    (true, None) => tf("GIF готов: {n} МБ", &[("n", &size)]),
                    _ => tf("Сжато: {n} МБ", &[("n", &size)]),
                };
                let note = over.then(|| tf("Больше, чем {n} МБ", &[("n", &x.mb)]));
                notify_video(&title, x.path, false, None, x.frame, note);
            }
            Err((e, src, _, share)) if e == snapling_win::export::TOO_LONG => {
                play(Sound::Error);
                let mb = RECORD.get().share_mb;
                let why = tf("Слишком длинное видео для {n} МБ", &[("n", &mb)]);
                if share {
                    clip_failed(src, why);
                } else {
                    let frame = frame_of(&src);
                    notify_video(t("Не сжато"), src, false, None, frame, Some(why));
                }
            }
            Err((e, ..)) if e == snapling_win::export::CANCELLED => info!("export cancelled"),
            Err((e, src, gif, share)) => {
                error!("export: {e}");
                play(Sound::Error);
                if let Some(why) = mem::details(&e) {
                    notify_memory(
                        MemoryCard::Failed,
                        t("Видео не обработано: не хватает памяти"),
                        &format!("{} {why}", t("Исходник цел.")),
                        move || export_video(Some(src.clone()), gif, share, None),
                    );
                    continue;
                }
                notify_error(t("Не удалось обработать видео"), &e, false);
            }
        }
        if let Some((path, n)) = warn {
            info!("personal data in {n} sampled frames");
            let why = t("Похоже, в видео видны личные данные").to_string();
            let frame = frame_of(&path);
            let title = t("Проверь перед отправкой");
            notify_video(title, path, false, None, frame, Some(why));
        }
    }
}

fn poll_replay() {
    let saved =
        REPLAY_RESULTS.with(|r| std::mem::take(&mut *r.lock().unwrap_or_else(|e| e.into_inner())));
    for res in saved {
        match res {
            Ok(s) => {
                info!(
                    "replay saved {} s, {} bytes in {} ms: {}",
                    s.seconds,
                    s.bytes,
                    s.ms,
                    s.path.display()
                );
                snapling_win::replay_ui::saved();
                let at = SHARE_PATHS.with_borrow(|v| v.iter().position(|p| *p == s.path));
                if let Some(i) = at {
                    SHARE_PATHS.with_borrow_mut(|v| v.remove(i));
                    export_video(Some(s.path), false, true, None);
                    continue;
                }
                play(Sound::Copy);
                let title = tf("Повтор сохранён: {n} с", &[("n", &s.seconds)]);
                let frame = frame_of(&s.path);
                let path = s.path.clone();
                notify_video(&title, path, false, Some(s.seconds), frame, None);
            }
            Err(e) => {
                SHARE_PATHS.with_borrow_mut(Vec::clear);
                error!("replay save: {e}");
                play(Sound::Error);
                snapling_win::warn(&tf("Не удалось сохранить повтор.\n{e}", &[("e", &e)]));
            }
        }
    }
    let fit = REPLAY.with(|r| r.borrow().as_ref().and_then(|run| run.take_fit()));
    if let Some(fit) = fit {
        let mb = (fit.bytes >> 20) as u32;
        info!("replay holds {mb} MB for {} s", fit.seconds);
        snapling_win::replay_ui::set_fit(fit.short.then_some(fit.seconds), mb);
        REPLAY_FIT.set(Some(fit));
        if fit.short {
            short_replay(fit);
        }
    }
    let error = REPLAY.with(|r| r.borrow().as_ref().and_then(|run| run.error()));
    if let Some(e) = error {
        error!("replay: {e}");
        if let Some(run) = REPLAY.with(|r| r.borrow_mut().take()) {
            STOPPING.set(Some(std::thread::spawn(move || run.stop())));
        }
        snapling_win::replay_ui::hide();
        snapling_win::replay_ui::set_fit(None, 0);
        play(Sound::Error);
        if let Some(why) = mem::details(&e) {
            let title = t("Повтор не включился: не хватает памяти");
            return notify_memory(MemoryCard::Failed, title, why, replay_again);
        }
        notify_error(t("Повтор остановлен"), &e, true);
    }
}

fn waiting_fresh() -> bool {
    let limit = std::time::Duration::from_secs(u64::from(RECORD.get().countdown) + 5);
    WAITING.with(|w| {
        w.borrow()
            .as_ref()
            .is_some_and(|(_, _, at)| at.elapsed() < limit)
    })
}

fn waiting_active() -> bool {
    let fresh = waiting_fresh();
    WAITING.with(|w| w.borrow_mut().take());
    fresh
}

pub(crate) fn recording_busy() -> bool {
    LONG_RUNNING.load(std::sync::atomic::Ordering::Relaxed)
        || RECORDING.with(|r| r.borrow().is_some())
        || waiting_fresh()
}

fn begin_recording(area: Rect, app: String) {
    if RECORDING.with(|r| r.borrow().is_some()) {
        return play(Sound::Error);
    }
    let rec = RECORD.get();
    let path = match record_path(&app, rec.format.extension()) {
        Ok(p) => p,
        Err(e) => return snapling_win::warn(&e),
    };
    snapling_win::rec_ui::show(area, false);
    play(Sound::Capture);
    info!(
        "record {}x{} to {}",
        area.width,
        area.height,
        path.display()
    );
    let begun = history::Entry::new(
        history::time_string(snapling_win::local_stamp()),
        &path.to_string_lossy(),
        (area.width as u32, area.height as u32),
        &app,
        "record",
        "",
    );
    if let Err(e) = history::append(&unfinished_file(), &begun) {
        warn!("recording note: {e}");
    }
    let thread = snapling_win::record::this_thread();
    let run = Recording::start(area, rec, path.clone(), thread);
    RECORDING.with(|r| *r.borrow_mut() = Some((run, app)));
    MARKS_REC.set(RecMarks {
        file: path,
        began: Some(Instant::now()),
        ..RecMarks::default()
    });
}

/// The recording going on: what a crash or a sign-out leaves of it is found by the next start.
fn unfinished_file() -> PathBuf {
    app_dir("LOCALAPPDATA").join("recording.jsonl")
}

fn recover_recording() {
    let file = unfinished_file();
    let left = history::load(&file);
    let _ = std::fs::remove_file(&file);
    let known = history::load(&history_file());
    for entry in left {
        let path = PathBuf::from(&entry.path);
        let Ok(size) = std::fs::metadata(&path).map(|m| m.len()) else {
            continue;
        };
        if known.iter().any(|k| k.path == entry.path) {
            continue;
        }
        if size == 0 {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        warn!("recording recovered: {} bytes, {}", size, path.display());
        if let Err(e) = history::append(&history_file(), &entry) {
            warn!("history: {e}");
        }
        let note = t("Snapling закрылся во время записи").to_string();
        notify_video(
            t("Запись восстановлена"),
            path,
            false,
            None,
            None,
            Some(note),
        );
    }
}

fn start_long_shot(img: &snapling_win::Image, app: String) {
    if recording_busy() {
        return play(Sound::Error);
    }
    let area = area_of(img);
    LONG_RUNNING.store(true, std::sync::atomic::Ordering::Relaxed);
    snapling_win::rec_ui::show(area, true);
    let thread = snapling_win::record::this_thread();
    snapling_win::record::long_shot(area, thread, move |res| {
        LONG_RUNNING.store(false, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut done) = LONG_SHOT.lock() {
            *done = Some((res, app));
        }
    });
}

/// A recording or a long shot has ended: hands the result over.
fn finish_jobs() {
    let ended = RECORDING.with(|r| {
        let mut r = r.borrow_mut();
        let running = r.as_ref().is_some_and(|(run, _)| !run.finished());
        if running { None } else { r.take() }
    });
    if let Some((run, app)) = ended {
        snapling_win::rec_ui::hide();
        let _ = std::fs::remove_file(unfinished_file());
        let discard = run.discarded();
        let marks = MARKS_REC.take().at;
        match run.join() {
            Ok(done) => {
                info!("recorded {} s: {}", done.seconds, done.path.display());
                if !marks.is_empty() {
                    let ms: Vec<u32> = marks.iter().map(|m| m.as_millis() as u32).collect();
                    let _ = std::fs::write(
                        snapling_core::studio::marks_path(&done.path),
                        snapling_core::studio::marks_to_text(&ms),
                    );
                }
                let s = &done.stats;
                info!(
                    "record path={} encoder={:?} written={} skipped={} duplicated={} frame_us={}",
                    s.path, s.encoder, s.written, s.skipped, s.duplicated, s.frame_us
                );
                if let Some(why) = &done.stopped {
                    warn!("record stopped: {why}");
                }
                for e in &done.sound_errors {
                    warn!("record sound: {e}");
                }
                let entry = history::Entry::new(
                    history::time_string(snapling_win::local_stamp()),
                    &done.path.to_string_lossy(),
                    (done.last.width, done.last.height),
                    &app,
                    "record",
                    "",
                );
                if discard {
                    info!("recording deleted");
                    play(Sound::Error);
                    offer_restore(done.path, done.seconds, entry);
                } else {
                    keep_recording(done, &app, &entry);
                }
            }
            Err(_) if discard => {
                info!("recording cancelled");
                play(Sound::Error);
            }
            Err(e) if e == snapling_win::record::EMPTY => {
                info!("record: {e}");
                play(Sound::Error);
                notify_warn(t("Запись остановлена до первого кадра"), "");
            }
            Err(e) => {
                error!("record: {e}");
                play(Sound::Error);
                snapling_win::warn(&tf("Запись не удалась.\n{e}", &[("e", &e)]));
            }
        }
    }
    let long = LONG_SHOT.lock().ok().and_then(|mut l| l.take());
    if let Some((res, app)) = long {
        snapling_win::rec_ui::hide();
        match res {
            Ok(None) => info!("long shot cancelled"),
            Ok(Some(img)) => {
                info!("long shot {}x{}", img.width, img.height);
                deliver(img, Instant::now(), app, "long", false);
            }
            Err(e) => capture_failed(e),
        }
    }
}

/// A recording the user did not delete: history, clipboard, card.
fn keep_recording(done: snapling_win::record::Finished, app: &str, entry: &history::Entry) {
    if let Err(e) = history::append(&history_file(), entry) {
        warn!("history: {e}");
    }
    if QUITTING.get() {
        return;
    }
    let note = match &done.stopped {
        Some(why) => Some((t("Запись остановилась раньше"), stop_reason(why))),
        None if done.sound_errors.is_empty() => None,
        None => Some((t("Проблема со звуком записи"), done.sound_errors.join("; "))),
    };
    if snapling_core::studio::sidecar(&done.path).is_file() {
        play(Sound::Copy);
        if let Some((title, sub)) = note {
            notify_message(title, &sub, true);
        }
        return open_video("--cut", Some(done.path));
    }
    let copied = COPY_ON_CAPTURE.get()
        && snapling_win::copy_file(&done.path)
            .inspect_err(|e| error!("clipboard: {e}"))
            .is_ok();
    play(Sound::Copy);
    if !TOAST.get() && note.is_none() {
        return;
    }
    if is_mp4(&done.path) {
        let saved = Saved::new(std::sync::Mutex::new(Some(done.path)));
        let secs = Some(done.seconds);
        return notify(&done.last, app, copied, Some(saved), note, secs);
    }
    let frame = thumb(done.last);
    let frame = Some((frame.width, frame.height, frame.bgra, None));
    let (title, sub) = match note {
        Some((title, sub)) => (title, Some(sub)),
        None if copied => (t("GIF в буфере"), None),
        None => (t("Запись сохранена"), None),
    };
    notify_video(title, done.path, copied, Some(done.seconds), frame, sub);
}

/// Why a recording ended on its own, in plain words; the raw text stays in the log.
fn stop_reason(why: &str) -> String {
    let low = why.to_lowercase();
    let known = [
        t("изменилось разрешение экрана"),
        t("режим HDR монитора изменился"),
        t("захват экрана закрыт"),
    ];
    if known.contains(&why) {
        why.to_string()
    } else if low.starts_with("no frames") {
        t("Экран перестал отдавать кадры").to_string()
    } else if low.starts_with("encoder took no frames") {
        t("Кодировщик перестал принимать кадры").to_string()
    } else if ["d3d", "dxgi", "device_removed", "device_reset", "887a00"]
        .iter()
        .any(|k| low.contains(k))
    {
        t("Видеокарта сбросилась").to_string()
    } else if low.contains("os error 112)") || low.contains("80070070") {
        t("На диске кончилось место").to_string()
    } else {
        t("Ошибка захвата или записи файла").to_string()
    }
}

/// Files being written or sent to the recycle bin, waited for on exit.
static BINNING: Mutex<Vec<std::thread::JoinHandle<()>>> = Mutex::new(Vec::new());

fn wait_on_exit(work: std::thread::JoinHandle<()>) {
    let mut all = BINNING.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|w| !w.is_finished());
    all.push(work);
}

/// A deleted recording: still in its place while its card can bring it back, to the recycle bin
/// once the card is gone, however it goes.
struct Doomed(Option<PathBuf>);

impl Drop for Doomed {
    fn drop(&mut self) {
        let Some(path) = self.0.take() else { return };
        // On a thread: the shell pumps messages, and a card is dropped while it is borrowed.
        let bin = std::thread::spawn(move || {
            let files: Vec<String> = std::iter::once(path.clone())
                .chain(snapling_core::studio::side_files(&path))
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            if let Err(e) = snapling_win::to_recycle_bin(&files) {
                warn!("delete recording: {e}");
                snapling_win::warn(&e);
            }
        });
        wait_on_exit(bin);
    }
}

fn offer_restore(path: PathBuf, secs: u32, entry: history::Entry) {
    let sub = clip_facts(&path, secs);
    let doomed = Doomed(Some(path));
    if snapling_win::fullscreen_game() {
        return;
    }
    snapling_win::toast::show(
        None,
        ToastKind::Deleted,
        t("Запись удалена").to_string(),
        sub,
        Box::new(move |action, _| {
            let mut doomed = doomed;
            if action != ToastAction::Retry {
                return;
            }
            let Some(path) = doomed.0.take() else { return };
            if let Err(e) = history::append(&history_file(), &entry) {
                warn!("history: {e}");
            }
            play(Sound::Copy);
            let frame = is_mp4(&path).then(|| frame_of(&path)).flatten();
            let title = t("Запись возвращена");
            notify_video(title, path, false, Some(secs), frame, None);
        }),
    );
}

fn run_action(a: Action) {
    LAST_ACTION.set(Some(a));
    info!("action {a:?}");
    match a {
        Action::Record => {
            if waiting_active() {
                return snapling_win::countdown::cancel();
            }
            let running =
                RECORDING.with(|r| r.borrow().as_ref().map(|(run, _)| run.stop()).is_some());
            if !running {
                capture_region(Some(Outcome::Record));
            }
        }
        Action::RecordScreen => {
            if waiting_active() {
                return snapling_win::countdown::cancel();
            }
            let running =
                RECORDING.with(|r| r.borrow().as_ref().map(|(run, _)| run.stop()).is_some());
            if !running {
                match snapling_win::monitor_area(RECORD.get().monitor) {
                    Some(area) => start_area(area, "screen".into()),
                    None => play(Sound::Error),
                }
            }
        }
        Action::SaveReplay => {
            save_replay();
        }
        Action::ShareClip => share_clip(),
        Action::Mark => mark(),
        Action::LongShot => capture_region(Some(Outcome::Scroll)),
        Action::CaptureRegion => capture_region(None),
        Action::DelayedRegion => {
            // Pressed again: the way out without the mouse.
            let id = hotkey_id(Action::CaptureRegion);
            if !snapling_win::countdown::start(DELAY.get(), id, false, || {}) {
                snapling_win::countdown::cancel();
            }
        }
        Action::RecognizeText => capture_region(Some(Outcome::Text)),
        Action::TranslateText => capture_region(Some(Outcome::Translate)),
        Action::CaptureScreen => capture_rect(None, "screen"),
        Action::CaptureWindow => {
            let r = snapling_win::targets::foreground_window().map(|r| Rect {
                left: r.left,
                top: r.top,
                width: r.right - r.left,
                height: r.bottom - r.top,
            });
            if r.is_none() {
                play(Sound::Error);
                return notify_warn(t("Нет активного окна"), "");
            }
            capture_rect(r, "window");
        }
        Action::RepeatRegion => match LAST_REGION.get() {
            Some(r) => capture_rect(Some(r), "repeat"),
            None => capture_region(None),
        },
    }
}

/// Resolves the save folder (shape check only; created on first save).
fn save_dir(save: &Save) -> Result<PathBuf, String> {
    let dir = match save.dir.trim() {
        "" => snapling_win::pictures_dir().map(|p| p.join("Snapling")),
        d => Some(PathBuf::from(d)),
    };
    match dir {
        None => Err(t("папка «Изображения» не найдена — укажи [save] dir").to_string()),
        Some(d) => match storage::shape_error(&d) {
            Some(e) => Err(e),
            None => Ok(d),
        },
    }
}

fn apply_save(cfg: &Config) -> Vec<String> {
    match save_dir(&cfg.save) {
        Ok(d) => {
            info!(
                "save dir {} ({:?}, auto_save {})",
                d.display(),
                cfg.save.format,
                cfg.save.auto_save
            );
            SAVE.with(|s| *s.borrow_mut() = Some((d, cfg.save.clone())));
            Vec::new()
        }
        Err(e) => {
            SAVE.with(|s| *s.borrow_mut() = None);
            vec![tf("Сохранение отключено: {e}", &[("e", &e)])]
        }
    }
}

fn apply_config(cfg: &Config) {
    let mut problems = apply_hotkeys(cfg);
    problems.extend(apply_save(cfg));
    problems.extend(apply_sound(&cfg.sound));
    COPY_ON_CAPTURE.set(cfg.capture.copy);
    EDITOR_ON_CAPTURE.set(cfg.capture.open_editor);
    TOAST.set(cfg.capture.toast);
    let cap = &cfg.capture;
    snapling_win::toast::set_place(cap.toast_corner, cap.toast_monitor, cap.toast_pos);
    snapling_win::toast::set_life(cap.toast_seconds);
    snapling_win::overlay::set_instant_copy(cfg.capture.instant_copy);
    snapling_win::overlay::set_loupe(cfg.capture.loupe);
    snapling_win::overlay::set_color(cfg.capture.color_format);
    let target = snapling_translate::lang_code(&cfg.translate.target);
    snapling_win::overlay::set_translate(cfg.capture.translate, target);
    snapling_win::overlay::set_rail(cfg.capture.rail.map(|[x, y]| Point { x, y }));
    DELAY.set(cfg.capture.delay.clamp(1, 60));
    RECORD.set(cfg.record);
    let key = cfg.hotkeys.combo(Action::Record).trim();
    REC_KEY.set(key.replace("PrintScreen", "PrtScn"));
    apply_replay(cfg);
    snapling_win::overlay::set_blur(cfg.blur.gauss, cfg.blur.strength.min(2));
    snapling_win::overlay::set_style(cfg.draw.style());
    apply_ocr(&cfg.ocr.language);
    OCR_PADDLE.set(cfg.ocr.engine == Engine::Paddle);
    OCR_PANEL.set(cfg.ocr.panel);
    SHOT_CURSOR.set(cfg.capture.cursor);
    let hide = cfg.privacy.hide_from_capture;
    match snapling_win::overlay::set_hidden_from_capture(hide) {
        Ok(()) => info!("overlay hidden from capture: {hide}"),
        Err(e) if hide => problems.push(tf(
            "Скрыть выделение от демонстрации экрана не удалось (нужна Windows 10 2004+): {e}",
            &[("e", &e)],
        )),
        Err(e) => warn!("display affinity: {e}"),
    }
    report(&problems);
}

/// Logs the languages off the UI thread: WinRT must not change this thread's COM apartment. No
/// dialog: without a Windows language `read_text` takes PaddleOCR.
fn apply_ocr(lang: &str) {
    let lang = lang.trim().to_string();
    let same = OCR_LANG.with(|l| l.replace(lang.clone())) == lang;
    if same && CHECKED_OCR.replace(true) {
        return;
    }
    std::thread::spawn(move || {
        info!("ocr languages: {:?}", snapling_win::ocr::languages());
        if let Some(p) = snapling_win::ocr::language_problem(&lang) {
            info!("{p} PaddleOCR is used instead.");
        }
    });
}

/// Set by the worker, said by the tray thread.
static NO_TEXT: AtomicBool = AtomicBool::new(false);

/// OCR on a worker thread, text to the clipboard and the text window.
fn recognize(img: snapling_win::Image) {
    let lang = OCR_LANG.with(|l| l.borrow().clone());
    let (paddle, panel) = (OCR_PADDLE.get(), OCR_PANEL.get());
    std::thread::spawn(move || {
        let t0 = Instant::now();
        match read_words(&img, &lang, paddle) {
            Ok((text, _)) if text.trim().is_empty() => {
                info!("ocr: no text");
                play(Sound::Error);
                NO_TEXT.store(true, Ordering::Relaxed);
            }
            Ok((text, words)) => {
                info!(
                    "ocr: {} chars in {} ms",
                    text.chars().count(),
                    t0.elapsed().as_millis()
                );
                remember_text(&img, &text);
                match snapling_win::copy_text(&text) {
                    Ok(()) => play(Sound::Copy),
                    Err(e) => {
                        error!("clipboard: {e}");
                        play(Sound::Error);
                    }
                }
                if panel {
                    let cells = table::table(&words).map(|t| table::tsv(&t));
                    text_window(&text, "--text", cells.as_deref());
                }
            }
            Err(e) => {
                error!("ocr: {e}");
                play(Sound::Error);
                snapling_win::warn(&tf(
                    "Не удалось распознать текст.
{e}",
                    &[("e", &e)],
                ));
            }
        }
    });
}

fn hotkey_id(a: Action) -> i32 {
    Action::ALL.iter().position(|x| *x == a).unwrap_or(0) as i32 + 1
}

/// Re-registers everything and returns problems for one combined message.
fn apply_hotkeys(cfg: &Config) -> Vec<String> {
    for a in Action::ALL {
        snapling_win::unregister_hotkey(hotkey_id(a));
    }
    let (bindings, mut problems) = hotkey::check(&cfg.hotkeys, hotkey::reserved_on_windows);
    let mut busy = Vec::new();
    HAS_PRTSCN.set(false);
    for (a, hk) in bindings {
        if matches!(a, Action::SaveReplay | Action::ShareClip)
            && !cfg.replay.enabled
            && !cfg.replay.auto_games
        {
            continue;
        }
        match snapling_win::register_hotkey(hotkey_id(a), &hk) {
            Ok(()) => info!("hotkey {a:?} = {hk}"),
            Err(e) => {
                problems.push(format!("«{}»: {e}", a.title()));
                busy.push((a, hk.clone()));
            }
        }
        if hk == Hotkey::parse("PrintScreen").expect("valid") {
            HAS_PRTSCN.set(true);
            if snapling_win::snipping_owns_printscreen() {
                if ASKED_SNIP.get() {
                    problems.push(prtscn_taken());
                } else {
                    ASK_PRTSCN.set(true);
                }
            }
        }
    }
    BUSY_KEYS.set(busy);
    problems
}

/// Combos another program held at registration, such as the old copy closing during an update.
fn retry_hotkeys() {
    BUSY_KEYS.with_borrow_mut(|keys| {
        keys.retain(|(a, hk)| {
            let free = snapling_win::register_hotkey(hotkey_id(*a), hk).is_ok();
            if free {
                info!("hotkey {a:?} = {hk}, free now");
            }
            !free
        });
    });
}

fn prtscn_taken() -> String {
    t("PrtScn сейчас открывает «Ножницы» Windows. Исправить: настройки Snapling → Горячие клавиши.")
        .into()
}

/// The questions of the start, once the tray works and nothing else goes on.
fn ask_waiting(cfg_path: &Path) {
    if !(ASK_PRTSCN.get() || ASK_WIN_SHIFT_S.get())
        || recording_busy()
        || snapling_win::overlay::is_open()
        || snapling_win::menu::is_open()
        || snapling_win::fullscreen_game()
    {
        return;
    }
    if ASK_PRTSCN.take() {
        if !take_printscreen() {
            report(&[prtscn_taken()]);
        }
    } else if ASK_WIN_SHIFT_S.take() {
        offer_snip_off(cfg_path);
    }
}

/// Asks once per run to give PrtScn from the Snipping Tool to Snapling; `true` when it is ours.
fn take_printscreen() -> bool {
    ASKED_SNIP.set(true);
    let yes = snapling_win::ask(t(
        "Клавишу PrtScn сейчас забирают «Ножницы» Windows, и снимок Snapling не открывается. \
         Отдать PrtScn Snapling?",
    ));
    yes && snapling_win::free_printscreen()
        .inspect_err(|e| warn!("PrtScn: {e}"))
        .is_ok()
}

/// Offered once ever; the hotkey settings keep the same offer.
fn offer_snip_off(path: &Path) {
    if snapling_win::snip::trouble() != Some(true) {
        return;
    }
    if let Err(e) = Config::update(path, "ui", "asked_snip", true) {
        return warn!("asked_snip: {e}");
    }
    let yes = snapling_win::ask(t(
        "Win+Shift+S может подвесить мышь на 2 минуты: в Windows нет приложения «Ножницы». \
         Отключить это сочетание? Вместе с ним отключится поиск по Win+S. Подействует после \
         перезагрузки.",
    ));
    if yes && let Err(e) = snapling_win::snip::turn(true) {
        snapling_win::warn(&e);
    }
}

fn report(problems: &[String]) {
    if REPORTED.with(|r| r.replace(problems.to_vec())) == problems {
        return;
    }
    if problems.is_empty() {
        return;
    }
    for p in problems {
        warn!("config: {p}");
    }
    let list: Vec<String> = problems.iter().map(|p| format!("• {p}")).collect();
    snapling_win::warn(&tf(
        "Настройки:\n\n{0}\n\nИзменить: меню в трее → «Настройки».",
        &[("0", &list.join("\n"))],
    ));
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Shots that are nowhere but in this process.
pub(crate) fn holds_shots() -> bool {
    UNSAVED_HELD.with_borrow(|h| !h.is_empty())
}

/// Starts the installer and leaves; `relaunch`: the new version starts by itself.
pub(crate) fn run_update(setup: &Path, relaunch: bool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const NO_WINDOW: u32 = 0x0800_0000;
    std::fs::File::open(setup).map_err(|e| e.to_string())?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let portable = crate::portable_dir(&exe).is_some();
    // Unpacked while everything still works: a bad archive closes nothing.
    let fresh = portable.then(|| unpack(setup)).transpose()?;
    // The installer refuses while the tray runs and cannot replace a running exe: the
    // others go first, this process leaves only after the installer has started.
    let others = format!("PID ne {}", std::process::id());
    let _ = std::process::Command::new("taskkill")
        .args(["/F", "/IM"])
        // A portable copy may have another name.
        .arg(exe.file_name().unwrap_or("snapling.exe".as_ref()))
        .args(["/FI", &others])
        .creation_flags(NO_WINDOW)
        .status();
    std::thread::sleep(std::time::Duration::from_millis(500));
    if let Some(fresh) = fresh {
        replace_files(&fresh, &exe)?;
        if relaunch && let Err(e) = std::process::Command::new(&exe).spawn() {
            // Not allowed to run here: the old one goes back to its place.
            let _ = std::fs::remove_file(&exe);
            let _ = std::fs::rename(old_exe(&exe), &exe);
            return Err(e.to_string());
        }
        std::process::exit(0);
    }
    match std::process::Command::new(setup)
        .args([
            "/VERYSILENT",
            "/NOCANCEL",
            "/SUPPRESSMSGBOXES",
            "/MERGETASKS=!autostart,!desktop",
        ])
        .args((!relaunch).then_some("/NOLAUNCH=1"))
        // Started again when the installer fails.
        .arg(format!("/BACK={}", exe.display()))
        .spawn()
    {
        Ok(_) => std::process::exit(0),
        Err(e) => Err(e.to_string()),
    }
}

/// The folder of a portable version from its archive; the program in it has started once.
fn unpack(zip: &Path) -> Result<PathBuf, String> {
    use std::os::windows::process::CommandExt;
    const NO_WINDOW: u32 = 0x0800_0000;
    let to = zip.with_extension("new");
    let _ = std::fs::remove_dir_all(&to);
    std::fs::create_dir_all(&to).map_err(|e| e.to_string())?;
    // Part of Windows since 10; by its full path, so that nothing else is run in its place.
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let done = std::process::Command::new(Path::new(&root).join(r"System32\tar.exe"))
        .arg("-xf")
        .arg(zip)
        .arg("-C")
        .arg(&to)
        .creation_flags(NO_WINDOW)
        .status();
    let dir = to.join("Snapling");
    let works = done.is_ok_and(|s| s.success())
        && std::process::Command::new(dir.join("snapling.exe"))
            .arg("--version")
            .status()
            .is_ok_and(|s| s.success());
    if works {
        Ok(dir)
    } else {
        Err(t("Архив обновления не распаковался").into())
    }
}

/// Where the program goes while a new one takes its place: a running exe can only be renamed.
fn old_exe(exe: &Path) -> PathBuf {
    exe.with_extension("old")
}

/// Puts the new portable files over the old ones; settings in `data` are not touched. When the
/// program itself cannot be replaced, the old one is back in its place.
fn replace_files(fresh: &Path, exe: &Path) -> Result<(), String> {
    let old = old_exe(exe);
    let _ = std::fs::remove_file(&old);
    let fail = |e: std::io::Error| {
        tf(
            "Не удалось заменить файлы в папке программы ({e})",
            &[("e", &e)],
        )
    };
    // Whole and on the disk before the old one moves: power may go at any moment.
    let part = exe.with_extension("part");
    let copied = std::fs::copy(fresh.join("snapling.exe"), &part).and_then(|_| {
        let file = std::fs::OpenOptions::new().write(true).open(&part)?;
        file.sync_all()
    });
    if let Err(e) = copied.and_then(|()| std::fs::rename(exe, &old)) {
        let _ = std::fs::remove_file(&part);
        return Err(fail(e));
    }
    if let Err(e) = std::fs::rename(&part, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(fail(e));
    }
    let dir = exe.parent().unwrap_or(exe);
    for name in ["LICENSE.txt", "THIRD_PARTY_NOTICES.md"] {
        let _ = std::fs::copy(fresh.join(name), dir.join(name));
    }
    Ok(())
}

/// After an update: the old program can be deleted only once it has left, so this also waits for
/// it to let go of the hotkeys.
fn drop_old_exe() {
    let Ok(old) = std::env::current_exe().map(|e| old_exe(&e)) else {
        return;
    };
    for _ in 0..50 {
        if !old.exists() || std::fs::remove_file(&old).is_ok() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

pub fn run() {
    snapling_win::set_dpi_aware();
    drop_old_exe();
    // `SNAP_SECOND` lets a debug build run beside the installed one.
    let second = cfg!(debug_assertions) && std::env::var_os("SNAP_SECOND").is_some();
    if !second && !snapling_win::single_instance() {
        // The windows of this copy would write settings the running tray never reads.
        if !snapling_win::is_same_copy(&app_dir("APPDATA")) {
            info!("another copy is running");
            snapling_win::warn(t(
                "Уже запущена другая копия Snapling, у неё свои настройки. Выйди из неё через значок в трее, и эта откроется сама.",
            ));
            for _ in 0..120 {
                std::thread::sleep(std::time::Duration::from_millis(500));
                if snapling_win::single_instance() {
                    return tray();
                }
                // Launched twice meanwhile: the other one is already in place.
                if snapling_win::is_same_copy(&app_dir("APPDATA")) {
                    return;
                }
            }
            return;
        }
        info!("already running: showing the window");
        if !snapling_win::focus_app_window(None)
            && !snapling_win::signal_running()
            && let Ok(exe) = std::env::current_exe()
        {
            let _ = std::process::Command::new(exe).arg("--gallery").spawn();
        }
        return;
    }
    tray();
}

/// The tray itself, once it is the only one.
fn tray() {
    snapling_win::mark_copy(&app_dir("APPDATA"));
    let _ = std::fs::remove_dir_all(edit_dir());
    // A portable copy opened once must not take over the autostart of the installed one.
    if cfg!(not(debug_assertions)) && !crate::update_win::portable() {
        snapling_win::refresh_autostart();
    }
    info!(
        "{} {} start",
        snapling_core::APP_NAME,
        snapling_core::VERSION
    );

    let cfg_dir = app_dir("APPDATA");
    let cfg_path = cfg_dir.join("config.toml");
    // The text, not its time: on a FAT stick two changes within two seconds share one.
    let mut cfg_text = std::fs::read(&cfg_path).unwrap_or_default();
    let mut cfg = Config::load_or_create(&cfg_path).unwrap_or_else(|e| {
        snapling_win::warn(&tf(
            "Ошибка в config.toml, используются настройки по умолчанию.\n{e}",
            &[("e", &e)],
        ));
        Config::default()
    });
    let notice = Config::take_notice();
    if let Some(notice) = &notice {
        snapling_win::warn(notice);
    }
    if let Err(e) = snapling_win::overlay::init() {
        error!("overlay init: {e}");
    }
    if let Err(e) = snapling_win::toast::init() {
        error!("toast init: {e}");
    }
    if let Err(e) = snapling_win::update_ui::init() {
        error!("update card init: {e}");
    }
    if let Err(e) = snapling_win::menu::init() {
        error!("menu init: {e}");
    }
    if let Err(e) = snapling_win::countdown::init() {
        error!("countdown init: {e}");
    }
    snapling_win::overlay::on_prefs(save_prefs);
    snapling_win::overlay::on_lookup(snapling_win::overlay::Reader {
        read: crate::live::read,
        langs: crate::live::langs,
        copy: copy_live,
        stop_fetch: crate::live::stop_fetch,
    });
    if let Err(e) = snapling_win::live_area::init(crate::live::follow) {
        error!("live area init: {e}");
    }
    if let Err(e) = snapling_win::rec_ui::init() {
        error!("recording init: {e}");
    }
    if let Err(e) = snapling_win::replay_ui::init() {
        error!("replay badge init: {e}");
    }
    apply_config(&cfg);
    let now = history::time_string(snapling_win::local_stamp());
    match history::prune(&history_file(), &now, cfg.history.keep_days) {
        Ok(old) if old.is_empty() => {}
        Ok(old) => {
            info!("gallery: {} old entries dropped", old.len());
            let files: Vec<String> = old
                .iter()
                .flat_map(|e| history::files_of(Path::new(&e.path)))
                .collect();
            if cfg.history.delete_files && !files.is_empty() {
                std::thread::spawn(move || match snapling_win::to_recycle_bin(&files) {
                    Ok(()) => info!("gallery: {} files to the recycle bin", files.len()),
                    Err(e) => warn!("gallery: {e}"),
                });
            }
        }
        Err(e) => warn!("gallery: {e}"),
    }

    let mut tray_mode = cfg.ui.tray_icon;
    let mut white = tray_white(tray_mode);
    let mut dotted = (replay_running(), false);
    let tray = match TrayIconBuilder::new()
        .with_tooltip(snapling_core::APP_NAME)
        .with_icon(tray_icon(white, replay_running(), false))
        .build()
    {
        Ok(t) => t,
        Err(e) => {
            error!("tray: {e}");
            snapling_win::warn_wait(&tf("Не удалось создать значок в трее: {e}", &[("e", &e)]));
            return;
        }
    };
    unsafe { SetTimer(None, 0, CONFIG_POLL_MS, None) };
    let mut window = Window::default();
    let mut double = false;
    let mut welcome_window = Window::default();
    if notice.is_some() {
        // Defaults in place of a damaged file: nothing is written over it unasked.
    } else if !cfg.ui.welcomed {
        welcome_window.open("--welcome");
        if let Err(e) = Config::update(&cfg_path, "ui", "welcomed", true) {
            warn!("welcome: {e}");
        }
    } else {
        ASK_WIN_SHIFT_S.set(!cfg.ui.asked_snip);
    }

    recover_recording();
    snapling_win::watch_show();
    crate::update_win::start();
    let mut menu_open = false;
    let mut ticks = 0u32;
    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        match msg.message {
            snapling_win::WM_SHOW => window.show(true, None),
            snapling_win::record::WM_JOB_DONE => {
                poll_unsaved();
                finish_jobs();
                poll_replay();
                poll_exports();
                poll_upload();
            }
            WM_HOTKEY if msg.wParam.0 as i32 == RECORD_GO => {
                if let Some((area, app, _)) = WAITING.with(|w| w.borrow_mut().take()) {
                    begin_recording(area, app);
                }
            }
            WM_HOTKEY => {
                if let Some(a) = Action::ALL
                    .into_iter()
                    .find(|a| hotkey_id(*a) == msg.wParam.0 as i32)
                {
                    run_action(a);
                }
            }
            // Live reload: a saved config.toml applies without restart.
            WM_TIMER if msg.hwnd.is_invalid() => {
                ticks += 1;
                crate::update_win::tick(&cfg);
                if NO_TEXT.swap(false, Ordering::Relaxed) {
                    notify_warn(t("Текст не найден"), "");
                }
                if is_recording()
                    && let Some(at) = snapling_win::record::take_first_frame()
                {
                    snapling_win::rec_ui::began(at);
                    MARKS_REC.with_borrow_mut(|m| m.began = Some(at));
                }
                let slept = snapling_win::record::take_slept();
                if !slept.is_zero() && is_recording() {
                    snapling_win::rec_ui::slept(slept);
                    MARKS_REC.with_borrow_mut(|m| m.paused += slept);
                }
                // `SNAP_MENU` opens the tray menu of a debug build, where nothing can click the icon.
                if cfg!(debug_assertions)
                    && ticks.is_multiple_of(5)
                    && !snapling_win::menu::is_open()
                    && std::env::var_os("SNAP_MENU").is_some()
                {
                    let rows = menu_rows(&cfg, is_recording(), menu_open);
                    snapling_win::menu::show(rows, menu_light(&cfg));
                }
                // Recording time and size, the age and picture of the last shot.
                if ticks.is_multiple_of(2) && snapling_win::menu::is_open() {
                    snapling_win::menu::refresh(menu_rows(&cfg, is_recording(), menu_open));
                }
                if ticks.is_multiple_of(5) {
                    if crate::crash::take_spent() {
                        warn!("memory is out, the spare block is gone");
                        notify_memory(
                            MemoryCard::Low,
                            t("Память почти кончилась"),
                            &format!(
                                "{} {}",
                                t("Закрой что-нибудь тяжёлое."),
                                snapling_win::mem::blame()
                            ),
                            || {},
                        );
                    }
                    crate::crash::refill();
                    retry_hotkeys();
                    // Windows may take PrtScn back while Snapling runs.
                    if HAS_PRTSCN.get()
                        && !ASKED_SNIP.get()
                        && snapling_win::snipping_owns_printscreen()
                    {
                        ASK_PRTSCN.set(true);
                    }
                    poll_game(&cfg);
                    snapling_win::refresh_taskbar_light();
                }
                ask_waiting(&cfg_path);
                if ticks.is_multiple_of(3)
                    && let Ok(now) = std::fs::read(&cfg_path)
                    && now != cfg_text
                {
                    cfg_text = now;
                    match Config::reload(&cfg_path) {
                        Ok(new) => {
                            info!("config reloaded");
                            crate::ui::apply_language(&new.ui.language);
                            apply_config(&new);
                            tray_mode = new.ui.tray_icon;
                            cfg = new;
                        }
                        Err(e) => {
                            warn!("config: {e}");
                            snapling_win::warn(&tf(
                                "Ошибка в config.toml, оставлены прежние настройки.\n{e}",
                                &[("e", &e)],
                            ));
                        }
                    }
                }
            }
            _ => {}
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } = ev
            {
                snapling_win::menu::close();
                window.show(true, None);
                double = true;
            } else if let TrayIconEvent::Click {
                button_state: MouseButtonState::Down,
                ..
            } = ev
            {
                double = false;
            } else if let TrayIconEvent::Click {
                button: MouseButton::Left | MouseButton::Right,
                button_state: MouseButtonState::Up,
                ..
            } = ev
            {
                // The release that ends a double click.
                if std::mem::take(&mut double) {
                    continue;
                }
                menu_open = false;
                snapling_win::menu::show(
                    menu_rows(&cfg, is_recording(), menu_open),
                    menu_light(&cfg),
                );
            }
        }
        if crate::update_win::pressed() {
            crate::update_win::tick(&cfg);
        }
        window.retry();
        if let Some(tab) = ASK_SETTINGS.take() {
            window.show(false, Some(tab));
        }
        if let Some(file) = ASK_FILE.take() {
            crate::ui::state_set_str("ask_file", &file.to_string_lossy());
            window.show(true, None);
        }
        match snapling_win::replay_ui::asked() {
            Some(BadgeAsk::Save) => {
                save_replay();
            }
            Some(BadgeAsk::Folder) => open_shots_folder(),
            Some(BadgeAsk::Settings) => window.show(false, Some("Replay")),
            Some(BadgeAsk::Stop) => toggle_replay(&mut cfg),
            Some(BadgeAsk::Moved(x, y)) => {
                let at = vec![i64::from(x), i64::from(y)];
                if let Err(e) = Config::update(&crate::ui::config_path(), "replay", "badge_pos", at)
                {
                    warn!("config: {e}");
                }
            }
            None => {}
        }
        if let Some([x, y]) = snapling_win::toast::moved() {
            let at = vec![i64::from(x), i64::from(y)];
            let pairs: [(&str, toml::Value); 2] =
                [("toast_pos", at.into()), ("toast_corner", "free".into())];
            if let Err(e) = Config::update_many(&crate::ui::config_path(), "capture", &pairs) {
                warn!("config: {e}");
            }
        }
        if let Some(ask) = snapling_win::rec_ui::asked() {
            RECORDING.with(|r| {
                if let Some((run, _)) = r.borrow().as_ref() {
                    match ask {
                        Ask::Stop => run.stop(),
                        Ask::Pause => {
                            let on = run.toggle_pause();
                            MARKS_REC.with_borrow_mut(|m| m.pause(on));
                            snapling_win::rec_ui::set_paused(on);
                        }
                        Ask::Cancel => run.cancel(),
                    }
                }
            });
        }
        let want = tray_white(tray_mode);
        let (dot, update) = (replay_running(), crate::update_win::menu_line().is_some());
        if want != white || (dot, update) != dotted {
            white = want;
            dotted = (dot, update);
            let _ = tray.set_icon(Some(tray_icon(white, dot, update)));
            let tip = if dot {
                let state = if GAME_ON.get() {
                    t("Игровой режим: повтор пишется")
                } else {
                    t("Повтор включён")
                };
                format!("{} · {}", snapling_core::APP_NAME, state)
            } else if update {
                format!("{} · {}", snapling_core::APP_NAME, t("есть обновление"))
            } else {
                snapling_core::APP_NAME.to_string()
            };
            let _ = tray.set_tooltip(Some(tip));
        }
        let mut again = false;
        match snapling_win::menu::picked() {
            Some(MenuIcon::Region) => run_action(Action::CaptureRegion),
            Some(MenuIcon::Window) => run_action(Action::CaptureWindow),
            Some(MenuIcon::Translate) => run_action(Action::TranslateText),
            Some(MenuIcon::CancelRecord) => RECORDING.with(|r| {
                if let Some((run, _)) = r.borrow().as_ref() {
                    run.cancel();
                }
            }),
            Some(MenuIcon::RecordOpts) => {
                menu_open = !menu_open;
                again = true;
            }
            Some(MenuIcon::Opt(10)) => {
                window.show(false, Some("Record"));
            }
            Some(MenuIcon::Replay) => {
                toggle_replay(&mut cfg);
                again = true;
            }
            Some(MenuIcon::SaveReplay) => run_action(Action::SaveReplay),
            Some(MenuIcon::Pause) => {
                RECORDING.with(|r| {
                    if let Some((run, _)) = r.borrow().as_ref() {
                        let on = run.toggle_pause();
                        MARKS_REC.with_borrow_mut(|m| m.pause(on));
                        snapling_win::rec_ui::set_paused(on);
                    }
                });
                again = true;
            }
            Some(MenuIcon::Seconds(n)) => {
                match Config::update(&crate::ui::config_path(), "capture", "delay", i64::from(n)) {
                    Ok(()) => {
                        cfg.capture.delay = n;
                        DELAY.set(n);
                    }
                    Err(e) => warn!("config: {e}"),
                }
                again = true;
            }
            Some(MenuIcon::RecordScreen) => run_action(Action::RecordScreen),
            Some(MenuIcon::Opt(code)) => {
                set_record_option(&mut cfg, code);
                again = true;
            }
            Some(MenuIcon::Screen) => run_action(Action::CaptureScreen),
            Some(MenuIcon::Repeat) => run_action(Action::RepeatRegion),
            Some(MenuIcon::Delay) => run_action(Action::DelayedRegion),
            Some(MenuIcon::Record) => run_action(Action::Record),
            Some(MenuIcon::Scroll) => run_action(Action::LongShot),
            Some(MenuIcon::Text) => run_action(Action::RecognizeText),
            Some(MenuIcon::Update) => {
                crate::update_win::open_card();
                crate::update_win::tick(&cfg);
            }
            Some(MenuIcon::LastOpen | MenuIcon::History) => window.show(true, None),
            Some(
                what @ (MenuIcon::LastCopy
                | MenuIcon::LastEdit
                | MenuIcon::LastTranslate
                | MenuIcon::LastPin
                | MenuIcon::LastPlay
                | MenuIcon::LastCut
                | MenuIcon::LastFolder),
            ) => last_action(what),
            Some(MenuIcon::Folder) => open_shots_folder(),
            Some(MenuIcon::Settings) => window.show(false, None),
            Some(MenuIcon::Quit) => unsafe { PostQuitMessage(0) },
            None => {}
        }
        if again {
            snapling_win::menu::reshow(
                menu_rows(&cfg, is_recording(), menu_open),
                menu_light(&cfg),
            );
        }
    }
    QUITTING.set(true);
    if let Some((run, app)) = RECORDING.with(|r| r.borrow_mut().take()) {
        run.stop();
        // An MP4 without its end is unreadable.
        while !run.finished() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        RECORDING.with(|r| *r.borrow_mut() = Some((run, app)));
        finish_jobs();
    }
    if let Some(run) = REPLAY.with(|r| r.borrow_mut().take()) {
        run.stop();
    }
    // Drops the card of a deleted recording, which sends it to the recycle bin.
    snapling_win::toast::close();
    for bin in std::mem::take(&mut *BINNING.lock().unwrap_or_else(|e| e.into_inner())) {
        let _ = bin.join();
    }
    for shot in std::mem::take(&mut *UNSAVED.lock().unwrap_or_else(|e| e.into_inner())) {
        copy(&shot.img, Instant::now());
    }
    // Older ones get a last try, but leave the clipboard alone.
    save_again();
    for save in std::mem::take(&mut *BINNING.lock().unwrap_or_else(|e| e.into_inner())) {
        let _ = save.join();
    }
    crate::update_win::on_exit();
    info!("exit");
}

#[cfg(test)]
mod portable_tests {
    use super::*;

    #[test]
    fn portable_files_change_places() {
        let dir = std::env::temp_dir().join(format!("snapling-swap-{}", std::process::id()));
        let fresh = dir.join("fresh");
        std::fs::create_dir_all(dir.join("data")).unwrap();
        std::fs::create_dir_all(&fresh).unwrap();
        // The user may have given the program another name.
        let exe = dir.join("my snap.exe");
        std::fs::write(&exe, "old").unwrap();
        std::fs::write(dir.join("data/config.toml"), "mine").unwrap();
        let read = |p: &Path| std::fs::read_to_string(p).unwrap();
        // Nothing to put in its place: the old one stays.
        assert!(replace_files(&fresh, &exe).is_err());
        assert_eq!(read(&exe), "old");
        std::fs::write(fresh.join("snapling.exe"), "new").unwrap();
        std::fs::write(fresh.join("LICENSE.txt"), "text").unwrap();
        replace_files(&fresh, &exe).unwrap();
        assert_eq!(read(&exe), "new");
        assert_eq!(read(&old_exe(&exe)), "old");
        assert_eq!(read(&dir.join("LICENSE.txt")), "text");
        assert_eq!(read(&dir.join("data/config.toml")), "mine");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
