//! Backgrounds of the studio picture. Live ones are functions of the time with a seamless loop.
//! Only the part around the picture is drawn.

use crate::look::Bg;
use crate::studio_comp::{Canvas, Scaler};
use std::f32::consts::TAU;
use tiny_skia::{FillRule, Mask, PathBuilder, Pixmap, Rect, Stroke, Transform};

/// How much finer the patterns are than in a 184×112 picture.
const FINE: f32 = 2.0;
const GRAPHITE: [u8; 3] = Bg::SOLID[0];
/// Seconds the strings shake after a click.
pub(crate) const SHAKE: f32 = 1.2;

type Px = [u8; 4];

/// The bytes of an opaque colour in the order of the picture.
pub(crate) fn tone([r, g, b]: [u8; 3], bgr: bool) -> Px {
    if bgr { [b, g, r, 255] } else { [r, g, b, 255] }
}

/// `k` of 256 parts of `b` over `a`, opaque.
#[inline(always)]
pub(crate) fn mix(a: Px, b: Px, k: u32) -> Px {
    let (a, b) = (u32::from_le_bytes(a), u32::from_le_bytes(b));
    let (i, m) = (256 - k, 0x00FF_00FF);
    let rb = (((a & m) * i + (b & m) * k) >> 8) & m;
    let g = (((a >> 8) & 0xFF) * i + ((b >> 8) & 0xFF) * k) & 0xFF00;
    (rb | g | 0xFF00_0000).to_le_bytes()
}

/// `k` of 256 parts of the brightness, opaque.
#[inline(always)]
pub(crate) fn dim(p: Px, k: u32) -> Px {
    let (p, m) = (u32::from_le_bytes(p), 0x00FF_00FF);
    let rb = (((p & m) * k) >> 8) & m;
    let g = (((p >> 8) & 0xFF) * k) & 0xFF00;
    (rb | g | 0xFF00_0000).to_le_bytes()
}

fn parts(k: f32) -> u32 {
    (k.clamp(0.0, 1.0) * 256.0) as u32
}

/// The picture inside the output; only its round corners let the background through.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Hole {
    pub x0: usize,
    pub y0: usize,
    pub x1: usize,
    pub y1: usize,
    /// Side of the corner squares.
    pub r: usize,
}

impl Hole {
    /// The visible columns of row `y`.
    fn spans(&self, y: usize, w: usize) -> [(usize, usize); 2] {
        if y < self.y0 || y >= self.y1 {
            return [(0, w), (w, w)];
        }
        let corner = y < self.y0 + self.r || y + self.r >= self.y1;
        let r = if corner { self.r } else { 0 };
        let (a, b) = (self.x0 + r, self.x1 - r);
        if a < b {
            [(0, a), (b, w)]
        } else {
            [(0, w), (w, w)]
        }
    }

    fn hides(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> bool {
        let r = self.r as f32;
        x0 >= self.x0 as f32 + r
            && x1 <= self.x1 as f32 - r
            && y0 >= self.y0 as f32 + r
            && y1 <= self.y1 as f32 - r
    }
}

enum Kind {
    Still(Vec<Px>),
    /// Coverage of the lines on a sheet larger than the output by the way it travels.
    Relief {
        map: Mask,
        travel: (f32, f32),
        lut: Vec<Px>,
    },
    /// Colour by the place across a stripe.
    Blinds(Vec<Px>),
    Dots,
    Strings {
        sin: Vec<f32>,
        cos: Vec<f32>,
        calm: Vec<f32>,
        hit: Vec<f32>,
    },
    Water {
        lut: Vec<Px>,
        a: Vec<f32>,
    },
    Blur {
        a: Vec<[f32; 4]>,
        b: Vec<[f32; 4]>,
    },
}

pub(crate) struct Backdrop {
    w: usize,
    h: usize,
    bgr: bool,
    alive: bool,
    hole: Hole,
    /// Corner radius of the hole and whether it casts a shadow.
    rim: (f32, bool),
    /// Output pixels per pattern unit.
    u: f32,
    kind: Kind,
    /// Darkness of the shadow, empty without one, and the first and last row it reaches.
    shade: Vec<u8>,
    reach: (usize, usize),
    scaler: Scaler,
    low: Vec<Px>,
}

/// 0..1..0 over `period` seconds, slow at both ends.
fn sway(t: f64, period: f64) -> f32 {
    let p = (t.rem_euclid(period) / period) as f32;
    0.5 - 0.5 * (p * TAU).cos()
}

/// Length of the loop, seconds.
#[cfg(test)]
pub(crate) fn period(bg: &Bg) -> f64 {
    match bg {
        Bg::Relief => 16.0,
        Bg::Blinds => 14.0,
        Bg::Dots => 4.0,
        Bg::Strings => 30.0,
        Bg::Water => 18.0,
        _ => 12.0,
    }
}

impl Backdrop {
    pub fn new(
        bg: &Bg,
        alive: bool,
        (w, h): (usize, usize),
        hole: Hole,
        radius: f32,
        shadow: bool,
        bgr: bool,
    ) -> Option<Self> {
        let u = ((w * h) as f32).sqrt() / ((184.0f32 * 112.0).sqrt() * FINE);
        let lut = |a: [u8; 3], b: [u8; 3], k: f32| -> Vec<Px> {
            (0..256)
                .map(|i| mix(tone(a, bgr), tone(b, bgr), parts(k * i as f32 / 255.0)))
                .collect()
        };
        let kind = match bg {
            Bg::Relief => {
                let travel = (14.0 * u, 6.0 * u);
                Kind::Relief {
                    map: contours(w, h, u, travel)?,
                    travel,
                    lut: lut([0x22, 0x30, 0x2B], [0xD9, 0xC7, 0xA3], 0.38),
                }
            }
            Bg::Blinds => {
                let edge = (0.3 * u).max(1.0);
                let (lit, dark) = (tone([0xC9, 0xB7, 0x9C], bgr), tone([0x4A, 0x3E, 0x31], bgr));
                Kind::Blinds(
                    (0..1024)
                        .map(|i| {
                            let p = (i as f32 + 0.5) / 1024.0;
                            let d = if p < 0.5 {
                                p.min(0.5 - p)
                            } else {
                                -(p - 0.5).min(1.0 - p)
                            };
                            let k = (d * 11.0 * u / edge + 0.5).clamp(0.0, 1.0);
                            mix(lit, dark, parts(k * 0.34))
                        })
                        .collect(),
                )
            }
            Bg::Dots => Kind::Dots,
            Bg::Strings => {
                let vw = w as f32 / u;
                let x = |i: usize| (i as f32 + 0.5) / u;
                let col =
                    |f: &dyn Fn(f32) -> f32| -> Vec<f32> { (0..w).map(|i| f(x(i))).collect() };
                Kind::Strings {
                    sin: col(&|x| (x * 0.16).sin()),
                    cos: col(&|x| (x * 0.16).cos()),
                    calm: col(&|x| {
                        let d = (x - vw / 2.0) / (34.0 * vw / 184.0);
                        (-d * d).exp()
                    }),
                    hit: vec![0.0; w],
                }
            }
            Bg::Water => Kind::Water {
                lut: lut([0x1E, 0x5E, 0x68], [0xE1, 0xF7, 0xF5], 0.6),
                a: Vec::new(),
            },
            Bg::Blur => Kind::Blur {
                a: Vec::new(),
                b: Vec::new(),
            },
            _ => Kind::Still(still(bg, w, h, u, bgr)?),
        };
        let mut me = Self {
            w,
            h,
            bgr,
            alive,
            hole,
            rim: (radius, shadow),
            u,
            kind,
            shade: Vec::new(),
            reach: (0, 0),
            scaler: Scaler::default(),
            low: Vec::new(),
        };
        me.cast_shadow();
        Some(me)
    }

    /// For another window over the same background.
    pub fn reshape(&mut self, alive: bool, hole: Hole, radius: f32, shadow: bool) {
        self.alive = alive;
        if (self.hole, self.rim) != (hole, (radius, shadow)) {
            (self.hole, self.rim) = (hole, (radius, shadow));
            self.cast_shadow();
        }
    }

    fn cast_shadow(&mut self) {
        self.shade.clear();
        let (radius, shadow) = self.rim;
        if !shadow {
            return;
        }
        let short = self.w.min(self.h) as f32;
        let (soft, drop) = (0.075 * short, 0.018 * short);
        let o = self.hole;
        let half = ((o.x1 - o.x0) as f32 / 2.0, (o.y1 - o.y0) as f32 / 2.0);
        let mid = (o.x0 as f32 + half.0, o.y0 as f32 + half.1 + drop);
        self.reach = (
            (o.y0 as f32 + drop - soft).max(0.0) as usize,
            ((o.y1 as f32 + drop + soft).ceil() as usize).min(self.h),
        );
        self.shade.resize(self.w * self.h, 0);
        for y in self.reach.0..self.reach.1 {
            let qy = (y as f32 + 0.5 - mid.1).abs() - half.1 + radius;
            for (a, b) in o.spans(y, self.w) {
                for x in a..b {
                    let qx = (x as f32 + 0.5 - mid.0).abs() - half.0 + radius;
                    let (ox, oy) = (qx.max(0.0), qy.max(0.0));
                    let d = (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - radius;
                    let k = (1.0 - d / soft).clamp(0.0, 1.0);
                    self.shade[y * self.w + x] = (0.42 * k * k * 255.0) as u8;
                }
            }
        }
    }

    /// `pulses` are the clicks: column of the output and seconds since.
    pub fn draw(
        &mut self,
        frame: &[Px],
        src: (usize, usize),
        t: f64,
        pulses: &[(f32, f32)],
        out: &mut [Px],
    ) {
        let (t, pulses) = if self.alive {
            (t, pulses)
        } else {
            (0.0, &[][..])
        };
        match &self.kind {
            Kind::Still(base) => {
                let w = self.w;
                self.rows(out, |y, a, row| {
                    row.copy_from_slice(&base[y * w + a..][..row.len()]);
                });
            }
            Kind::Relief { map, travel, lut } => {
                let k = sway(t, 16.0);
                let (fx, fy) = (travel.0 * k, travel.1 * (1.0 - k));
                let (ix, iy) = (fx as usize, fy as usize);
                let (wx, wy) = ((fx.fract() * 16.0) as u32, (fy.fract() * 16.0) as u32);
                let weight = [
                    (16 - wx) * (16 - wy),
                    wx * (16 - wy),
                    (16 - wx) * wy,
                    wx * wy,
                ];
                let (stride, map) = (map.width() as usize, map.data());
                self.rows(out, |y, a, row| {
                    let i = (y + iy) * stride + ix + a;
                    let (top, low) = (&map[i..][..row.len() + 1], &map[i + stride..]);
                    let low = &low[..row.len() + 1];
                    for ((o, p), q) in row.iter_mut().zip(top.windows(2)).zip(low.windows(2)) {
                        let v = u32::from(p[0]) * weight[0]
                            + u32::from(p[1]) * weight[1]
                            + u32::from(q[0]) * weight[2]
                            + u32::from(q[1]) * weight[3];
                        *o = lut[(v >> 8) as usize & 255];
                    }
                });
            }
            Kind::Blinds(lut) => self.blinds(lut, t, out),
            Kind::Dots => self.dots(t, out),
            Kind::Strings { .. } => self.strings(t, pulses, out),
            Kind::Water { .. } => {
                self.water(t);
                let q = self.step();
                let (lw, lh) = self.low_size(q);
                let to = (0, 0, self.w, self.h);
                self.scaler.set(to, (0.0, 0.0), (q, q), (lw, lh));
                self.spread(out);
            }
            Kind::Blur { .. } => {
                let (lw, lh, c) = self.blur(frame, src);
                let (w, h) = (self.w as f32, self.h as f32);
                let k = if self.alive { sway(t, 12.0) } else { 0.0 };
                let s = c * (1.06 + 0.06 * k);
                let at = (
                    (w - lw as f32 * s) / 2.0 + 0.04 * k * w,
                    (h - lh as f32 * s) / 2.0 - 0.04 * k * h,
                );
                let to = (0, 0, self.w, self.h);
                self.scaler.set(to, at, (s, s), (lw, lh));
                self.spread(out);
            }
        }
        if !self.shade.is_empty() {
            for y in self.reach.0..self.reach.1 {
                for (a, b) in self.hole.spans(y, self.w) {
                    let i = y * self.w;
                    for (p, &k) in out[i + a..i + b].iter_mut().zip(&self.shade[i + a..i + b]) {
                        *p = dim(*p, 256 - u32::from(k));
                    }
                }
            }
        }
    }

    /// Every visible stretch: its row, first column and pixels.
    fn rows(&self, out: &mut [Px], mut f: impl FnMut(usize, usize, &mut [Px])) {
        for (y, row) in out.chunks_exact_mut(self.w).enumerate() {
            for (a, b) in self.hole.spans(y, self.w) {
                if a < b {
                    f(y, a, &mut row[a..b]);
                }
            }
        }
    }

    /// The low picture, scaled up as set in the scaler.
    fn spread(&mut self, out: &mut [Px]) {
        for (y, row) in out.chunks_exact_mut(self.w).enumerate() {
            for (a, b) in self.hole.spans(y, self.w) {
                if a < b {
                    let row = row[a..b].as_flattened_mut();
                    self.scaler.row(&self.low, y, a, row);
                }
            }
        }
    }

    fn blinds(&self, lut: &[Px], t: f64, out: &mut [Px]) {
        let u = self.u;
        let (sin, cos) = (-16.0 + 5.0 * sway(t, 14.0)).to_radians().sin_cos();
        let mid = (self.w as f32 / 2.0, self.h as f32 / 2.0);
        let turn = 4_294_967_296.0f64;
        let across =
            |x: f32, y: f32| f64::from(cos * (y - mid.1) - sin * (x - mid.0)) / f64::from(11.0 * u);
        let step = (-f64::from(sin) / f64::from(11.0 * u) * turn) as i64 as u32;
        let dark = tone([0x4A, 0x3E, 0x31], self.bgr);
        let edge = (0.3 * u).max(1.0);
        self.rows(out, |y, a, row| {
            let y = y as f32 + 0.5;
            let mut at = (across(a as f32 + 0.5, y).rem_euclid(1.0) * turn) as u32;
            for p in row.iter_mut() {
                *p = lut[(at >> 22) as usize];
                at = at.wrapping_add(step);
            }
            let bar = mid.0 - (0.5 * u + sin * (y - mid.1)) / cos - a as f32;
            let half = 3.5 * u / cos;
            let from = ((bar - half - edge).max(0.0) as usize).min(row.len());
            let to = ((bar + half + edge).max(0.0) as usize).min(row.len());
            for (x, p) in row[from..to].iter_mut().enumerate() {
                let d = half - ((from + x) as f32 + 0.5 - bar).abs();
                *p = mix(*p, dark, parts((d / edge + 0.5).clamp(0.0, 1.0) * 0.34));
            }
        });
    }

    fn dots(&self, t: f64, out: &mut [Px]) {
        let u = self.u;
        let paper = tone([0x15, 0x18, 0x1C], self.bgr);
        let ink = mix(paper, tone([0xE8, 0xE4, 0xDA], self.bgr), parts(0.75));
        self.rows(out, |_, _, row| row.fill(paper));
        let (nx, ny) = (
            (self.w as f32 / u / 14.0) as usize + 1,
            (self.h as f32 / u / 14.0) as usize + 1,
        );
        for gy in 0..ny {
            for gx in 0..nx {
                let (cx, cy) = ((8.0 + gx as f32 * 14.0) * u, (8.0 + gy as f32 * 14.0) * u);
                let most = 3.4 * u + 1.0;
                if self.hole.hides(cx - most, cy - most, cx + most, cy + most) {
                    continue;
                }
                let late = (gx as f64 + gy as f64 * 0.7) * 0.28;
                let r = (1.0 + 2.4 * sway(t + late, 4.0)) * u;
                let (x0, x1) = (
                    (cx - r - 1.0).max(0.0) as usize,
                    ((cx + r + 2.0) as usize).min(self.w),
                );
                for y in (cy - r - 1.0).max(0.0) as usize..((cy + r + 2.0) as usize).min(self.h) {
                    let dy = y as f32 + 0.5 - cy;
                    for x in x0..x1 {
                        let dx = x as f32 + 0.5 - cx;
                        let k = r + 0.5 - (dx * dx + dy * dy).sqrt();
                        if k > 0.0 {
                            let p = &mut out[y * self.w + x];
                            *p = mix(*p, ink, parts(k));
                        }
                    }
                }
            }
        }
    }

    fn strings(&mut self, t: f64, pulses: &[(f32, f32)], out: &mut [Px]) {
        let (u, w, h) = (self.u, self.w, self.h);
        let ink = tone([0x2B, 0x2A, 0x28], self.bgr);
        let paper = tone([0xED, 0xE8, 0xDE], self.bgr);
        self.rows(out, |_, _, row| row.fill(paper));
        let hole = self.hole;
        let Kind::Strings {
            sin,
            cos,
            calm,
            hit,
        } = &mut self.kind
        else {
            return;
        };
        hit.fill(0.0);
        for &(cx, dt) in pulses {
            if !(0.0..SHAKE).contains(&dt) {
                continue;
            }
            let fade = 1.0 - dt / SHAKE;
            let k = 1.4 * fade * fade * (dt * 4.5 * TAU).sin();
            for (x, v) in hit.iter_mut().enumerate() {
                let d = (x as f32 + 0.5 - cx) / (26.0 * u);
                *v += k * (-d * d).exp();
            }
        }
        for i in 0..(h as f32 / u / 7.4) as usize + 2 {
            let swing = 1.0 - 2.0 * sway(t, [5.0, 6.0, 7.5, 10.0][i % 4]);
            let (ps, pc) = (i as f32 * 0.7).sin_cos();
            let base = (6.0 + 7.4 * i as f32) * u;
            let at = |x: usize| {
                let wave = sin[x] * pc + cos[x] * ps;
                base + 7.0 * u * wave * (swing * calm[x] + hit[x])
            };
            let mut before = at(0);
            for x in 0..w {
                let yc = at(x);
                let slope = yc - before;
                before = yc;
                let half = 0.5 * u * (1.0 + slope * slope).sqrt();
                let (y0, y1) = (yc - half - 1.0, yc + half + 1.0);
                if hole.hides(x as f32, y0, x as f32 + 1.0, y1) {
                    continue;
                }
                let most = (2.0 * half).min(1.0);
                for y in y0.max(0.0) as usize..((y1 + 1.0).max(0.0) as usize).min(h) {
                    let k = half + 0.5 - (y as f32 + 0.5 - yc).abs();
                    if k > 0.0 {
                        let p = &mut out[y * w + x];
                        *p = mix(*p, ink, parts(k.min(most)));
                    }
                }
            }
        }
    }

    /// Output pixels per pixel of the low picture of the water.
    fn step(&self) -> f32 {
        (0.6 * self.u).clamp(1.0, 6.0)
    }

    fn low_size(&self, q: f32) -> (usize, usize) {
        let n = |v: usize| (v as f32 / q).ceil() as usize + 1;
        (n(self.w), n(self.h))
    }

    fn water(&mut self, t: f64) {
        let q = self.step();
        let (lw, lh) = self.low_size(q);
        let Kind::Water { lut, a } = &mut self.kind else {
            return;
        };
        self.low.resize(lw * lh, [0; 4]);
        let z = (t.rem_euclid(18.0) / 18.0 * 5.0) as f32 + 0.5;
        let (k, o) = (q / self.u, self.hole);
        for y in 0..lh {
            let near = |d: f32| ((y as f32 + d) * q).max(0.0);
            let side = near(-1.0) >= (o.y0 + o.r) as f32 && near(2.0) <= (o.y1 - o.r) as f32;
            let (l, r) = (
                ((o.x0 as f32 / q) as usize + 2).min(lw),
                ((o.x1 as f32 / q) as usize).saturating_sub(2),
            );
            let spans = if side && l < r {
                [(0, l), (r, lw)]
            } else {
                [(0, lw), (lw, lw)]
            };
            for (from, to) in spans {
                if from >= to {
                    continue;
                }
                a.clear();
                a.resize(to - from, 0.0);
                let (px, py) = ((from as f32 + 0.5) * k, (y as f32 + 0.5) * k);
                noise(a, (px * 0.018, k * 0.018), py * 0.03, (z, 5), 1.0, f32::abs);
                noise(
                    a,
                    (px * 0.036, k * 0.036),
                    py * 0.06,
                    (z * 2.0, 10),
                    0.5,
                    f32::abs,
                );
                for (p, &v) in self.low[y * lw + from..].iter_mut().zip(&*a) {
                    *p = lut[((1.0 - 4.5 * v).max(0.0) * 255.0) as usize];
                }
            }
        }
    }

    /// The frame as a small blurred picture; returns its size and the scale back to the output.
    fn blur(&mut self, frame: &[Px], src: (usize, usize)) -> (usize, usize, f32) {
        const TAPS: usize = 4;
        let (w, h) = (self.w as f32, self.h as f32);
        let c = (w * h / 14400.0).sqrt().max(1.0);
        let (lw, lh) = ((w / c).ceil() as usize, (h / c).ceil() as usize);
        let Kind::Blur { a, b } = &mut self.kind else {
            return (lw, lh, c);
        };
        a.resize(lw * lh, [0.0; 4]);
        b.resize(lw * lh, [0.0; 4]);
        let (sw, sh) = (src.0 as f32, src.1 as f32);
        let cover = (lw as f32 / sw).max(lh as f32 / sh);
        let place = |i: usize, sub: usize, low: usize, s: f32| {
            let p = i as f32 + (sub as f32 + 0.5) / TAPS as f32 - low as f32 / 2.0;
            ((p / cover + s / 2.0).max(0.0) as usize).min(s as usize - 1)
        };
        for (y, row) in a.chunks_exact_mut(lw).enumerate() {
            row.fill([0.0; 4]);
            for sy in 0..TAPS {
                let line = &frame[place(y, sy, lh, sh) * src.0..][..src.0];
                for (x, o) in row.iter_mut().enumerate() {
                    for sx in 0..TAPS {
                        let p = line[place(x, sx, lw, sw)];
                        for (o, p) in o.iter_mut().zip(p) {
                            *o += f32::from(p);
                        }
                    }
                }
            }
        }
        let r = lw.max(lh) / 30 + 1;
        for _ in 0..3 {
            box_blur(a, b, lw, lh, r);
            box_blur(b, a, lh, lw, r);
        }
        self.low.clear();
        self.low.extend(a.iter().map(|p| {
            let p = p.map(|v| v / (TAPS * TAPS) as f32);
            let (r, b) = if self.bgr { (p[2], p[0]) } else { (p[0], p[2]) };
            let grey = 0.3 * r + 0.59 * p[1] + 0.11 * b;
            let c = |v: f32| ((grey + (v - grey) * 1.3) * 0.82 + 0.5).clamp(0.0, 255.0) as u8;
            [c(p[0]), c(p[1]), c(p[2]), 255]
        }));
        (lw, lh, c)
    }
}

/// Average over `2r + 1` pixels along the rows of `a`, written to `b` turned on its side.
fn box_blur(a: &[[f32; 4]], b: &mut [[f32; 4]], w: usize, h: usize, r: usize) {
    let k = 1.0 / (2 * r + 1) as f32;
    for (y, row) in a.chunks_exact(w).enumerate() {
        let at = |i: isize| row[i.clamp(0, w as isize - 1) as usize];
        let mut sum = [0.0f32; 4];
        for i in -(r as isize)..=r as isize {
            for (s, v) in sum.iter_mut().zip(at(i)) {
                *s += v;
            }
        }
        for x in 0..w {
            b[x * h + y] = sum.map(|v| v * k);
            let (new, old) = (at(x as isize + r as isize + 1), at(x as isize - r as isize));
            for ((s, n), o) in sum.iter_mut().zip(new).zip(old) {
                *s += n - o;
            }
        }
    }
}

fn hash(x: i32, y: i32, z: i32) -> u32 {
    let h = (x as u32).wrapping_mul(0x9E37_79B1)
        ^ (y as u32).wrapping_mul(0x85EB_CA77)
        ^ (z as u32).wrapping_mul(0xC2B2_AE3D);
    let h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    let h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
    h ^ (h >> 15)
}

/// Adds `gain` times gradient noise passed through `f` to a row of pixels that starts at `x.0`
/// and advances by `x.1`; it repeats every `z.1` along z. The lattice is blended in y and z once
/// per cell, so a pixel costs a few operations.
fn noise(out: &mut [f32], x: (f32, f32), y: f32, z: (f32, i32), gain: f32, f: impl Fn(f32) -> f32) {
    const G: [(f32, f32, f32); 12] = [
        (1.0, 1.0, 0.0),
        (-1.0, 1.0, 0.0),
        (1.0, -1.0, 0.0),
        (-1.0, -1.0, 0.0),
        (1.0, 0.0, 1.0),
        (-1.0, 0.0, 1.0),
        (1.0, 0.0, -1.0),
        (-1.0, 0.0, -1.0),
        (0.0, 1.0, 1.0),
        (0.0, -1.0, 1.0),
        (0.0, 1.0, -1.0),
        (0.0, -1.0, -1.0),
    ];
    let fade = |t: f32| t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
    let (iy, iz) = (y.floor(), z.0.floor());
    let (fy, fz) = (y - iy, z.0 - iz);
    let (ky, kz) = (fade(fy), fade(fz));
    let corner = |ix: i32| {
        let mut c = (0.0, 0.0);
        for j in 0..2 {
            for k in 0..2 {
                let w = [1.0 - ky, ky][j] * [1.0 - kz, kz][k];
                let turn = (iz as i32 + k as i32).rem_euclid(z.1) + z.1 * 16;
                let g = G[(hash(ix, iy as i32 + j as i32, turn) % 12) as usize];
                c.0 += w * g.0;
                c.1 += w * (g.1 * (fy - j as f32) + g.2 * (fz - k as f32));
            }
        }
        c
    };
    let mut cell = x.0.floor() as i32;
    let (mut a, mut b) = (corner(cell), corner(cell + 1));
    for (i, o) in out.iter_mut().enumerate() {
        let at = x.0 + i as f32 * x.1;
        while at >= (cell + 1) as f32 {
            cell += 1;
            (a, b) = (b, corner(cell + 1));
        }
        let fx = at - cell as f32;
        let (p, q) = (a.0 * fx + a.1, b.0 * (fx - 1.0) + b.1);
        *o += gain * f(p + (q - p) * fade(fx));
    }
}

/// Two hills of height lines.
fn contours(w: usize, h: usize, u: f32, travel: (f32, f32)) -> Option<Mask> {
    let (vw, vh) = (w as f32 / u, h as f32 / u);
    let mut lines = PathBuilder::new();
    let grow = (vw / 184.0).max(vh / 112.0);
    const N: usize = 96;
    for (k, (cx, cy)) in [(52.0 / 184.0, 40.0 / 112.0), (150.0 / 184.0, 84.0 / 112.0)]
        .into_iter()
        .enumerate()
    {
        for i in 1..=(10.0 * grow).ceil() as usize {
            let i = i as f32;
            let at = |n: usize| {
                let t = (n % N) as f32 / N as f32 * TAU;
                let q = i
                    * 8.5
                    * (1.0
                        + 0.16 * (3.0 * t + k as f32 + i * 0.16).sin()
                        + 0.09 * (5.0 * t + i * 0.3).sin());
                (
                    (cx * vw + q * 1.25 * t.cos()) * u,
                    (cy * vh + q * t.sin()) * u + travel.1,
                )
            };
            let mid = |n: usize| {
                let (a, b) = (at(n), at(n + 1));
                ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0)
            };
            let from = mid(0);
            lines.move_to(from.0, from.1);
            for n in 1..=N {
                let (c, to) = (at(n), mid(n));
                lines.quad_to(c.0, c.1, to.0, to.1);
            }
            lines.close();
        }
    }
    let mut mask = Mask::new(
        (w + travel.0.ceil() as usize + 2) as u32,
        (h + travel.1.ceil() as usize + 2) as u32,
    )?;
    let pen = Stroke {
        width: 0.9 * u,
        ..Stroke::default()
    };
    if let Some(p) = lines.finish().and_then(|p| p.stroke(&pen, 1.0)) {
        mask.fill_path(&p, FillRule::Winding, true, Transform::identity());
    }
    Some(mask)
}

/// A picture covering `w`×`h`.
fn picture(path: &str, w: usize, h: usize, bgr: bool) -> Option<Vec<Px>> {
    let file = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?;
    let img = crate::mem::soft(|| file.decode()).ok()?.into_rgb8();
    let (iw, ih) = (img.width() as usize, img.height() as usize);
    if iw == 0 || ih == 0 {
        return None;
    }
    let src: Vec<Px> = img.pixels().map(|p| tone(p.0, bgr)).collect();
    let mut out = vec![[0; 4]; w * h];
    Scaler::default().cover(&src, (iw, ih), (0, 0, w, h), w, &mut out);
    Some(out)
}

fn still(bg: &Bg, w: usize, h: usize, u: f32, bgr: bool) -> Option<Vec<Px>> {
    let flat = |c| vec![tone(c, bgr); w * h];
    let (vw, vh) = (w as f32 / u, h as f32 / u);
    let base = match bg {
        Bg::None => return Some(flat([0; 3])),
        Bg::Solid(c) => return Some(flat(*c)),
        Bg::Image(path) => {
            return Some(picture(path, w, h, bgr).unwrap_or_else(|| flat(GRAPHITE)));
        }
        Bg::Paper => return Some(paper(w, h, bgr)),
        Bg::Canyon => {
            let bands = [
                [0xF2, 0xC4, 0x8D],
                [0xE0, 0x8E, 0x5B],
                [0x8C, 0x4A, 0x3C],
                [0x3A, 0x2A, 0x34],
            ];
            let mut v = Vec::with_capacity(w * h);
            for y in 0..h {
                let p = (y as f32 + 0.5) / h as f32;
                let band = [0.38, 0.58, 0.76].iter().filter(|&&s| p >= s).count();
                v.resize((y + 1) * w, tone(bands[band], bgr));
            }
            return Some(v);
        }
        Bg::Blueprint => [0x1F, 0x3A, 0x5F],
        Bg::Halftone => [0xD9, 0x48, 0x2B],
        _ => [0xEF, 0xE9, 0xDD],
    };
    let mut map = Pixmap::new(w as u32, h as u32)?;
    let mut px = map.as_mut();
    let mut cv = Canvas {
        px: &mut px,
        mask: None,
        bgr,
    };
    let (fw, fh) = (w as f32, h as f32);
    let id = Transform::identity();
    let all = Rect::from_xywh(0.0, 0.0, fw, fh)?;
    cv.fill(&PathBuilder::from_rect(all), base, 1.0, id);
    match bg {
        Bg::Blueprint => {
            let line = (0.8 * u).round().max(1.0);
            let mut grid = |x: f32, y: f32, w: f32, h: f32| {
                if let Some(r) = Rect::from_xywh(x, y, w, h) {
                    cv.fill(&PathBuilder::from_rect(r), [255; 3], 0.17, id);
                }
            };
            for i in 0..=(vw / 14.0) as usize {
                grid((i as f32 * 14.0 * u).round(), 0.0, line, fh);
            }
            for i in 0..=(vh / 14.0) as usize {
                grid(0.0, (i as f32 * 14.0 * u).round(), fw, line);
            }
        }
        Bg::Halftone => {
            let mut dots = PathBuilder::new();
            for y in 0..=(vh / 9.0) as usize + 1 {
                for x in 0..=(vw / 9.0) as usize + 1 {
                    let (x, y) = (x as f32 * 9.0, y as f32 * 9.0);
                    let r = (4.6 - 2.66 * x / vw - 2.1 * y / vh).max(0.3);
                    dots.push_circle(x * u, y * u, r * u);
                }
            }
            cv.fill(&dots.finish()?, [0xF3, 0xE9, 0xD8], 1.0, id);
        }
        _ => {
            let cell = 18.5;
            for y in 0..=(vh / cell) as i32 + 1 {
                for x in 0..=(vw / cell) as i32 + 1 {
                    let n = hash(x, y, 7);
                    let part = |s: u32| ((n >> s) & 0xFF) as f32 / 255.0;
                    let i = (n % 4) as usize;
                    let (cx, cy) = (
                        (x as f32 - 0.25 + 0.9 * part(8)) * cell,
                        (y as f32 - 0.25 + 0.9 * part(16)) * cell,
                    );
                    let colour = [
                        [0xB5, 0x53, 0x3C],
                        [0x31, 0x50, 0x4A],
                        [0xD8, 0xA3, 0x4A],
                        [0x8D, 0x85, 0x78],
                    ][i];
                    if let Some(p) = PathBuilder::from_circle(cx * u, cy * u, (1 + i) as f32 * u) {
                        cv.fill(&p, colour, 1.0, id);
                    }
                }
            }
        }
    }
    Some(map.data().as_chunks::<4>().0.to_vec())
}

fn paper(w: usize, h: usize, bgr: bool) -> Vec<Px> {
    let grain = (w.min(h) as f32 / 1080.0).max(0.5);
    let (light, dark) = (tone([0xE4, 0xD9, 0xC5], bgr), tone([0x4C, 0x40, 0x33], bgr));
    let mut out = Vec::with_capacity(w * h);
    let mut row = vec![0.0f32; w];
    for y in 0..h {
        row.fill(0.0);
        for (size, gain, z) in [(1.7, 0.10, 0.5), (4.1, 0.05, 1.5), (13.0, 0.03, 2.5)] {
            let k = 1.0 / (size * grain);
            noise(
                &mut row,
                (0.37 * k, k),
                (y as f32 + 0.37) * k,
                (z, 4),
                gain,
                |v| v,
            );
        }
        out.extend(row.iter().map(|v| mix(light, dark, parts(0.12 + v))));
    }
    out
}
