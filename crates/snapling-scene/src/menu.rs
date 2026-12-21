use super::*;

/// Row icon of the tray menu; also says what the row does.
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
    /// Option of the recording group, told apart by its number.
    Opt(u8),
}

/// Tray menu row, `assets/design/TrayWindows.dc.html`: icon, title, hotkey.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuRow {
    Item(MenuIcon, String, String),
    /// Indented option with a tick when it is on.
    Opt(u8, String, bool),
    /// Row with a switch at the end; picked as `MenuIcon::Opt(code)`.
    Switch(u8, MenuIcon, String, bool),
    /// App name and a status on the right; not clickable.
    Head(String),
    /// Big button with its hotkey; tiles in a row share one line.
    Tile(MenuIcon, String, String),
    /// Icon button of the bottom bar; they share one line.
    Foot(MenuIcon),
    Line,
}

pub(crate) const MENU_W: f32 = 300.0;
pub(crate) const MENU_PAD: f32 = 4.0;
pub(crate) const MENU_ITEM: f32 = 36.0;
const HEAD: f32 = 40.0;
const TILE: f32 = 78.0;
const FOOT: f32 = 38.0;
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
        MenuIcon::Delay => &[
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
        MenuIcon::Translate => icon_data(Button::Translate),
        MenuIcon::Opt(_) => &[],
        MenuIcon::Replay => &["M 11 7 L 5 12 L 11 17 Z", "M 19 7 L 13 12 L 19 17 Z"],
        MenuIcon::History => &[
            "M 5 3 H 19 Q 21 3 21 5 V 19 Q 21 21 19 21 H 5 Q 3 21 3 19 V 5 Q 3 3 5 3 Z",
            "M 9 7 C 10.1 7 11 7.9 11 9 C 11 10.1 10.1 11 9 11 C 7.9 11 7 10.1 7 9 C 7 7.9 7.9 7 9 7 Z",
            "M 21 15 L 16 10 L 5 21",
        ],
        MenuIcon::Folder => &[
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

/// Box of each row inside the panel (x, y, w, h), then the panel height.
pub(crate) fn menu_boxes(rows: &[MenuRow]) -> (Vec<[f32; 4]>, f32) {
    let inner = MENU_W - MENU_PAD * 2.0;
    let mut y = MENU_PAD;
    let mut out = Vec::with_capacity(rows.len());
    let mut i = 0;
    while i < rows.len() {
        let tile = matches!(rows[i], MenuRow::Tile(..));
        if tile || matches!(rows[i], MenuRow::Foot(..)) {
            let n = rows[i..]
                .iter()
                .take_while(|r| match r {
                    MenuRow::Tile(..) => tile,
                    MenuRow::Foot(..) => !tile,
                    _ => false,
                })
                .count();
            let (h, gap, pad) = if tile {
                (TILE, 6.0, 4.0)
            } else {
                (FOOT, 2.0, 0.0)
            };
            if !tile {
                y += 8.0;
            }
            let w = (inner - pad * 2.0 - gap * (n - 1) as f32) / n as f32;
            for k in 0..n {
                out.push([MENU_PAD + pad + k as f32 * (w + gap), y, w, h]);
            }
            y += h + if tile { 6.0 } else { 1.0 };
            i += n;
            continue;
        }
        let h = match rows[i] {
            MenuRow::Head(_) => HEAD,
            MenuRow::Line => 8.0,
            _ => MENU_ITEM,
        };
        out.push([MENU_PAD, y, inner, h]);
        y += h + if matches!(rows[i], MenuRow::Line | MenuRow::Head(_)) {
            0.0
        } else {
            1.0
        };
        i += 1;
    }
    (out, y - 1.0 + MENU_PAD)
}

fn clickable(row: &MenuRow) -> bool {
    !matches!(row, MenuRow::Line | MenuRow::Head(_))
}

pub fn menu_size(rows: &[MenuRow], s: f32) -> (u32, u32) {
    let full = |v: f32| ((v + MENU_SHADOW * 2.0) * s).ceil() as u32;
    (full(MENU_W), full(menu_boxes(rows).1))
}

/// Index of the row under a point of the window.
pub fn menu_at(rows: &[MenuRow], s: f32, p: Point) -> Option<usize> {
    let m = MENU_SHADOW * s;
    menu_boxes(rows).0.iter().zip(rows).position(|(b, row)| {
        clickable(row) && r(m + b[0] * s, m + b[1] * s, b[2] * s, b[3] * s).contains(p)
    })
}

/// Hotkey in a keycap, right edge at `end`; returns its left edge.
fn keycap(
    pm: &mut PixmapMut<'_>,
    keys: &str,
    end: f32,
    cy: f32,
    px: f32,
    s: f32,
    c: [[u8; 4]; 2],
) -> f32 {
    let f = fonts();
    let kw = text_w(&f.mono, keys, px);
    let (w, h) = (kw + 12.0 * s, px + 9.0 * s);
    let x = end - w;
    if let Some(p) = rrect(x, cy - h / 2.0, w, h, 5.0 * s) {
        pm.stroke_path(
            &p,
            &paint(c[1]),
            &stroke(s.max(1.0)),
            Transform::identity(),
            None,
        );
    }
    text(pm, &f.mono, keys, x + 6.0 * s, cy, px, c[0]);
    x
}

/// The whole menu into a transparent BGRA buffer, premultiplied.
pub fn draw_menu(
    pm: &mut PixmapMut<'_>,
    rows: &[MenuRow],
    s: f32,
    hover: Option<usize>,
    light: bool,
) {
    let f = fonts();
    let id = Transform::identity();
    let (fill, edge, fg, muted, over, plate, accent) = if light {
        (
            [250, 250, 250, 250],
            [0, 0, 0, 26],
            [24, 24, 27, 255],
            [90, 90, 98, 255],
            [0, 0, 0, 12],
            [0, 0, 0, 6],
            [196, 98, 10, 255],
        )
    } else {
        (
            [24, 24, 27, 250],
            [255, 255, 255, 22],
            [237, 237, 239, 255],
            [161, 161, 170, 255],
            [255, 255, 255, 16],
            [255, 255, 255, 9],
            [255, 138, 31, 255],
        )
    };
    let cap = [muted, edge];
    let m = MENU_SHADOW * s;
    let (boxes, height) = menu_boxes(rows);
    let (w, h) = (MENU_W * s, height * s);
    if let Some(mut layer) = tiny_skia::Pixmap::new(pm.width(), pm.height()) {
        if let Some(p) = rrect(m, m + 8.0 * s, w, h, 12.0 * s) {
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
    if let Some(p) = rrect(m + 0.5, m + 0.5, w - 1.0, h - 1.0, 12.0 * s) {
        pm.fill_path(&p, &paint(fill), FillRule::Winding, id, None);
        pm.stroke_path(&p, &paint(edge), &stroke(1.0), id, None);
    }
    let hline = |pm: &mut PixmapMut<'_>, x: f32, y: f32, w: f32| {
        if let Some(line) = tiny_skia::Rect::from_xywh(x, y, w, s.max(1.0)) {
            pm.fill_rect(line, &paint(edge), id, None);
        }
    };
    for (i, (row, b)) in rows.iter().zip(&boxes).enumerate() {
        let (x, y, bw, bh) = (m + b[0] * s, m + b[1] * s, b[2] * s, b[3] * s);
        let (right, cy) = (x + bw, y + bh / 2.0);
        let on = hover == Some(i);
        match row {
            MenuRow::Line => {
                hline(pm, x + 4.0 * s, y + 3.0 * s, bw - 8.0 * s);
                continue;
            }
            MenuRow::Head(status) => {
                let lx = x + 10.0 * s;
                if let Some(p) = rrect(lx, cy - 11.0 * s, 22.0 * s, 22.0 * s, 6.0 * s) {
                    pm.fill_path(&p, &paint(over), FillRule::Winding, id, None);
                }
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
                    let sw = text_w(&f.regular, status, px);
                    let tx = right - 10.0 * s - sw;
                    text(pm, &f.regular, status, tx, cy, px, muted);
                    if let Some(p) = rrect(tx - 12.0 * s, cy - 3.0 * s, 6.0 * s, 6.0 * s, 3.0 * s) {
                        pm.fill_path(&p, &paint([74, 222, 128, 255]), FillRule::Winding, id, None);
                    }
                }
                continue;
            }
            MenuRow::Tile(g, title, keys) => {
                if let Some(p) = rrect(x + 0.5, y + 0.5, bw - 1.0, bh - 1.0, 10.0 * s) {
                    pm.fill_path(
                        &p,
                        &paint(if on { over } else { plate }),
                        FillRule::Winding,
                        id,
                        None,
                    );
                    let line = if on { accent } else { edge };
                    pm.stroke_path(&p, &paint(line), &stroke(s.max(1.0)), id, None);
                }
                let cx = x + bw / 2.0;
                icon(
                    pm,
                    menu_icon(*g),
                    cx,
                    y + 20.0 * s,
                    20.0 * s,
                    if on { accent } else { muted },
                );
                let px = 12.0 * s;
                let title = fit_text(&f.regular, title, px, bw - 8.0 * s);
                let tw = text_w(&f.regular, &title, px);
                text(pm, &f.regular, &title, cx - tw / 2.0, y + 43.0 * s, px, fg);
                if !keys.is_empty() {
                    let kpx = 10.0 * s;
                    let keys = fit_text(&f.mono, keys, kpx, bw - 20.0 * s);
                    let kw = text_w(&f.mono, &keys, kpx) + 12.0 * s;
                    keycap(pm, &keys, cx + kw / 2.0, y + 62.0 * s, kpx, s, cap);
                }
                continue;
            }
            MenuRow::Foot(g) => {
                if i == 0 || !matches!(rows[i - 1], MenuRow::Foot(_)) {
                    hline(pm, m + MENU_PAD * s, y - 5.0 * s, w - MENU_PAD * 2.0 * s);
                }
                if on && let Some(p) = rrect(x, y, bw, bh, 8.0 * s) {
                    pm.fill_path(&p, &paint(over), FillRule::Winding, id, None);
                }
                let c = if on { fg } else { muted };
                icon(pm, menu_icon(*g), x + bw / 2.0, cy, 16.0 * s, c);
                continue;
            }
            _ => {}
        }
        if on {
            if let Some(p) = rrect(x, y, bw, bh, 8.0 * s) {
                pm.fill_path(&p, &paint(over), FillRule::Winding, id, None);
            }
            if let Some(p) = rrect(x, cy - 8.0 * s, 3.0 * s, 16.0 * s, 1.5 * s) {
                pm.fill_path(&p, &paint(accent), FillRule::Winding, id, None);
            }
        }
        let mut tx = x + 40.0 * s;
        let mut end = right - 12.0 * s;
        let title = match row {
            MenuRow::Item(g, title, keys) => {
                let c = if on { accent } else { muted };
                icon(pm, menu_icon(*g), x + 20.0 * s, cy, 16.0 * s, c);
                if keys.chars().any(|c| c.is_alphanumeric()) {
                    end = keycap(pm, keys, end, cy, 11.0 * s, s, cap) - 10.0 * s;
                } else if !keys.is_empty() {
                    let kw = text_w(&f.regular, keys, 14.0 * s);
                    text(pm, &f.regular, keys, end - kw, cy, 14.0 * s, muted);
                    end -= kw + 10.0 * s;
                }
                title
            }
            MenuRow::Switch(_, g, title, state) => {
                let c = if on { accent } else { muted };
                icon(pm, menu_icon(*g), x + 20.0 * s, cy, 16.0 * s, c);
                let (sw, sh) = (34.0 * s, 20.0 * s);
                let sx = end - sw;
                let track = if *state { accent } else { over };
                if let Some(p) = rrect(sx, cy - sh / 2.0, sw, sh, sh / 2.0) {
                    pm.fill_path(&p, &paint(track), FillRule::Winding, id, None);
                    if !*state {
                        pm.stroke_path(&p, &paint(edge), &stroke(s.max(1.0)), id, None);
                    }
                }
                let kx = if *state {
                    sx + sw - 18.0 * s
                } else {
                    sx + 2.0 * s
                };
                let knob = if *state { fill } else { muted };
                if let Some(p) = rrect(kx, cy - 8.0 * s, 16.0 * s, 16.0 * s, 8.0 * s) {
                    pm.fill_path(&p, &paint(knob), FillRule::Winding, id, None);
                }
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
