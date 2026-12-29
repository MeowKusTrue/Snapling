use super::*;
use snapling_core::i18n::tf;

/// Button of the notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastAction {
    Editor,
    Text,
    /// Shot only: the text of it, translated.
    Translate,
    /// Shot only: a window pinned on top of others.
    Pin,
    /// Shot only: uploads it and copies the link.
    Link,
    /// The folder, or the file selected in it when there is one.
    Folder,
    /// A recording: the gallery on this file.
    Open,
    CopyPath,
    /// Video only: a copy that fits the size of `[record] share_mb`.
    Compress,
    /// Video only: a GIF of the first seconds.
    Gif,
    /// Video only: the window that cuts pieces out.
    Cut,
    /// Video only: opens the rows with the folder and the path.
    More,
    /// Work in progress: stops it.
    Cancel,
    /// Error: starts again what stopped.
    Retry,
    /// Error: the log file.
    Log,
    /// Error: closes the card.
    Close,
    /// Memory: the Task Manager.
    Tasks,
    /// Memory: the settings.
    Settings,
}

/// What is wrong with the memory, and so what helps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryCard {
    /// Something was not done for want of it.
    Failed,
    /// It is nearly gone, the app lives on its spare block.
    Low,
    /// The replay got less than it wanted.
    ShortReplay,
}

/// What the notification says, and so what it offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    /// A shot with its thumbnail; `file`: it has a saved file.
    Shot { file: bool },
    /// A saved video with its frame. `clip`: it is on the clipboard; `secs`: its length;
    /// `share_mb`: offers a copy of that size; `more`: the folder and path rows are open;
    /// `warn`: it is there, but something went wrong.
    Video {
        clip: bool,
        bytes: u64,
        secs: Option<u32>,
        share_mb: Option<u32>,
        more: bool,
        warn: bool,
    },
    /// Any other finished file (a GIF): opens in the gallery, its folder and path.
    File { warn: bool },
    /// The shot did not reach the clipboard; stays until closed.
    NotCopied,
    /// A deleted recording that can still be taken back.
    Deleted,
    /// An upload cancelled after the server had the shot; stays until closed.
    Uploaded,
    /// Work going on. `clip`: inside the card of a video, with its frame and a cancel button.
    Progress { pct: Option<u8>, clip: bool },
    /// A short confirmation without a card.
    Pill,
    /// Seconds before a delayed shot: a ring, the text and a cancel button.
    Countdown { left: u8, total: u8, video: bool },
    /// A real failure, stays until closed; `retry`: offers to start again.
    Error { retry: bool },
    /// Not enough memory.
    Memory(MemoryCard),
    /// «Not now»: one line; `sub` is the key that helps, may be empty.
    Warn,
    /// Plain status line without buttons.
    Message { error: bool },
}

pub struct Toast<'a> {
    pub scale: f32,
    pub title: &'a str,
    pub sub: &'a str,
    /// BGRA, width, height. A video without a frame gets a play tile.
    pub shot: Option<(&'a [u8], u32, u32)>,
    pub hover: Option<ToastAction>,
    pub kind: ToastKind,
}

type Def = (
    ToastAction,
    &'static str,
    &'static str,
    &'static [&'static str],
);

const FOLDER_ICON: &[&str] = &["M 3 6 H 9 L 11 8 H 21 V 19 H 3 Z"];
const COPY_ICON: &[&str] = &["M 9 9 H 20 V 20 H 9 Z", "M 5 15 V 4 H 15"];
const EDIT: Def = (
    ToastAction::Editor,
    n("Изменить"),
    n("Открыть в редакторе: стрелки, текст, размытие"),
    &["M 4 20 L 5 15 L 16 4 L 20 8 L 9 19 Z", "M 14 6 L 18 10"],
);
const TEXT: Def = (
    ToastAction::Text,
    n("Текст"),
    n("Найти текст на снимке и скопировать"),
    &["M 5 6 V 4 H 19 V 6", "M 12 4 V 20", "M 9 20 H 15"],
);
const TRANSLATE: Def = (
    ToastAction::Translate,
    n("Перевести"),
    n("Перевести текст на снимке"),
    &[
        "M 4 6 H 13",
        "M 8.5 4 V 6",
        "M 11.5 6 C 10.5 10 7.5 13 4 14.5",
        "M 6 9 C 7.5 11.5 9.5 13.5 12 14.5",
        "M 12 20 L 16.5 10 L 21 20",
        "M 13.5 17 H 19.5",
    ],
);
const PIN: Def = (
    ToastAction::Pin,
    n("Закрепить"),
    n("Поверх всех окон"),
    &["M 9 4 H 15 L 14 10 L 17 14 H 7 L 10 10 Z", "M 12 14 V 20"],
);
const LINK: Def = (
    ToastAction::Link,
    n("Ссылка"),
    n("Загрузить и скопировать ссылку"),
    &[
        "M 10 14 L 14 10",
        "M 9 11 L 6 14 C 4.5 15.5 4.5 18 6 19.5 C 7.5 21 10 21 11.5 19.5 L 13 18",
        "M 11 6 L 12.5 4.5 C 14 3 16.5 3 18 4.5 C 19.5 6 19.5 8.5 18 10 L 15 13",
    ],
);
const FOLDER_OPEN: Def = (
    ToastAction::Folder,
    n("Папка"),
    n("Папка со снимками"),
    FOLDER_ICON,
);
const FOLDER_TILE: Def = (
    ToastAction::Folder,
    n("В папке"),
    n("Открыть проводник с выделенным файлом"),
    FOLDER_ICON,
);
const FOLDER_SHOW: Def = (
    ToastAction::Folder,
    n("Показать в папке"),
    n("Открыть проводник с выделенным файлом"),
    FOLDER_ICON,
);
const COPY: Def = (
    ToastAction::CopyPath,
    n("Копировать путь"),
    n("Путь к файлу в буфер обмена"),
    COPY_ICON,
);
const FILE_PATH: Def = (
    ToastAction::CopyPath,
    n("Путь к файлу"),
    n("Путь к файлу в буфер обмена"),
    COPY_ICON,
);
const COPY_TILE: Def = (
    ToastAction::CopyPath,
    n("Путь"),
    n("Путь к файлу в буфер обмена"),
    COPY_ICON,
);
const COMPRESS: Def = (
    ToastAction::Compress,
    n("Сжать до {n} МБ"),
    n("Копия под лимит размера для отправки"),
    &[],
);
const GIF: Def = (ToastAction::Gif, n("GIF"), n("Первые секунды в GIF"), &[]);
const CUT: Def = (
    ToastAction::Cut,
    n("Обрезать"),
    n("Вырезать лишние куски"),
    &[],
);
const MORE: Def = (
    ToastAction::More,
    "",
    n("Показать в папке или скопировать путь"),
    &[],
);
const CANCEL: Def = (ToastAction::Cancel, n("Отмена"), "", &[]);
const RETRY: Def = (ToastAction::Retry, n("Запустить снова"), "", &[]);
const AGAIN: Def = (ToastAction::Retry, n("Повторить"), "", &[]);
const TRY_AGAIN: Def = (ToastAction::Retry, n("Попробовать снова"), "", &[]);
const COPY_AGAIN: Def = (ToastAction::Retry, n("Скопировать ещё раз"), "", &[]);
const COPY_LINK: Def = (ToastAction::Retry, n("Скопировать ссылку"), "", &[]);
const RESTORE: Def = (ToastAction::Retry, n("Вернуть"), "", &[]);
const TASKS: Def = (ToastAction::Tasks, n("Диспетчер задач"), "", &[]);
const SETTINGS: Def = (ToastAction::Settings, n("Настройки"), "", &[]);
const LOG: Def = (ToastAction::Log, n("Лог"), "", &[]);
const CLOSE: Def = (
    ToastAction::Close,
    "",
    "",
    &["M 7 7 L 17 17", "M 17 7 L 7 17"],
);

const OPEN: Def = (
    ToastAction::Open,
    n("Открыть"),
    n("Посмотреть в галерее Snapling"),
    &["M 8 5 L 19 12 L 8 19 Z"],
);

const PLAIN_BUTTONS: [Def; 3] = [OPEN, FOLDER_SHOW, FILE_PATH];

pub(crate) const TOAST_THUMB: (f32, f32) = (116.0, 76.0);
const CARD_W: f32 = 490.0;
const CARD_H: f32 = 96.0;
const MSG_H: f32 = 58.0;
const SHOT_W: f32 = 500.0;
const SHOT_WIDE: f32 = 560.0;
const SHOT_THUMB: (f32, f32) = (72.0, 48.0);
const TILE_Y: f32 = 72.0;
const TILE_H: f32 = 58.0;
const VIDEO_W: f32 = 520.0;
const VIDEO_H: f32 = 100.0;
const VIDEO_THUMB: (f32, f32) = (128.0, 80.0);
const ROW_H: f32 = 30.0;
const ERROR_W: f32 = 460.0;
const ERROR_H: f32 = 100.0;
const PILL_H: f32 = 36.0;
const WARN_H: f32 = 44.0;
const CARD: [u8; 4] = [0x18, 0x18, 0x1B, 245];
const LINE: [u8; 4] = [255, 255, 255, 20];
const OK: [u8; 4] = [0x5B, 0xD3, 0xA8, 255];
const WARN: [u8; 4] = [0xF2, 0xB1, 0x3B, 255];
const AMBER: [u8; 4] = [0xF2, 0xB8, 0x4B, 255];
const RED: [u8; 4] = [0xEF, 0x68, 0x68, 255];
const ACCENT: [u8; 4] = [0xFF, 0x8A, 0x1F, 255];
const TRACK: [u8; 4] = [0x2C, 0x2C, 0x31, 255];
const KEY: [u8; 4] = [0xD4, 0xD4, 0xD8, 255];
const WARN_ICON: [&str; 3] = ["M 12 4 L 21 19 H 3 Z", "M 12 10 V 14", "M 12 16.5 V 16.6"];
const CHECK: &[&str] = &["M 5 12 L 10 17 L 20 7"];
const CIRCLE: &str = "M 12 3 C 17 3 21 7 21 12 C 21 17 17 21 12 21 C 7 21 3 17 3 12 C 3 7 7 3 12 3";

pub(crate) struct ToastButton {
    pub rect: Rect,
    pub action: ToastAction,
    pub label: String,
    pub hint: &'static str,
    pub icon: &'static [&'static str],
}

fn button(rect: Rect, d: Def) -> ToastButton {
    ToastButton {
        rect,
        action: d.0,
        label: if d.1.is_empty() {
            String::new()
        } else {
            t(d.1).to_string()
        },
        hint: if d.2.is_empty() { "" } else { t(d.2) },
        icon: d.3,
    }
}

/// A row of buttons as wide as their labels, from `x`.
fn row(s: f32, x: f32, y: f32, h: f32, defs: &[Def], share_mb: Option<u32>) -> Vec<ToastButton> {
    let mut x = x;
    defs.iter()
        .map(|&d| {
            let mut b = button(r(0.0, 0.0, 0.0, 0.0), d);
            if d.0 == ToastAction::Compress {
                b.label = tf(d.1, &[("n", &share_mb.unwrap_or(0))]);
            }
            let w = if b.label.is_empty() {
                h
            } else {
                let pad = if d.3.is_empty() { 20.0 } else { 38.0 };
                text_w(&fonts().semibold, &b.label, 12.0 * s) + pad * s
            };
            b.rect = r(x, y, w, h);
            x += w + 4.0 * s;
            b
        })
        .collect()
}

fn count_text(left: u8, video: bool) -> String {
    let text = if video {
        n("Запись через {n} с")
    } else {
        n("Снимок через {n} с")
    };
    tf(text, &[("n", &left)])
}

fn count_cancel(s: f32, total: u8, video: bool) -> Rect {
    let f = &fonts().semibold;
    let x = 36.0 * s + text_w(f, &count_text(total, video), 13.0 * s) + 12.0 * s;
    r(
        x,
        5.0 * s,
        text_w(f, t(CANCEL.1), 12.0 * s) + 20.0 * s,
        26.0 * s,
    )
}

/// Window size: a card widens to its buttons, a message to its text.
pub fn toast_size(s: f32, kind: ToastKind, title: &str, sub: &str) -> (u32, u32) {
    let f = fonts();
    let (w, h) = match kind {
        ToastKind::Message { .. } => {
            let tw = text_w(&f.semibold, title, 14.0 * s).max(text_w(&f.regular, sub, 12.0 * s));
            (
                (42.0 * s + tw + 16.0 * s).clamp(280.0 * s, CARD_W * s),
                MSG_H * s,
            )
        }
        ToastKind::Shot { file } => (shot_w(file) * s, (TILE_Y + TILE_H + 12.0) * s),
        ToastKind::Video { more, .. } => {
            let rows = if more { 2.0 * ROW_H + 8.0 } else { 0.0 };
            (VIDEO_W * s, (VIDEO_H + rows) * s)
        }
        ToastKind::File { .. } => {
            let end = toast_buttons(s, kind)
                .last()
                .map_or(0.0, |b| b.rect.right() as f32)
                + 12.0 * s;
            (end.max(CARD_W * s), CARD_H * s)
        }
        ToastKind::Progress { clip: true, .. } => (VIDEO_W * s, VIDEO_H * s),
        ToastKind::Progress { clip: false, .. } => (VIDEO_W * s, 80.0 * s),
        ToastKind::Pill => (text_w(&f.semibold, title, 13.0 * s) + 40.0 * s, PILL_H * s),
        ToastKind::Countdown { total, video, .. } => {
            let end = count_cancel(s, total, video).right() as f32 + 5.0 * s;
            (end, PILL_H * s)
        }
        ToastKind::Error { .. }
        | ToastKind::Memory(_)
        | ToastKind::NotCopied
        | ToastKind::Deleted
        | ToastKind::Uploaded => (ERROR_W * s, ERROR_H * s),
        ToastKind::Warn => {
            let key = if sub.is_empty() {
                0.0
            } else {
                keycap_w(s, sub) + 12.0 * s
            };
            let tw = text_w(&f.semibold, title, 13.0 * s) + key + 58.0 * s;
            (tw.clamp(200.0 * s, VIDEO_W * s), WARN_H * s)
        }
    };
    (w.ceil() as u32, h.ceil() as u32)
}

fn shot_tiles(file: bool) -> Vec<Def> {
    if file {
        vec![EDIT, TEXT, TRANSLATE, PIN, FOLDER_TILE, COPY_TILE, LINK]
    } else {
        vec![EDIT, TEXT, TRANSLATE, PIN, FOLDER_OPEN, LINK]
    }
}

fn shot_w(file: bool) -> f32 {
    if shot_tiles(file).len() >= 6 {
        SHOT_WIDE
    } else {
        SHOT_W
    }
}

pub(crate) fn toast_buttons(s: f32, kind: ToastKind) -> Vec<ToastButton> {
    match kind {
        ToastKind::Shot { file } => {
            let defs = shot_tiles(file);
            let gap = 6.0 * s;
            let n = defs.len() as f32;
            let w = ((shot_w(file) - 24.0) * s - gap * (n - 1.0)) / n;
            defs.iter()
                .enumerate()
                .map(|(i, &d)| {
                    let x = 12.0 * s + i as f32 * (w + gap);
                    button(r(x, TILE_Y * s, w, TILE_H * s), d)
                })
                .collect()
        }
        ToastKind::Video { share_mb, more, .. } => {
            let defs: &[Def] = if share_mb.is_some() {
                &[COMPRESS, CUT, GIF, MORE]
            } else {
                &[CUT, GIF, MORE]
            };
            let x = (20.0 + VIDEO_THUMB.0) * s;
            let mut v = row(s, x, 56.0 * s, 28.0 * s, defs, share_mb);
            if more {
                for (i, d) in [FOLDER_SHOW, COPY].into_iter().enumerate() {
                    let y = (VIDEO_H + i as f32 * ROW_H) * s;
                    v.push(button(r(10.0 * s, y, (VIDEO_W - 20.0) * s, ROW_H * s), d));
                }
            }
            v
        }
        ToastKind::File { .. } => row(s, 138.0 * s, 56.0 * s, 30.0 * s, &PLAIN_BUTTONS, None),
        // Everything is sent: nothing is left to cancel.
        ToastKind::Progress {
            pct: Some(100),
            clip: false,
        } => Vec::new(),
        ToastKind::Progress { clip, .. } => {
            let w = text_w(&fonts().semibold, t(CANCEL.1), 12.0 * s) + 20.0 * s;
            let x = (VIDEO_W - 12.0) * s - w;
            let y = if clip { 62.0 } else { 46.0 };
            row(s, x, y * s, 26.0 * s, &[CANCEL], None)
        }
        ToastKind::Countdown { total, video, .. } => {
            vec![button(count_cancel(s, total, video), CANCEL)]
        }
        ToastKind::Error { .. }
        | ToastKind::Memory(_)
        | ToastKind::NotCopied
        | ToastKind::Deleted
        | ToastKind::Uploaded => {
            let defs: &[Def] = match kind {
                ToastKind::NotCopied => &[COPY_AGAIN],
                ToastKind::Deleted => &[RESTORE],
                ToastKind::Uploaded => &[COPY_LINK],
                ToastKind::Error { retry: true } => &[RETRY, LOG],
                ToastKind::Memory(MemoryCard::Failed) => &[AGAIN, TASKS],
                ToastKind::Memory(MemoryCard::Low) => &[TASKS],
                ToastKind::Memory(MemoryCard::ShortReplay) => &[TRY_AGAIN, SETTINGS],
                _ => &[LOG],
            };
            let mut v = row(s, 46.0 * s, 60.0 * s, 28.0 * s, defs, None);
            let x = (ERROR_W - 34.0) * s;
            v.push(button(r(x, 10.0 * s, 24.0 * s, 24.0 * s), CLOSE));
            v
        }
        _ => Vec::new(),
    }
}

/// Where the picture is on the cards that have one.
pub fn toast_thumb(s: f32, kind: ToastKind) -> Option<Rect> {
    let (gap, size) = match kind {
        ToastKind::Shot { .. } => (12.0, SHOT_THUMB),
        ToastKind::Video { .. } => (10.0, VIDEO_THUMB),
        ToastKind::File { .. } => (10.0, TOAST_THUMB),
        _ => return None,
    };
    Some(r(gap * s, gap * s, size.0 * s, size.1 * s))
}

/// The button under a point of the notification; the thumbnail of a shot opens the editor, of a
/// recording the gallery.
pub fn toast_at(s: f32, kind: ToastKind, p: Point) -> Option<ToastAction> {
    let thumb = toast_thumb(s, kind).is_some_and(|r| r.contains(p));
    match kind {
        ToastKind::Shot { .. } if thumb => return Some(ToastAction::Editor),
        ToastKind::Video { .. } | ToastKind::File { .. } if thumb => {
            return Some(ToastAction::Open);
        }
        _ => {}
    }
    toast_buttons(s, kind)
        .into_iter()
        .find(|b| b.rect.contains(p))
        .map(|b| b.action)
}

/// `s` cut with an ellipsis to fit `max` pixels.
pub(crate) fn fit_text(font: &FontRef<'_>, s: &str, px: f32, max: f32) -> String {
    let s = s.char_indices().nth(200).map_or(s, |(i, _)| &s[..i]);
    if text_w(font, s, px) <= max {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    (0..chars.len())
        .rev()
        .map(|n| format!("{}…", chars[..n].iter().collect::<String>()))
        .find(|c| text_w(font, c, px) <= max)
        .unwrap_or_default()
}

fn fill(pm: &mut PixmapMut<'_>, p: Option<Path>, bg: [u8; 4], line: Option<[u8; 4]>) {
    if let Some(p) = p {
        let id = Transform::identity();
        if bg[3] > 0 {
            pm.fill_path(&p, &paint(bg), FillRule::Winding, id, None);
        }
        if let Some(c) = line {
            pm.stroke_path(&p, &paint(c), &stroke(1.0), id, None);
        }
    }
}

fn dot(pm: &mut PixmapMut<'_>, cx: f32, cy: f32, rad: f32, c: [u8; 4]) {
    fill(pm, PathBuilder::from_circle(cx, cy, rad), c, None);
}

fn keycap_w(s: f32, k: &str) -> f32 {
    text_w(&fonts().mono, k, 10.5 * s) + 10.0 * s
}

/// A key drawn as a key; returns its width.
fn keycap(pm: &mut PixmapMut<'_>, s: f32, k: &str, x: f32, cy: f32) -> f32 {
    let w = keycap_w(s, k);
    let h = 18.0 * s;
    fill(
        pm,
        rrect(x, cy - h / 2.0 + s, w, h - s, 4.0 * s),
        [255, 255, 255, 41],
        None,
    );
    fill(
        pm,
        rrect(x, cy - h / 2.0, w, h - 2.0 * s, 4.0 * s),
        [0x18, 0x18, 0x1B, 255],
        Some([255, 255, 255, 41]),
    );
    text(pm, &fonts().mono, k, x + 5.0 * s, cy - s, 10.5 * s, KEY);
    w
}

/// The picture fills the frame keeping its middle; without one, a play tile.
fn thumb(pm: &mut PixmapMut<'_>, shot: Option<(&[u8], u32, u32)>, f: (f32, f32, f32, f32), s: f32) {
    let (px, py, tw, th) = f;
    let id = Transform::identity();
    let Some(path) = rrect(px, py, tw, th, 6.0 * s) else {
        return;
    };
    pm.fill_path(
        &path,
        &paint([0x3A, 0x3C, 0x42, 255]),
        FillRule::Winding,
        id,
        None,
    );
    let src = shot.and_then(|(b, w, h)| PixmapRef::from_bytes(b, w, h));
    if let Some(src) = src {
        let (iw, ih) = (src.width() as f32, src.height() as f32);
        let k = (tw / iw).max(th / ih);
        let dx = px + (tw - iw * k) / 2.0;
        let dy = py + (th - ih * k) / 2.0;
        let shader = tiny_skia::Pattern::new(
            src,
            tiny_skia::SpreadMode::Pad,
            tiny_skia::FilterQuality::Bilinear,
            1.0,
            Transform::from_row(k, 0.0, 0.0, k, dx, dy),
        );
        let p = Paint {
            shader,
            anti_alias: true,
            ..Paint::default()
        };
        pm.fill_path(&path, &p, FillRule::Winding, id, None);
    } else {
        let (cx, cy) = (px + tw / 2.0, py + th / 2.0);
        icon(pm, &["M 8 5 L 19 12 L 8 19 Z"], cx, cy, 30.0 * s, FG_MUTED);
    }
    pm.stroke_path(&path, &paint(LINE), &stroke(1.0), id, None);
}

fn mb_text(bytes: u64) -> String {
    let mb = bytes as f64 / 1e6;
    if mb < 10.0 {
        format!("{mb:.1} {}", t("МБ"))
    } else {
        format!("{mb:.0} {}", t("МБ"))
    }
}

/// Title and a line under it, from `x`; the line gives way to the hint of the hovered button.
fn heading(pm: &mut PixmapMut<'_>, tt: &Toast<'_>, x: f32, right: f32, ys: (f32, f32)) {
    let s = tt.scale;
    let f = fonts();
    if matches!(
        tt.kind,
        ToastKind::Video { warn: true, .. } | ToastKind::File { warn: true }
    ) {
        icon(pm, &WARN_ICON, x + 8.0 * s, ys.0, 16.0 * s, AMBER);
    } else {
        icon(pm, CHECK, x + 8.0 * s, ys.0, 16.0 * s, OK);
    }
    let title = fit_text(&f.semibold, tt.title, 14.0 * s, right - x - 22.0 * s);
    text(pm, &f.semibold, &title, x + 22.0 * s, ys.0, 14.0 * s, FG);
    let hint = tt.hover.and_then(|a| {
        toast_buttons(s, tt.kind)
            .into_iter()
            .find(|b| b.action == a && !b.hint.is_empty())
            .map(|b| b.hint)
    });
    let clip = matches!(tt.kind, ToastKind::Video { clip: true, .. });
    match hint {
        None if clip => {
            let mut x = x;
            x += text(pm, &f.regular, t("Вставьте"), x, ys.1, 12.0 * s, FG_MUTED) + 5.0 * s;
            x += keycap(pm, s, "Ctrl+V", x, ys.1) + 5.0 * s;
            text(pm, &f.regular, t("в чат"), x, ys.1, 12.0 * s, FG_MUTED);
        }
        _ => {
            let sub = fit_text(&f.regular, hint.unwrap_or(tt.sub), 12.0 * s, right - x);
            text(pm, &f.regular, &sub, x, ys.1, 12.0 * s, FG_MUTED);
        }
    }
}

fn draw_buttons(pm: &mut PixmapMut<'_>, tt: &Toast<'_>) {
    let s = tt.scale;
    let f = fonts();
    for b in &toast_buttons(s, tt.kind) {
        let on = tt.hover == Some(b.action);
        let (x, y) = (b.rect.left as f32, b.rect.top as f32);
        let (w, h) = (b.rect.width as f32, b.rect.height as f32);
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        let hover = [255, 255, 255, if on { 20 } else { 0 }];
        match (tt.kind, b.action) {
            (ToastKind::Shot { .. }, _) => {
                let link = b.action == ToastAction::Link;
                let (bg, edge, ink, label) = if link {
                    let (c, a) = ([0xFF, 0xB0, 0x66, 255], if on { 46 } else { 26 });
                    ([0xFF, 0x8A, 0x1F, a], [0xFF, 0x8A, 0x1F, 102], c, c)
                } else {
                    ([255, 255, 255, if on { 20 } else { 10 }], LINE, KEY, FG)
                };
                fill(pm, rr(b.rect, 8.0 * s), bg, Some(edge));
                icon(pm, b.icon, cx, y + 21.0 * s, 18.0 * s, ink);
                let lw = text_w(&f.semibold, &b.label, 11.5 * s);
                text(
                    pm,
                    &f.semibold,
                    &b.label,
                    cx - lw / 2.0,
                    y + 42.0 * s,
                    11.5 * s,
                    label,
                );
            }
            (_, ToastAction::Close) => {
                fill(pm, rr(b.rect, 6.0 * s), hover, None);
                icon(pm, b.icon, cx, cy, 16.0 * s, FG_MUTED);
            }
            (_, ToastAction::More) => {
                fill(pm, rr(b.rect, 6.0 * s), hover, Some([255, 255, 255, 26]));
                for dx in [-5.0, 0.0, 5.0] {
                    dot(pm, cx + dx * s, cy, 1.6 * s, [0xA1, 0xA1, 0xAA, 255]);
                }
            }
            (_, ToastAction::Compress) => {
                let bg = [0xFF, 0x8A, 0x1F, if on { 60 } else { 36 }];
                fill(pm, rr(b.rect, 6.0 * s), bg, Some([0xFF, 0x8A, 0x1F, 89]));
                let c = [0xFF, 0xB0, 0x66, 255];
                text(pm, &f.semibold, &b.label, x + 10.0 * s, cy, 12.0 * s, c);
            }
            (ToastKind::Memory(card), a)
                if a == ToastAction::Retry
                    || card == MemoryCard::Low && a == ToastAction::Tasks =>
            {
                let bg = if on { [0xFF, 0x9D, 0x42, 255] } else { ACCENT };
                fill(pm, rr(b.rect, 6.0 * s), bg, None);
                let c = [0x14, 0x14, 0x16, 255];
                text(pm, &f.semibold, &b.label, x + 10.0 * s, cy, 12.0 * s, c);
            }
            (_, ToastAction::Retry) => {
                let bg = if on { [255, 255, 255, 255] } else { FG };
                fill(pm, rr(b.rect, 6.0 * s), bg, None);
                let c = [0x18, 0x18, 0x1B, 255];
                text(pm, &f.semibold, &b.label, x + 10.0 * s, cy, 12.0 * s, c);
            }
            (ToastKind::Video { .. }, ToastAction::Folder | ToastAction::CopyPath) => {
                fill(pm, rr(b.rect, 6.0 * s), hover, None);
                icon(pm, b.icon, x + 16.0 * s, cy, 14.0 * s, FG_MUTED);
                text(pm, &f.semibold, &b.label, x + 32.0 * s, cy, 12.0 * s, FG);
            }
            _ => {
                fill(pm, rr(b.rect, 6.0 * s), hover, Some([255, 255, 255, 26]));
                let mut left = x + 10.0 * s;
                if !b.icon.is_empty() {
                    icon(pm, b.icon, left + 6.5 * s, cy, 13.0 * s, FG_MUTED);
                    left += 18.0 * s;
                }
                text(pm, &f.semibold, &b.label, left, cy, 12.0 * s, FG);
            }
        }
    }
}

fn bar(pm: &mut PixmapMut<'_>, x: f32, y: f32, w: f32, h: f32, pct: Option<u8>) {
    fill(pm, rrect(x, y, w, h, h / 2.0), TRACK, None);
    let part = pct.map_or(0.3, |p| f32::from(p.min(100)) / 100.0);
    if part > 0.0 {
        fill(pm, rrect(x, y, (w * part).max(h), h, h / 2.0), ACCENT, None);
    }
}

/// The whole notification into a transparent BGRA buffer, premultiplied.
pub fn draw_toast(pm: &mut PixmapMut<'_>, tt: &Toast<'_>) {
    let s = tt.scale;
    let f = fonts();
    let (w, h) = (pm.width() as f32, pm.height() as f32);
    let (bg, line, rad) = match tt.kind {
        ToastKind::Error { .. } | ToastKind::Memory(MemoryCard::Failed) | ToastKind::NotCopied => {
            ([0x1E, 0x14, 0x16, 250], [0xEF, 0x68, 0x68, 89], 12.0 * s)
        }
        ToastKind::Memory(_) => (CARD, [0xF2, 0xB8, 0x4B, 89], 12.0 * s),
        ToastKind::Pill | ToastKind::Countdown { .. } => (CARD, [255, 255, 255, 26], h / 2.0),
        _ => (CARD, LINE, 12.0 * s),
    };
    fill(pm, rrect(0.5, 0.5, w - 1.0, h - 1.0, rad), bg, Some(line));
    let pct_text = |p: Option<u8>| p.map(|p| format!("{p}%")).unwrap_or_default();
    match tt.kind {
        ToastKind::Message { error } => {
            let paths: &[&str] = if error { &WARN_ICON } else { CHECK };
            let c = if error { WARN } else { OK };
            icon(pm, paths, 24.0 * s, h / 2.0, 18.0 * s, c);
            let x = 42.0 * s;
            let max = w - 16.0 * s - x;
            let title = fit_text(&f.semibold, tt.title, 14.0 * s, max);
            if tt.sub.is_empty() {
                text(pm, &f.semibold, &title, x, h / 2.0, 14.0 * s, FG);
            } else {
                text(pm, &f.semibold, &title, x, h / 2.0 - 9.0 * s, 14.0 * s, FG);
                let sub = fit_text(&f.regular, tt.sub, 12.0 * s, max);
                let y = h / 2.0 + 10.0 * s;
                text(pm, &f.regular, &sub, x, y, 12.0 * s, FG_MUTED);
            }
        }
        ToastKind::Pill => {
            dot(pm, 14.0 * s, h / 2.0, 4.0 * s, OK);
            text(pm, &f.semibold, tt.title, 26.0 * s, h / 2.0, 13.0 * s, FG);
        }
        ToastKind::Countdown { left, total, video } => {
            let (cx, cy, rad) = (18.0 * s, h / 2.0, 8.0 * s);
            let id = Transform::identity();
            if let Some(p) = PathBuilder::from_circle(cx, cy, rad) {
                pm.stroke_path(&p, &paint(TRACK), &stroke(2.5 * s), id, None);
            }
            let part = f32::from(left.min(total)) / f32::from(total.max(1));
            let steps = (part * 48.0).ceil() as u32;
            if steps > 0 {
                let mut pb = PathBuilder::new();
                for i in 0..=steps {
                    let a = -std::f32::consts::FRAC_PI_2
                        + std::f32::consts::TAU * part * i as f32 / steps as f32;
                    let (px, py) = (cx + rad * a.cos(), cy + rad * a.sin());
                    if i == 0 {
                        pb.move_to(px, py);
                    } else {
                        pb.line_to(px, py);
                    }
                }
                if let Some(p) = pb.finish() {
                    pm.stroke_path(&p, &paint(ACCENT), &stroke(2.5 * s), id, None);
                }
            }
            text(
                pm,
                &f.semibold,
                &count_text(left, video),
                36.0 * s,
                cy,
                13.0 * s,
                FG,
            );
            draw_buttons(pm, tt);
        }
        ToastKind::Warn => {
            dot(pm, 20.0 * s, h / 2.0, 4.0 * s, AMBER);
            let key = if tt.sub.is_empty() {
                0.0
            } else {
                keycap_w(s, tt.sub) + 12.0 * s
            };
            let max = w - 34.0 * s - 16.0 * s - key;
            let title = fit_text(&f.semibold, tt.title, 13.0 * s, max);
            text(pm, &f.semibold, &title, 34.0 * s, h / 2.0, 13.0 * s, FG);
            if !tt.sub.is_empty() {
                keycap(pm, s, tt.sub, w - 16.0 * s - keycap_w(s, tt.sub), h / 2.0);
            }
        }
        ToastKind::Error { .. }
        | ToastKind::Memory(_)
        | ToastKind::NotCopied
        | ToastKind::Deleted
        | ToastKind::Uploaded => {
            let mild = matches!(
                tt.kind,
                ToastKind::Memory(MemoryCard::Low | MemoryCard::ShortReplay)
                    | ToastKind::Deleted
                    | ToastKind::Uploaded
            );
            let paths = [CIRCLE, "M 12 7 V 13", "M 12 16.5 V 16.6"];
            let ink = if mild { AMBER } else { RED };
            icon(pm, &paths, 26.0 * s, 22.0 * s, 20.0 * s, ink);
            let max = w - 46.0 * s - 40.0 * s;
            let title = fit_text(&f.semibold, tt.title, 14.0 * s, max);
            text(pm, &f.semibold, &title, 46.0 * s, 22.0 * s, 14.0 * s, FG);
            let sub = fit_text(&f.regular, tt.sub, 12.0 * s, w - 62.0 * s);
            let c = if mild {
                [0xA1, 0xA1, 0xAA, 255]
            } else {
                [0xC9, 0xA3, 0xA3, 255]
            };
            text(pm, &f.regular, &sub, 46.0 * s, 42.0 * s, 12.0 * s, c);
            draw_buttons(pm, tt);
        }
        ToastKind::Progress { pct, clip: false } => {
            let arc = "M 12 3 C 7 3 3 7 3 12 C 3 17 7 21 12 21 C 17 21 21 17 21 12";
            icon(pm, &[arc], 24.0 * s, 22.0 * s, 16.0 * s, ACCENT);
            let p = pct_text(pct);
            let pw = text_w(&f.mono, &p, 12.0 * s);
            let max = w - 40.0 * s - 28.0 * s - pw;
            let title = fit_text(&f.semibold, tt.title, 14.0 * s, max);
            text(pm, &f.semibold, &title, 40.0 * s, 22.0 * s, 14.0 * s, FG);
            let c = [0xA1, 0xA1, 0xAA, 255];
            text(pm, &f.mono, &p, w - 16.0 * s - pw, 22.0 * s, 12.0 * s, c);
            bar(pm, 16.0 * s, 38.0 * s, w - 32.0 * s, 4.0 * s, pct);
            draw_buttons(pm, tt);
        }
        ToastKind::Progress { pct, clip: true } => {
            let (tw, th) = (VIDEO_THUMB.0 * s, VIDEO_THUMB.1 * s);
            thumb(pm, tt.shot, (10.0 * s, 10.0 * s, tw, th), s);
            fill(
                pm,
                rrect(10.0 * s, 10.0 * s, tw, th, 6.0 * s),
                [0x18, 0x18, 0x1B, 102],
                None,
            );
            let x = 20.0 * s + tw;
            let right = w - 12.0 * s;
            let p = pct_text(pct);
            let pw = text_w(&f.mono, &p, 12.0 * s);
            let title = fit_text(&f.semibold, tt.title, 14.0 * s, right - x - pw - 8.0 * s);
            text(pm, &f.semibold, &title, x, 22.0 * s, 14.0 * s, FG);
            text(pm, &f.mono, &p, right - pw, 22.0 * s, 12.0 * s, FG);
            bar(pm, x, 38.0 * s, right - x, 6.0 * s, pct);
            let cancel = toast_buttons(s, tt.kind)
                .first()
                .map_or(right, |b| b.rect.left as f32);
            let sub = fit_text(&f.regular, tt.sub, 12.0 * s, cancel - x - 8.0 * s);
            text(pm, &f.regular, &sub, x, 75.0 * s, 12.0 * s, FG_MUTED);
            draw_buttons(pm, tt);
        }
        ToastKind::Shot { .. } => {
            let (tw, th) = (SHOT_THUMB.0 * s, SHOT_THUMB.1 * s);
            thumb(pm, tt.shot, (12.0 * s, 12.0 * s, tw, th), s);
            let x = 24.0 * s + tw;
            heading(pm, tt, x, w - 12.0 * s, (26.0 * s, 46.0 * s));
            draw_buttons(pm, tt);
        }
        ToastKind::Video { bytes, secs, .. } => {
            let (tw, th) = (VIDEO_THUMB.0 * s, VIDEO_THUMB.1 * s);
            let (px, py) = (10.0 * s, 10.0 * s);
            thumb(pm, tt.shot, (px, py, tw, th), s);
            if tt.shot.is_some() {
                let mut pb = PathBuilder::new();
                let (cx, cy) = (px + tw / 2.0, py + th / 2.0);
                pb.move_to(cx - 6.0 * s, cy - 9.0 * s);
                pb.line_to(cx + 10.0 * s, cy);
                pb.line_to(cx - 6.0 * s, cy + 9.0 * s);
                pb.close();
                fill(pm, pb.finish(), FG, None);
            }
            if let Some(sec) = secs {
                let d = format!("{}:{:02}", sec / 60, sec % 60);
                let dw = text_w(&f.mono, &d, 10.0 * s) + 10.0 * s;
                let (bx, by) = (px + tw - 6.0 * s - dw, py + th - 6.0 * s - 16.0 * s);
                fill(
                    pm,
                    rrect(bx, by, dw, 16.0 * s, 4.0 * s),
                    [0x0E, 0x0E, 0x10, 204],
                    None,
                );
                text(pm, &f.mono, &d, bx + 5.0 * s, by + 8.0 * s, 10.0 * s, FG);
            }
            let x = 20.0 * s + tw;
            let mut right = w - 12.0 * s;
            if bytes > 0 {
                let size = mb_text(bytes);
                let sw = text_w(&f.mono, &size, 11.0 * s);
                text(pm, &f.mono, &size, right - sw, 22.0 * s, 11.0 * s, FG_MUTED);
                right -= sw + 8.0 * s;
            }
            heading(pm, tt, x, right, (22.0 * s, 42.0 * s));
            draw_buttons(pm, tt);
        }
        ToastKind::File { .. } => {
            let (tw, th) = (TOAST_THUMB.0 * s, TOAST_THUMB.1 * s);
            thumb(pm, tt.shot, (10.0 * s, 10.0 * s, tw, th), s);
            heading(pm, tt, 138.0 * s, w - 12.0 * s, (22.0 * s, 42.0 * s));
            draw_buttons(pm, tt);
        }
    }
}
