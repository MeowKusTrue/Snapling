//! The cursor of the studio picture: styles, shapes and the way it moves. The hot spot of every
//! shape is the origin.

use crate::look::{ClickFx, CursorStyle, Look};
use crate::studio::{Click, Motion, Shape};
use crate::studio_click::press;
use crate::studio_comp::{Canvas, Map};
use tiny_skia::{LineCap, LineJoin, Path, PathBuilder, Rect, Stroke, Transform};

const WHITE: [u8; 3] = [255; 3];
const BLACK: [u8; 3] = [0; 3];
const YELLOW: [u8; 3] = [0xF7, 0xD3, 0x4A];
/// Seconds without moving before the cursor goes, and the time it takes.
const IDLE: f32 = 2.0;
const FADE: f32 = 0.3;
/// Less than this many pixels is standing still.
const STILL: f32 = 3.0;

const ARROW: &[&str] = &[
    "X", "XX", "XOX", "XOOX", "XOOOX", "XOOOOX", "XOOOOOX", "XOOOXXXX", "XOXOX", "XX XOX",
    "X  XOX", "    XX",
];
const HAND: &[&str] = &[
    "   XX",
    "  XOOX",
    "  XOOX",
    "  XOOXXX",
    "  XOOXOOXX",
    "XXXOOXOOXOX",
    "XOXOOOOOOOX",
    "XOOOOOOOOOX",
    " XOOOOOOOOX",
    " XOOOOOOOX",
    "  XOOOOOX",
    "  XXXXXXX",
];
const BEAM: &[&str] = &[
    "XXX XXX", "XOOXOOX", "XXXOXXX", "  XOX", "  XOX", "  XOX", "  XOX", "  XOX", "  XOX", "  XOX",
    "XXXOXXX", "XOOXOOX", "XXX XXX",
];

pub(crate) struct Art {
    arrow: Path,
    soft: Path,
    hand: Path,
    /// Between the fingers.
    folds: Path,
    beam: Path,
    cross: Path,
    /// Dark and light squares of the arrow, the hand and the text bar.
    pixels: [(Path, Path); 3],
}

fn squares(rows: &[&str], hot: (f32, f32)) -> Option<(Path, Path)> {
    const S: f32 = 1.6;
    let pick = |keep: &dyn Fn(u8) -> bool| {
        let mut b = PathBuilder::new();
        for (y, row) in rows.iter().enumerate() {
            for (x, c) in row.bytes().enumerate() {
                if keep(c) {
                    let (x, y) = (x as f32 - hot.0, y as f32 - hot.1);
                    b.push_rect(Rect::from_xywh(x * S, y * S, S, S)?);
                }
            }
        }
        b.finish()
    };
    Some((pick(&|c| c != b' ')?, pick(&|c| c == b'O')?))
}

impl Art {
    pub fn new() -> Option<Self> {
        let lines = |v: &[[f32; 4]]| {
            let mut b = PathBuilder::new();
            for l in v {
                b.move_to(l[0], l[1]);
                b.line_to(l[2], l[3]);
            }
            b.finish()
        };
        let mut b = PathBuilder::new();
        b.move_to(0.0, 0.0);
        for (x, y) in [
            (0.0, 16.5),
            (4.0, 12.8),
            (6.6, 18.6),
            (9.0, 17.6),
            (6.4, 11.9),
            (11.5, 11.9),
        ] {
            b.line_to(x, y);
        }
        b.close();
        let arrow = b.finish()?;

        let mut b = PathBuilder::new();
        b.move_to(1.6, 1.1);
        b.cubic_to(0.7, 0.7, -0.2, 1.6, 0.2, 2.6);
        b.line_to(5.2, 16.8);
        b.cubic_to(5.6, 17.9, 7.1, 17.9, 7.6, 16.8);
        b.line_to(9.6, 11.6);
        b.line_to(14.9, 9.5);
        b.cubic_to(16.0, 9.0, 16.0, 7.5, 14.9, 7.1);
        b.close();
        let soft = b
            .finish()?
            .transform(Transform::from_translate(-0.7, -1.3))?;

        let mut b = PathBuilder::new();
        b.move_to(-1.7, 1.7);
        b.cubic_to(-1.7, -0.57, 1.7, -0.57, 1.7, 1.7);
        b.line_to(1.7, 7.2);
        b.cubic_to(2.0, 5.9, 4.7, 6.0, 4.9, 7.7);
        b.line_to(4.9, 8.2);
        b.cubic_to(5.3, 7.1, 7.7, 7.3, 7.8, 8.9);
        b.cubic_to(8.3, 8.1, 10.4, 8.3, 10.4, 10.2);
        b.line_to(10.4, 13.6);
        b.cubic_to(10.4, 17.5, 8.4, 19.6, 4.9, 19.6);
        b.line_to(3.0, 19.6);
        b.cubic_to(0.4, 19.6, -1.2, 18.6, -2.4, 16.6);
        b.line_to(-6.0, 11.4);
        b.cubic_to(-7.0, 9.9, -5.0, 8.4, -3.7, 9.6);
        b.line_to(-1.7, 11.6);
        b.close();

        Some(Self {
            arrow,
            soft,
            hand: b.finish()?,
            folds: lines(&[
                [1.7, 7.2, 1.7, 10.6],
                [4.9, 8.2, 4.9, 11.0],
                [7.8, 8.9, 7.8, 11.2],
            ])?,
            beam: lines(&[
                [-3.5, -8.5, 3.5, -8.5],
                [0.0, -8.5, 0.0, 8.5],
                [-3.5, 8.5, 3.5, 8.5],
            ])?,
            cross: lines(&[
                [0.0, -9.0, 0.0, -3.0],
                [0.0, 3.0, 0.0, 9.0],
                [-9.0, 0.0, -3.0, 0.0],
                [3.0, 0.0, 9.0, 0.0],
            ])?,
            pixels: [
                squares(ARROW, (0.0, 0.0))?,
                squares(HAND, (4.0, 0.0))?,
                squares(BEAM, (3.5, 6.5))?,
            ],
        })
    }
}

/// Seconds from `t`, going by `step` up to `end`, until the cursor is away from where it is at `t`.
fn away(motion: &Motion, t: f32, step: f32, end: f32) -> f32 {
    let p = motion.at(t);
    let mut before = 0.0;
    for i in 1..=(end / step.abs()).ceil() as u32 {
        let q = motion.at(t + i as f32 * step);
        let d = (q.0 - p.0).hypot(q.1 - p.1);
        if d > STILL {
            return (i as f32 - 1.0 + (STILL - before) / (d - before)) * step.abs();
        }
        before = d;
    }
    f32::INFINITY
}

/// 1 while the cursor moves or clicks, 0 when it has been still for long; comes back just before
/// the next move.
pub(crate) fn visibility(motion: &Motion, clicks: &[Click], t: f32) -> f32 {
    let i = clicks.partition_point(|c| c.t <= t);
    let last = i.checked_sub(1).map_or(0.0, |i| clicks[i].t);
    let next = clicks.get(i).map_or(f32::INFINITY, |c| c.t);
    let since = away(motion, t, -0.04, IDLE + FADE).min(t - last);
    let until = away(motion, t, 0.04, FADE).min(next - t);
    let out = 1.0 - (since - IDLE) / FADE;
    let back = 1.0 - until / FADE;
    out.max(back).clamp(0.0, 1.0)
}

/// Degrees the cursor leans at `t`: a damped swing after its speed.
fn lean(motion: &Motion, t: f32, width: f32) -> f32 {
    let speed = |t: f32| (motion.at(t + 0.02).0 - motion.at(t - 0.02).0) / 0.04 / width;
    let swing: f32 = (0..14)
        .map(|i| {
            let ago = i as f32 * 0.03;
            speed(t - ago) * (-ago / 0.11).exp() * (ago * 12.0).cos()
        })
        .sum();
    18.0 * (0.9 * swing).tanh()
}

/// `alpha` is that of [`visibility`]; `width` that of the recorded area.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw(
    art: &Art,
    cv: &mut Canvas,
    look: &Look,
    map: &Map,
    motion: &Motion,
    clicks: &[Click],
    t: f32,
    alpha: f32,
    width: f32,
) {
    let shape = motion.shape(t);
    if shape == Shape::Hidden || alpha <= 0.0 {
        return;
    }
    let u = map.unit * look.cursor;
    let pressed = if look.click == ClickFx::None {
        0.0
    } else {
        press(clicks, t)
    };
    let k = u * (1.0 - 0.18 * pressed);
    let (x, y) = map.at(motion.at(t));
    let mut at = Transform::from_scale(k, k);
    if look.style == CursorStyle::Lively {
        at = Transform::from_scale(k * (1.0 + 0.14 * pressed), k * (1.0 - 0.14 * pressed))
            .post_concat(Transform::from_rotate(lean(motion, t, width)));
    }
    if look.style == CursorStyle::Trail {
        for (i, a) in [0.08, 0.15, 0.24, 0.34].into_iter().enumerate() {
            let ago = t - 0.03 * (4 - i) as f32;
            let (gx, gy) = map.at(motion.at(ago));
            let near = ((gx - x).hypot(gy - y) / (2.0 * u)).min(1.0);
            let to = Transform::from_scale(k, k).post_translate(gx, gy);
            match motion.shape(ago) {
                Shape::Hidden => {}
                Shape::IBeam => cv.stroke(&art.beam, WHITE, a * near * alpha, 1.6, to),
                Shape::Hand => cv.fill(&art.hand, WHITE, a * near * alpha, to),
                _ => cv.fill(&art.arrow, WHITE, a * near * alpha, to),
            }
        }
    }
    one(art, cv, look, shape, at.post_translate(x, y), alpha);
}

fn one(art: &Art, cv: &mut Canvas, look: &Look, shape: Shape, at: Transform, alpha: f32) {
    let disc = |r| PathBuilder::from_circle(0.0, 0.0, r);
    // Fill, outline with its width, soft arrow, shadow.
    let (fill, edge, soft, shadow) = match look.style {
        CursorStyle::Touch => {
            if let (Some(c), Some(rim)) = (disc(7.5), disc(8.4)) {
                cv.stroke(&rim, BLACK, 0.22 * alpha, 0.8, at);
                cv.fill(&c, WHITE, 0.32 * alpha, at);
                cv.stroke(&c, WHITE, alpha, 1.2, at);
            }
            return;
        }
        CursorStyle::Cross => {
            cv.stroke(&art.cross, BLACK, 0.35 * alpha, 2.8, at);
            cv.stroke(&art.cross, WHITE, alpha, 1.6, at);
            if let Some(dot) = disc(1.3) {
                cv.fill(&dot, look.tint, alpha, at);
            }
            return;
        }
        CursorStyle::Pixel => {
            let (dark, light) = &art.pixels[match shape {
                Shape::Hand => 1,
                Shape::IBeam => 2,
                _ => 0,
            }];
            cv.fill(dark, [0x11; 3], alpha, at);
            cv.fill(light, WHITE, alpha, at);
            return;
        }
        CursorStyle::Marker => {
            if let Some(c) = disc(13.0) {
                cv.fill(&c, YELLOW, 0.34 * alpha, at);
            }
            (Some(WHITE), Some((BLACK, 1.1)), false, false)
        }
        CursorStyle::Classic | CursorStyle::Spotlight => {
            (Some(WHITE), Some((BLACK, 1.1)), false, false)
        }
        CursorStyle::Trail => (Some(WHITE), Some((BLACK, 1.0)), false, false),
        CursorStyle::Black => (Some([0x11; 3]), Some((WHITE, 1.4)), false, false),
        CursorStyle::Soft | CursorStyle::Lively => (Some(WHITE), None, true, true),
        CursorStyle::Tinted => (Some(look.tint), Some((WHITE, 1.3)), true, false),
        CursorStyle::Outline => (None, Some((WHITE, 1.3)), false, false),
    };
    let body = match shape {
        Shape::Hand => &art.hand,
        Shape::IBeam => &art.beam,
        _ if soft => &art.soft,
        _ => &art.arrow,
    };
    let bar = shape == Shape::IBeam;
    if shadow {
        let size = (at.sx * at.sx + at.ky * at.ky).sqrt();
        let low = at.post_translate(0.0, 1.8 * size);
        for wide in [0.6, 2.0, 3.4, 4.8] {
            let wide = if bar { wide + 1.6 } else { wide };
            cv.stroke(body, BLACK, 0.11 * alpha, wide, low);
        }
        if !bar {
            cv.fill(body, BLACK, 0.25 * alpha, low);
        }
    }
    if bar {
        let Some(ink) = fill.or(edge.map(|e| e.0)) else {
            return;
        };
        let (under, width, a) = match (fill, edge) {
            (Some(_), Some((c, w))) => (c, 1.6 + 1.8 * w, alpha),
            (None, _) => (BLACK, 2.6, 0.35 * alpha),
            _ => (BLACK, 2.2, 0.0),
        };
        cv.stroke(body, under, a, width, at);
        cv.stroke(body, ink, alpha, 1.6, at);
        return;
    }
    if fill.is_none() {
        cv.stroke(body, BLACK, 0.35 * alpha, 2.6, at);
    }
    if let Some(c) = fill {
        cv.fill(body, c, alpha, at);
    }
    let folds = edge.map_or([0x9A; 3], |e| e.0);
    if shape == Shape::Hand {
        cv.stroke(&art.folds, folds, alpha, 0.9, at);
    }
    if let Some((c, width)) = edge {
        let pen = Stroke {
            width,
            line_cap: LineCap::Round,
            line_join: if c == BLACK {
                LineJoin::Miter
            } else {
                LineJoin::Round
            },
            ..Stroke::default()
        };
        cv.pen(body, c, alpha, &pen, at);
    }
}
