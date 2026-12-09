//! «Оформить»: the shot on a background, with padding, rounded corners, a shadow and an optional
//! window frame, ready to post.

use serde::{Deserialize, Serialize};
use tiny_skia::{
    Color, FillRule, FilterQuality, GradientStop, LinearGradient, Mask, Paint, Path, PathBuilder,
    Pixmap, PixmapPaint, Point, SpreadMode, Stroke, Transform,
};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Back {
    Solid([u8; 3]),
    Gradient([u8; 3], [u8; 3]),
    /// The shot itself, blurred and dimmed.
    Blur,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Chrome {
    #[default]
    None,
    Mac,
    Windows,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Ratio {
    #[default]
    Auto,
    /// 16:9, what feeds and slides show whole.
    Wide,
    Square,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Style {
    pub back: Back,
    /// Space around the shot, percent of its longer side.
    pub pad: u32,
    /// Corner radius at 1200 px; larger shots scale it.
    pub radius: u32,
    /// 0–100.
    pub shadow: u32,
    pub chrome: Chrome,
    pub ratio: Ratio,
}

impl Default for Style {
    fn default() -> Self {
        presets()[0].1
    }
}

/// Gradients offered in the editor; the first is the default.
pub const GRADIENTS: [([u8; 3], [u8; 3]); 6] = [
    ([0xFF, 0x8A, 0x1F], [0xE0, 0x3E, 0x6B]),
    ([0x4F, 0x7C, 0xFF], [0x9B, 0x5C, 0xF6]),
    ([0x1F, 0xC2, 0x9A], [0x1F, 0x6F, 0xD1]),
    ([0xF5, 0xD0, 0x7A], [0xF0, 0x84, 0x5A]),
    ([0x2B, 0x2D, 0x42], [0x11, 0x12, 0x1A]),
    ([0xE9, 0xEC, 0xF2], [0xC9, 0xD1, 0xDE]),
];

/// Plain backgrounds offered in the editor.
pub const SOLIDS: [[u8; 3]; 4] = [
    [0x18, 0x18, 0x1B],
    [0xF4, 0xF4, 0xF5],
    [0xFF, 0xFF, 0xFF],
    [0xFF, 0x8A, 0x1F],
];

/// Ready looks: name (i18n key) and style.
pub fn presets() -> [(&'static str, Style); 3] {
    [
        (
            "Для Twitter",
            Style {
                back: Back::Gradient(GRADIENTS[0].0, GRADIENTS[0].1),
                pad: 8,
                radius: 14,
                shadow: 70,
                chrome: Chrome::Mac,
                ratio: Ratio::Wide,
            },
        ),
        (
            "Для презентации",
            Style {
                back: Back::Solid(SOLIDS[1]),
                pad: 6,
                radius: 10,
                shadow: 45,
                chrome: Chrome::Windows,
                ratio: Ratio::Wide,
            },
        ),
        (
            "Минимал",
            Style {
                back: Back::Solid(SOLIDS[2]),
                pad: 4,
                radius: 8,
                shadow: 25,
                chrome: Chrome::None,
                ratio: Ratio::Auto,
            },
        ),
    ]
}

fn rgb(c: [u8; 3], a: u8) -> Color {
    Color::from_rgba8(c[0], c[1], c[2], a)
}

fn fill(c: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(c);
    p.anti_alias = true;
    p
}

/// Rounded rectangle; `r` is clamped to half the shorter side.
pub fn rrect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let k = 0.552_284_8 * r;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

/// Average luma of the top rows: decides a light or dark title bar.
fn top_is_light(src: &Pixmap) -> bool {
    let (w, rows) = (src.width(), src.height().min(6));
    let mut sum = 0u64;
    for y in 0..rows {
        for x in 0..w {
            let p = src.pixel(x, y).map(|p| p.demultiply());
            if let Some(p) = p {
                sum += u64::from(p.red()) * 3 + u64::from(p.green()) * 6 + u64::from(p.blue());
            }
        }
    }
    let n = u64::from(w * rows).max(1) * 10;
    sum / n > 140
}

/// The shot `src` (already annotated and cropped) laid out in `style`.
pub fn apply(src: &Pixmap, style: &Style) -> Option<Pixmap> {
    let (w, h) = (src.width() as f32, src.height() as f32);
    let long = w.max(h);
    let k = (long / 1200.0).clamp(1.0, 3.0);
    let pad = (long * style.pad.min(30) as f32 / 100.0).round();
    let bar = if style.chrome == Chrome::None {
        0.0
    } else {
        (30.0 * k).round()
    };
    let (ww, wh) = (w, h + bar);
    let (mut cw, mut ch) = (ww + pad * 2.0, wh + pad * 2.0);
    match style.ratio {
        Ratio::Auto => {}
        Ratio::Wide if cw / ch < 16.0 / 9.0 => cw = (ch * 16.0 / 9.0).round(),
        Ratio::Wide => ch = (cw * 9.0 / 16.0).round(),
        Ratio::Square => {
            let side = cw.max(ch);
            (cw, ch) = (side, side);
        }
    }
    if cw as u64 * ch as u64 > 268_435_456 {
        return None;
    }
    let mut out = Pixmap::new(cw as u32, ch as u32)?;
    let id = Transform::identity();
    let canvas = tiny_skia::Rect::from_xywh(0.0, 0.0, cw, ch)?;
    match style.back {
        Back::Solid(c) => out.fill(rgb(c, 255)),
        Back::Gradient(a, b) => {
            let shader = LinearGradient::new(
                Point::from_xy(0.0, 0.0),
                Point::from_xy(cw, ch),
                vec![
                    GradientStop::new(0.0, rgb(a, 255)),
                    GradientStop::new(1.0, rgb(b, 255)),
                ],
                SpreadMode::Pad,
                id,
            )?;
            let paint = Paint {
                shader,
                anti_alias: true,
                ..Paint::default()
            };
            out.fill_rect(canvas, &paint, id, None);
        }
        Back::Blur => blurred_back(&mut out, src)?,
    }
    let (x, y) = (((cw - ww) / 2.0).round(), ((ch - wh) / 2.0).round());
    let r = style.radius.min(60) as f32 * k;
    if style.shadow > 0 {
        let s = style.shadow.min(100) as f32 / 100.0;
        let layers = 16;
        for i in (0..layers).rev() {
            let t = i as f32 / layers as f32;
            let grow = t * 28.0 * k;
            let a = (s * 0.11 * (1.0 - t).powi(2) * 255.0) as u8;
            if let Some(p) = rrect(
                x - grow,
                y - grow + 10.0 * k * s,
                ww + grow * 2.0,
                wh + grow * 2.0,
                r + grow,
            ) {
                out.fill_path(
                    &p,
                    &fill(Color::from_rgba8(0, 0, 0, a)),
                    FillRule::Winding,
                    id,
                    None,
                );
            }
        }
    }
    let window = rrect(x, y, ww, wh, r)?;
    let mut mask = Mask::new(cw as u32, ch as u32)?;
    mask.fill_path(&window, FillRule::Winding, true, id);
    let light = top_is_light(src);
    if bar > 0.0 {
        let face = if light {
            [0xEC, 0xEC, 0xEF]
        } else {
            [0x2A, 0x2A, 0x2E]
        };
        out.fill_rect(
            tiny_skia::Rect::from_xywh(x, y, ww, bar)?,
            &fill(rgb(face, 255)),
            id,
            Some(&mask),
        );
        draw_chrome(&mut out, style.chrome, x, y, ww, bar, k, light);
    }
    out.draw_pixmap(
        x as i32,
        (y + bar) as i32,
        src.as_ref(),
        &PixmapPaint::default(),
        id,
        Some(&mask),
    );
    let edge = if light { [0, 0, 0] } else { [255, 255, 255] };
    let line = Stroke {
        width: k,
        ..Stroke::default()
    };
    out.stroke_path(&window, &fill(rgb(edge, 28)), &line, id, None);
    Some(out)
}

#[allow(clippy::too_many_arguments)]
fn draw_chrome(
    out: &mut Pixmap,
    chrome: Chrome,
    x: f32,
    y: f32,
    w: f32,
    bar: f32,
    k: f32,
    light: bool,
) {
    let id = Transform::identity();
    let cy = y + bar / 2.0;
    match chrome {
        Chrome::None => {}
        Chrome::Mac => {
            let colors = [[0xFF, 0x5F, 0x57], [0xFE, 0xBC, 0x2E], [0x28, 0xC8, 0x40]];
            for (i, c) in colors.into_iter().enumerate() {
                let cx = x + 18.0 * k + i as f32 * 20.0 * k;
                if let Some(p) = PathBuilder::from_circle(cx, cy, 6.0 * k) {
                    out.fill_path(&p, &fill(rgb(c, 255)), FillRule::Winding, id, None);
                }
            }
        }
        Chrome::Windows => {
            let ink = if light {
                [0x33, 0x33, 0x38]
            } else {
                [0xD4, 0xD4, 0xD8]
            };
            let s = Stroke {
                width: k,
                ..Stroke::default()
            };
            let paint = fill(rgb(ink, 255));
            let step = 46.0 * k;
            let d = 5.0 * k;
            let cx = |i: f32| x + w - step * (i + 0.5);
            let mut pb = PathBuilder::new();
            pb.move_to(cx(2.0) - d, cy);
            pb.line_to(cx(2.0) + d, cy);
            if let Some(p) = pb.finish() {
                out.stroke_path(&p, &paint, &s, id, None);
            }
            if let Some(p) = rrect(cx(1.0) - d, cy - d, d * 2.0, d * 2.0, k) {
                out.stroke_path(&p, &paint, &s, id, None);
            }
            let mut pb = PathBuilder::new();
            pb.move_to(cx(0.0) - d, cy - d);
            pb.line_to(cx(0.0) + d, cy + d);
            pb.move_to(cx(0.0) + d, cy - d);
            pb.line_to(cx(0.0) - d, cy + d);
            if let Some(p) = pb.finish() {
                out.stroke_path(&p, &paint, &s, id, None);
            }
        }
    }
}

/// The shot shrunk to a few dozen pixels and stretched back over the canvas: a cheap, smooth
/// blur. Dimmed so the shot in front stands out.
fn blurred_back(out: &mut Pixmap, src: &Pixmap) -> Option<()> {
    let (cw, ch) = (out.width() as f32, out.height() as f32);
    let mut cur = src.clone();
    while cur.width() > 96 {
        let (nw, nh) = ((cur.width() / 2).max(1), (cur.height() / 2).max(1));
        let mut next = Pixmap::new(nw, nh)?;
        let t = Transform::from_scale(
            nw as f32 / cur.width() as f32,
            nh as f32 / cur.height() as f32,
        );
        let paint = PixmapPaint {
            quality: FilterQuality::Bilinear,
            ..PixmapPaint::default()
        };
        next.draw_pixmap(0, 0, cur.as_ref(), &paint, t, None);
        cur = next;
    }
    let small = (24.0 * cur.width() as f32 / cur.width().max(cur.height()) as f32).max(2.0);
    let (sw, sh) = (
        small.round() as u32,
        (small * cur.height() as f32 / cur.width() as f32)
            .round()
            .max(2.0) as u32,
    );
    let mut tiny = Pixmap::new(sw, sh)?;
    let paint = PixmapPaint {
        quality: FilterQuality::Bilinear,
        ..PixmapPaint::default()
    };
    tiny.draw_pixmap(
        0,
        0,
        cur.as_ref(),
        &paint,
        Transform::from_scale(
            sw as f32 / cur.width() as f32,
            sh as f32 / cur.height() as f32,
        ),
        None,
    );
    let cover = (cw / sw as f32).max(ch / sh as f32) * 1.15;
    let dx = (cw - sw as f32 * cover) / 2.0;
    let dy = (ch - sh as f32 * cover) / 2.0;
    let paint = PixmapPaint {
        quality: FilterQuality::Bilinear,
        ..PixmapPaint::default()
    };
    out.draw_pixmap(
        0,
        0,
        tiny.as_ref(),
        &paint,
        Transform::from_row(cover, 0.0, 0.0, cover, dx, dy),
        None,
    );
    let all = tiny_skia::Rect::from_xywh(0.0, 0.0, cw, ch)?;
    out.fill_rect(
        all,
        &fill(Color::from_rgba8(0, 0, 0, 70)),
        Transform::identity(),
        None,
    );
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shot(w: u32, h: u32) -> Pixmap {
        let mut p = Pixmap::new(w, h).unwrap();
        p.fill(Color::from_rgba8(30, 120, 200, 255));
        p
    }

    #[test]
    fn padding_frame_and_ratio_set_the_canvas() {
        let mut s = Style {
            back: Back::Solid([255, 255, 255]),
            pad: 10,
            radius: 0,
            shadow: 0,
            chrome: Chrome::None,
            ratio: Ratio::Auto,
        };
        let out = apply(&shot(400, 200), &s).unwrap();
        assert_eq!((out.width(), out.height()), (480, 280));
        assert_eq!(out.pixel(2, 2).unwrap().red(), 255);
        assert_eq!(out.pixel(240, 140).unwrap().blue(), 200);
        s.chrome = Chrome::Mac;
        let out = apply(&shot(400, 200), &s).unwrap();
        assert_eq!(out.height(), 310);
        s.ratio = Ratio::Wide;
        let out = apply(&shot(400, 400), &s).unwrap();
        assert!((out.width() as f32 / out.height() as f32 - 16.0 / 9.0).abs() < 0.01);
        s.ratio = Ratio::Square;
        let out = apply(&shot(400, 100), &s).unwrap();
        assert_eq!(out.width(), out.height());
    }

    #[test]
    fn every_preset_and_the_blur_background_render() {
        for (_, mut s) in presets() {
            assert!(apply(&shot(300, 160), &s).is_some());
            s.back = Back::Blur;
            assert!(apply(&shot(300, 160), &s).is_some());
        }
    }

    /// `SNAP_SRC=<png> SNAP_PREVIEW=<dir> cargo test -p snapling-core render_styles -- --ignored`
    #[test]
    #[ignore]
    fn render_styles() {
        let src = std::env::var("SNAP_SRC").expect("SNAP_SRC");
        let dir = std::path::PathBuf::from(std::env::var("SNAP_PREVIEW").expect("SNAP_PREVIEW"));
        let (bgra, w, h) = crate::storage::load_bgra(std::path::Path::new(&src)).unwrap();
        let pm = crate::annotate::pixmap_from_bgra(&bgra, w, h).unwrap();
        let mut looks: Vec<(String, Style)> = presets()
            .iter()
            .enumerate()
            .map(|(i, p)| (format!("style{i}"), p.1))
            .collect();
        looks.push((
            "style_blur".into(),
            Style {
                back: Back::Blur,
                ..presets()[0].1
            },
        ));
        for (name, st) in looks {
            let doc = crate::annotate::Doc {
                style: Some(st),
                ..Default::default()
            };
            let (out, ow, oh) = crate::annotate::export(&pm, &doc);
            crate::storage::save_bgra(
                &out,
                ow,
                oh,
                &dir,
                std::path::Path::new(&name),
                crate::config::Format::Png,
                90,
            )
            .unwrap();
        }
    }
}
