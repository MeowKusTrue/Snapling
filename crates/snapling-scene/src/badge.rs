use super::*;

/// Replay badge, folded: a dot and since when the buffer runs.
pub const BADGE_DOT: (f32, f32) = (68.0, 28.0);
/// Replay badge, unfolded on hover: buffer, its span, three tools and the save button.
pub const BADGE_FULL: (f32, f32) = (516.0, 40.0);
const SAVE_W: f32 = 156.0;
const TOOL_W: f32 = 32.0;
/// Tools left of the save button, in order.
const TOOLS: [BadgeSpot; 3] = [BadgeSpot::Folder, BadgeSpot::Settings, BadgeSpot::Stop];

/// Clickable parts of the unfolded badge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadgeSpot {
    Folder,
    Settings,
    /// Turns the replay off.
    Stop,
    Save,
}

const SURFACE: [u8; 4] = [0x18, 0x18, 0x1B, 235];
const HAIR: [u8; 4] = [255, 255, 255, 26];
const DARK: [u8; 4] = [0x18, 0x18, 0x1B, 255];
const ACCENT: [u8; 4] = [0xFF, 0x8A, 0x1F, 255];
const TRACK: [u8; 4] = [0x2C, 0x2C, 0x31, 255];
const AMBER: [u8; 4] = [0xF2, 0xB8, 0x4B, 255];
const OK: [u8; 4] = [0x4A, 0xDE, 0x80, 255];

/// What the badge shows.
pub struct Badge<'a> {
    /// Folded label, `21:32`.
    pub since: &'a str,
    /// Unfolded span, `с 21:32:10 · 5:00`.
    pub span: &'a str,
    /// After the span when the buffer is shorter than asked, `из 5:00`; may be empty.
    pub of: &'a str,
    /// Share of the buffer filled, 0..1.
    pub fill: f32,
    pub title: &'a str,
    pub save: &'a str,
    pub keys: &'a str,
    /// Just saved: the dot turns green and the button says so.
    pub saved: bool,
    pub over: Option<BadgeSpot>,
}

fn tools_x(s: f32) -> f32 {
    (BADGE_FULL.0 - SAVE_W - 4.0 - TOOL_W * TOOLS.len() as f32) * s
}

/// What sits under `x` (window pixels) of the unfolded badge.
pub fn badge_spot(x: f32, s: f32) -> Option<BadgeSpot> {
    if x >= (BADGE_FULL.0 - SAVE_W) * s {
        return Some(BadgeSpot::Save);
    }
    let i = ((x - tools_x(s)) / (TOOL_W * s)).floor();
    (i >= 0.0).then(|| TOOLS.get(i as usize).copied()).flatten()
}

fn fade(c: [u8; 4], a: f32) -> [u8; 4] {
    [
        c[0],
        c[1],
        c[2],
        (f32::from(c[3]) * a.clamp(0.0, 1.0)) as u8,
    ]
}

fn dot(pm: &mut PixmapMut<'_>, x: f32, y: f32, s: f32, c: [u8; 4]) {
    let id = Transform::identity();
    if let Some(p) = PathBuilder::from_circle(x, y, 7.0 * s) {
        let halo = [c[0], c[1], c[2], (u32::from(c[3]) * 46 / 255) as u8];
        pm.fill_path(&p, &paint(halo), FillRule::Winding, id, None);
    }
    if let Some(p) = PathBuilder::from_circle(x, y, 4.0 * s) {
        pm.fill_path(&p, &paint(c), FillRule::Winding, id, None);
    }
}

/// Contents of the unfolded badge laid out at its full size, without the background.
fn full_contents(pm: &mut PixmapMut<'_>, b: &Badge<'_>, s: f32) {
    let (w, h) = (pm.width() as f32, pm.height() as f32);
    let id = Transform::identity();
    let f = fonts();
    let cy = h / 2.0;
    dot(pm, 18.0 * s, cy, s, if b.saved { OK } else { ACCENT });
    let mut x = 32.0 * s;
    x += text(pm, &f.semibold, b.title, x, cy, 13.0 * s, FG) + 10.0 * s;
    let bar = 44.0 * s;
    if let Some(p) = rrect(x, cy - 2.0 * s, bar, 4.0 * s, 2.0 * s) {
        pm.fill_path(&p, &paint(TRACK), FillRule::Winding, id, None);
    }
    let filled = bar * b.fill.clamp(0.0, 1.0);
    if filled > 1.0
        && let Some(p) = rrect(x, cy - 2.0 * s, filled, 4.0 * s, 2.0 * s)
    {
        pm.fill_path(&p, &paint(ACCENT), FillRule::Winding, id, None);
    }
    x += bar + 10.0 * s;
    let room = tools_x(s) - 6.0 * s - x;
    let span = fit_text(&f.mono, b.span, 11.5 * s, room);
    let end = x + text(pm, &f.mono, &span, x, cy, 11.5 * s, FG_MUTED) + 6.0 * s;
    let of = fit_text(&f.mono, b.of, 11.5 * s, x + room - end);
    text(pm, &f.mono, &of, end, cy, 11.5 * s, AMBER);
    for (i, spot) in TOOLS.iter().enumerate() {
        let cx = tools_x(s) + (i as f32 + 0.5) * TOOL_W * s;
        let hot = b.over == Some(*spot);
        if hot && let Some(p) = PathBuilder::from_circle(cx, cy, 14.0 * s) {
            pm.fill_path(&p, &paint([255, 255, 255, 22]), FillRule::Winding, id, None);
        }
        let glyph = match spot {
            BadgeSpot::Folder => MenuIcon::Folder,
            BadgeSpot::Settings => MenuIcon::Settings,
            _ => MenuIcon::Quit,
        };
        let c = if hot { FG } else { FG_MUTED };
        icon(pm, menu_icon(glyph), cx, cy, 16.0 * s, c);
    }
    let (bx, inset) = ((BADGE_FULL.0 - SAVE_W) * s, 4.0 * s);
    let (bw, bh) = (w - bx - inset, h - inset * 2.0);
    let fill = if b.over == Some(BadgeSpot::Save) {
        [0xFF, 0xFF, 0xFF, 255]
    } else {
        FG
    };
    if let Some(p) = rrect(bx, inset, bw, bh, bh / 2.0) {
        pm.fill_path(&p, &paint(fill), FillRule::Winding, id, None);
    }
    let px = 12.5 * s;
    if b.saved || b.keys.is_empty() {
        let tw = text_w(&f.semibold, b.save, px);
        text(pm, &f.semibold, b.save, bx + (bw - tw) / 2.0, cy, px, DARK);
        return;
    }
    let kpx = 10.0 * s;
    let keys = fit_text(&f.mono, b.keys, kpx, bw * 0.5);
    let kw = text_w(&f.mono, &keys, kpx) + 10.0 * s;
    let tw = text_w(&f.semibold, b.save, px);
    let mut tx = bx + (bw - tw - 8.0 * s - kw) / 2.0;
    tx += text(pm, &f.semibold, b.save, tx, cy, px, DARK) + 8.0 * s;
    if let Some(p) = rrect(tx, cy - 8.0 * s, kw, 16.0 * s, 4.0 * s) {
        pm.stroke_path(&p, &paint([0, 0, 0, 60]), &stroke(s.max(1.0)), id, None);
    }
    let muted = [0x52, 0x52, 0x5B, 255];
    text(pm, &f.mono, &keys, tx + 5.0 * s, cy, kpx, muted);
}

/// Window size of the badge `open` of the way (0 folded, 1 unfolded).
pub fn badge_size(open: f32, s: f32) -> (u32, u32) {
    let k = open.clamp(0.0, 1.0);
    let lerp = |a: f32, b: f32| ((a + (b - a) * k) * s).round() as u32;
    (
        lerp(BADGE_DOT.0, BADGE_FULL.0),
        lerp(BADGE_DOT.1, BADGE_FULL.1),
    )
}

/// The badge `open` of the way into a transparent BGRA buffer of `badge_size(1.0, s)`: the
/// window keeps its full size and only the pill grows, so nothing jumps. `right`: it unfolds to
/// the left, its right edge staying put.
pub fn draw_badge(pm: &mut PixmapMut<'_>, b: &Badge<'_>, open: f32, right: bool, s: f32) {
    let (cw, ch) = (pm.width() as f32, pm.height() as f32);
    let (w, h) = badge_size(open, s);
    let (w, h) = (w as f32, h as f32);
    let ox = if right { cw - w } else { 0.0 };
    let oy = ((ch - h) / 2.0).round();
    let id = Transform::identity();
    let Some(pill) = rrect(ox + 0.5, oy + 0.5, w - 1.0, h - 1.0, (h - 1.0) / 2.0) else {
        return;
    };
    pm.fill_path(&pill, &paint(SURFACE), FillRule::Winding, id, None);
    pm.stroke_path(&pill, &paint(HAIR), &stroke(1.0), id, None);
    let folded = 1.0 - open * 2.5;
    if folded > 0.0 {
        let cy = oy + h / 2.0;
        let x0 = if right { cw - BADGE_DOT.0 * s } else { 0.0 };
        let mark = if b.saved { OK } else { ACCENT };
        dot(pm, x0 + 14.0 * s, cy, s, fade(mark, folded));
        let f = fonts();
        text(
            pm,
            &f.mono,
            b.since,
            x0 + 27.0 * s,
            cy,
            11.5 * s,
            fade(FG, folded),
        );
    }
    let shown = (open - 0.25) / 0.75;
    if shown <= 0.0 {
        return;
    }
    let Some(mut full) = tiny_skia::Pixmap::new(pm.width(), pm.height()) else {
        return;
    };
    full_contents(&mut full.as_mut(), b, s);
    let Some(mut mask) = tiny_skia::Mask::new(pm.width(), pm.height()) else {
        return;
    };
    mask.fill_path(&pill, FillRule::Winding, true, id);
    let look = tiny_skia::PixmapPaint {
        opacity: shown.clamp(0.0, 1.0),
        ..Default::default()
    };
    pm.draw_pixmap(0, 0, full.as_ref(), &look, id, Some(&mask));
}
