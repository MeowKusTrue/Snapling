use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogKind {
    Warn,
    Error,
    Ask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogHit {
    Close,
    Button(usize),
}

pub struct DialogLayout {
    pub size: (u32, u32),
    lines: Vec<String>,
    close: Rect,
    buttons: Vec<(Rect, &'static str)>,
}

const DIALOG_W: f32 = 420.0;
const PAD: f32 = 16.0;
const LINE: f32 = 18.0;
const DARK: [u8; 4] = [0x14, 0x14, 0x16, 255];

pub(crate) fn wrap(font: &FontRef<'_>, s: &str, px: f32, max: f32) -> Vec<String> {
    let mut out = Vec::new();
    for para in s.lines() {
        let mut line = String::new();
        for word in para.split(' ') {
            let cand = if line.is_empty() {
                word.to_string()
            } else {
                format!("{line} {word}")
            };
            if text_w(font, &cand, px) <= max {
                line = cand;
                continue;
            }
            if !line.is_empty() {
                out.push(std::mem::take(&mut line));
            }
            for ch in word.chars() {
                let mut c = line.clone();
                c.push(ch);
                if text_w(font, &c, px) > max && !line.is_empty() {
                    out.push(std::mem::take(&mut line));
                }
                line.push(ch);
            }
        }
        out.push(line);
    }
    out.truncate(14);
    out
}

pub fn dialog_layout(s: f32, kind: DialogKind, text: &str) -> DialogLayout {
    let f = fonts();
    let lines = wrap(&f.regular, text, 13.0 * s, (DIALOG_W - 48.0 - 34.0) * s);
    let labels: &[&str] = match kind {
        DialogKind::Ask => &[t("Да"), t("Не надо")],
        _ => &[t("Понятно")],
    };
    let y = (PAD + lines.len().max(1) as f32 * LINE + 14.0) * s;
    let mut right = (DIALOG_W - PAD) * s;
    let buttons = labels
        .iter()
        .map(|&label| {
            let w = (text_w(&f.semibold, label, 12.5 * s) + 28.0 * s).max(64.0 * s);
            let b = r(right - w, y, w, 30.0 * s);
            right -= w + 8.0 * s;
            (b, label)
        })
        .collect();
    DialogLayout {
        size: (
            (DIALOG_W * s).ceil() as u32,
            (y + (30.0 + PAD) * s).ceil() as u32,
        ),
        lines,
        close: r((DIALOG_W - 28.0) * s, 8.0 * s, 20.0 * s, 20.0 * s),
        buttons,
    }
}

pub fn dialog_at(lay: &DialogLayout, p: Point) -> Option<DialogHit> {
    if lay.close.contains(p) {
        return Some(DialogHit::Close);
    }
    lay.buttons
        .iter()
        .position(|(b, _)| b.contains(p))
        .map(DialogHit::Button)
}

pub fn draw_dialog(
    pm: &mut PixmapMut<'_>,
    s: f32,
    kind: DialogKind,
    lay: &DialogLayout,
    hover: Option<DialogHit>,
) {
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
    let (color, glyph) = match kind {
        DialogKind::Warn => ([0xFF, 0xB0, 0x66, 255], "!"),
        DialogKind::Error => ([0xE5, 0x48, 0x4D, 255], "!"),
        DialogKind::Ask => (FG, "?"),
    };
    let (cx, cy) = ((PAD + 10.0) * s, (PAD + LINE / 2.0) * s);
    if let Some(c) = tiny_skia::PathBuilder::from_circle(cx, cy, 10.0 * s) {
        pm.stroke_path(&c, &paint(color), &stroke(1.6 * s), id, None);
    }
    let gw = text_w(&f.semibold, glyph, 13.0 * s);
    text(pm, &f.semibold, glyph, cx - gw / 2.0, cy, 13.0 * s, color);
    for (i, line) in lay.lines.iter().enumerate() {
        let y = (PAD + LINE / 2.0 + i as f32 * LINE) * s;
        text(pm, &f.regular, line, 48.0 * s, y, 13.0 * s, FG);
    }
    let c = lay.close;
    if let (true, Some(p)) = (hover == Some(DialogHit::Close), rr(c, 6.0 * s)) {
        pm.fill_path(&p, &paint([255, 255, 255, 20]), FillRule::Winding, id, None);
    }
    let (ccx, ccy) = (
        c.left as f32 + c.width as f32 / 2.0,
        c.top as f32 + c.height as f32 / 2.0,
    );
    let d = 4.0 * s;
    let mut pb = tiny_skia::PathBuilder::new();
    pb.move_to(ccx - d, ccy - d);
    pb.line_to(ccx + d, ccy + d);
    pb.move_to(ccx + d, ccy - d);
    pb.line_to(ccx - d, ccy + d);
    if let Some(p) = pb.finish() {
        pm.stroke_path(&p, &paint(FG_MUTED), &stroke(1.4 * s), id, None);
    }
    for (i, (b, label)) in lay.buttons.iter().enumerate() {
        let on = hover == Some(DialogHit::Button(i));
        let Some(p) = rr(*b, 6.0 * s) else { continue };
        let fg = if i == 0 {
            let fill = if on { [255, 255, 255, 255] } else { FG };
            pm.fill_path(&p, &paint(fill), FillRule::Winding, id, None);
            DARK
        } else {
            if on {
                pm.fill_path(&p, &paint([255, 255, 255, 20]), FillRule::Winding, id, None);
            }
            pm.stroke_path(&p, &paint([255, 255, 255, 26]), &stroke(1.0), id, None);
            FG
        };
        let tw = text_w(&f.semibold, label, 12.5 * s);
        let x = b.left as f32 + (b.width as f32 - tw) / 2.0;
        let cy = b.top as f32 + b.height as f32 / 2.0;
        text(pm, &f.semibold, label, x, cy, 12.5 * s, fg);
    }
}
