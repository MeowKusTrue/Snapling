//! The studio picture: the frame, zoomed, in a rounded window on a background, with a vector
//! cursor and click ripples on top. Pixels are 4-byte, premultiplied-opaque, in the byte order
//! of the frame given: `bgr` says it is BGRA, so colours are written swapped.

use crate::studio::{Bg, Click, GRADIENTS, Look, Shape};
use crate::zoom::View;
use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Mask, Paint, Path,
    PathBuilder, Pixmap, PixmapMut, Point, Rect, SpreadMode, Stroke, Transform,
};

const RIPPLE: f64 = 0.5;
const ACCENT: [u8; 3] = [59, 130, 246];

#[derive(Debug, Clone, Copy)]
pub struct Pointer {
    pub x: f32,
    pub y: f32,
    pub shape: Shape,
}

pub struct Comp {
    w: u32,
    h: u32,
    /// Frame pixels per area pixel.
    k: (f32, f32),
    look: Look,
    /// Screen scale of the recording; multiplies the cursor and ripples.
    scale: f32,
    bgr: bool,
    /// The window of the picture in the output: x, y, width, height.
    inner: (f32, f32, f32, f32),
    radius: f32,
    /// Per output column: the two source columns and the weight of the second, 0..256.
    cols: Vec<(usize, usize, u32)>,
    base: Pixmap,
    out: Vec<u8>,
    mask: Option<Mask>,
    /// Arrow, hand, text bar; the hot spot is the origin.
    shapes: [Path; 3],
}

fn rrect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let k = 0.5523 * r;
    let mut b = PathBuilder::new();
    b.move_to(x + r, y);
    b.line_to(x + w - r, y);
    b.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    b.line_to(x + w, y + h - r);
    b.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    b.line_to(x + r, y + h);
    b.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    b.line_to(x, y + r);
    b.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    b.close();
    b.finish()
}

fn poly(pts: &[(f32, f32)]) -> Option<Path> {
    let mut b = PathBuilder::new();
    b.move_to(pts[0].0, pts[0].1);
    for p in &pts[1..] {
        b.line_to(p.0, p.1);
    }
    b.close();
    b.finish()
}

fn shapes() -> Option<[Path; 3]> {
    let arrow = poly(&[
        (0.0, 0.0),
        (0.0, 16.5),
        (4.0, 12.8),
        (6.6, 18.6),
        (9.0, 17.6),
        (6.4, 11.9),
        (11.5, 11.9),
    ])?;
    let hand = poly(&[
        (-1.6, 0.0),
        (1.6, 0.0),
        (1.6, 7.0),
        (3.5, 7.0),
        (3.5, 8.4),
        (5.4, 8.4),
        (5.4, 9.8),
        (7.2, 9.8),
        (7.2, 15.5),
        (4.8, 18.5),
        (-3.2, 18.5),
        (-4.2, 16.0),
        (-7.0, 11.0),
        (-5.8, 9.8),
        (-3.4, 12.3),
        (-1.6, 12.3),
    ])?;
    let mut b = PathBuilder::new();
    for (x0, y0, x1, y1) in [
        (-3.5, -8.5, 3.5, -8.5),
        (0.0, -8.5, 0.0, 8.5),
        (-3.5, 8.5, 3.5, 8.5),
    ] {
        b.move_to(x0, y0);
        b.line_to(x1, y1);
    }
    Some([arrow, hand, b.finish()?])
}

impl Comp {
    /// For frames of `w`×`h` that show an `area` (pixels of the screen); `None` when the size is
    /// not drawable.
    pub fn new(
        w: u32,
        h: u32,
        area: (f32, f32),
        scale: f32,
        look: &Look,
        bgr: bool,
    ) -> Option<Self> {
        let (fw, fh) = (w as f32, h as f32);
        let col = |c: [u8; 3], a: u8| {
            let [r, g, b] = if bgr { [c[2], c[1], c[0]] } else { c };
            Color::from_rgba8(r, g, b, a)
        };
        let mut base = Pixmap::new(w, h)?;
        let framed = look.bg != Bg::None;
        let s = if framed {
            1.0 - 2.0 * look.pad.clamp(0.0, 20.0) / 100.0
        } else {
            1.0
        };
        let (ix, iy) = (((fw - fw * s) / 2.0).round(), ((fh - fh * s) / 2.0).round());
        let (iw, ih) = (fw - 2.0 * ix, fh - 2.0 * iy);
        let radius = if framed {
            (look.radius * fh / 1080.0).clamp(0.0, iw.min(ih) / 2.0)
        } else {
            0.0
        };
        match look.bg {
            Bg::None => base.fill(Color::BLACK),
            Bg::Solid(c) => base.fill(col(c, 255)),
            Bg::Gradient(i) => {
                let (a, b) = GRADIENTS[i.min(GRADIENTS.len() - 1)];
                let paint = Paint {
                    shader: LinearGradient::new(
                        Point::from_xy(0.0, 0.0),
                        Point::from_xy(fw, fh),
                        vec![
                            GradientStop::new(0.0, col(a, 255)),
                            GradientStop::new(1.0, col(b, 255)),
                        ],
                        SpreadMode::Pad,
                        Transform::identity(),
                    )?,
                    ..Paint::default()
                };
                base.fill_rect(
                    Rect::from_xywh(0.0, 0.0, fw, fh)?,
                    &paint,
                    Transform::identity(),
                    None,
                );
            }
        }
        if framed && look.shadow {
            let mut paint = Paint::default();
            paint.set_color_rgba8(0, 0, 0, 7);
            for i in 0..14 {
                let e = i as f32 * fh * 0.0035;
                if let Some(p) = rrect(
                    ix - e,
                    iy - e + fh * 0.012,
                    iw + 2.0 * e,
                    ih + 2.0 * e,
                    radius + e,
                ) {
                    base.fill_path(&p, &paint, FillRule::Winding, Transform::identity(), None);
                }
            }
        }
        let mask = if framed {
            let mut m = Mask::new(w, h)?;
            m.fill_path(
                &rrect(ix, iy, iw, ih, radius)?,
                FillRule::Winding,
                true,
                Transform::identity(),
            );
            Some(m)
        } else {
            None
        };
        Some(Self {
            w,
            h,
            k: (fw / area.0.max(1.0), fh / area.1.max(1.0)),
            look: *look,
            scale,
            bgr,
            inner: (ix, iy, iw, ih),
            radius,
            cols: Vec::new(),
            out: Vec::new(),
            base,
            mask,
            shapes: shapes()?,
        })
    }

    /// The frame, scaled by `sx`,`sy` and moved by `tx`,`ty`, into the window: bilinear, rows
    /// on up to 4 threads, a plain copy at scale 1; the round corners are blended with the base.
    fn blit(&mut self, frame: &[u8], out: &mut [u8], tx: f32, ty: f32, sx: f32, sy: f32) {
        let (w, h) = (self.w as usize, self.h as usize);
        let stride = w * 4;
        let (ix, iy, iw, ih) = self.inner;
        let (x0, y0, x1, y1) = (
            ix as usize,
            iy as usize,
            (ix + iw) as usize,
            (iy + ih) as usize,
        );
        let shift = ((sx - 1.0).abs() < 1e-3 && (sy - 1.0).abs() < 1e-3)
            .then(|| (tx.round() as i64, ty.round() as i64))
            .filter(|&(dx, dy)| {
                x0 as i64 - dx >= 0
                    && x1 as i64 - dx <= w as i64
                    && y0 as i64 - dy >= 0
                    && y1 as i64 - dy <= h as i64
            });
        self.cols.clear();
        for x in x0..x1 {
            let f = ((x as f32 + 0.5 - tx) / sx - 0.5).clamp(0.0, (w - 1) as f32);
            let i = f as usize;
            self.cols
                .push((i, (i + 1).min(w - 1), ((f - i as f32) * 256.0) as u32));
        }
        let cols = &self.cols;
        let rows = (y1 - y0).div_ceil(4).max(1);
        let base = self.base.data();
        out[..y0 * stride].copy_from_slice(&base[..y0 * stride]);
        out[y1 * stride..].copy_from_slice(&base[y1 * stride..]);
        let data = &mut out[y0 * stride..y1 * stride];
        std::thread::scope(|scope| {
            for (k, chunk) in data.chunks_mut(rows * stride).enumerate() {
                scope.spawn(move || {
                    for (j, row) in chunk.chunks_exact_mut(stride).enumerate() {
                        let y = y0 + k * rows + j;
                        row.copy_from_slice(&base[y * stride..(y + 1) * stride]);
                        let row = &mut row[x0 * 4..x1 * 4];
                        if let Some((dx, dy)) = shift {
                            let s =
                                (y as i64 - dy) as usize * stride + (x0 as i64 - dx) as usize * 4;
                            row.copy_from_slice(&frame[s..s + row.len()]);
                            continue;
                        }
                        let fy = ((y as f32 + 0.5 - ty) / sy - 0.5).clamp(0.0, (h - 1) as f32);
                        let r0 = fy as usize;
                        let wy = ((fy - r0 as f32) * 256.0) as u32;
                        let r1 = (r0 + 1).min(h - 1);
                        let (a, b) = (&frame[r0 * stride..], &frame[r1 * stride..]);
                        for (px, &(i0, i1, wx)) in row.as_chunks_mut::<4>().0.iter_mut().zip(cols) {
                            for c in 0..3 {
                                let top = (u32::from(a[i0 * 4 + c]) * (256 - wx)
                                    + u32::from(a[i1 * 4 + c]) * wx)
                                    >> 8;
                                let bot = (u32::from(b[i0 * 4 + c]) * (256 - wx)
                                    + u32::from(b[i1 * 4 + c]) * wx)
                                    >> 8;
                                px[c] = ((top * (256 - wy) + bot * wy) >> 8) as u8;
                            }
                            px[3] = 255;
                        }
                    }
                });
            }
        });
        if let Some(m) = &self.mask {
            let r = self.radius.ceil() as usize + 1;
            for (cx, cy) in [
                (x0, y0),
                (x1 - r.min(x1 - x0), y0),
                (x0, y1 - r.min(y1 - y0)),
                (x1 - r.min(x1 - x0), y1 - r.min(y1 - y0)),
            ] {
                for y in cy..(cy + r).min(y1) {
                    for x in cx..(cx + r).min(x1) {
                        let cover = i32::from(m.data()[y * w + x]);
                        if cover < 255 {
                            let i = y * stride + x * 4;
                            for c in 0..3 {
                                let b = i32::from(base[i + c]);
                                out[i + c] = (b + (i32::from(out[i + c]) - b) * cover / 255) as u8;
                            }
                        }
                    }
                }
            }
        }
    }

    pub fn fits(&self, w: u32, h: u32) -> bool {
        (self.w, self.h) == (w, h)
    }

    /// `frame` (BGRA or RGBA as built for, `w`×`h`) showing `view` of the area at `t` seconds.
    /// `clicks` are the ripples to show, sorted by time. The picture is valid until the next call.
    pub fn draw(
        &mut self,
        frame: &[u8],
        view: View,
        t: f64,
        pointer: Option<Pointer>,
        clicks: &[Click],
    ) -> &[u8] {
        let mut out = std::mem::take(&mut self.out);
        self.draw_into(frame, view, t, pointer, clicks, &mut out);
        self.out = out;
        &self.out
    }

    /// [`Comp::draw`] into `out`, which is resized to the picture.
    pub fn draw_into(
        &mut self,
        frame: &[u8],
        view: View,
        t: f64,
        pointer: Option<Pointer>,
        clicks: &[Click],
        out: &mut Vec<u8>,
    ) {
        let n = self.w as usize * self.h as usize * 4;
        out.resize(n, 0);
        if frame.len() < n {
            out.copy_from_slice(self.base.data());
            return;
        }
        let ((kx, ky), (ix, iy, iw, ih)) = (self.k, self.inner);
        let (vx, vy) = (view.x * kx, view.y * ky);
        let (sx, sy) = (iw / (view.w * kx).max(1.0), ih / (view.h * ky).max(1.0));
        self.blit(frame, out, ix - vx * sx, iy - vy * sy, sx, sy);
        let to_out = |x: f32, y: f32| (ix + (x * kx - vx) * sx, iy + (y * ky - vy) * sy);
        let col = |c: [u8; 3], a: u8| {
            let [r, g, b] = if self.bgr { [c[2], c[1], c[0]] } else { c };
            Color::from_rgba8(r, g, b, a)
        };
        let Some(mut px) = PixmapMut::from_bytes(out, self.w, self.h) else {
            return;
        };
        let mask = self.mask.as_ref();
        let unit = sx * kx * self.scale;
        let first = clicks.partition_point(|c| f64::from(c.t) < t - RIPPLE);
        for c in &clicks[first..] {
            if f64::from(c.t) > t {
                break;
            }
            let p = (((t - f64::from(c.t)) / RIPPLE) as f32).clamp(0.0, 1.0);
            let e = 1.0 - (1.0 - p) * (1.0 - p);
            let (x, y) = to_out(c.x, c.y);
            let Some(ring) = PathBuilder::from_circle(x, y, (8.0 + 34.0 * e) * unit) else {
                continue;
            };
            let mut ink = Paint::default();
            ink.set_color(col(ACCENT, (45.0 * (1.0 - p)) as u8));
            px.fill_path(&ring, &ink, FillRule::Winding, Transform::identity(), mask);
            ink.set_color(col(ACCENT, (200.0 * (1.0 - p)) as u8));
            let stroke = Stroke {
                width: 3.0 * unit,
                ..Stroke::default()
            };
            px.stroke_path(&ring, &ink, &stroke, Transform::identity(), mask);
        }
        if let Some(p) = pointer
            && p.shape != Shape::Hidden
        {
            let (x, y) = to_out(p.x, p.y);
            let u = unit * self.look.cursor.clamp(1.0, 3.0);
            let (path, solid) = match p.shape {
                Shape::Hand => (&self.shapes[1], true),
                Shape::IBeam => (&self.shapes[2], false),
                _ => (&self.shapes[0], true),
            };
            let at = Transform::from_scale(u, u).post_translate(x, y);
            let lit = Transform::from_scale(u, u).post_translate(x + 1.2 * u, y + 1.8 * u);
            let line = |width| Stroke {
                width,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Stroke::default()
            };
            let mut ink = Paint::default();
            ink.set_color_rgba8(0, 0, 0, 40);
            px.stroke_path(path, &ink, &line(3.6), lit, mask);
            if solid {
                ink.set_color_rgba8(0, 0, 0, 60);
                px.fill_path(path, &ink, FillRule::Winding, lit, mask);
            }
            ink.set_color_rgba8(0, 0, 0, 255);
            px.stroke_path(path, &ink, &line(if solid { 2.4 } else { 3.6 }), at, mask);
            ink.set_color_rgba8(255, 255, 255, 255);
            if solid {
                px.fill_path(path, &ink, FillRule::Winding, at, mask);
            } else {
                px.stroke_path(path, &ink, &line(1.4), at, mask);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: u32 = 160;
    const H: u32 = 90;
    const AREA: (f32, f32) = (160.0, 90.0);
    const FULL: View = View {
        x: 0.0,
        y: 0.0,
        w: 160.0,
        h: 90.0,
    };

    fn solid(rgba: [u8; 4]) -> Vec<u8> {
        rgba.repeat((W * H) as usize)
    }

    fn px(img: &[u8], x: u32, y: u32) -> [u8; 4] {
        let i = ((y * W + x) * 4) as usize;
        [img[i], img[i + 1], img[i + 2], img[i + 3]]
    }

    fn near(a: u8, b: u8) -> bool {
        a.abs_diff(b) <= 4
    }

    #[test]
    fn picture_sits_in_the_padding_on_the_gradient() {
        let look = Look {
            pad: 10.0,
            ..Look::default()
        };
        let mut c = Comp::new(W, H, AREA, 1.0, &look, false).unwrap();
        let out = c.draw(&solid([255, 0, 0, 255]), FULL, 0.0, None, &[]);
        assert_eq!(px(out, 80, 45), [255, 0, 0, 255]);
        let corner = px(out, 0, 0);
        assert!(near(corner[0], 79) && near(corner[1], 70) && near(corner[2], 229));
        assert_eq!(corner[3], 255);
    }

    #[test]
    fn bgr_swaps_background_colours() {
        let look = Look {
            pad: 10.0,
            ..Look::default()
        };
        let mut c = Comp::new(W, H, AREA, 1.0, &look, true).unwrap();
        let out = c.draw(&solid([0, 0, 255, 255]), FULL, 0.0, None, &[]);
        assert_eq!(px(out, 80, 45), [0, 0, 255, 255]);
        let corner = px(out, 0, 0);
        assert!(near(corner[0], 229) && near(corner[2], 79));
    }

    #[test]
    fn no_background_passes_the_frame_through() {
        let look = Look {
            bg: Bg::None,
            ..Look::default()
        };
        let mut c = Comp::new(W, H, AREA, 1.0, &look, false).unwrap();
        let mut f = solid([10, 20, 30, 255]);
        f[0..4].copy_from_slice(&[200, 100, 50, 255]);
        let out = c.draw(&f, FULL, 0.0, None, &[]);
        assert_eq!(px(out, 0, 0), [200, 100, 50, 255]);
        assert_eq!(px(out, 5, 5), [10, 20, 30, 255]);
    }

    #[test]
    fn zoom_shows_the_viewed_part() {
        let look = Look {
            bg: Bg::None,
            ..Look::default()
        };
        let mut c = Comp::new(W, H, AREA, 1.0, &look, false).unwrap();
        let mut f = solid([0, 0, 255, 255]);
        for y in 0..H {
            for x in 0..W / 2 {
                let i = ((y * W + x) * 4) as usize;
                f[i..i + 4].copy_from_slice(&[255, 0, 0, 255]);
            }
        }
        let left = View {
            x: 0.0,
            y: 0.0,
            w: 80.0,
            h: 45.0,
        };
        let out = c.draw(&f, left, 0.0, None, &[]);
        assert_eq!(px(out, 150, 80), [255, 0, 0, 255]);
    }

    #[test]
    fn cursor_is_white_with_an_outline_and_ripple_is_drawn() {
        let look = Look {
            bg: Bg::None,
            cursor: 3.0,
            ..Look::default()
        };
        let mut c = Comp::new(W, H, AREA, 1.0, &look, false).unwrap();
        let f = solid([0, 0, 255, 255]);
        let at = Pointer {
            x: 40.0,
            y: 10.0,
            shape: Shape::Arrow,
        };
        let out = c.draw(&f, FULL, 0.0, Some(at), &[]);
        let inside = px(out, 46, 34);
        assert!(
            inside[0] > 240 && inside[1] > 240 && inside[2] > 240,
            "{inside:?}"
        );
        let click = Click {
            t: 1.0,
            x: 100.0,
            y: 45.0,
        };
        let plain = c.draw(&f, FULL, 1.0, None, &[]).to_vec();
        let ring = c.draw(&f, FULL, 1.1, None, &[click]).to_vec();
        assert_ne!(plain, ring);
        let none = c.draw(&f, FULL, 2.0, None, &[click]).to_vec();
        assert_eq!(plain, none);
        let hidden = Pointer {
            shape: Shape::Hidden,
            ..at
        };
        assert_eq!(c.draw(&f, FULL, 0.0, Some(hidden), &[]), &plain[..]);
    }
}
