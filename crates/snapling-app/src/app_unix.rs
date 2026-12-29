//! Linux and macOS. No process waits for keys: compositors bind a key to `snapling --region`,
//! so every action is one short run; the tray only starts such runs.

use crate::app_dir;
use snapling_core::config::{Action, Config, Engine, Format, RecordFormat, Save};
use snapling_core::i18n::{t, tf};
use snapling_core::record::{Added, Stitcher};
use snapling_core::selection::Point;
use snapling_core::selection::Rect;
use snapling_core::sound::{self, Sound};
use snapling_core::storage::{self, Stamp};
use snapling_core::{annotate, history};
use snapling_overlay::{Options, Outcome, Shot};
use snapling_translate::paddle;
use snapling_unix as unix;
use std::path::{Path, PathBuf};

const LOG_MAX_BYTES: u64 = 5 * 1024 * 1024;
#[cfg(target_os = "linux")]
const UPDATE_EVERY: std::time::Duration = std::time::Duration::from_secs(6 * 3600);

fn log_path() -> PathBuf {
    app_dir("STATE").join("snapling.log")
}

fn init_log() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let path = log_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let too_big = std::fs::metadata(&path).is_ok_and(|m| m.len() > LOG_MAX_BYTES);
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(!too_big)
            .write(true)
            .truncate(too_big)
            .open(&path);
        if let Ok(file) = file {
            crate::crash::set_log(&file);
            let _ = tracing_subscriber::fmt()
                .with_writer(std::sync::Mutex::new(file))
                .try_init();
        }
        std::panic::set_hook(Box::new(|p| {
            let thread = std::thread::current();
            let trace = std::backtrace::Backtrace::force_capture();
            tracing::error!(
                "panic in thread {}: {p}\n{trace}",
                thread.name().unwrap_or("?")
            );
            eprintln!("snapling: panic: {p}");
        }));
    });
}

fn config() -> Config {
    Config::load_or_create(&crate::ui::config_path()).unwrap_or_default()
}

/// History is state: `~/.local/state/snapling`. Moves the file from data once, where it lived.
fn history_file() -> PathBuf {
    let path = app_dir("STATE").join("history.jsonl");
    let old = app_dir("LOCALAPPDATA").join("history.jsonl");
    if !path.exists() && old.exists() && std::fs::create_dir_all(app_dir("STATE")).is_ok() {
        let _ = std::fs::rename(&old, &path);
    }
    path
}

fn models_dir() -> PathBuf {
    app_dir("LOCALAPPDATA").join("models")
}

fn temp_dir() -> PathBuf {
    app_dir("CACHE").join("edit")
}

fn play(cfg: &Config, s: Sound) {
    if cfg.sound.enabled
        && let Ok(wav) = sound::load(&cfg.sound, s)
    {
        let _ = unix::play(&wav);
    }
}

fn save_dir(save: &Save) -> Result<PathBuf, String> {
    let dir = match save.dir.trim() {
        "" => unix::pictures_dir().map(|p| p.join("Snapling")),
        d => Some(PathBuf::from(d)),
    }
    .ok_or(t("папка «Изображения» не найдена — укажи [save] dir"))?;
    match storage::shape_error(&dir) {
        Some(e) => Err(e),
        None => Ok(dir),
    }
}

/// Local time; `date` saves a timezone table in here.
fn stamp() -> Stamp {
    let text = std::process::Command::new("date")
        .arg("+%Y %m %d %H %M %S")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    let mut parts = text
        .split_whitespace()
        .map(|p| p.parse::<u16>().unwrap_or(0));
    let mut next = || parts.next().unwrap_or(0);
    Stamp {
        year: next(),
        month: next() as u8,
        day: next() as u8,
        hour: next() as u8,
        minute: next() as u8,
        second: next() as u8,
    }
}

fn remember(path: &Path, width: u32, height: u32, kind: &str, text: &str) {
    let entry = history::Entry::new(
        history::time_string(stamp()),
        &path.to_string_lossy(),
        (width, height),
        "",
        kind,
        text,
    );
    let _ = history::append(&history_file(), &entry);
}

fn save(cfg: &Config, img: &Shot, kind: &str) -> Result<PathBuf, String> {
    let dir = storage::prepare_dir(&save_dir(&cfg.save)?)?;
    let name = storage::render_name(&cfg.save.name, stamp(), "");
    let path = storage::save_bgra(
        &img.bgra,
        img.width,
        img.height,
        &dir,
        &name,
        cfg.save.format,
        cfg.save.jpeg_quality,
    )?;
    remember(&path, img.width, img.height, kind, "");
    Ok(path)
}

pub(crate) fn copy_shot(bgra: &[u8], width: u32, height: u32) -> Result<(), String> {
    unix::copy_png(&storage::encode_png(bgra, width, height)?)
}

fn fail(cfg: &Config, e: &str) {
    play(cfg, Sound::Error);
    unix::warn(e);
}

/// What the usual shot does: clipboard, the sound, the folder, the notification.
fn deliver(cfg: &Config, img: &Shot, kind: &str, force_copy: bool) {
    play(cfg, Sound::Capture);
    let copied = force_copy || cfg.capture.copy;
    if copied && let Err(e) = copy_shot(&img.bgra, img.width, img.height) {
        return fail(cfg, &e);
    }
    let saved = cfg.save.auto_save.then(|| save(cfg, img, kind));
    if let Some(Err(e)) = &saved {
        return fail(cfg, e);
    }
    if cfg.capture.toast {
        let body = saved
            .and_then(Result::ok)
            .map_or(String::new(), |p| p.display().to_string());
        let title = if copied {
            t("Снимок скопирован")
        } else {
            t("Снимок сохранён")
        };
        unix::notify(title, &body);
    }
    if cfg.capture.open_editor {
        open_editor(img, &[], false);
    }
}

/// «Редактор»: auto save writes the picture with its drawings first, the editor counts on it.
fn edit(cfg: &Config, img: &Shot, layers: Option<(Vec<u8>, Vec<annotate::Element>)>) {
    let failed = cfg.save.auto_save.then(|| save(cfg, img, "region").err());
    let failed = failed.flatten();
    if let Some(e) = &failed {
        unix::warn(e);
    }
    match layers {
        Some((bgra, elements)) => {
            let clean = Shot {
                bgra,
                ..img.clone()
            };
            open_editor(&clean, &elements, failed.is_some());
        }
        None => open_editor(img, &[], failed.is_some()),
    }
}

fn spawn_self(flag: &str, path: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let started = std::process::Command::new(exe).arg(flag).arg(path).spawn();
    started.map(|_| ()).map_err(|e| e.to_string())
}

fn temp_file(extension: &str) -> Result<PathBuf, String> {
    let dir = temp_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    Ok(dir.join(format!("{nanos}.{extension}")))
}

fn open_editor(img: &Shot, elements: &[annotate::Element], unsaved: bool) {
    let opened = temp_file("raw").and_then(|path| {
        let started = annotate::write_elements(&path, elements)
            .and_then(|()| annotate::write_raw(&path, &img.bgra, img.width, img.height, ""))
            .and_then(|()| std::env::current_exe())
            .and_then(|exe| {
                let mut editor = std::process::Command::new(exe);
                editor.arg("--edit").arg(&path);
                if unsaved {
                    editor.env(crate::editor::UNSAVED_ENV, "1");
                }
                editor.spawn()
            });
        if started.is_err() {
            let _ = std::fs::remove_file(&path);
            let _ = std::fs::remove_file(annotate::doc_path(&path));
        }
        started.map(|_| ()).map_err(|e| e.to_string())
    });
    if let Err(e) = opened {
        unix::warn(&e);
    }
}

fn pin(img: &Shot) -> Result<(), String> {
    let path = temp_file("png")?;
    std::fs::write(
        &path,
        storage::encode_png(&img.bgra, img.width, img.height)?,
    )
    .map_err(|e| e.to_string())?;
    spawn_self("--pin", &path)
}

/// `snapling --pin <file>`: blocks until the pin is closed; a file from `temp_dir` then goes.
pub fn run_pin(path: &Path) {
    init_log();
    let res = storage::load_bgra(path).and_then(|(bgra, width, height)| {
        crate::pin_ui::run(Shot {
            x: 0,
            y: 0,
            width,
            height,
            bgra,
        })
    });
    if path.starts_with(temp_dir()) {
        let _ = std::fs::remove_file(path);
    }
    if let Err(e) = res {
        unix::warn(&e);
    }
}

/// OCR has one engine here: PaddleOCR, its model fetched on first use.
fn read_words(
    bgra: &[u8],
    width: u32,
    height: u32,
) -> Result<(String, Vec<snapling_core::table::Word>), String> {
    let models = models_dir();
    // The user asked for text: the model (~11 MB, once) comes without a question.
    if !paddle::installed(&models) {
        let progress = snapling_translate::Progress::default();
        paddle::download(&models, &proxies(), &progress)?;
    }
    paddle::recognize(&models, bgra, width, height)
}

fn recognize(cfg: &Config, img: &Shot, translate: bool) {
    if translate {
        if let Err(e) = crate::photo_ui::spawn(&img.bgra, img.width, img.height) {
            unix::warn(&e);
        }
        return;
    }
    let (text, words) = match read_words(&img.bgra, img.width, img.height) {
        Ok((t, _)) if t.trim().is_empty() => return play(cfg, Sound::Error),
        Ok(t) => t,
        Err(e) => return fail(cfg, &tf("Не удалось распознать текст.\n{e}", &[("e", &e)])),
    };
    remember(Path::new(""), img.width, img.height, "ocr", &text);
    if let Err(e) = unix::copy_text(&text) {
        return fail(cfg, &e);
    }
    play(cfg, Sound::Copy);
    if !cfg.ocr.panel {
        return;
    }
    let opened = temp_file("txt").and_then(|path| {
        std::fs::write(&path, &text).map_err(|e| e.to_string())?;
        if let Some(t) = snapling_core::table::table(&words) {
            let cells = snapling_core::table::tsv(&t);
            std::fs::write(path.with_extension("tsv"), cells).map_err(|e| e.to_string())?;
        }
        spawn_self("--text", &path)
    });
    if let Err(e) = opened {
        unix::warn(&e);
    }
}

fn area_of(img: &Shot) -> Rect {
    Rect {
        left: img.x,
        top: img.y,
        width: img.width as i32,
        height: img.height as i32,
    }
}

fn not_recording() -> Result<(), String> {
    match unix::recording() {
        Some(_) => Err(t("Запись уже идёт.").to_string()),
        None => Ok(()),
    }
}

fn start_recording(cfg: &Config, cap: &unix::Capture, img: &Shot) -> Result<(), String> {
    not_recording()?;
    let dir = storage::prepare_dir(&save_dir(&cfg.save)?)?;
    let name = storage::render_name(&cfg.save.name, stamp(), "");
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let (video, gif) = match cfg.record.format {
        RecordFormat::Mp4 => (storage::unique(storage::with_ext(&path, "mp4")), None),
        RecordFormat::Gif => (
            temp_file("mp4")?,
            Some(storage::unique(storage::with_ext(&path, "gif"))),
        ),
    };
    unix::start_recording(
        area_of(img),
        cap.origin,
        cap.scale,
        cfg.record.fps,
        &video,
        gif,
        cfg.record.system_audio,
        cfg.record.mic,
    )?;
    play(cfg, Sound::Capture);
    unix::notify(
        t("Запись области"),
        t("Идёт запись. Нажми то же сочетание, чтобы остановить."),
    );
    Ok(())
}

fn stop_recording(cfg: &Config, run: unix::Running) {
    recorded(cfg, unix::stop_recording(run));
}

#[cfg(target_os = "linux")]
fn start_replay(cfg: &Config) {
    unix::replay_stop();
    if !cfg.replay.enabled || !unix::have_gsr() {
        return;
    }
    let started = save_dir(&cfg.save)
        .and_then(|d| storage::prepare_dir(&d))
        .and_then(|dir| {
            unix::replay_start(
                cfg.replay.seconds,
                cfg.replay.fps,
                &dir,
                cfg.record.system_audio,
                cfg.replay.mic,
            )
        });
    if let Err(e) = started {
        tracing::warn!("replay: {e}");
        unix::warn(&e);
    }
}

fn recorded(cfg: &Config, res: Result<PathBuf, String>) {
    match res {
        Ok(path) => {
            remember(&path, 0, 0, "record", "");
            if cfg.capture.copy {
                let _ = unix::copy_file(&path);
            }
            play(cfg, Sound::Copy);
            unix::notify(t("Запись области"), &path.display().to_string());
        }
        Err(e) => fail(cfg, &tf("Запись не удалась.\n{e}", &[("e", &e)])),
    }
}

const SCROLL_STEPS: usize = 200;
const SCROLL_WAIT: std::time::Duration = std::time::Duration::from_millis(220);
const MAX_ROWS: usize = 32_000;

fn long_shot(cap: &unix::Capture, img: &Shot) -> Result<Shot, String> {
    not_recording()?;
    let area = area_of(img);
    let (origin, scale) = (cap.origin, cap.scale);
    let size = img.width as usize * img.height as usize * 4;
    let bad = || t("Снимок не прочитан").to_string();
    let first = unix::capture_area(area, origin, scale)?;
    if first.len() != size {
        return Err(bad());
    }
    let mut stitched = Stitcher::new(&first, img.width, img.height);
    for _ in 0..SCROLL_STEPS {
        if stitched.rows() >= MAX_ROWS {
            break;
        }
        unix::scroll_down(area, origin, scale)?;
        std::thread::sleep(SCROLL_WAIT);
        let frame = unix::capture_area(area, origin, scale)?;
        if frame.len() != size {
            return Err(bad());
        }
        if !matches!(stitched.add(&frame), Added::Grew(_)) {
            break;
        }
    }
    let (bgra, width, height) = stitched.finish();
    Ok(Shot {
        x: img.x,
        y: img.y,
        width,
        height,
        bgra,
    })
}

fn after(cfg: &Config, cap: &unix::Capture, img: Shot, outcome: Outcome) -> Result<(), String> {
    match outcome {
        Outcome::Copy => deliver(cfg, &img, "region", true),
        Outcome::Save => {
            play(cfg, Sound::Capture);
            save(cfg, &img, "region")?;
        }
        Outcome::Edit => edit(cfg, &img, None),
        Outcome::Qr => crate::qr_ui::spawn(&img.bgra, img.width, img.height)?,
        Outcome::Text => recognize(cfg, &img, false),
        Outcome::Translate => recognize(cfg, &img, true),
        Outcome::Pin => {
            play(cfg, Sound::Capture);
            pin(&img)?;
        }
        Outcome::Record => start_recording(cfg, cap, &img)?,
        Outcome::Follow => {}
        Outcome::Scroll => {
            let long = long_shot(cap, &img)?;
            deliver(cfg, &long, "long", false);
        }
        Outcome::Color | Outcome::ColorAs(_) => {
            let format = match outcome {
                Outcome::ColorAs(f) => f,
                _ => cfg.capture.color_format,
            };
            let rgb = [img.bgra[2], img.bgra[1], img.bgra[0]];
            unix::copy_text(&format.text(rgb))?;
            play(cfg, Sound::Copy);
        }
    }
    Ok(())
}

/// `false` when the selection was cancelled.
fn region(cfg: &Config, auto: Option<Outcome>) -> Result<bool, String> {
    if unix::kde_wayland() {
        if matches!(auto, Some(Outcome::Record | Outcome::Scroll)) {
            return Err(unix::kde_unsupported().into());
        }
        let Some(cap) = unix::kde_capture("--region")? else {
            return Ok(false);
        };
        match auto {
            Some(outcome) => after(cfg, &cap, cap.shot.clone(), outcome)?,
            None => deliver(cfg, &cap.shot, "region", false),
        }
        return Ok(true);
    }
    let cap = unix::capture()?;
    let opts = Options {
        scale: 0.0,
        auto,
        instant: cfg.capture.instant_copy,
        loupe: cfg.capture.loupe,
        picker: cfg.capture.picker,
        color_format: cfg.capture.color_format,
        blur: annotate::BlurStyle {
            gauss: cfg.blur.gauss,
            strength: cfg.blur.strength.min(2),
        },
        style: cfg.draw.style(),
        targets: cap.targets.clone(),
        rail_at: cfg.capture.rail.map(|[x, y]| Point { x, y }),
        translate: cfg.capture.translate,
        target: snapling_translate::lang_code(&cfg.translate.target),
        langs: Some(crate::live::langs),
        copy_text: Some(|text| {
            unix::copy_text(text)
                .inspect_err(|e| tracing::error!("copy translation: {e}"))
                .is_ok()
        }),
        stop_fetch: Some(crate::live::stop_fetch),
        ..Options::default()
    };
    let ended = snapling_overlay::run(cap.shot.clone(), opts, Some(crate::live::read))?;
    let path = crate::ui::config_path();
    let prefs = ended.prefs;
    if prefs.picker != cfg.capture.picker {
        Config::update(&path, "capture", "picker", prefs.picker)?;
    }
    if prefs.color_format != cfg.capture.color_format {
        Config::update(&path, "capture", "color_format", prefs.color_format.key())?;
    }
    if prefs.translate != cfg.capture.translate {
        Config::update(&path, "capture", "translate", prefs.translate)?;
    }
    if prefs.target != snapling_translate::lang_code(&cfg.translate.target) {
        Config::update(&path, "translate", "target", prefs.target)?;
    }
    if prefs.blur.gauss != cfg.blur.gauss {
        Config::update(&path, "blur", "gauss", prefs.blur.gauss)?;
    }
    if prefs.blur.strength != cfg.blur.strength {
        Config::update(&path, "blur", "strength", i64::from(prefs.blur.strength))?;
    }
    cfg.draw.store(&path, prefs.style)?;
    if let Some(p) = prefs
        .rail_at
        .filter(|p| cfg.capture.rail != Some([p.x, p.y]))
    {
        Config::update(
            &path,
            "capture",
            "rail",
            vec![i64::from(p.x), i64::from(p.y)],
        )?;
    }
    let mut cfg = cfg.clone();
    cfg.capture.color_format = prefs.color_format;
    match (ended.result, ended.layers) {
        (Some((img, _)), layers @ Some(_)) => {
            edit(&cfg, &img, layers);
            Ok(true)
        }
        (Some((img, outcome)), None) => after(&cfg, &cap, img, outcome).map(|()| true),
        (None, _) => Ok(false),
    }
}

/// Runs one action of a flag; `false`: not an action flag.
pub const ACTIONS: &[&str] = &[
    "--region",
    "--screen",
    "--window",
    "--ocr",
    "--qr",
    "--ocr-translate",
    "--long",
    "--delay",
    "--record",
    "--record-cancel",
    "--save-replay",
    "--folder",
];

/// Exit code of an action flag, `None` for another flag.
pub fn run_flag(flag: &str) -> Option<i32> {
    if !ACTIONS.contains(&flag) {
        return None;
    }
    init_log();
    tracing::info!("action {flag}");
    let cfg = config();
    if flag == "--folder" {
        return Some(
            match save_dir(&cfg.save).and_then(|d| storage::prepare_dir(&d)) {
                Ok(d) => {
                    unix::open(&d);
                    0
                }
                Err(e) => {
                    eprintln!("snapling: {e}");
                    fail(&cfg, &e);
                    1
                }
            },
        );
    }
    #[cfg(target_os = "linux")]
    if let Err((code, e)) = unix::doctor::preflight(flag) {
        eprintln!("snapling: {e}");
        fail(&cfg, &e);
        return Some(code);
    }
    let res = match flag {
        "--region" => region(&cfg, None),
        "--screen" => unix::capture().map(|cap| {
            deliver(&cfg, &cap.shot, "screen", false);
            true
        }),
        "--window" if unix::kde_wayland() => unix::kde_capture("--activewindow").map(|cap| {
            if let Some(cap) = cap {
                deliver(&cfg, &cap.shot, "window", false);
                true
            } else {
                false
            }
        }),
        "--window" => Err(t("Захват активного окна здесь не поддерживается").into()),
        "--qr" => region(&cfg, Some(Outcome::Qr)),
        "--ocr" => region(&cfg, Some(Outcome::Text)),
        "--ocr-translate" => region(&cfg, Some(Outcome::Translate)),
        "--long" => region(&cfg, Some(Outcome::Scroll)),
        "--delay" => {
            std::thread::sleep(std::time::Duration::from_secs(u64::from(
                cfg.capture.delay.clamp(1, 60),
            )));
            region(&cfg, None)
        }
        "--record-cancel" => {
            if let Some(run) = unix::recording() {
                let file = unix::stop_recording(run);
                if let Ok(path) = file {
                    let _ = std::fs::remove_file(path);
                }
            }
            Ok(true)
        }
        "--save-replay" => {
            recorded(&cfg, unix::replay_save());
            Ok(true)
        }
        "--record" => match unix::recording() {
            Some(run) => {
                stop_recording(&cfg, run);
                Ok(true)
            }
            None => region(&cfg, Some(Outcome::Record)),
        },
        _ => return None,
    };
    Some(match res {
        Ok(true) => 0,
        Ok(false) => 5,
        Err(e) => {
            eprintln!("snapling: {e}");
            fail(&cfg, &e);
            1
        }
    })
}

/// Colors of a 32×32 RGBA icon as the ARGB the tray takes.
#[cfg(target_os = "linux")]
fn argb(rgba: &[u8]) -> Vec<u8> {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[3], p[0], p[1], p[2]])
        .collect()
}

/// No flag: the tray where there is one. It also opens the welcome screen once.
pub fn run_tray() {
    init_log();
    #[cfg(target_os = "linux")]
    let instance = match unix::update::Instance::acquire() {
        Ok(Some(instance)) => instance,
        Ok(None) => return,
        Err(e) => {
            tracing::error!("single instance: {e}");
            unix::warn(&e);
            return;
        }
    };
    #[cfg(target_os = "linux")]
    let _kde_keys = if unix::kde_wayland() {
        match unix::kde_keys::Keys::start(crate::ui::config_path()) {
            Ok(keys) => Some(keys),
            Err(e) => {
                tracing::error!("kde keys: {e}");
                unix::warn(&e);
                return;
            }
        }
    } else {
        None
    };
    let cfg = config();
    let _ = std::fs::remove_dir_all(models_dir().join("update"));
    // Hand-offs no window took; a fresh one may still be on its way.
    for file in std::fs::read_dir(temp_dir())
        .into_iter()
        .flatten()
        .flatten()
    {
        let changed = file.metadata().and_then(|m| m.modified());
        let age = changed.ok().and_then(|at| at.elapsed().ok());
        if age.is_some_and(|a| a.as_secs() > 24 * 60 * 60) {
            let _ = std::fs::remove_file(file.path());
        }
    }
    #[cfg(target_os = "linux")]
    if let Ok(exe) = std::env::current_exe() {
        let exe = std::path::PathBuf::from(
            exe.to_string_lossy()
                .trim_end_matches(" (deleted)")
                .to_string(),
        );
        std::thread::spawn(move || {
            loop {
                if config().ui.check_updates
                    && let Ok(mut child) = std::process::Command::new(&exe)
                        .arg("--check-updates")
                        .spawn()
                {
                    let _ = child.wait();
                }
                std::thread::sleep(UPDATE_EVERY);
            }
        });
    }
    let now = history::time_string(stamp());
    if let Ok(old) = history::prune(&history_file(), &now, cfg.history.keep_days)
        && cfg.history.delete_files
    {
        let files: Vec<&str> = old
            .iter()
            .map(|e| e.path.as_str())
            .filter(|p| !p.is_empty())
            .collect();
        unix::to_trash(&files);
    }
    if !cfg.ui.welcomed {
        let path = crate::ui::config_path();
        let _ = Config::update(&path, "ui", "welcomed", true);
        if let Ok(exe) = std::env::current_exe()
            && let Ok(mut child) = std::process::Command::new(exe).arg("--welcome").spawn()
        {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
    #[cfg(target_os = "linux")]
    {
        let row = |a: Action, flag: &'static str| Some((a.title().to_string(), flag));
        let rows = vec![
            row(Action::CaptureRegion, "--region"),
            row(Action::CaptureScreen, "--screen"),
            row(Action::DelayedRegion, "--delay"),
            row(Action::Record, "--record"),
            Some((t("Отменить запись").to_string(), "--record-cancel")),
            row(Action::SaveReplay, "--save-replay"),
            row(Action::LongShot, "--long"),
            row(Action::RecognizeText, "--ocr"),
            None,
            Some((t("Галерея").to_string(), "--gallery")),
            Some((t("Папка снимков").to_string(), "--folder")),
            Some((t("Настройки").to_string(), "--settings")),
            None,
            Some((t("Выход").to_string(), "--quit")),
        ];
        let icon = crate::icon::frame_spark(32, [0xFF; 3], [0xFF, 0x8A, 0x1F]);
        let shutdown = Some(instance.shutdown_flag());
        start_replay(&cfg);
        if let Err(e) = snapling_unix::tray::run_forever(rows, argb(&icon), shutdown) {
            tracing::error!("tray: {e}");
            unix::warn(&e);
        }
        unix::replay_stop();
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = Action::ALL;
        eprintln!("snapling --region | --screen | --ocr | --record | --long | --settings");
    }
}

pub fn editor_hooks() -> crate::editor::Hooks {
    init_log();
    crate::editor::Hooks {
        copy: copy_shot,
        save: |bgra, w, h, app| {
            let cfg = config().save;
            let dir = storage::prepare_dir(&save_dir(&cfg)?)?;
            let name = storage::render_name(&cfg.name, stamp(), app);
            let path = storage::save_bgra(bgra, w, h, &dir, &name, cfg.format, cfg.jpeg_quality)?;
            remember(&path, w, h, "edit", "");
            Ok(path)
        },
        save_as: |bgra, w, h, app| {
            let cfg = config().save;
            let name = storage::render_name(&cfg.name, stamp(), app);
            let name = name.file_name().unwrap_or_default().to_string_lossy();
            let Some(path) = unix::save_file(&format!("{name}.png")) else {
                return Ok(None);
            };
            let format = match path.extension().and_then(|e| e.to_str()) {
                Some("webp") => Format::Webp,
                Some("jpg" | "jpeg") => Format::Jpeg,
                _ => Format::Png,
            };
            storage::write_bgra(bgra, w, h, &path, format, cfg.jpeg_quality)?;
            remember(&path, w, h, "edit", "");
            Ok(Some(path))
        },
        text: |bgra, width, height| {
            let img = Shot {
                x: 0,
                y: 0,
                width,
                height,
                bgra: bgra.to_vec(),
            };
            std::thread::spawn(move || recognize(&config(), &img, true));
        },
        translate: |lines| {
            let target = Config::load_or_create(&crate::ui::config_path())
                .map(|c| c.translate.target)
                .unwrap_or_default();
            snapling_translate::translate_lines(&models_dir(), lines, &target, &|| false)
        },
        lines: |bgra, width, height| {
            let models = models_dir();
            if !paddle::installed(&models) {
                let progress = snapling_translate::Progress::default();
                paddle::download(&models, &proxies(), &progress)?;
            }
            paddle::recognize_boxes(&models, bgra, width, height, &|| false)
        },
        models: models_dir(),
        warn: unix::warn,
    }
}

const PROXY: &str = "proxy";

fn proxies() -> Vec<String> {
    unix::secret_get(PROXY)
        .and_then(|s| snapling_translate::proxy_list(&s).ok())
        .unwrap_or_default()
}

fn set_proxies(list: &[String]) -> Result<Vec<String>, String> {
    let list = snapling_translate::normalize_proxies(list)?;
    unix::secret_set(PROXY, &list.join("\n")).map(|()| list)
}

pub fn settings_hooks() -> crate::settings::Hooks {
    init_log();
    crate::settings::Hooks {
        warn: unix::warn,
        autostart: unix::autostart,
        set_autostart: unix::set_autostart,
        pick_folder: unix::pick_folder,
        record_keys: |_| {},
        recorded_combo: || None,
        hotkey_free: |_| true,
        autostart_blocked: || false,
        snipping_owns: || false,
        free_printscreen: || Ok(()),
        models: models_dir(),
        can_update: can_update(),
        gallery: history_hooks,
        run_update,
        get_proxies: proxies,
        set_proxies,
        get_key: |s| unix::secret_get(s.name()),
        set_key: |s, k| unix::secret_set(s.name(), k),
        get_secret: unix::secret_get,
        set_secret: unix::secret_set,
        reserved: |_| None,
        open: unix::open,
        pick_toml: || unix::pick_file("toml"),
        save_toml: || unix::save_file("snapling-settings.toml"),
        log: log_path(),
        default_dir: || unix::pictures_dir().map(|p| p.join("Snapling")),
        pick_wav: || unix::pick_file("wav"),
        preview: |cfg, s| unix::play(&sound::load(cfg, s)?),
        monitors: Vec::new,
        audio_apps: Vec::new,
        window_apps: Vec::new,
        webcams: Vec::new,
        audio_devices: |_| Vec::new(),
    }
}

pub fn history_hooks() -> crate::history_ui::Hooks {
    init_log();
    crate::history_ui::Hooks {
        file: history_file(),
        now: || history::time_string(stamp()),
        copy_image: |path| {
            let (bgra, w, h) = storage::load_bgra(path)?;
            copy_shot(&bgra, w, h)
        },
        copy_text: unix::copy_text,
        copy_file: unix::copy_file,
        drag_file: None,
        edit: |path, _| {
            if let Some(saved) = snapling_core::project::find(path) {
                return spawn_self("--edit", &saved);
            }
            let (bgra, width, height) = storage::load_bgra(path)?;
            let shot = Shot {
                x: 0,
                y: 0,
                width,
                height,
                bgra,
            };
            open_editor(&shot, &[], false);
            Ok(())
        },
        reveal: unix::reveal,
        pin: |path| spawn_self("--pin", path),
        recognize: |path| {
            let (bgra, w, h) = storage::load_bgra(path)?;
            read_words(&bgra, w, h).map(|r| r.0)
        },
        link: None,
        link_on: || false,
        export: None,
        share_mb: || config().record.share_mb,
        trash: |files| {
            let files: Vec<&str> = files.iter().map(String::as_str).collect();
            unix::to_trash(&files);
            match files.iter().any(|f| Path::new(f).exists()) {
                true => Err(t("Файл не удалось переместить в корзину").into()),
                false => Ok(()),
            }
        },
        open_folder: || match save_dir(&config().save).and_then(|d| storage::prepare_dir(&d)) {
            Ok(d) => unix::open(&d),
            Err(e) => unix::warn(&e),
        },
    }
}

pub fn text_hooks() -> crate::translate_ui::Hooks {
    init_log();
    let cfg = config();
    crate::translate_ui::Hooks {
        spelling: unix::spelling::check,
        copy_text: unix::copy_text,
        warn: unix::warn,
        models: models_dir(),
        online: cfg.translate.online,
        target: cfg.translate.target.clone(),
        engine: Engine::Paddle.name(),
        get_key: |s| unix::secret_get(s.name()),
        set_key: |s, k| unix::secret_set(s.name(), k),
        get_proxy: proxies,
    }
}

fn can_update() -> bool {
    #[cfg(target_os = "linux")]
    {
        unix::update::can_update()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}
fn run_update(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        unix::update::install(path)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        Err(t("Обнови приложение исходным способом установки").into())
    }
}

#[cfg(target_os = "linux")]
pub fn check_updates() {
    init_log();
    let cfg = config();
    let proxy = proxies();
    let release = match snapling_translate::latest_release_with_proxy(&proxy) {
        Ok(Some(r)) if snapling_translate::is_newer(&r.tag, snapling_core::VERSION) => r,
        Ok(_) => return,
        Err(e) => return tracing::warn!("update check: {e}"),
    };
    let updatable = can_update();
    if !cfg.ui.auto_update || !updatable {
        let text = if updatable {
            tf(
                "Есть версия {0}. Открой настройки → О программе для обновления.",
                &[("0", &release.tag)],
            )
        } else {
            tf(
                "Есть версия {0}. Обнови через пакетный менеджер или тем способом, которым установлен Snapling.",
                &[("0", &release.tag)],
            )
        };
        unix::notify("Snapling", &text);
        return;
    }
    let Some(setup) = release.linux else {
        return tracing::warn!("update: no Linux build for this architecture");
    };
    let staged = match snapling_translate::download_setup_with_proxy(
        &setup,
        &models_dir().join("update"),
        &Default::default(),
        &proxy,
    ) {
        Ok(path) => path,
        Err(e) => return tracing::warn!("update download: {e}"),
    };
    if let Err(e) = run_update(&staged) {
        unix::notify("Snapling", &e);
    }
}
