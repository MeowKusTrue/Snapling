use super::*;
use snapling_core::i18n::tf;
use std::sync::Arc;

/// What a part of the tray menu does; most also have a glyph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuIcon {
    Region,
    Screen,
    Repeat,
    Delay,
    Window,
    Record,
    RecordScreen,
    RecordOpts,
    Pause,
    CancelRecord,
    Scroll,
    Text,
    Translate,
    History,
    Folder,
    Settings,
    Quit,
    /// Replay buffer: two arrows back.
    Replay,
    SaveReplay,
    Update,
    /// Seconds of the delayed shot.
    Seconds(u32),
    /// The last shot: open the gallery, or act on it.
    LastOpen,
    LastCopy,
    LastEdit,
    LastTranslate,
    LastPin,
    /// The last recording: play it, cut it, show it in its folder.
    LastPlay,
    LastCut,
    LastFolder,
    /// Option of the recording group, told apart by its number.
    Opt(u8),
}

/// What the last made thing is, and so what the menu does with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LastKind {
    Shot,
    Video,
    Gif,
}

impl LastKind {
    pub fn of(path: &std::path::Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "png" | "jpg" | "jpeg" | "webp" => Some(Self::Shot),
            "mp4" => Some(Self::Video),
            "gif" => Some(Self::Gif),
            _ => None,
        }
    }

    /// The card itself, then its buttons.
    fn parts(self) -> &'static [MenuIcon] {
        use MenuIcon as I;
        match self {
            Self::Shot => &[
                I::LastOpen,
                I::LastCopy,
                I::LastEdit,
                I::LastTranslate,
                I::LastPin,
            ],
            Self::Video => &[
                I::LastOpen,
                I::LastPlay,
                I::LastCopy,
                I::LastCut,
                I::LastFolder,
            ],
            Self::Gif => &[I::LastOpen, I::LastPlay, I::LastCopy, I::LastFolder],
        }
    }
}

/// Small picture of the last shot, premultiplied BGRA.
#[derive(Debug, PartialEq, Eq)]
pub struct MenuThumb {
    pub bgra: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Tray menu row, `assets/design/TrayPlus.dc.html`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuRow {
    /// App name and a status on the right; the dot is red while recording.
    Head(String, bool),
    /// Text and the button of a ready update.
    Update(String, String),
    /// Title, age and picture of the last shot or recording.
    Last(String, String, Option<Arc<MenuThumb>>, LastKind),
    /// The running recording: time, file size, stop, pause or resume, delete.
    Card(String, String, [String; 3]),
    /// Big buttons with their hotkeys.
    Tiles(Vec<(MenuIcon, String, String)>),
    /// Icon, title, hotkey or chevron.
    Item(MenuIcon, String, String),
    /// Delayed shot: title and the delay in seconds.
    Delay(String, u32),
    /// Area recording: title and whether it makes a GIF.
    Format(String, bool),
    /// Screen recording: title and hotkey; the chevron opens the options.
    More(MenuIcon, String, String),
    /// Sound, microphone, camera; the first two are off for a GIF.
    Chips([(String, bool); 3], bool),
    Switch(MenuIcon, String, bool),
    /// Wide button.
    Button(MenuIcon, String),
    /// Indented option with a tick when it is on.
    Opt(u8, String, bool),
    /// Icon buttons of the bottom bar with their captions.
    Foot(Vec<(MenuIcon, String)>),
    Line,
}

pub(crate) const MENU_W: f32 = 336.0;
pub(crate) const MENU_PAD: f32 = 4.0;
const ITEM: f32 = 36.0;
const DELAYS: [u32; 3] = [3, 5, 10];
/// Room around the panel for its shadow.
pub const MENU_SHADOW: f32 = 32.0;

pub(crate) fn menu_icon(i: MenuIcon) -> &'static [&'static str] {
    match i {
        MenuIcon::Region => &SELECT,
        MenuIcon::Screen | MenuIcon::RecordScreen => &[
            "M 5 4 H 19 Q 21 4 21 6 V 15 Q 21 17 19 17 H 5 Q 3 17 3 15 V 6 Q 3 4 5 4 Z",
            "M 8 21 H 16",
            "M 12 17 V 21",
        ],
        MenuIcon::Repeat => &[
            "M 3 12 C 3 17 7 21 12 21 C 17 21 21 17 21 12 C 21 7 17 3 12 3 C 9.7 3 7.6 3.9 6 5.3 L 3 8",
            "M 3 3 V 8 H 8",
        ],
        MenuIcon::Delay | MenuIcon::Seconds(_) => &[
            "M 7 3 H 17",
            "M 7 21 H 17",
            "M 8 3 C 8 9 16 9 16 12 C 16 15 8 15 8 21",
            "M 16 3 C 16 9 8 9 8 12 C 8 15 16 15 16 21",
        ],
        MenuIcon::Window => &[
            "M 5 4 H 19 Q 21 4 21 6 V 18 Q 21 20 19 20 H 5 Q 3 20 3 18 V 6 Q 3 4 5 4 Z",
            "M 3 9 H 21",
        ],
        MenuIcon::Record | MenuIcon::RecordOpts => icon_data(Button::Record),
        MenuIcon::CancelRecord => icon_data(Button::Cancel),
        MenuIcon::Scroll => icon_data(Button::Scroll),
        MenuIcon::Text => icon_data(Button::Text),
        MenuIcon::Translate | MenuIcon::LastTranslate => icon_data(Button::Translate),
        MenuIcon::LastCopy => icon_data(Button::Copy),
        MenuIcon::LastEdit => icon_data(Button::Edit),
        MenuIcon::LastPin => icon_data(Button::Pin),
        MenuIcon::LastPlay => &["M 8 5 L 19 12 L 8 19 Z"],
        MenuIcon::LastCut => &[
            "M 6 4 C 9 4 9 10 6 10 C 3 10 3 4 6 4 Z",
            "M 6 14 C 9 14 9 20 6 20 C 3 20 3 14 6 14 Z",
            "M 8.5 8.5 L 20 18",
            "M 8.5 15.5 L 20 6",
        ],
        MenuIcon::Pause | MenuIcon::Opt(_) => &[],
        MenuIcon::Update => &["M 12 4 V 15", "M 7 11 L 12 16 L 17 11", "M 5 20 H 19"],
        MenuIcon::Replay | MenuIcon::SaveReplay => {
            &["M 11 7 L 5 12 L 11 17 Z", "M 19 7 L 13 12 L 19 17 Z"]
        }
        MenuIcon::History | MenuIcon::LastOpen => &[
            "M 5 3 H 19 Q 21 3 21 5 V 19 Q 21 21 19 21 H 5 Q 3 21 3 19 V 5 Q 3 3 5 3 Z",
            "M 9 7 C 10.1 7 11 7.9 11 9 C 11 10.1 10.1 11 9 11 C 7.9 11 7 10.1 7 9 C 7 7.9 7.9 7 9 7 Z",
            "M 21 15 L 16 10 L 5 21",
        ],
        MenuIcon::Folder | MenuIcon::LastFolder => &[
            "M 5 5 H 9 L 11 7 H 19 Q 21 7 21 9 V 17 Q 21 19 19 19 H 5 Q 3 19 3 17 V 7 Q 3 5 5 5 Z",
        ],
        MenuIcon::Settings => &[
            "M 9.8 5.0 L 10.0 2.2 L 14.0 2.2 L 14.2 5.0 L 15.4 5.5 L 17.5 3.7 L 20.3 6.5 L 18.5 8.6 L 19.0 9.8 L 21.8 10.0 L 21.8 14.0 L 19.0 14.2 L 18.5 15.4 L 20.3 17.5 L 17.5 20.3 L 15.4 18.5 L 14.2 19.0 L 14.0 21.8 L 10.0 21.8 L 9.8 19.0 L 8.6 18.5 L 6.5 20.3 L 3.7 17.5 L 5.5 15.4 L 5.0 14.2 L 2.2 14.0 L 2.2 10.0 L 5.0 9.8 L 5.5 8.6 L 3.7 6.5 L 6.5 3.7 L 8.6 5.5 Z",
            "M 12 9 C 13.7 9 15 10.3 15 12 C 15 13.7 13.7 15 12 15 C 10.3 15 9 13.7 9 12 C 9 10.3 10.3 9 12 9 Z",
        ],
        MenuIcon::Quit => &[
            "M 12 3 V 12",
            "M 6.3 7.3 C 3.2 10.4 3.2 15.5 6.3 18.6 C 9.4 21.8 14.6 21.8 17.7 18.6 C 20.8 15.5 20.8 10.4 17.7 7.3",
        ],
    }
}

/// What a part of a row does; `None`: no such part, or it is off.
pub fn menu_pick(row: &MenuRow, part: usize) -> Option<MenuIcon> {
    use MenuIcon as I;
    let of = |list: &[I]| list.get(part).copied();
    match row {
        MenuRow::Head(..) | MenuRow::Line => None,
        MenuRow::Update(..) => of(&[I::Update]),
        MenuRow::Last(.., kind) => of(kind.parts()),
        MenuRow::Card(..) => of(&[I::Record, I::Pause, I::CancelRecord]),
        MenuRow::Tiles(v) => v.get(part).map(|t| t.0),
        MenuRow::Foot(v) => v.get(part).map(|t| t.0),
        MenuRow::Item(i, ..) | MenuRow::Switch(i, ..) | MenuRow::Button(i, _) => of(&[*i]),
        MenuRow::Delay(..) => of(&[
            I::Delay,
            I::Seconds(DELAYS[0]),
            I::Seconds(DELAYS[1]),
            I::Seconds(DELAYS[2]),
        ]),
        MenuRow::Format(..) => of(&[I::Record, I::Opt(1), I::Opt(0)]),
        MenuRow::More(i, ..) => of(&[*i, I::RecordOpts]),
        MenuRow::Chips(_, gif) => {
            if *gif && part < 2 {
                return None;
            }
            of(&[I::Opt(8), I::Opt(9), I::Opt(14)])
        }
        MenuRow::Opt(code, ..) => of(&[I::Opt(*code)]),
    }
}

fn row_h(row: &MenuRow) -> f32 {
    match row {
        MenuRow::Head(..) => 40.0,
        MenuRow::Update(..) => 52.0,
        MenuRow::Last(..) => 64.0,
        MenuRow::Card(..) => 107.0,
        MenuRow::Tiles(_) => 84.0,
        MenuRow::Chips(..) => 38.0,
        MenuRow::Button(..) => 42.0,
        MenuRow::Foot(_) => 50.0,
        MenuRow::Line => 9.0,
        _ => ITEM,
    }
}

/// Box of each row inside the panel (x, y, w, h), then the panel height.
pub(crate) fn menu_boxes(rows: &[MenuRow]) -> (Vec<[f32; 4]>, f32) {
    let mut y = MENU_PAD;
    let boxes = rows
        .iter()
        .map(|row| {
            let b = [MENU_PAD, y, MENU_W - MENU_PAD * 2.0, row_h(row)];
            y += b[3];
            b
        })
        .collect();
    (boxes, y + MENU_PAD)
}

fn seg_labels(row: &MenuRow) -> Vec<String> {
    match row {
        MenuRow::Delay(..) => DELAYS.iter().map(|n| tf("{n} с", &[("n", n)])).collect(),
        _ => vec!["MP4".into(), "GIF".into()],
    }
}

/// Boxes of the parts of a row, in the order of `menu_pick`.
pub(crate) fn menu_parts(row: &MenuRow, [x, y, w, h]: [f32; 4]) -> Vec<[f32; 4]> {
    let right = x + w;
    match row {
        MenuRow::Head(..) | MenuRow::Line => Vec::new(),
        MenuRow::Update(..) => vec![[x + 4.0, y, w - 8.0, 44.0]],
        MenuRow::Last(.., kind) => {
            let n = kind.parts().len() - 1;
            let bx = right - (n as f32 * 30.0 + 12.0);
            let mut out = vec![[x + 4.0, y, bx - x - 4.0, 56.0]];
            out.extend((0..n).map(|k| [bx + k as f32 * 30.0, y + 13.0, 30.0, 30.0]));
            out
        }
        MenuRow::Card(_, _, names) => {
            let (lx, inner, by) = (x + 16.0, w - 32.0, y + 53.0);
            let del = text_w(&fonts().regular, &names[2], 13.0) + 28.0;
            let del = del.min(inner / 3.0);
            let bw = (inner - del - 12.0) / 2.0;
            vec![
                [lx, by, bw, 34.0],
                [lx + bw + 6.0, by, bw, 34.0],
                [lx + inner - del, by, del, 34.0],
            ]
        }
        MenuRow::Tiles(v) => {
            let n = v.len() as f32;
            let tw = (w - 8.0 - 6.0 * (n - 1.0)) / n;
            (0..v.len())
                .map(|k| [x + 4.0 + k as f32 * (tw + 6.0), y, tw, 78.0])
                .collect()
        }
        MenuRow::Foot(v) => {
            let n = v.len() as f32;
            let fw = (w - 2.0 * (n - 1.0)) / n;
            (0..v.len())
                .map(|k| [x + k as f32 * (fw + 2.0), y, fw, h])
                .collect()
        }
        MenuRow::Delay(..) | MenuRow::Format(..) => {
            let widths: Vec<f32> = seg_labels(row)
                .iter()
                .map(|l| (text_w(&fonts().regular, l, 12.0) + 12.0).max(28.0))
                .collect();
            let total = widths.iter().sum::<f32>() + 2.0 * (widths.len() - 1) as f32 + 4.0;
            let start = right - 12.0 - total;
            let mut out = vec![[x, y, start - x - 4.0, h]];
            let mut sx = start + 2.0;
            for sw in widths {
                out.push([sx, y + 7.0, sw, 22.0]);
                sx += sw + 2.0;
            }
            out
        }
        MenuRow::More(..) => vec![[x, y, w - 33.0, h], [right - 33.0, y + 4.0, 28.0, 28.0]],
        MenuRow::Chips(..) => {
            let cw = (w - 16.0 - 12.0) / 3.0;
            (0..3)
                .map(|k| [x + 8.0 + k as f32 * (cw + 6.0), y + 2.0, cw, 30.0])
                .collect()
        }
        MenuRow::Button(..) => vec![[x + 8.0, y + 2.0, w - 16.0, 34.0]],
        _ => vec![[x, y, w, h]],
    }
}

fn picks(row: &MenuRow) -> impl Iterator<Item = usize> + '_ {
    (0..8).filter(|&k| menu_pick(row, k).is_some())
}

/// Up and Down: the first part of the next row that has one, wrapping around.
pub fn menu_step(
    rows: &[MenuRow],
    from: Option<(usize, usize)>,
    down: bool,
) -> Option<(usize, usize)> {
    let n = rows.len();
    let at = from.map_or(if down { n.checked_sub(1)? } else { 0 }, |f| f.0);
    (1..=n)
        .map(|d| (if down { at + d } else { at + n - d }) % n)
        .find_map(|i| picks(&rows[i]).next().map(|k| (i, k)))
}

/// Left and Right: the next part inside the row, wrapping around.
pub fn menu_side(
    rows: &[MenuRow],
    from: Option<(usize, usize)>,
    right: bool,
) -> Option<(usize, usize)> {
    let (i, k) = from?;
    let list: Vec<usize> = picks(rows.get(i)?).collect();
    let at = list.iter().position(|&p| p == k)?;
    let step = if right { 1 } else { list.len() - 1 };
    Some((i, list[(at + step) % list.len()]))
}

pub fn menu_size(rows: &[MenuRow], s: f32) -> (u32, u32) {
    let full = |v: f32| ((v + MENU_SHADOW * 2.0) * s).ceil() as u32;
    (full(MENU_W), full(menu_boxes(rows).1))
}

/// Row and part under a point of the window.
pub fn menu_at(rows: &[MenuRow], s: f32, p: Point) -> Option<(usize, usize)> {
    let m = MENU_SHADOW * s;
    let boxes = menu_boxes(rows).0;
    rows.iter()
        .zip(boxes)
        .enumerate()
        .find_map(|(i, (row, b))| {
            let parts = menu_parts(row, b);
            let k = parts
                .iter()
                .position(|b| r(m + b[0] * s, m + b[1] * s, b[2] * s, b[3] * s).contains(p))?;
            menu_pick(row, k).map(|_| (i, k))
        })
}

fn fill(pm: &mut PixmapMut<'_>, [x, y, w, h]: [f32; 4], rad: f32, c: [u8; 4]) {
    if let Some(p) = rrect(x, y, w, h, rad) {
        pm.fill_path(
            &p,
            &paint(c),
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

fn outline(pm: &mut PixmapMut<'_>, [x, y, w, h]: [f32; 4], rad: f32, c: [u8; 4], width: f32) {
    if let Some(p) = rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, rad) {
        pm.stroke_path(&p, &paint(c), &stroke(width), Transform::identity(), None);
    }
}

/// Text centered on `cx`, cut to `max`.
fn mid(
    pm: &mut PixmapMut<'_>,
    font: &FontRef<'_>,
    s: &str,
    (cx, cy): (f32, f32),
    px: f32,
    max: f32,
    c: [u8; 4],
) {
    let s = fit_text(font, s, px, max);
    let w = text_w(font, &s, px);
    text(pm, font, &s, cx - w / 2.0, cy, px, c);
}

/// Hotkey in a keycap, right edge at `end`; returns its left edge.
fn keycap(pm: &mut PixmapMut<'_>, keys: &str, end: f32, cy: f32, s: f32, c: [[u8; 4]; 2]) -> f32 {
    let f = fonts();
    let px = 10.0 * s;
    let (w, h) = (text_w(&f.mono, keys, px) + 12.0 * s, px + 9.0 * s);
    let x = end - w;
    outline(pm, [x, cy - h / 2.0, w, h], 5.0 * s, c[1], s.max(1.0));
    text(pm, &f.mono, keys, x + 6.0 * s, cy, px, c[0]);
    x
}

/// The picture fills the frame keeping its middle.
fn cover(pm: &mut PixmapMut<'_>, t: &MenuThumb, [x, y, w, h]: [f32; 4], rad: f32) {
    let (Some(src), Some(path)) = (
        PixmapRef::from_bytes(&t.bgra, t.width, t.height),
        rrect(x, y, w, h, rad),
    ) else {
        return;
    };
    let (iw, ih) = (src.width() as f32, src.height() as f32);
    let k = (w / iw).max(h / ih);
    let at = Transform::from_row(
        k,
        0.0,
        0.0,
        k,
        x + (w - iw * k) / 2.0,
        y + (h - ih * k) / 2.0,
    );
    let shader = tiny_skia::Pattern::new(
        src,
        tiny_skia::SpreadMode::Pad,
        tiny_skia::FilterQuality::Bilinear,
        1.0,
        at,
    );
    let p = Paint {
        shader,
        anti_alias: true,
        ..Paint::default()
    };
    pm.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
}

/// The whole menu into a transparent BGRA buffer, premultiplied.
pub fn draw_menu(
    pm: &mut PixmapMut<'_>,
    rows: &[MenuRow],
    s: f32,
    hover: Option<(usize, usize)>,
    light: bool,
) {
    let f = fonts();
    let id = Transform::identity();
    let (panel, edge, fg, muted, accent) = if light {
        (
            [250, 250, 250, 250],
            [0, 0, 0, 26],
            [24, 24, 27, 255],
            [90, 90, 98, 255],
            [196, 98, 10, 255],
        )
    } else {
        (
            [24, 24, 27, 250],
            [255, 255, 255, 22],
            [237, 237, 239, 255],
            [161, 161, 170, 255],
            [255, 138, 31, 255],
        )
    };
    let tint = |a: u8| {
        if light {
            [0, 0, 0, a * 3 / 4]
        } else {
            [255, 255, 255, a]
        }
    };
    let soft = [accent[0], accent[1], accent[2], 36];
    let on_accent = if light {
        [255, 255, 255, 255]
    } else {
        [24, 24, 27, 255]
    };
    let over = tint(16);
    let red = [248, 113, 113, 255];
    let cap = [muted, edge];
    let m = MENU_SHADOW * s;
    let (boxes, height) = menu_boxes(rows);
    let (w, h) = (MENU_W * s, height * s);
    if let Some(mut layer) = tiny_skia::Pixmap::new(pm.width(), pm.height()) {
        if let Some(p) = rrect(m, m + 8.0 * s, w, h, 14.0 * s) {
            let shade = paint([0, 0, 0, 115]);
            layer.fill_path(&p, &shade, FillRule::Winding, id, None);
        }
        annotate::box_blur(&mut layer, (8.0 * s) as usize);
        pm.draw_pixmap(
            0,
            0,
            layer.as_ref(),
            &tiny_skia::PixmapPaint::default(),
            id,
            None,
        );
    }
    if let Some(p) = rrect(m + 0.5, m + 0.5, w - 1.0, h - 1.0, 14.0 * s) {
        pm.fill_path(&p, &paint(panel), FillRule::Winding, id, None);
        pm.stroke_path(&p, &paint(edge), &stroke(1.0), id, None);
    }
    let px_box = |b: [f32; 4]| [m + b[0] * s, m + b[1] * s, b[2] * s, b[3] * s];
    for (i, (row, b)) in rows.iter().zip(boxes).enumerate() {
        let parts: Vec<[f32; 4]> = menu_parts(row, b).into_iter().map(px_box).collect();
        let [x, y, bw, bh] = px_box(b);
        let (right, cy) = (x + bw, y + bh / 2.0);
        let hot = hover.filter(|h| h.0 == i).map(|h| h.1);
        match row {
            MenuRow::Line => {
                if let Some(line) =
                    tiny_skia::Rect::from_xywh(x + 4.0 * s, y + 4.0 * s, bw - 8.0 * s, s.max(1.0))
                {
                    pm.fill_rect(line, &paint(edge), id, None);
                }
            }
            MenuRow::Head(status, recording) => {
                let lx = x + 10.0 * s;
                fill(pm, [lx, cy - 11.0 * s, 22.0 * s, 22.0 * s], 6.0 * s, over);
                icon(
                    pm,
                    menu_icon(MenuIcon::Region),
                    lx + 11.0 * s,
                    cy,
                    14.0 * s,
                    accent,
                );
                text(
                    pm,
                    &f.semibold,
                    snapling_core::APP_NAME,
                    lx + 32.0 * s,
                    cy,
                    13.0 * s,
                    fg,
                );
                if !status.is_empty() {
                    let px = 11.0 * s;
                    let status = fit_text(&f.regular, status, px, bw - 130.0 * s);
                    let tx = right - 10.0 * s - text_w(&f.regular, &status, px);
                    text(pm, &f.regular, &status, tx, cy, px, muted);
                    let dot = if *recording { red } else { [74, 222, 128, 255] };
                    fill(
                        pm,
                        [tx - 12.0 * s, cy - 3.0 * s, 6.0 * s, 6.0 * s],
                        3.0 * s,
                        dot,
                    );
                }
            }
            MenuRow::Update(title, button) => {
                let [cx, cy0, cw, ch] = parts[0];
                let cy = cy0 + ch / 2.0;
                fill(pm, parts[0], 10.0 * s, soft);
                if hot.is_some() {
                    fill(pm, parts[0], 10.0 * s, over);
                }
                icon(
                    pm,
                    menu_icon(MenuIcon::Update),
                    cx + 20.0 * s,
                    cy,
                    16.0 * s,
                    accent,
                );
                let px = 13.0 * s;
                let kw = (text_w(&f.semibold, button, px) + 24.0 * s).min(150.0 * s);
                let kx = cx + cw - 6.0 * s - kw;
                fill(pm, [kx, cy - 16.0 * s, kw, 32.0 * s], 9.0 * s, accent);
                mid(
                    pm,
                    &f.semibold,
                    button,
                    (kx + kw / 2.0, cy),
                    px,
                    kw - 12.0 * s,
                    on_accent,
                );
                let tx = cx + 38.0 * s;
                let title = fit_text(&f.regular, title, px, kx - 8.0 * s - tx);
                text(pm, &f.regular, &title, tx, cy, px, fg);
            }
            MenuRow::Last(title, age, thumb, _) => {
                let card = [x + 4.0 * s, y, bw - 8.0 * s, 56.0 * s];
                fill(pm, card, 10.0 * s, tint(9));
                if let Some(k) = hot {
                    let area = if k == 0 { card } else { parts[k] };
                    fill(pm, area, if k == 0 { 10.0 } else { 8.0 } * s, over);
                }
                let frame = [x + 12.0 * s, y + 8.0 * s, 64.0 * s, 40.0 * s];
                match thumb {
                    Some(t) => cover(pm, t, frame, 6.0 * s),
                    None => {
                        fill(pm, frame, 6.0 * s, over);
                        icon(
                            pm,
                            menu_icon(MenuIcon::LastOpen),
                            frame[0] + 32.0 * s,
                            frame[1] + 20.0 * s,
                            16.0 * s,
                            muted,
                        );
                    }
                }
                let tx = frame[0] + frame[2] + 10.0 * s;
                let px = 12.0 * s;
                let max = parts[1][0] - 4.0 * s - tx;
                for (line, ly, c) in [(title, 20.0, fg), (age, 36.0, muted)] {
                    let line = fit_text(&f.regular, line, px, max);
                    text(pm, &f.regular, &line, tx, y + ly * s, px, c);
                }
                for (k, b) in parts.iter().enumerate().skip(1) {
                    if let Some(g) = menu_pick(row, k) {
                        let c = if hot == Some(k) { fg } else { muted };
                        let (cx, cy) = (b[0] + b[2] / 2.0, b[1] + b[3] / 2.0);
                        icon(pm, menu_icon(g), cx, cy, 16.0 * s, c);
                    }
                }
            }
            MenuRow::Card(time, size, names) => {
                fill(
                    pm,
                    [x + 4.0 * s, y, bw - 8.0 * s, 99.0 * s],
                    10.0 * s,
                    tint(9),
                );
                let ty = y + 26.0 * s;
                fill(
                    pm,
                    [x + 16.0 * s, ty - 4.0 * s, 8.0 * s, 8.0 * s],
                    4.0 * s,
                    red,
                );
                text(pm, &f.mono, time, x + 34.0 * s, ty, 22.0 * s, fg);
                if !size.is_empty() {
                    let px = 12.0 * s;
                    let tx = right - 16.0 * s - text_w(&f.regular, size, px);
                    text(pm, &f.regular, size, tx, ty, px, muted);
                }
                for (k, (b, name)) in parts.iter().zip(names).enumerate() {
                    let (bg, c, font) = match k {
                        0 => (Some(accent), on_accent, &f.semibold),
                        1 => (Some(tint(20)), fg, &f.regular),
                        _ => (None, muted, &f.regular),
                    };
                    if let Some(bg) = bg {
                        fill(pm, *b, 9.0 * s, bg);
                    }
                    if hot == Some(k) {
                        fill(pm, *b, 9.0 * s, tint(30));
                    }
                    let at = (b[0] + b[2] / 2.0, b[1] + b[3] / 2.0);
                    mid(pm, font, name, at, 13.0 * s, b[2] - 8.0 * s, c);
                }
            }
            MenuRow::Tiles(tiles) => {
                for (k, (b, (g, title, keys))) in parts.iter().zip(tiles).enumerate() {
                    let on = hot == Some(k);
                    fill(pm, *b, 10.0 * s, if on { over } else { tint(9) });
                    let line = if on { accent } else { edge };
                    outline(pm, *b, 10.0 * s, line, s.max(1.0));
                    // Without a key the glyph and the name stand in the middle.
                    let down = if keys.is_empty() { 11.0 * s } else { 0.0 };
                    let [tx, ty, tw, _] = *b;
                    let ty = ty + down;
                    let cx = tx + tw / 2.0;
                    icon(
                        pm,
                        menu_icon(*g),
                        cx,
                        ty + 16.0 * s,
                        20.0 * s,
                        if on { accent } else { muted },
                    );
                    let at = (cx, ty + 40.0 * s);
                    mid(pm, &f.regular, title, at, 12.0 * s, tw - 8.0 * s, fg);
                    if !keys.is_empty() {
                        let px = 10.0 * s;
                        let keys = fit_text(&f.mono, keys, px, tw - 20.0 * s);
                        let kw = text_w(&f.mono, &keys, px) + 12.0 * s;
                        keycap(pm, &keys, cx + kw / 2.0, ty + 62.0 * s, s, cap);
                    }
                }
            }
            MenuRow::Foot(items) => {
                for (k, (b, (g, title))) in parts.iter().zip(items).enumerate() {
                    let c = if hot == Some(k) { fg } else { muted };
                    if hot == Some(k) {
                        fill(pm, *b, 8.0 * s, over);
                    }
                    let cx = b[0] + b[2] / 2.0;
                    icon(pm, menu_icon(*g), cx, y + 16.0 * s, 16.0 * s, c);
                    let at = (cx, y + 36.0 * s);
                    mid(pm, &f.regular, title, at, 11.0 * s, b[2] - 4.0 * s, c);
                }
            }
            MenuRow::Chips(chips, gif) => {
                let glyphs: [&[&str]; 3] = [
                    &[
                        "M 4 10 H 8 L 12 6 V 18 L 8 14 H 4 Z",
                        "M 16 9 C 18 11 18 13 16 15",
                    ],
                    &[
                        "M 12 3 Q 15 3 15 6 V 11 Q 15 14 12 14 Q 9 14 9 11 V 6 Q 9 3 12 3 Z",
                        "M 6 11 C 6 19 18 19 18 11",
                        "M 12 17 V 21",
                    ],
                    &[
                        "M 12 4 C 16 4 18 7 18 10 C 18 13 16 16 12 16 C 8 16 6 13 6 10 C 6 7 8 4 12 4 Z",
                        "M 8 20 H 16",
                    ],
                ];
                for (k, (b, (title, on))) in parts.iter().zip(chips).enumerate() {
                    let off = *gif && k < 2;
                    let on = *on && !off;
                    let bg = if on { soft } else { tint(13) };
                    let mut c = if on && !light {
                        [255, 176, 102, 255]
                    } else if on {
                        accent
                    } else {
                        muted
                    };
                    if off {
                        c[3] = 100;
                    }
                    fill(pm, *b, 8.0 * s, bg);
                    if hot == Some(k) {
                        fill(pm, *b, 8.0 * s, over);
                    }
                    let px = 12.0 * s;
                    let title = fit_text(&f.regular, title, px, b[2] - 28.0 * s);
                    let tw = text_w(&f.regular, &title, px);
                    let lx = b[0] + (b[2] - tw - 20.0 * s) / 2.0;
                    let cy = b[1] + b[3] / 2.0;
                    icon(pm, glyphs[k], lx + 7.0 * s, cy, 14.0 * s, c);
                    text(pm, &f.regular, &title, lx + 20.0 * s, cy, px, c);
                }
            }
            MenuRow::Button(_, title) => {
                let b = parts[0];
                fill(pm, b, 9.0 * s, tint(20));
                if hot.is_some() {
                    fill(pm, b, 9.0 * s, over);
                }
                let at = (b[0] + b[2] / 2.0, b[1] + b[3] / 2.0);
                mid(pm, &f.regular, title, at, 13.0 * s, b[2] - 16.0 * s, fg);
            }
            MenuRow::Item(..)
            | MenuRow::Delay(..)
            | MenuRow::Format(..)
            | MenuRow::More(..)
            | MenuRow::Switch(..)
            | MenuRow::Opt(..) => {
                if hot == Some(0) {
                    fill(pm, [x, y, bw, bh], 8.0 * s, over);
                    fill(pm, [x, cy - 8.0 * s, 3.0 * s, 16.0 * s], 1.5 * s, accent);
                }
                let lead = |pm: &mut PixmapMut<'_>, g: MenuIcon| {
                    let c = if hot == Some(0) { accent } else { muted };
                    icon(pm, menu_icon(g), x + 20.0 * s, cy, 16.0 * s, c);
                };
                let mut tx = x + 40.0 * s;
                let mut end = right - 12.0 * s;
                let title = match row {
                    MenuRow::Item(g, title, keys) => {
                        lead(pm, *g);
                        if keys.chars().any(|c| c.is_alphanumeric()) {
                            end = keycap(pm, keys, end, cy, s, cap) - 10.0 * s;
                        } else if !keys.is_empty() {
                            let kw = text_w(&f.regular, keys, 14.0 * s);
                            text(pm, &f.regular, keys, end - kw, cy, 14.0 * s, muted);
                            end -= kw + 10.0 * s;
                        }
                        title
                    }
                    MenuRow::Delay(title, _) | MenuRow::Format(title, _) => {
                        let (g, sel) = match row {
                            MenuRow::Delay(_, secs) => {
                                (MenuIcon::Delay, DELAYS.iter().position(|d| d == secs))
                            }
                            MenuRow::Format(_, gif) => (MenuIcon::Record, Some(usize::from(*gif))),
                            _ => continue,
                        };
                        lead(pm, g);
                        let (first, last) = (parts[1], parts[parts.len() - 1]);
                        let start = first[0] - 2.0 * s;
                        let group = [
                            start,
                            first[1] - 2.0 * s,
                            last[0] + last[2] + 2.0 * s - start,
                            26.0 * s,
                        ];
                        fill(pm, group, 8.0 * s, tint(15));
                        for (k, (b, label)) in parts[1..].iter().zip(seg_labels(row)).enumerate() {
                            if sel == Some(k) {
                                fill(pm, *b, 6.0 * s, tint(36));
                            }
                            if hot == Some(k + 1) {
                                fill(pm, *b, 6.0 * s, over);
                            }
                            let c = if sel == Some(k) || hot == Some(k + 1) {
                                fg
                            } else {
                                muted
                            };
                            let at = (b[0] + b[2] / 2.0, b[1] + b[3] / 2.0);
                            mid(pm, &f.regular, &label, at, 12.0 * s, b[2], c);
                        }
                        end = start - 8.0 * s;
                        title
                    }
                    MenuRow::More(g, title, keys) => {
                        lead(pm, *g);
                        let b = parts[1];
                        if hot == Some(1) {
                            fill(pm, b, 8.0 * s, over);
                        }
                        icon(
                            pm,
                            &["M 9 6 L 15 12 L 9 18"],
                            b[0] + b[2] / 2.0,
                            cy,
                            14.0 * s,
                            if hot == Some(1) { fg } else { muted },
                        );
                        end = b[0] - 4.0 * s;
                        if !keys.is_empty() {
                            end = keycap(pm, keys, end, cy, s, cap) - 10.0 * s;
                        }
                        title
                    }
                    MenuRow::Switch(g, title, state) => {
                        lead(pm, *g);
                        let (sw, sh) = (34.0 * s, 20.0 * s);
                        let sx = end - sw;
                        let track = if *state { accent } else { tint(20) };
                        fill(pm, [sx, cy - sh / 2.0, sw, sh], sh / 2.0, track);
                        let kx = sx + if *state { 16.0 } else { 2.0 } * s;
                        let knob = if *state { on_accent } else { muted };
                        fill(pm, [kx, cy - 8.0 * s, 16.0 * s, 16.0 * s], 8.0 * s, knob);
                        end = sx - 10.0 * s;
                        title
                    }
                    MenuRow::Opt(_, title, tick) => {
                        tx += 16.0 * s;
                        if *tick {
                            icon(
                                pm,
                                &["M 5 12.5 L 10 17.5 L 19 7.5"],
                                x + 36.0 * s,
                                cy,
                                14.0 * s,
                                accent,
                            );
                        }
                        title
                    }
                    _ => continue,
                };
                let title = fit_text(&f.regular, title, 13.5 * s, end - tx);
                text(pm, &f.regular, &title, tx, cy, 13.5 * s, fg);
            }
        }
    }
}
