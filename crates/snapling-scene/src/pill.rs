use super::*;

/// Size of the recording pill at scale 1.
pub const PILL_SIZE: (f32, f32) = (380.0, 40.0);
/// Share of the pill that stops the recording; the side buttons split the rest.
pub const PILL_STOP: f32 = 0.5;

/// Side button of the pill under `x` (0..width), `None`: the stop part.
pub fn pill_button(x: f32, width: f32, buttons: usize) -> Option<usize> {
    let main = width * PILL_STOP;
    (buttons > 0 && x >= main)
        .then(|| (((x - main) / (width - main) * buttons as f32) as usize).min(buttons - 1))
}

const SURFACE: [u8; 4] = [0x18, 0x18, 0x1B, 245];
const HAIR: [u8; 4] = [255, 255, 255, 20];
const OUTLINE: [u8; 4] = [255, 255, 255, 26];
pub(crate) const FG: [u8; 4] = [0xED, 0xED, 0xEF, 255];
pub(crate) const FG_MUTED: [u8; 4] = [0x8B, 0x8B, 0x93, 255];
const DARK: [u8; 4] = [0x14, 0x14, 0x16, 255];
const REC: [u8; 4] = [0xE5, 0x48, 0x4D, 255];

/// Status pill of a recording or a long shot. `time`: the clock after the label. `buttons`: side
/// parts after the stop part (pause, cancel); none for a long shot.
pub fn draw_pill(
    pm: &mut PixmapMut<'_>,
    label: &str,
    time: Option<&str>,
    buttons: &[&str],
    s: f32,
) {
    let (w, h) = (pm.width() as f32, pm.height() as f32);
    let id = Transform::identity();
    if let Some(p) = rrect(0.5, 0.5, w - 1.0, h - 1.0, 12.0 * s) {
        pm.fill_path(&p, &paint(SURFACE), FillRule::Winding, id, None);
        pm.stroke_path(&p, &paint(HAIR), &stroke(1.0), id, None);
    }
    let f = fonts();
    let main = if buttons.is_empty() { w } else { w * PILL_STOP };
    let inset = 4.0 * s;
    let ink = if buttons.is_empty() { FG } else { DARK };
    if !buttons.is_empty()
        && let Some(p) = rrect(inset, inset, main - inset * 1.5, h - inset * 2.0, 6.0 * s)
    {
        pm.fill_path(&p, &paint(FG), FillRule::Winding, id, None);
    }
    let px = 13.5 * s;
    let dot = if time.is_some() {
        8.0 * s + 8.0 * s
    } else {
        0.0
    };
    let clock = time.map_or(0.0, |t| text_w(&f.mono, t, px) + 8.0 * s);
    let label = fit_text(&f.semibold, label, px, main - 24.0 * s - dot - clock);
    let total = dot + text_w(&f.semibold, &label, px) + clock;
    let mut x = (main - total) / 2.0;
    if time.is_some()
        && let Some(p) = PathBuilder::from_circle(x + 4.0 * s, h / 2.0, 4.0 * s)
    {
        pm.fill_path(&p, &paint(REC), FillRule::Winding, id, None);
    }
    x += dot;
    x += text(pm, &f.semibold, &label, x, h / 2.0, px, ink);
    if let Some(t) = time {
        text(pm, &f.mono, t, x + 8.0 * s, h / 2.0, px, ink);
    }
    let seg = (w - main) / buttons.len().max(1) as f32;
    for (i, b) in buttons.iter().enumerate() {
        let left = main + seg * i as f32;
        let width = text_w(&f.semibold, b, px);
        let x = left + (seg - width) / 2.0;
        text(pm, &f.semibold, b, x, h / 2.0, px, FG_MUTED);
        if let Some(p) = rrect(
            left + inset / 2.0,
            inset,
            seg - inset,
            h - inset * 2.0,
            6.0 * s,
        ) {
            pm.stroke_path(&p, &paint(OUTLINE), &stroke(1.0), id, None);
        }
    }
}

/// The keys pressed during a recording, letters `px` high: a plate with a cap for each, or with
/// the text being typed. Premultiplied BGRA, width, height.
pub fn draw_keys(caps: &[String], typing: bool, px: f32) -> Option<(Vec<u8>, u32, u32)> {
    let f = &fonts().semibold;
    let (cap_h, gap, pad) = (px * 2.1, px * 0.4, px * 0.5);
    let widths: Vec<f32> = caps
        .iter()
        .map(|c| {
            let w = text_w(f, c, px);
            if typing { w } else { (w + px * 1.3).max(cap_h) }
        })
        .collect();
    let inner = widths.iter().sum::<f32>() + gap * (caps.len().max(1) - 1) as f32;
    let side = if typing { px * 0.9 } else { pad };
    let (w, h) = (inner + side * 2.0, cap_h + pad * 2.0);
    let (iw, ih) = (w.ceil() as u32, h.ceil() as u32);
    let mut buf = vec![0u8; iw as usize * ih as usize * 4];
    let mut pm = PixmapMut::from_bytes(&mut buf, iw, ih)?;
    let id = Transform::identity();
    let box_ = |pm: &mut PixmapMut<'_>, r: (f32, f32, f32, f32), rad: f32, c: [u8; 4]| {
        if let Some(p) = rrect(r.0, r.1, r.2, r.3, rad) {
            pm.fill_path(&p, &paint(c), FillRule::Winding, id, None);
        }
    };
    box_(&mut pm, (0.0, 0.0, w, h), px * 0.7, [0x0C, 0x0C, 0x0E, 209]);
    let mut x = side;
    for (cap, cw) in caps.iter().zip(widths) {
        let mid = pad + cap_h / 2.0;
        if typing {
            text(&mut pm, f, cap, x, mid, px, FG);
        } else {
            let edge = (px * 0.16).max(2.0);
            let line = (px * 0.06).max(1.0);
            let rad = px * 0.45;
            // The foot of the cap, its light edge and its face.
            box_(&mut pm, (x, pad, cw, cap_h), rad, [0x05, 0x05, 0x06, 255]);
            let face = (x, pad, cw, cap_h - edge);
            box_(&mut pm, face, rad, [0x55, 0x55, 0x5C, 255]);
            let inside = (x + line, pad + line, cw - line * 2.0, face.3 - line * 2.0);
            box_(&mut pm, inside, rad - line, [0x2B, 0x2B, 0x30, 255]);
            let tw = text_w(f, cap, px);
            let mid = mid - edge / 2.0;
            text(&mut pm, f, cap, x + (cw - tw) / 2.0, mid, px, FG);
        }
        x += cw + gap;
    }
    Some((buf, iw, ih))
}

/// Size of the bar of a long shot at scale 1, and of its buttons: the mode, then «done».
pub const LONG_SIZE: (f32, f32) = (536.0, 52.0);
const LONG_BTN: [f32; 2] = [96.0, 84.0];
const LONG_GAP: f32 = 8.0;

/// Left edge and width of a button of the bar.
fn long_rect(i: usize, s: f32) -> (f32, f32) {
    let done = LONG_SIZE.0 - LONG_GAP - LONG_BTN[1];
    let left = [done - LONG_GAP - LONG_BTN[0], done][i];
    (left * s, LONG_BTN[i] * s)
}

/// Button of the bar under `x`: 0 the mode, 1 done.
pub fn long_button(x: f32, s: f32) -> Option<usize> {
    (0..2).find(|&i| {
        let (left, w) = long_rect(i, s);
        (left..left + w).contains(&x)
    })
}

/// Bar of a long shot: what to do now, how many rows there are, and two buttons. `warn`: the
/// place is lost.
pub fn draw_long(
    pm: &mut PixmapMut<'_>,
    label: &str,
    rows: &str,
    buttons: [&str; 2],
    warn: bool,
    s: f32,
) {
    const WARN: [u8; 4] = [0xF2, 0xB8, 0x4B, 255];
    let (w, h) = (pm.width() as f32, pm.height() as f32);
    let id = Transform::identity();
    if let Some(p) = rrect(0.5, 0.5, w - 1.0, h - 1.0, h / 2.0) {
        let edge = if warn { [0xF2, 0xB8, 0x4B, 140] } else { HAIR };
        pm.fill_path(&p, &paint(SURFACE), FillRule::Winding, id, None);
        pm.stroke_path(&p, &paint(edge), &stroke(1.0), id, None);
    }
    let f = fonts();
    let mid = h / 2.0;
    let arrow = ["M 12 4 V 20", "M 7 15 L 12 20 L 17 15"];
    let color = if warn { WARN } else { ORANGE };
    icon(pm, &arrow, 25.0 * s, mid, 18.0 * s, color);
    let right = long_rect(0, s).0 - 12.0 * s;
    let rw = text_w(&f.mono, rows, 12.0 * s);
    text(pm, &f.mono, rows, right - rw, mid, 12.0 * s, FG_MUTED);
    let x = 44.0 * s;
    let label = fit_text(&f.semibold, label, 13.5 * s, right - rw - 10.0 * s - x);
    text(pm, &f.semibold, &label, x, mid, 13.5 * s, FG);
    for (i, b) in buttons.into_iter().enumerate() {
        let (left, bw) = long_rect(i, s);
        let bh = 34.0 * s;
        let (fill, ink) = if i == 1 {
            (ORANGE, DARK)
        } else {
            ([0x2B, 0x2B, 0x2F, 255], FG)
        };
        if let Some(p) = rrect(left, mid - bh / 2.0, bw, bh, bh / 2.0) {
            pm.fill_path(&p, &paint(fill), FillRule::Winding, id, None);
        }
        let b = fit_text(&f.semibold, b, 13.0 * s, bw - 12.0 * s);
        let tw = text_w(&f.semibold, &b, 13.0 * s);
        text(
            pm,
            &f.semibold,
            &b,
            left + (bw - tw) / 2.0,
            mid,
            13.0 * s,
            ink,
        );
    }
}

/// Frame around what is being recorded: red corners and a thin outline, inside the 4 px band.
pub fn draw_rec_frame(pm: &mut PixmapMut<'_>) {
    let (w, h) = (pm.width() as f32, pm.height() as f32);
    let id = Transform::identity();
    if let Some(p) = rrect(3.5, 3.5, w - 7.0, h - 7.0, 0.0) {
        pm.stroke_path(&p, &paint([0xE5, 0x48, 0x4D, 115]), &stroke(1.0), id, None);
    }
    let (l, t) = (18.0f32.min(w / 2.0), 3.0);
    let mut pb = PathBuilder::new();
    for (x, y, dx, dy) in [
        (0.0, 0.0, 1.0, 1.0),
        (w, 0.0, -1.0, 1.0),
        (0.0, h, 1.0, -1.0),
        (w, h, -1.0, -1.0),
    ] {
        for (bw, bh) in [(l, t), (t, l)] {
            let (x0, y0) = (x.min(x + dx * bw), y.min(y + dy * bh));
            if let Some(r) = tiny_skia::Rect::from_xywh(x0, y0, bw, bh) {
                pb.push_rect(r);
            }
        }
    }
    if let Some(p) = pb.finish() {
        pm.fill_path(&p, &paint(REC), FillRule::Winding, id, None);
    }
}

pub(crate) const DIM: [u32; 3] = [16, 8, 4];

/// Darkens a frame by `a` of 256 towards the overlay's night blue. Alpha ends up opaque.
pub fn dim_into(dst: &mut [u8], src: &[u8], a: u32) {
    let keep = 256 - a;
    for (d, p) in dst
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<4>().0)
    {
        let mix = |c: usize| ((u32::from(p[c]) * keep + DIM[c] * a) >> 8) as u8;
        *d = [mix(0), mix(1), mix(2), 255];
    }
}

/// Side of the countdown mark before a delayed shot.
pub const COUNT_SIZE: f32 = 104.0;

/// Seconds left, into a transparent BGRA buffer, premultiplied.
pub fn draw_count(pm: &mut PixmapMut<'_>, left: u32, s: f32) {
    let c = pm.width() as f32 / 2.0;
    let id = Transform::identity();
    if let Some(p) = PathBuilder::from_circle(c, c, c - 1.0) {
        pm.fill_path(&p, &paint(SURFACE), FillRule::Winding, id, None);
        pm.stroke_path(&p, &paint(HAIR), &stroke(1.0), id, None);
    }
    let digits = left.to_string();
    let font = &fonts().mono;
    let w = text_w(font, &digits, 44.0 * s);
    text(pm, font, &digits, c - w / 2.0, c, 44.0 * s, FG);
}

/// Pinned shot: orange outline width and toolbar geometry at scale 1.
pub const PIN_EDGE: f32 = 2.0;
const PIN_BTN: f32 = 26.0;
const PIN_PAD: f32 = 3.0;
const PIN_MARGIN: f32 = 8.0;

/// Toolbar of a pin `w` wide: x, y, width, height.
pub fn pin_bar(w: f32, s: f32) -> (f32, f32, f32, f32) {
    let bw = (PIN_BTN * 3.0 + PIN_PAD * 2.0) * s;
    let bh = (PIN_BTN + PIN_PAD * 2.0) * s;
    (w - PIN_MARGIN * s - bw, PIN_MARGIN * s, bw, bh)
}

/// Toolbar button under `(x, y)`: 0 copy, 1 opacity, 2 close.
pub fn pin_button(w: f32, s: f32, x: f32, y: f32) -> Option<usize> {
    let (bx, by, bw, bh) = pin_bar(w, s);
    (x >= bx && y >= by && x < bx + bw && y < by + bh)
        .then(|| (((x - bx - PIN_PAD * s) / (PIN_BTN * s)).max(0.0) as usize).min(2))
}

/// Outline along the pixmap edge, rounded as Windows 11 rounds the window; `pct`: the toolbar
/// with that opacity, shown on hover.
pub fn draw_pin_chrome(pm: &mut PixmapMut<'_>, pct: Option<u8>, s: f32) {
    let (w, h) = (pm.width() as f32, pm.height() as f32);
    let id = Transform::identity();
    let e = (PIN_EDGE * s).round();
    if let Some(p) = rrect(e / 2.0, e / 2.0, w - e, h - e, 8.0 * s - e / 2.0) {
        pm.stroke_path(&p, &paint(ORANGE), &stroke(e), id, None);
    }
    let Some(pct) = pct else { return };
    let (bx, by, bw, bh) = pin_bar(w, s);
    if let Some(p) = rrect(bx + 0.5, by + 0.5, bw - 1.0, bh - 1.0, 7.0 * s) {
        pm.fill_path(&p, &paint([24, 24, 27, 235]), FillRule::Winding, id, None);
        pm.stroke_path(&p, &paint(OUTLINE), &stroke(1.0), id, None);
    }
    let cx = |i: f32| bx + (PIN_PAD + PIN_BTN * (i + 0.5)) * s;
    let cy = by + bh / 2.0;
    icon(pm, icon_data(Button::Copy), cx(0.0), cy, 16.0 * s, FG);
    let label = format!("{pct}%");
    let f = &fonts().semibold;
    let tw = text_w(f, &label, 11.0 * s);
    text(pm, f, &label, cx(1.0) - tw / 2.0, cy, 11.0 * s, FG);
    icon(
        pm,
        &["M 6 6 L 18 18", "M 18 6 L 6 18"],
        cx(2.0),
        cy,
        16.0 * s,
        FG,
    );
}
