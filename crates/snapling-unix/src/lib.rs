//! Linux and macOS through the tools those systems ship: `grim`, `hyprctl`, `wl-copy`, `xclip`,
//! `pw-play`, `secret-tool`, `notify-send`, or `screencapture`, `pbcopy`, `osascript`, `afplay`,
//! `security`. A missing tool becomes a message that names it.

use snapling_core::i18n::{t, tf};
use snapling_core::selection::Rect;
use snapling_overlay::Shot;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
pub mod spelling;

#[cfg(target_os = "linux")]
pub mod doctor;
#[cfg(target_os = "linux")]
pub mod kde_keys;
#[cfg(target_os = "linux")]
pub mod tray;
#[cfg(target_os = "linux")]
pub mod update;
#[cfg(target_os = "linux")]
mod x11;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Desktop {
    Hyprland,
    /// Sway and other compositors `grim` works on.
    Wayland,
    X11,
    Mac,
}

pub fn desktop() -> Desktop {
    if cfg!(target_os = "macos") {
        Desktop::Mac
    } else if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        Desktop::Hyprland
    } else if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        Desktop::Wayland
    } else {
        Desktop::X11
    }
}

fn kde_desktop(name: &str) -> bool {
    name.split(':').any(|part| part.eq_ignore_ascii_case("kde"))
}

pub fn kde_wayland() -> bool {
    desktop() == Desktop::Wayland
        && kde_desktop(&std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default())
}

pub fn kde_unsupported() -> &'static str {
    t(
        "В KDE/Wayland запись и длинные скриншоты пока не поддерживаются: wf-recorder, grim и wlrctl требуют протоколы wlroots.",
    )
}

/// Stdout of a tool. The message says what to install when the tool is not there.
fn output(tool: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = Command::new(tool)
        .args(args)
        .stderr(Stdio::piped())
        .output();
    match out {
        Ok(o) if o.status.success() => Ok(o.stdout),
        Ok(o) => Err(format!(
            "{tool}: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        )),
        Err(_) => Err(tf("Не найдена программа {0}", &[("0", &tool)])),
    }
}

fn feed(tool: &str, args: &[&str], data: &[u8]) -> Result<(), String> {
    let child = Command::new(tool)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let mut child = child.map_err(|_| tf("Не найдена программа {0}", &[("0", &tool)]))?;
    if let Some(mut pipe) = child.stdin.take() {
        pipe.write_all(data).map_err(|e| format!("{tool}: {e}"))?;
    }
    let status = child.wait().map_err(|e| format!("{tool}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{tool}: {status}"))
    }
}

pub fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, PathBuf::from)
}

/// Binary PPM (`P6`, 8 bits) as BGRA.
pub fn ppm_to_bgra(data: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let mut at = 0;
    let mut field = || {
        loop {
            while data.get(at)?.is_ascii_whitespace() {
                at += 1;
            }
            if data[at] != b'#' {
                break;
            }
            at += data[at..].iter().position(|b| *b == b'\n')?;
        }
        let start = at;
        while !data.get(at)?.is_ascii_whitespace() {
            at += 1;
        }
        Some(std::str::from_utf8(&data[start..at]).ok()?.to_string())
    };
    if field()? != "P6" {
        return None;
    }
    let (w, h): (u32, u32) = (field()?.parse().ok()?, field()?.parse().ok()?);
    if field()? != "255" {
        return None;
    }
    let body = data.get(at + 1..at + 1 + (w as usize * h as usize * 3))?;
    let mut out = Vec::with_capacity(w as usize * h as usize * 4);
    for px in body.as_chunks::<3>().0 {
        out.extend_from_slice(&[px[2], px[1], px[0], 255]);
    }
    Some((out, w, h))
}

/// One Hyprland monitor; `x`, `y` are in layout units, the size in pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    pub id: i64,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub scale: f32,
    pub workspace: i64,
    pub focused: bool,
}

pub fn parse_monitors(json: &str) -> Vec<Monitor> {
    let Ok(serde_json::Value::Array(all)) = serde_json::from_str(json) else {
        return Vec::new();
    };
    all.iter()
        .filter_map(|m| {
            Some(Monitor {
                id: m["id"].as_i64()?,
                name: m["name"].as_str()?.to_string(),
                x: m["x"].as_i64()? as i32,
                y: m["y"].as_i64()? as i32,
                scale: m["scale"].as_f64().unwrap_or(1.0) as f32,
                workspace: m["activeWorkspace"]["id"].as_i64().unwrap_or(0),
                focused: m["focused"].as_bool().unwrap_or(false),
            })
        })
        .collect()
}

/// Windows on the monitor's workspace, topmost first, in the shot's pixels.
pub fn parse_clients(json: &str, mon: &Monitor) -> Vec<(Rect, String)> {
    let Ok(serde_json::Value::Array(all)) = serde_json::from_str(json) else {
        return Vec::new();
    };
    let mut found: Vec<(i64, Rect, String)> = all
        .iter()
        .filter(|c| c["mapped"].as_bool() == Some(true) && c["hidden"].as_bool() != Some(true))
        .filter(|c| c["workspace"]["id"].as_i64() == Some(mon.workspace))
        .filter_map(|c| {
            let num = |k: &str, i: usize| c[k][i].as_f64().map(|v| v as f32);
            let local = |v: f32, origin: i32| ((v - origin as f32) * mon.scale).round() as i32;
            Some((
                c["focusHistoryID"].as_i64().unwrap_or(i64::MAX),
                Rect {
                    left: local(num("at", 0)?, mon.x),
                    top: local(num("at", 1)?, mon.y),
                    width: (num("size", 0)? * mon.scale).round() as i32,
                    height: (num("size", 1)? * mon.scale).round() as i32,
                },
                c["class"].as_str().unwrap_or_default().to_string(),
            ))
        })
        .collect();
    found.sort_by_key(|f| f.0);
    found.into_iter().map(|f| (f.1, f.2)).collect()
}

/// A shot of the current monitor with what is needed to reach it again.
pub struct Capture {
    pub shot: Shot,
    pub targets: Vec<(Rect, String)>,
    /// Layout position and scale of the monitor, for tools that take layout units.
    pub origin: (i32, i32),
    pub scale: f32,
}

fn hypr_monitor() -> Result<Monitor, String> {
    let json = output("hyprctl", &["monitors", "-j"])?;
    let all = parse_monitors(&String::from_utf8_lossy(&json));
    let first = all.first().cloned();
    all.into_iter()
        .find(|m| m.focused)
        .or(first)
        .ok_or_else(|| t("Монитор не найден").to_string())
}

fn shot_of(bgra: Vec<u8>, width: u32, height: u32) -> Shot {
    Shot {
        x: 0,
        y: 0,
        width,
        height,
        bgra,
    }
}

pub fn capture() -> Result<Capture, String> {
    let no_image = || t("Снимок не прочитан").to_string();
    match desktop() {
        Desktop::Hyprland => {
            let mon = hypr_monitor()?;
            let ppm = output("grim", &["-o", &mon.name, "-t", "ppm", "-"])?;
            let (bgra, w, h) = ppm_to_bgra(&ppm).ok_or_else(no_image)?;
            let clients = output("hyprctl", &["clients", "-j"])?;
            let targets = parse_clients(&String::from_utf8_lossy(&clients), &mon);
            Ok(Capture {
                shot: shot_of(bgra, w, h),
                targets,
                origin: (mon.x, mon.y),
                scale: mon.scale,
            })
        }
        Desktop::Wayland if kde_wayland() => {
            kde_capture("--fullscreen")?.ok_or_else(|| t("Снимок не прочитан").to_string())
        }
        Desktop::Wayland => {
            let ppm = output("grim", &["-t", "ppm", "-"])?;
            let (bgra, w, h) = ppm_to_bgra(&ppm).ok_or_else(no_image)?;
            Ok(Capture {
                shot: shot_of(bgra, w, h),
                targets: Vec::new(),
                origin: (0, 0),
                scale: 1.0,
            })
        }
        Desktop::X11 => x11_capture(),
        Desktop::Mac => {
            let file = runtime_dir().join("snapling-shot.png");
            let text = file.to_string_lossy().to_string();
            output("screencapture", &["-x", "-t", "png", &text])?;
            let (bgra, w, h) = snapling_core::storage::load_bgra(&file)?;
            let _ = std::fs::remove_file(&file);
            Ok(Capture {
                shot: shot_of(bgra, w, h),
                targets: Vec::new(),
                origin: (0, 0),
                scale: 1.0,
            })
        }
    }
}

/// KWin owns monitor placement and fractional scaling. Never stretch its composite
/// screenshot over an unrelated winit fullscreen monitor.
pub fn kde_capture(mode: &str) -> Result<Option<Capture>, String> {
    kde_capture_with(Path::new("spectacle"), mode)
}

fn kde_capture_with(tool: &Path, mode: &str) -> Result<Option<Capture>, String> {
    let dir = tempfile::Builder::new()
        .prefix("snapling-capture-")
        .tempdir()
        .map_err(|e| e.to_string())?;
    let file = dir.path().join("screen.png");
    let result = Command::new(tool)
        .args([
            "--new-instance",
            "--background",
            "--nonotify",
            mode,
            "--output",
        ])
        .arg(&file)
        .output()
        .map_err(|e| format!("Spectacle: {e}"))?;
    if !result.status.success() {
        return Err(format!(
            "Spectacle ({}): {}",
            result.status,
            String::from_utf8_lossy(&result.stderr).trim()
        ));
    }
    // Spectacle exits successfully without writing an image on Escape.
    if mode == "--region" && !file.exists() {
        if !result.stderr.is_empty() {
            return Err(format!(
                "Spectacle: {}",
                String::from_utf8_lossy(&result.stderr).trim()
            ));
        }
        return Ok(None);
    }
    let (bgra, width, height) = snapling_core::storage::load_bgra(&file)?;
    Ok(Some(Capture {
        shot: shot_of(bgra, width, height),
        targets: Vec::new(),
        // Native selection is already cropped; these coordinates must never be
        // used for wlroots recording or scrolling on KDE.
        origin: (0, 0),
        scale: 1.0,
    }))
}

#[cfg(target_os = "linux")]
fn x11_capture() -> Result<Capture, String> {
    let (bgra, w, h) = x11::root_image()?;
    Ok(Capture {
        shot: shot_of(bgra, w, h),
        targets: Vec::new(),
        origin: (0, 0),
        scale: 1.0,
    })
}

#[cfg(not(target_os = "linux"))]
fn x11_capture() -> Result<Capture, String> {
    Err(t("Захват здесь не поддерживается").into())
}

/// `x,y wxh` of an area of the shot in layout units, as `grim` and `wf-recorder` take it.
pub fn geometry(area: Rect, origin: (i32, i32), scale: f32) -> String {
    let unit = |v: i32| (v as f32 / scale).round() as i32;
    format!(
        "{},{} {}x{}",
        origin.0 + unit(area.left),
        origin.1 + unit(area.top),
        unit(area.width),
        unit(area.height)
    )
}

/// An area of the screen again, for a long shot: BGRA of the same area every time.
pub fn capture_area(area: Rect, origin: (i32, i32), scale: f32) -> Result<Vec<u8>, String> {
    if kde_wayland() {
        return Err(kde_unsupported().into());
    }
    match desktop() {
        Desktop::Mac => return Err("not supported on macOS".into()),
        Desktop::X11 => {
            let shot = x11_capture()?.shot;
            let (x, y) = (area.left as usize, area.top as usize);
            let (w, h) = (area.width as usize, area.height as usize);
            let full = shot.width as usize;
            if area.left < 0
                || area.top < 0
                || x + w > full
                || y + h > shot.height as usize
                || shot.bgra.len() != full * shot.height as usize * 4
            {
                return Err(t("Снимок не прочитан").into());
            }
            let mut out = Vec::with_capacity(w * h * 4);
            for row in y..y + h {
                out.extend_from_slice(&shot.bgra[(row * full + x) * 4..(row * full + x + w) * 4]);
            }
            return Ok(out);
        }
        _ => {}
    }
    let geo = geometry(area, origin, scale);
    let ppm = output("grim", &["-g", &geo, "-t", "ppm", "-"])?;
    let (bgra, ..) = ppm_to_bgra(&ppm).ok_or(t("Снимок не прочитан"))?;
    Ok(bgra)
}

/// Puts the pointer over `area` and turns the wheel down. Needs `wlrctl` or `xdotool`.
pub fn scroll_down(area: Rect, origin: (i32, i32), scale: f32) -> Result<(), String> {
    if kde_wayland() {
        return Err(kde_unsupported().into());
    }
    let center = |pos: i32, side: i32, o: i32| o + ((pos + side / 2) as f32 / scale) as i32;
    let (x, y) = (
        center(area.left, area.width, origin.0),
        center(area.top, area.height, origin.1),
    );
    match desktop() {
        Desktop::Hyprland => {
            output(
                "hyprctl",
                &["dispatch", "movecursor", &x.to_string(), &y.to_string()],
            )?;
            output("wlrctl", &["pointer", "scroll", "0", "45"]).map(|_| ())
        }
        Desktop::Wayland => output("wlrctl", &["pointer", "scroll", "0", "45"]).map(|_| ()),
        Desktop::X11 => {
            output("xdotool", &["mousemove", &x.to_string(), &y.to_string()])?;
            output("xdotool", &["click", "--repeat", "3", "5"]).map(|_| ())
        }
        Desktop::Mac => Err(t("Длинный скриншот здесь не поддерживается").into()),
    }
}

pub fn copy_png(png: &[u8]) -> Result<(), String> {
    match desktop() {
        Desktop::Hyprland | Desktop::Wayland => feed("wl-copy", &["--type", "image/png"], png),
        Desktop::X11 => feed(
            "xclip",
            &["-selection", "clipboard", "-t", "image/png", "-i"],
            png,
        ),
        Desktop::Mac => {
            let file = runtime_dir().join("snapling-clip.png");
            std::fs::write(&file, png).map_err(|e| e.to_string())?;
            let script = format!(
                "set the clipboard to (read (POSIX file {}) as «class PNGf»)",
                quote(&file.display().to_string())
            );
            output("osascript", &["-e", &script]).map(|_| ())
        }
    }
}

pub fn copy_text(text: &str) -> Result<(), String> {
    let data = text.as_bytes();
    match desktop() {
        Desktop::Hyprland | Desktop::Wayland => feed("wl-copy", &[], data),
        Desktop::X11 => feed("xclip", &["-selection", "clipboard", "-i"], data),
        Desktop::Mac => feed("pbcopy", &[], data),
    }
}

/// `text/uri-list` of a file, so chats take it as an attachment.
pub fn copy_file(path: &Path) -> Result<(), String> {
    let uri = format!("file://{}\n", path.display());
    match desktop() {
        Desktop::Hyprland | Desktop::Wayland => {
            feed("wl-copy", &["--type", "text/uri-list"], uri.as_bytes())
        }
        Desktop::X11 => feed(
            "xclip",
            &["-selection", "clipboard", "-t", "text/uri-list", "-i"],
            uri.as_bytes(),
        ),
        Desktop::Mac => copy_text(&path.to_string_lossy()),
    }
}

/// Plays a WAV and returns at once: the sound may outlive this process.
pub fn play(wav: &[u8]) -> Result<(), String> {
    let file = runtime_dir().join(format!("snapling-{}.wav", std::process::id()));
    std::fs::write(&file, wav).map_err(|e| e.to_string())?;
    let tools: &[&str] = if cfg!(target_os = "macos") {
        &["afplay"]
    } else {
        &["pw-play", "paplay", "aplay"]
    };
    let started = tools.iter().any(|tool| {
        Command::new(tool)
            .arg(&file)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    });
    if started {
        Ok(())
    } else {
        Err(tf("Не найдена программа {0}", &[("0", &tools[0])]))
    }
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

pub fn notify(title: &str, body: &str) {
    let _ = if cfg!(target_os = "macos") {
        let script = format!(
            "display notification {} with title {}",
            quote(body),
            quote(title)
        );
        Command::new("osascript").args(["-e", &script]).spawn()
    } else {
        Command::new("notify-send")
            .args(["-a", "Snapling", title, body])
            .spawn()
    };
}

/// Warns in a window when a dialog tool is there, in the notification otherwise.
pub fn warn(text: &str) {
    let shown = if cfg!(target_os = "macos") {
        let script = format!("display alert \"Snapling\" message {}", quote(text));
        output("osascript", &["-e", &script]).is_ok()
    } else {
        output("zenity", &["--error", "--title=Snapling", "--text", text]).is_ok()
            || output("kdialog", &["--error", text]).is_ok()
    };
    if !shown {
        notify("Snapling", text);
    }
}

pub fn ask(text: &str) -> bool {
    if cfg!(target_os = "macos") {
        let script = format!(
            "display dialog {} buttons {{\"Cancel\", \"OK\"}} default button \"OK\"",
            quote(text)
        );
        return output("osascript", &["-e", &script]).is_ok();
    }
    output(
        "zenity",
        &["--question", "--title=Snapling", "--text", text],
    )
    .is_ok()
        || output("kdialog", &["--yesno", text]).is_ok()
}

/// Moves files to the trash; without a tool for that they stay where they are.
pub fn to_trash(paths: &[&str]) {
    for p in paths {
        if cfg!(target_os = "macos") {
            let script = format!(
                "tell application \"Finder\" to delete POSIX file {}",
                quote(p)
            );
            let _ = output("osascript", &["-e", &script]);
        } else {
            let _ = output("gio", &["trash", p]);
        }
    }
}

pub fn open(path: &Path) {
    let tool = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = Command::new(tool).arg(path).spawn();
}

/// Shows a file in its folder.
pub fn reveal(path: &Path) {
    if cfg!(target_os = "macos") {
        let _ = Command::new("open").arg("-R").arg(path).spawn();
    } else if let Some(dir) = path.parent() {
        open(dir);
    }
}

fn picked(out: Result<Vec<u8>, String>) -> Option<String> {
    let text = String::from_utf8_lossy(&out.ok()?).trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn choose(mac: &str, zenity: &[&str], kdialog: &[&str]) -> Option<String> {
    if cfg!(target_os = "macos") {
        return picked(output("osascript", &["-e", mac]));
    }
    picked(output("zenity", zenity)).or_else(|| picked(output("kdialog", kdialog)))
}

pub fn pick_folder() -> Option<String> {
    choose(
        "POSIX path of (choose folder)",
        &["--file-selection", "--directory"],
        &["--getexistingdirectory"],
    )
}

pub fn pick_file(extension: &str) -> Option<String> {
    let filter = format!("--file-filter=*.{extension}");
    let mask = format!("*.{extension}");
    let mac = format!("POSIX path of (choose file of type {{\"{extension}\"}})");
    choose(
        &mac,
        &["--file-selection", &filter],
        &["--getopenfilename", ".", &mask],
    )
}

pub fn save_file(name: &str) -> Option<PathBuf> {
    let flag = format!("--filename={name}");
    let mac = format!("POSIX path of (choose file name default name \"{name}\")");
    choose(
        &mac,
        &["--file-selection", "--save", "--confirm-overwrite", &flag],
        &["--getsavefilename", name],
    )
    .map(PathBuf::from)
}

/// A secret by name, from the system keyring.
pub fn secret_get(name: &str) -> Option<String> {
    let out = if cfg!(target_os = "macos") {
        output(
            "security",
            &["find-generic-password", "-s", "snapling", "-a", name, "-w"],
        )
    } else {
        output("secret-tool", &["lookup", "app", "snapling", "name", name])
    };
    picked(out)
}

pub fn secret_set(name: &str, value: &str) -> Result<(), String> {
    if cfg!(target_os = "macos") {
        // ponytail: the value shows in `ps` for a moment; `security` reads no stdin here.
        return output(
            "security",
            &[
                "add-generic-password",
                "-U",
                "-s",
                "snapling",
                "-a",
                name,
                "-w",
                value,
            ],
        )
        .map(|_| ());
    }
    if value.is_empty() {
        return output("secret-tool", &["clear", "app", "snapling", "name", name]).map(|_| ());
    }
    let label = format!("--label=Snapling {name}");
    feed(
        "secret-tool",
        &["store", &label, "app", "snapling", "name", name],
        value.as_bytes(),
    )
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map_or_else(std::env::temp_dir, PathBuf::from)
}

fn autostart_file() -> PathBuf {
    if cfg!(target_os = "macos") {
        home().join("Library/LaunchAgents/app.snapling.plist")
    } else {
        home().join(".config/autostart/snapling.desktop")
    }
}

pub fn autostart() -> bool {
    autostart_file().is_file()
}

/// Text of the autostart entry for `exe`.
pub fn autostart_text(exe: &Path) -> String {
    if cfg!(target_os = "macos") {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <plist version=\"1.0\"><dict>\n\
             <key>Label</key><string>app.snapling</string>\n\
             <key>ProgramArguments</key><array><string>{}</string></array>\n\
             <key>RunAtLoad</key><true/>\n\
             </dict></plist>\n",
            exe.display()
        )
    } else {
        format!(
            "[Desktop Entry]\nType=Application\nName=Snapling\nExec={}\nX-GNOME-Autostart-enabled=true\n",
            exe.display()
        )
    }
}

pub fn set_autostart(on: bool) -> Result<(), String> {
    let file = autostart_file();
    if !on {
        return match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        };
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&file, autostart_text(&exe)).map_err(|e| e.to_string())
}

/// Language of the session, as a Snapling language code.
pub fn ui_language() -> &'static str {
    let lang = std::env::var("LANG").unwrap_or_default();
    if lang.starts_with("ru") { "ru" } else { "en" }
}

/// `XDG_PICTURES_DIR` of `user-dirs.dirs`, else `~/Pictures`.
pub fn pictures_dir() -> Option<PathBuf> {
    let config =
        std::env::var_os("XDG_CONFIG_HOME").map_or_else(|| home().join(".config"), PathBuf::from);
    let text = std::fs::read_to_string(config.join("user-dirs.dirs")).unwrap_or_default();
    Some(user_dir(&text, "XDG_PICTURES_DIR", &home()).unwrap_or_else(|| home().join("Pictures")))
}

/// A folder of `user-dirs.dirs`: `KEY="$HOME/Name"` or an absolute path.
fn user_dir(text: &str, key: &str, home: &Path) -> Option<PathBuf> {
    let value = text
        .lines()
        .find_map(|l| l.trim().strip_prefix(key)?.trim_start().strip_prefix('='))?
        .trim()
        .trim_matches('"');
    let path = match value.strip_prefix("$HOME") {
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => PathBuf::from(value),
    };
    (path.has_root() && path != home).then_some(path)
}

fn record_state() -> PathBuf {
    runtime_dir().join("snapling-record")
}

/// A running recording: pid, seconds at start and the file it writes.
#[derive(Debug, PartialEq, Eq)]
pub struct Running {
    pub pid: u32,
    pub path: PathBuf,
    pub gif: Option<PathBuf>,
    /// ffmpeg `crop=` filter to cut the area out of a whole-screen stream after stop.
    pub crop: Option<String>,
}

fn state_text(r: &Running) -> String {
    let gif = r
        .gif
        .as_ref()
        .map_or(String::new(), |g| g.display().to_string());
    let crop = r.crop.as_deref().unwrap_or("");
    format!("{}\n{}\n{gif}\n{crop}\n", r.pid, r.path.display())
}

fn parse_state(text: &str) -> Option<Running> {
    let mut lines = text.lines();
    let pid = lines.next()?.parse().ok()?;
    let path = PathBuf::from(lines.next()?);
    let gif = lines.next().filter(|l| !l.is_empty()).map(PathBuf::from);
    let crop = lines.next().filter(|l| !l.is_empty()).map(String::from);
    Some(Running {
        pid,
        path,
        gif,
        crop,
    })
}

const GSR: &str = "gpu-screen-recorder";

pub(crate) fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

pub fn have_gsr() -> bool {
    on_path(GSR).is_some()
}

pub fn gsr_missing() -> &'static str {
    t("Для записи экрана в KDE Wayland установите gpu-screen-recorder")
}

/// Connected outputs, from the kernel's DRM status files.
fn monitor_count() -> usize {
    let Ok(dir) = std::fs::read_dir("/sys/class/drm") else {
        return 0;
    };
    dir.flatten()
        .filter(|e| e.file_name().to_string_lossy().contains('-'))
        .filter(|e| {
            std::fs::read_to_string(e.path().join("status")).is_ok_and(|s| s.trim() == "connected")
        })
        .count()
}

const RECORDERS: &[&str] = &["gpu-screen", "wf-recorder", "ffmpeg"];

/// `pid` is alive (not a zombie) and is one of `names`. Without `/proc` it is assumed alive.
fn is_proc(pid: u32, names: &[&str]) -> bool {
    if !Path::new("/proc/self").exists() {
        return true;
    }
    let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    let zombie = stat
        .rsplit(')')
        .next()
        .is_some_and(|r| r.trim_start().starts_with('Z'));
    !zombie && names.iter().any(|n| comm.starts_with(n))
}

fn wait_gone(pid: u32, ticks: u32) {
    for _ in 0..ticks {
        if !Path::new(&format!("/proc/{pid}")).exists() || !is_proc(pid, RECORDERS) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Backend {
    GsrPortal,
    GsrRegion,
    WfRecorder,
    Ffmpeg,
}

fn pick_backend(d: Desktop, portal: bool, gsr: bool, wf: bool) -> Option<Backend> {
    match d {
        Desktop::Mac => None,
        Desktop::X11 if gsr => Some(Backend::GsrRegion),
        Desktop::X11 => Some(Backend::Ffmpeg),
        _ if gsr && (portal || !wf) => Some(Backend::GsrPortal),
        _ if !portal => Some(Backend::WfRecorder),
        _ => None,
    }
}

fn strs(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

/// `WxH+X+Y` in layout units, sides even.
fn gsr_region(area: Rect, origin: (i32, i32), scale: f32) -> String {
    let unit = |v: i32| (v as f32 / scale).round() as i32;
    format!(
        "{}x{}+{}+{}",
        unit(area.width) & !1,
        unit(area.height) & !1,
        origin.0 + unit(area.left),
        origin.1 + unit(area.top)
    )
}

/// ffmpeg crop of the shot's pixels out of a whole-screen stream of the one monitor,
/// clamped to the stream size.
fn crop_filter(area: Rect) -> String {
    format!(
        "crop=w=trunc(min({}\\,iw)/2)*2:h=trunc(min({}\\,ih)/2)*2:x=min({}\\,iw-out_w):y=min({}\\,ih-out_h)",
        area.width,
        area.height,
        area.left.max(0),
        area.top.max(0)
    )
}

fn gsr_audio(args: &mut Vec<String>, system: bool, mic: bool) {
    if system {
        args.extend(strs(&["-a", "default_output"]));
    }
    if mic {
        args.extend(strs(&["-a", "default_input"]));
    }
}

fn gsr_record_args(
    region: Option<&str>,
    fps: u32,
    path: &Path,
    system: bool,
    mic: bool,
) -> Vec<String> {
    let mut args = match region {
        Some(r) => strs(&["-w", "region", "-region", r]),
        None => strs(&["-w", "portal", "-restore-portal-session", "yes"]),
    };
    args.extend(strs(&["-f", &fps.to_string(), "-c", "mp4"]));
    args.extend(strs(&["-o", &path.display().to_string()]));
    gsr_audio(&mut args, system, mic);
    args
}

fn gsr_replay_args(
    portal: bool,
    seconds: u32,
    fps: u32,
    dir: &Path,
    system: bool,
    mic: bool,
) -> Vec<String> {
    let mut args = if portal {
        strs(&["-w", "portal", "-restore-portal-session", "yes"])
    } else {
        strs(&["-w", "screen"])
    };
    args.extend(strs(&["-r", &seconds.to_string(), "-f", &fps.to_string()]));
    args.extend(strs(&["-c", "mp4", "-o", &dir.display().to_string()]));
    gsr_audio(&mut args, system, mic);
    args
}

/// `with_parent`: the child gets SIGINT when this process dies (Linux).
fn spawn_quiet(tool: &str, args: &[String], with_parent: bool) -> Result<u32, String> {
    let mut cmd = Command::new(tool);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(target_os = "linux")]
    if with_parent {
        use std::os::unix::process::CommandExt;
        // SAFETY: prctl is async-signal-safe and touches no memory of ours.
        unsafe {
            cmd.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGINT);
                Ok(())
            });
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = with_parent;
    cmd.spawn()
        .map(|c| c.id())
        .map_err(|_| tf("Не найдена программа {0}", &[("0", &tool)]))
}

fn replay_state() -> PathBuf {
    runtime_dir().join("snapling-replay")
}

/// pid and folder of the running replay buffer.
fn replay_running() -> Option<(u32, PathBuf)> {
    let text = std::fs::read_to_string(replay_state()).ok()?;
    let mut lines = text.lines();
    let pid = lines.next()?.parse().ok()?;
    is_proc(pid, &["gpu-screen"]).then(|| (pid, PathBuf::from(lines.next().unwrap_or(""))))
}

/// Replay buffer of the last `seconds` in `dir`; needs `gpu-screen-recorder`.
pub fn replay_start(
    seconds: u32,
    fps: u32,
    dir: &Path,
    system: bool,
    mic: bool,
) -> Result<(), String> {
    replay_stop();
    let args = gsr_replay_args(
        desktop() != Desktop::X11,
        seconds.clamp(2, 86400),
        fps,
        dir,
        system,
        mic,
    );
    let pid = spawn_quiet(GSR, &args, true)?;
    std::fs::write(replay_state(), format!("{pid}\n{}\n", dir.display())).map_err(|e| e.to_string())
}

/// Stops the replay buffer without saving.
pub fn replay_stop() {
    if let Some((pid, _)) = replay_running() {
        let _ = output("kill", &["-INT", &pid.to_string()]);
        wait_gone(pid, 50);
    }
    let _ = std::fs::remove_file(replay_state());
}

/// Asks the replay buffer to save and returns the new file.
pub fn replay_save() -> Result<PathBuf, String> {
    let (pid, dir) = replay_running().ok_or(t("Повтор не запущен"))?;
    let list = || -> Vec<PathBuf> {
        std::fs::read_dir(&dir)
            .map(|d| {
                d.flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                            n.starts_with("Replay_") && n.ends_with(".mp4") && !n.contains(".crop")
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let before = list();
    output("kill", &["-USR1", &pid.to_string()])?;
    let newest = || list().into_iter().find(|p| !before.contains(p));
    for _ in 0..60 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        if let Some(path) = newest() {
            let size = std::fs::metadata(&path).map(|m| m.len());
            std::thread::sleep(std::time::Duration::from_millis(400));
            if size.is_ok() && size.ok() == std::fs::metadata(&path).ok().map(|m| m.len()) {
                return Ok(path);
            }
        }
    }
    Err(t("Повтор не сохранён").into())
}

pub fn recording() -> Option<Running> {
    let run = parse_state(&std::fs::read_to_string(record_state()).ok()?)?;
    is_proc(run.pid, RECORDERS).then_some(run)
}

/// Starts the recorder for an area of the shot. `gif`: where the final GIF goes after stop.
#[allow(clippy::too_many_arguments)]
pub fn start_recording(
    area: Rect,
    origin: (i32, i32),
    scale: f32,
    fps: u32,
    path: &Path,
    gif: Option<PathBuf>,
    system_audio: bool,
    mic: bool,
) -> Result<(), String> {
    let backend = pick_backend(
        desktop(),
        kde_wayland(),
        have_gsr(),
        on_path("wf-recorder").is_some(),
    );
    let mut crop = None;
    let (tool, args): (&str, Vec<String>) = match backend {
        Some(Backend::GsrRegion) => (
            GSR,
            gsr_record_args(
                Some(&gsr_region(area, origin, scale)),
                fps,
                path,
                system_audio,
                mic,
            ),
        ),
        Some(Backend::GsrPortal) => {
            if monitor_count() <= 1 {
                crop = Some(crop_filter(area));
            }
            (GSR, gsr_record_args(None, fps, path, system_audio, mic))
        }
        Some(Backend::WfRecorder) => (
            "wf-recorder",
            vec![
                "-g".into(),
                geometry(area, origin, scale),
                "-r".into(),
                fps.to_string(),
                "-f".into(),
                path.display().to_string(),
                "-y".into(),
            ],
        ),
        Some(Backend::Ffmpeg) => (
            "ffmpeg",
            vec![
                "-y".into(),
                "-f".into(),
                "x11grab".into(),
                "-framerate".into(),
                fps.to_string(),
                "-video_size".into(),
                format!("{}x{}", area.width & !1, area.height & !1),
                "-i".into(),
                format!(
                    "{}+{},{}",
                    std::env::var("DISPLAY").unwrap_or_else(|_| ":0".into()),
                    area.left,
                    area.top
                ),
                path.display().to_string(),
            ],
        ),
        None if desktop() == Desktop::Mac => return Err(t("Запись здесь не поддерживается").into()),
        None => return Err(gsr_missing().into()),
    };
    let state = Running {
        pid: spawn_quiet(tool, &args, false)?,
        path: path.to_path_buf(),
        gif,
        crop,
    };
    std::fs::write(record_state(), state_text(&state)).map_err(|e| e.to_string())
}

/// Stops the running recorder, makes the GIF if one was asked for, returns the final file.
pub fn stop_recording(run: Running) -> Result<PathBuf, String> {
    let _ = std::fs::remove_file(record_state());
    if is_proc(run.pid, RECORDERS) {
        output("kill", &["-INT", &run.pid.to_string()])?;
        wait_gone(run.pid, 50);
    }
    let from = run.path.to_string_lossy().to_string();
    let Some(gif) = run.gif else {
        if let Some(crop) = &run.crop {
            let tmp = run.path.with_extension("crop.mp4");
            let to = tmp.to_string_lossy().to_string();
            output(
                "ffmpeg",
                &["-y", "-i", &from, "-vf", crop, "-c:a", "copy", &to],
            )?;
            std::fs::rename(&tmp, &run.path).map_err(|e| e.to_string())?;
        }
        return Ok(run.path);
    };
    let to = gif.to_string_lossy().to_string();
    let tail = "scale='min(960,iw)':-2,split[a][b];[a]palettegen[p];[b][p]paletteuse";
    let filter = run.crop.map_or(tail.to_string(), |c| format!("{c},{tail}"));
    output("ffmpeg", &["-y", "-i", &from, "-vf", &filter, &to])?;
    let _ = std::fs::remove_file(&run.path);
    Ok(gif)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kde_detection_matches_desktop_tokens_only() {
        for name in ["KDE", "plasma:KDE", "kde"] {
            assert!(kde_desktop(name));
        }
        for name in ["", "notKDE", "GNOME", "Hyprland"] {
            assert!(!kde_desktop(name));
        }
    }

    #[test]
    fn spectacle_decodes_cleans_up_and_distinguishes_cancel_and_error() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("image.png");
        let log = dir.path().join("path.txt");
        let pixels = [3, 2, 1, 255, 6, 5, 4, 255];
        std::fs::write(
            &image,
            snapling_core::storage::encode_png(&pixels, 2, 1).unwrap(),
        )
        .unwrap();
        #[cfg(windows)]
        let tool = dir.path().join("spectacle.cmd");
        #[cfg(not(windows))]
        let tool = dir.path().join("spectacle");
        let script = |body: &str| {
            std::fs::write(&tool, body).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o700)).unwrap();
            }
        };
        #[cfg(windows)]
        script(
            "@echo off\r\nif not \"%~1\"==\"--new-instance\" exit /b 2\r\nif not \"%~2\"==\"--background\" exit /b 2\r\nif not \"%~3\"==\"--nonotify\" exit /b 2\r\nif not \"%~5\"==\"--output\" exit /b 2\r\n>\"%~dp0path.txt\" echo %~6\r\ncopy /b \"%~dp0image.png\" \"%~6\" >nul\r\n",
        );
        #[cfg(not(windows))]
        script(
            "#!/bin/sh\n[ \"$#\" = 6 ] && [ \"$1\" = --new-instance ] && [ \"$2\" = --background ] && [ \"$3\" = --nonotify ] && [ \"$5\" = --output ] || exit 2\nprintf '%s' \"$6\" > \"$(dirname \"$0\")/path.txt\"\ncp \"$(dirname \"$0\")/image.png\" \"$6\"\n",
        );
        for mode in ["--fullscreen", "--region", "--activewindow"] {
            let cap = kde_capture_with(&tool, mode).unwrap().unwrap();
            assert_eq!((cap.shot.width, cap.shot.height), (2, 1));
            assert_eq!(cap.shot.bgra, pixels);
            let path = PathBuf::from(std::fs::read_to_string(&log).unwrap().trim());
            assert!(!path.parent().unwrap().exists());
        }
        #[cfg(windows)]
        script(
            "@echo off\r\n>\"%~dp0path.txt\" echo %~6\r\necho capture denied 1>&2\r\nexit /b 1\r\n",
        );
        #[cfg(not(windows))]
        script(
            "#!/bin/sh\nprintf '%s' \"$6\" > \"$(dirname \"$0\")/path.txt\"\necho 'capture denied' >&2\nexit 1\n",
        );
        assert!(
            kde_capture_with(&tool, "--fullscreen")
                .err()
                .unwrap()
                .contains("capture denied")
        );
        let path = PathBuf::from(std::fs::read_to_string(&log).unwrap().trim());
        assert!(!path.parent().unwrap().exists());
        #[cfg(windows)]
        script("@exit /b 0\r\n");
        #[cfg(not(windows))]
        script("#!/bin/sh\nexit 0\n");
        assert!(kde_capture_with(&tool, "--region").unwrap().is_none());
        assert!(kde_capture_with(&tool, "--fullscreen").is_err());
        assert!(kde_capture_with(&dir.path().join("missing"), "--region").is_err());
    }

    #[test]
    fn user_dirs_resolve_home_and_skip_the_home_itself() {
        let home = Path::new("/home/a");
        let text = "# xdg-user-dirs\nXDG_DESKTOP_DIR=\"$HOME/Desktop\"\nXDG_PICTURES_DIR=\"$HOME/Изображения\"\n";
        let got = user_dir(text, "XDG_PICTURES_DIR", home);
        assert_eq!(got, Some(PathBuf::from("/home/a/Изображения")));
        assert_eq!(
            user_dir("XDG_PICTURES_DIR=\"/data/pics\"", "XDG_PICTURES_DIR", home),
            Some(PathBuf::from("/data/pics"))
        );
        assert_eq!(
            user_dir("XDG_PICTURES_DIR=\"$HOME/\"", "XDG_PICTURES_DIR", home),
            None
        );
        assert_eq!(user_dir("", "XDG_PICTURES_DIR", home), None);
    }

    #[test]
    fn ppm_reads_with_comments_and_keeps_colors() {
        let mut data = b"P6\n# by grim\n2 1\n255\n".to_vec();
        data.extend_from_slice(&[1, 2, 3, 4, 5, 6]);
        let (px, w, h) = ppm_to_bgra(&data).unwrap();
        assert_eq!((w, h), (2, 1));
        assert_eq!(px, [3, 2, 1, 255, 6, 5, 4, 255]);
        assert!(ppm_to_bgra(b"P6\n2 1\n255\n\x01").is_none(), "short data");
        assert!(ppm_to_bgra(b"P5\n1 1\n255\n\x01").is_none());
    }

    const MONITORS: &str = r#"[
        {"id":0,"name":"DP-1","x":0,"y":0,"scale":1.0,"focused":false,"activeWorkspace":{"id":1}},
        {"id":1,"name":"HDMI-A-1","x":2560,"y":100,"scale":1.5,"focused":true,"activeWorkspace":{"id":4}}
    ]"#;

    #[test]
    fn monitors_and_their_windows_map_to_shot_pixels() {
        let all = parse_monitors(MONITORS);
        assert_eq!(all.len(), 2);
        let mon = &all[1];
        assert_eq!(
            (mon.name.as_str(), mon.focused, mon.workspace),
            ("HDMI-A-1", true, 4)
        );
        let clients = r#"[
            {"mapped":true,"hidden":false,"at":[2600,120],"size":[800,600],
             "workspace":{"id":4},"class":"firefox","focusHistoryID":2},
            {"mapped":true,"hidden":false,"at":[2700,200],"size":[100,50],
             "workspace":{"id":4},"class":"kitty","focusHistoryID":0},
            {"mapped":true,"hidden":false,"at":[0,0],"size":[100,100],
             "workspace":{"id":1},"class":"other","focusHistoryID":1},
            {"mapped":false,"hidden":false,"at":[2600,120],"size":[9,9],
             "workspace":{"id":4},"class":"gone","focusHistoryID":3}
        ]"#;
        let got = parse_clients(clients, mon);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].1, "kitty", "the focused window is first");
        let r = got[1].0;
        assert_eq!((r.left, r.top, r.width, r.height), (60, 30, 1200, 900));
    }

    #[test]
    fn geometry_is_in_layout_units() {
        let area = Rect {
            left: 150,
            top: 300,
            width: 600,
            height: 450,
        };
        assert_eq!(geometry(area, (2560, 100), 1.5), "2660,300 400x300");
    }

    #[test]
    fn broken_tool_output_gives_nothing() {
        assert!(parse_monitors("not json").is_empty());
        assert!(parse_clients("{}", &parse_monitors(MONITORS)[0]).is_empty());
    }

    #[test]
    fn recording_state_survives_the_file() {
        let run = Running {
            pid: 42,
            path: "/tmp/a.mp4".into(),
            gif: Some("/tmp/a.gif".into()),
            crop: Some("crop=2:2:0:0".into()),
        };
        assert_eq!(parse_state(&state_text(&run)), Some(run));
        let plain = Running {
            pid: 7,
            path: "/tmp/b.mp4".into(),
            gif: None,
            crop: None,
        };
        assert_eq!(parse_state(&state_text(&plain)), Some(plain));
    }

    fn area() -> Rect {
        Rect {
            left: 11,
            top: 21,
            width: 201,
            height: 101,
        }
    }

    #[test]
    fn backend_order() {
        use Backend::*;
        let pick = pick_backend;
        assert_eq!(pick(Desktop::Wayland, true, true, false), Some(GsrPortal));
        assert_eq!(pick(Desktop::Wayland, true, false, true), None);
        assert_eq!(pick(Desktop::Hyprland, false, true, true), Some(WfRecorder));
        assert_eq!(pick(Desktop::Hyprland, false, true, false), Some(GsrPortal));
        assert_eq!(pick(Desktop::X11, false, true, false), Some(GsrRegion));
        assert_eq!(pick(Desktop::X11, false, false, false), Some(Ffmpeg));
        assert_eq!(pick(Desktop::Mac, false, true, true), None);
    }

    #[test]
    fn gsr_args_for_portal_region_and_replay() {
        let out = Path::new("/v/a.mp4");
        assert_eq!(
            gsr_record_args(None, 30, out, true, true),
            strs(&[
                "-w",
                "portal",
                "-restore-portal-session",
                "yes",
                "-f",
                "30",
                "-c",
                "mp4",
                "-o",
                "/v/a.mp4",
                "-a",
                "default_output",
                "-a",
                "default_input"
            ])
        );
        let region = gsr_region(area(), (100, 50), 2.0);
        assert_eq!(region, "100x50+106+61");
        assert_eq!(
            gsr_record_args(Some(&region), 60, out, false, false),
            strs(&[
                "-w",
                "region",
                "-region",
                "100x50+106+61",
                "-f",
                "60",
                "-c",
                "mp4",
                "-o",
                "/v/a.mp4"
            ])
        );
        assert_eq!(
            gsr_replay_args(false, 60, 30, Path::new("/v"), true, false),
            strs(&[
                "-w",
                "screen",
                "-r",
                "60",
                "-f",
                "30",
                "-c",
                "mp4",
                "-o",
                "/v",
                "-a",
                "default_output"
            ])
        );
    }

    #[test]
    fn crop_has_even_sides() {
        assert_eq!(
            crop_filter(area()),
            "crop=w=trunc(min(201\\,iw)/2)*2:h=trunc(min(101\\,ih)/2)*2:x=min(11\\,iw-out_w):y=min(21\\,ih-out_h)"
        );
    }

    #[test]
    fn an_autostart_entry_names_the_exe() {
        let text = autostart_text(Path::new("/usr/bin/snapling"));
        assert!(text.contains("/usr/bin/snapling"));
    }
}
