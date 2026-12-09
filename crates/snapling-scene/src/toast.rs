use super::*;

/// Button of the notification after a shot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastAction {
    Editor,
    Text,
    /// The folder, or the file selected in it when there is one.
    Folder,
    CopyPath,
    /// Video only: a copy that fits the size of `[record] share_mb`.
    Compress,
    /// Video only: a GIF of the first seconds.
    Gif,
    /// Video only: the window that cuts pieces out.
    Cut,
}

/// What the notification says, and so what it offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    /// A shot with its thumbnail; `file`: it has a saved file.
    Shot { file: bool },
    /// A saved video: compress, GIF, trim.
    Video,
    /// Any other finished file (a GIF): only its folder and path.
    File,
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

const EDIT: Def = (
    ToastAction::Editor,
    n("Изменить"),
    n("Открыть в редакторе: стрелки, текст, размытие"),
    &["M 4 20 L 5 15 L 16 4 L 20 8 L 9 19 Z", "M 14 6 L 18 10"],
);
const TEXT: Def = (
    ToastAction::Text,
    n("Распознать текст"),
    n("Найти текст на снимке и скопировать"),
    &["M 5 6 V 4 H 19 V 6", "M 12 4 V 20", "M 9 20 H 15"],
);
const FOLDER_OPEN: Def = (
    ToastAction::Folder,
    n("Открыть папку"),
    n("Папка со снимками"),
    &["M 3 6 H 9 L 11 8 H 21 V 19 H 3 Z"],
);
const FOLDER_SHOW: Def = (
    ToastAction::Folder,
    n("Показать в папке"),
    n("Открыть проводник с выделенным файлом"),
    &["M 3 6 H 9 L 11 8 H 21 V 19 H 3 Z"],
);
const FOLDER_VIDEO: Def = (
    ToastAction::Folder,
    n("Показать"),
    n("Открыть проводник с выделенным файлом"),
    &["M 3 6 H 9 L 11 8 H 21 V 19 H 3 Z"],
);
const COPY: Def = (
    ToastAction::CopyPath,
    n("Копировать путь"),
    n("Путь к файлу в буфер обмена"),
    &["M 9 9 H 20 V 20 H 9 Z", "M 5 15 V 4 H 15"],
);
const COPY_VIDEO: Def = (
    ToastAction::CopyPath,
    n("Путь"),
    n("Путь к файлу в буфер обмена"),
    &["M 9 9 H 20 V 20 H 9 Z", "M 5 15 V 4 H 15"],
);
const COMPRESS: Def = (
    ToastAction::Compress,
    n("Сжать"),
    n("Копия под лимит размера для отправки"),
    &[
        "M 4 9 H 9 V 4",
        "M 20 9 H 15 V 4",
        "M 4 15 H 9 V 20",
        "M 20 15 H 15 V 20",
    ],
);
const GIF: Def = (
    ToastAction::Gif,
    n("GIF"),
    n("Первые секунды в GIF"),
    &[
        "M 4 5 H 20 V 19 H 4 Z",
        "M 4 15 L 9 10 L 14 15 L 17 12 L 20 15",
    ],
);
const CUT: Def = (
    ToastAction::Cut,
    n("Обрезать"),
    n("Вырезать лишние куски"),
    &["M 6 4 L 18 20", "M 18 4 L 6 20"],
);

const SHOT_BUTTONS: [Def; 3] = [EDIT, TEXT, FOLDER_OPEN];
const FILE_BUTTONS: [Def; 4] = [EDIT, TEXT, FOLDER_SHOW, COPY];
const VIDEO_BUTTONS: [Def; 5] = [COMPRESS, GIF, CUT, FOLDER_VIDEO, COPY_VIDEO];
const PLAIN_BUTTONS: [Def; 2] = [FOLDER_SHOW, COPY];

pub(crate) const TOAST_THUMB: (f32, f32) = (116.0, 76.0);
const CARD_W: f32 = 490.0;
const CARD_H: f32 = 96.0;
const MSG_H: f32 = 58.0;
const OK: [u8; 4] = [0x5B, 0xD3, 0xA8, 255];
const WARN: [u8; 4] = [0xF2, 0xB1, 0x3B, 255];
const WARN_ICON: [&str; 3] = ["M 12 4 L 21 19 H 3 Z", "M 12 10 V 14", "M 12 16.5 V 16.6"];

pub(crate) struct ToastButton {
    pub rect: Rect,
    pub action: ToastAction,
    pub label: &'static str,
    pub hint: &'static str,
    pub icon: &'static [&'static str],
}

fn defs(kind: ToastKind) -> &'static [Def] {
    match kind {
        ToastKind::Shot { file: false } => &SHOT_BUTTONS,
        ToastKind::Shot { file: true } => &FILE_BUTTONS,
        ToastKind::Video => &VIDEO_BUTTONS,
        ToastKind::File => &PLAIN_BUTTONS,
        ToastKind::Message { .. } => &[],
    }
}

/// Window size: a card widens to its buttons, a message to its text.
pub fn toast_size(s: f32, kind: ToastKind, title: &str, sub: &str) -> (u32, u32) {
    if let ToastKind::Message { .. } = kind {
        let f = fonts();
        let tw = text_w(&f.semibold, title, 14.0 * s).max(text_w(&f.regular, sub, 12.0 * s));
        let w = (42.0 * s + tw + 16.0 * s).clamp(280.0 * s, CARD_W * s);
        return (w.ceil() as u32, (MSG_H * s).ceil() as u32);
    }
    let end = toast_buttons(s, kind)
        .last()
        .map_or(0.0, |b| b.rect.right() as f32)
        + 12.0 * s;
    (
        end.max(CARD_W * s).ceil() as u32,
        (CARD_H * s).ceil() as u32,
    )
}

pub(crate) fn toast_buttons(s: f32, kind: ToastKind) -> Vec<ToastButton> {
    let mut x = 138.0 * s;
    let y = 56.0 * s;
    defs(kind)
        .iter()
        .map(|&(action, label, hint, icon)| {
            let label = t(label);
            let w = text_w(&fonts().semibold, label, 12.0 * s) + (2.0 * 9.0 + 13.0 + 5.0) * s;
            let rect = r(x, y, w, 30.0 * s);
            x += w + 4.0 * s;
            ToastButton {
                rect,
                action,
                label,
                hint: t(hint),
                icon,
            }
        })
        .collect()
}

/// The button under a point of the notification; the thumbnail of a shot opens the editor.
pub fn toast_at(s: f32, kind: ToastKind, p: Point) -> Option<ToastAction> {
    let thumb = r(10.0 * s, 10.0 * s, TOAST_THUMB.0 * s, TOAST_THUMB.1 * s);
    if matches!(kind, ToastKind::Shot { .. }) && thumb.contains(p) {
        return Some(ToastAction::Editor);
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

/// The whole notification into a transparent BGRA buffer, premultiplied.
pub fn draw_toast(pm: &mut PixmapMut<'_>, tt: &Toast<'_>) {
    let s = tt.scale;
    let f = fonts();
    let id = Transform::identity();
    let (w, h) = (pm.width() as f32, pm.height() as f32);
    if let Some(p) = rrect(0.5, 0.5, w - 1.0, h - 1.0, 12.0 * s) {
        pm.fill_path(
            &p,
            &paint([0x18, 0x18, 0x1B, 245]),
            FillRule::Winding,
            id,
            None,
        );
        pm.stroke_path(&p, &paint([255, 255, 255, 20]), &stroke(1.0), id, None);
    }
    if let ToastKind::Message { error } = tt.kind {
        let paths: &[&str] = if error {
            &WARN_ICON
        } else {
            &["M 5 12 L 10 17 L 20 7"]
        };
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
            text(
                pm,
                &f.regular,
                &sub,
                x,
                h / 2.0 + 10.0 * s,
                12.0 * s,
                FG_MUTED,
            );
        }
        return;
    }
    let (px, py) = (10.0 * s, 10.0 * s);
    let (tw, th) = (TOAST_THUMB.0 * s, TOAST_THUMB.1 * s);
    if let Some(path) = rrect(px, py, tw, th, 6.0 * s) {
        pm.fill_path(
            &path,
            &paint([0x3A, 0x3C, 0x42, 255]),
            FillRule::Winding,
            id,
            None,
        );
        let src = tt.shot.and_then(|(b, w, h)| PixmapRef::from_bytes(b, w, h));
        if let Some(src) = src {
            // Cover the frame, keep the middle of the shot.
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
        pm.stroke_path(&path, &paint([255, 255, 255, 20]), &stroke(1.0), id, None);
    }
    let x = 138.0 * s;
    let right = w - 12.0 * s;
    icon(
        pm,
        &["M 5 12 L 10 17 L 20 7"],
        x + 8.0 * s,
        22.0 * s,
        16.0 * s,
        OK,
    );
    let title = fit_text(&f.semibold, tt.title, 14.0 * s, right - x - 22.0 * s);
    text(
        pm,
        &f.semibold,
        &title,
        x + 22.0 * s,
        22.0 * s,
        14.0 * s,
        FG,
    );
    let buttons = toast_buttons(s, tt.kind);
    let hint = tt
        .hover
        .and_then(|a| buttons.iter().find(|b| b.action == a))
        .map_or(tt.sub, |b| b.hint);
    let sub = fit_text(&f.regular, hint, 12.0 * s, right - x);
    text(pm, &f.regular, &sub, x, 42.0 * s, 12.0 * s, FG_MUTED);
    for b in &buttons {
        let on = tt.hover == Some(b.action);
        if let Some(p) = rr(b.rect, 6.0 * s) {
            if on {
                pm.fill_path(&p, &paint([255, 255, 255, 20]), FillRule::Winding, id, None);
            }
            pm.stroke_path(&p, &paint([255, 255, 255, 26]), &stroke(1.0), id, None);
        }
        let cy = b.rect.top as f32 + b.rect.height as f32 / 2.0;
        let left = b.rect.left as f32 + 9.0 * s;
        icon(pm, b.icon, left + 6.5 * s, cy, 13.0 * s, FG_MUTED);
        text(pm, &f.semibold, b.label, left + 18.0 * s, cy, 12.0 * s, FG);
    }
}
