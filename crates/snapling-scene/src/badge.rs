use super::*;

/// Replay badge, folded: a dot and the buffer length.
pub const BADGE_DOT: (f32, f32) = (76.0, 26.0);
/// Replay badge, unfolded on hover: buffer, time and the save button.
pub const BADGE_FULL: (f32, f32) = (372.0, 40.0);
const SAVE_W: f32 = 156.0;

const SURFACE: [u8; 4] = [0x18, 0x18, 0x1B, 235];
const HAIR: [u8; 4] = [255, 255, 255, 26];
const DARK: [u8; 4] = [0x18, 0x18, 0x1B, 255];
const ACCENT: [u8; 4] = [0xFF, 0x8A, 0x1F, 255];
const TRACK: [u8; 4] = [0x2C, 0x2C, 0x31, 255];
const OK: [u8; 4] = [0x4A, 0xDE, 0x80, 255];

/// What the badge shows.
pub struct Badge<'a> {
    /// Buffer length, `60 с`.
    pub length: &'a str,
    /// `0:43 / 1:00`.
    pub time: &'a str,
    /// Share of the buffer filled, 0..1.
    pub fill: f32,
    pub title: &'a str,
    pub save: &'a str,
    pub keys: &'a str,
    /// Just saved: the button turns into a tick.
    pub saved: bool,
    pub over_save: bool,
}

/// Is `x` (window pixels) on the save button of the unfolded badge.
pub fn badge_on_save(x: f32, s: f32) -> bool {
    x >= (BADGE_FULL.0 - SAVE_W) * s
}

fn dot(pm: &mut PixmapMut<'_>, x: f32, y: f32, s: f32, c: [u8; 4]) {
    let id = Transform::identity();
    if let Some(p) = PathBuilder::from_circle(x, y, 7.0 * s) {
        pm.fill_path(
            &p,
            &paint([c[0], c[1], c[2], 46]),
            FillRule::Winding,
            id,
            None,
        );
    }
    if let Some(p) = PathBuilder::from_circle(x, y, 4.0 * s) {
        pm.fill_path(&p, &paint(c), FillRule::Winding, id, None);
    }
}

/// The badge into a transparent BGRA buffer sized `BADGE_DOT` or `BADGE_FULL` times `s`.
pub fn draw_badge(pm: &mut PixmapMut<'_>, b: &Badge<'_>, full: bool, s: f32) {
    let (w, h) = (pm.width() as f32, pm.height() as f32);
    let id = Transform::identity();
    let f = fonts();
    if let Some(p) = rrect(0.5, 0.5, w - 1.0, h - 1.0, (h - 1.0) / 2.0) {
        pm.fill_path(&p, &paint(SURFACE), FillRule::Winding, id, None);
        pm.stroke_path(&p, &paint(HAIR), &stroke(1.0), id, None);
    }
    let cy = h / 2.0;
    let mark = if b.saved { OK } else { ACCENT };
    if !full {
        dot(pm, 14.0 * s, cy, s, mark);
        text(pm, &f.mono, b.length, 26.0 * s, cy, 11.5 * s, FG);
        return;
    }
    dot(pm, 18.0 * s, cy, s, mark);
    let mut x = 32.0 * s;
    x += text(pm, &f.semibold, b.title, x, cy, 13.0 * s, FG) + 10.0 * s;
    let bar = 56.0 * s;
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
    let room = (BADGE_FULL.0 - SAVE_W - 8.0) * s - x;
    let time = fit_text(&f.mono, b.time, 11.5 * s, room);
    text(pm, &f.mono, &time, x, cy, 11.5 * s, FG_MUTED);
    let (bx, inset) = ((BADGE_FULL.0 - SAVE_W) * s, 4.0 * s);
    let (bw, bh) = (w - bx - inset, h - inset * 2.0);
    let fill = if b.over_save {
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
    text(
        pm,
        &f.mono,
        &keys,
        tx + 5.0 * s,
        cy,
        kpx,
        [0x52, 0x52, 0x5B, 255],
    );
}
