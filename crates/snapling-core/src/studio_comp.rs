//! The studio picture: the frame, zoomed, in a rounded window on a background or filling a
//! vertical one, with the camera, a vector cursor, click effects and subtitles on top. Pixels are
//! 4-byte, premultiplied-opaque, in the byte order of the frame given: `bgr` says it is BGRA, so
//! colours are written swapped. A picture depends only on what it is drawn from.

use crate::look::{Bg, CursorStyle, Format, Layout, Look, Word};
use crate::studio::{Click, Motion};
use crate::studio_bg::{Backdrop, Hole, SHAKE, dim, mix};
use crate::studio_cursor::{self as cursor, Art};
use crate::zoom::View;
use crate::{captions, studio_click};
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Mask, Paint, Path, PathBuilder, PixmapMut, Stroke,
    Transform,
};

type Px = [u8; 4];

/// A camera picture, bytes in the order of the frame.
pub struct CamFrame<'a> {
    pub px: &'a [u8],
    pub w: u32,
    pub h: u32,
}

/// Everything of one moment but the frame.
pub struct Moment<'a> {
    /// Seconds of the recording.
    pub t: f64,
    /// From `Plan`.
    pub view: View,
    pub motion: &'a Motion,
    pub clicks: &'a [Click],
    /// Subtitles, sorted; empty for none.
    pub words: &'a [Word],
    pub cam: Option<CamFrame<'a>>,
}

pub(crate) fn rrect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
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

pub(crate) fn color([r, g, b]: [u8; 3], alpha: f32, bgr: bool) -> Color {
    let (r, b) = if bgr { (b, r) } else { (r, b) };
    Color::from_rgba8(r, g, b, (alpha.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// Vector drawing on the picture, kept inside `mask`.
pub(crate) struct Canvas<'a, 'b> {
    pub px: &'a mut PixmapMut<'b>,
    pub mask: Option<&'a Mask>,
    pub bgr: bool,
}

impl Canvas<'_, '_> {
    pub fn paint(&mut self, path: &Path, paint: &Paint, to: Transform) {
        self.px
            .fill_path(path, paint, FillRule::Winding, to, self.mask);
    }

    fn ink(&self, tint: [u8; 3], alpha: f32) -> Option<Paint<'static>> {
        let mut paint = Paint::default();
        paint.set_color(color(tint, alpha, self.bgr));
        (alpha > 0.002).then_some(paint)
    }

    pub fn fill(&mut self, path: &Path, tint: [u8; 3], alpha: f32, to: Transform) {
        if let Some(ink) = self.ink(tint, alpha) {
            self.paint(path, &ink, to);
        }
    }

    pub fn pen(&mut self, path: &Path, tint: [u8; 3], alpha: f32, pen: &Stroke, to: Transform) {
        if let Some(ink) = self.ink(tint, alpha) {
            self.px.stroke_path(path, &ink, pen, to, self.mask);
        }
    }

    pub fn stroke(&mut self, path: &Path, tint: [u8; 3], alpha: f32, width: f32, to: Transform) {
        let pen = Stroke {
            width,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        self.pen(path, tint, alpha, &pen, to);
    }
}

/// From area pixels to output pixels.
#[derive(Clone, Copy)]
pub(crate) struct Map {
    origin: (f32, f32),
    scale: (f32, f32),
    /// Output pixels per unit of the cursor and the click effects.
    pub unit: f32,
}

impl Map {
    pub fn at(&self, p: (f32, f32)) -> (f32, f32) {
        (
            self.origin.0 + p.0 * self.scale.0,
            self.origin.1 + p.1 * self.scale.1,
        )
    }
}

/// For every output pixel of one axis the source pixels it is made of: weights add up to 256.
#[derive(Default)]
struct Axis {
    taps: usize,
    first: Vec<usize>,
    weight: Vec<u16>,
}

#[inline(always)]
fn blend(src: &[Px], weight: &[u16]) -> Px {
    let (mut rb, mut g) = (0x0080_0080u32, 0x80u32);
    for (p, &w) in src.iter().zip(weight) {
        let (p, w) = (u32::from_le_bytes(*p), u32::from(w));
        rb += (p & 0x00FF_00FF) * w;
        g += ((p >> 8) & 0xFF) * w;
    }
    (((rb >> 8) & 0x00FF_00FF) | (g & 0xFF00) | 0xFF00_0000).to_le_bytes()
}

impl Axis {
    /// Pixels `from..to` of a source of `len` pixels scaled by `s` and moved by `t`: linear when
    /// enlarging, turning into the average of the covered pixels as `s` falls from 0.7 to 0.5.
    fn set(&mut self, from: usize, to: usize, t: f32, s: f32, len: usize) {
        let k = ((0.7 - s) / 0.2).clamp(0.0, 1.0);
        let end = len as f32;
        let width = (1.0 + (1.0 / s - 1.0) * k).min(end);
        self.taps = (width.ceil() as usize + 1).min(len);
        self.first.clear();
        self.weight.clear();
        for o in from..to {
            let c = ((o as f32 + 0.5 - t) / s).clamp(0.5, end - 0.5);
            let (a, b) = ((c - width / 2.0).max(0.0), (c + width / 2.0).min(end));
            let first = (a as usize).min(len - self.taps);
            self.first.push(first);
            let mut done = 0;
            for i in 1..=self.taps {
                let part = ((first + i) as f32).min(b) - a;
                let sum = if i == self.taps {
                    256
                } else {
                    ((part / (b - a)).clamp(0.0, 1.0) * 256.0).round() as u16
                };
                self.weight.push(sum - done);
                done = sum;
            }
        }
    }

    fn run(&self, src: &[Px], out: &mut [Px]) {
        match self.taps {
            2 => self.run_by::<2>(src, out),
            3 => self.run_by::<3>(src, out),
            4 => self.run_by::<4>(src, out),
            n => {
                let weights = self.weight.chunks_exact(n);
                for ((o, &i), w) in out.iter_mut().zip(&self.first).zip(weights) {
                    *o = blend(&src[i..i + n], w);
                }
            }
        }
    }

    fn run_by<const N: usize>(&self, src: &[Px], out: &mut [Px]) {
        let weights = self.weight.as_chunks::<N>().0;
        for ((o, &i), w) in out.iter_mut().zip(&self.first).zip(weights) {
            *o = blend(&src[i..i + N], w);
        }
    }
}

/// Scales pictures row by row; source rows scaled across are kept while they are needed.
#[derive(Default)]
pub(crate) struct Scaler {
    x: Axis,
    y: Axis,
    top: usize,
    stride: usize,
    rows: Vec<(usize, Vec<Px>)>,
    sum: Vec<u16>,
}

impl Scaler {
    /// A source of `size` pixels scaled by `s` and moved by `t`, seen in the box
    /// `x0, y0, x1, y1` of the output.
    pub fn set(
        &mut self,
        (x0, y0, x1, y1): (usize, usize, usize, usize),
        t: (f32, f32),
        s: (f32, f32),
        size: (usize, usize),
    ) {
        self.x.set(x0, x1, t.0, s.0, size.0);
        self.y.set(y0, y1, t.1, s.1, size.1);
        (self.top, self.stride) = (y0, size.0);
        self.rows.resize_with(self.y.taps, Default::default);
        for r in &mut self.rows {
            r.0 = usize::MAX;
            r.1.resize(x1 - x0, [0; 4]);
        }
    }

    /// Row `y` of the output from column `from` of the box. Rows are asked for from top to bottom.
    pub fn row(&mut self, src: &[Px], y: usize, from: usize, out: &mut [u8]) {
        let taps = self.y.taps;
        let o = y - self.top;
        let first = self.y.first[o];
        let weight = &self.y.weight[o * taps..][..taps];
        for (i, &w) in weight.iter().enumerate() {
            let line = first + i;
            let kept = &mut self.rows[line % taps];
            if w > 0 && kept.0 != line {
                kept.0 = line;
                self.x
                    .run(&src[line * self.stride..][..self.stride], &mut kept.1);
            }
        }
        let n = out.len();
        let rows = &self.rows;
        let kept = |i: usize| &rows[(first + i) % taps].1.as_flattened()[from * 4..][..n];
        if let Some(i) = weight.iter().position(|&w| w == 256) {
            out.copy_from_slice(kept(i));
        } else if let &[wa, wb] = weight {
            for ((o, &a), &b) in out.iter_mut().zip(kept(0)).zip(kept(1)) {
                *o = ((u16::from(a) * wa + u16::from(b) * wb + 128) >> 8) as u8;
            }
        } else {
            self.sum.clear();
            self.sum.resize(n, 128);
            for (i, &w) in weight.iter().enumerate().filter(|w| *w.1 > 0) {
                for (s, &p) in self.sum.iter_mut().zip(kept(i)) {
                    *s += u16::from(p) * w;
                }
            }
            for (o, s) in out.iter_mut().zip(&self.sum) {
                *o = (s >> 8) as u8;
            }
        }
    }

    /// Fills a box of `out`, `stride` pixels wide, with the middle of `src`.
    pub fn cover(
        &mut self,
        src: &[Px],
        size: (usize, usize),
        to: (usize, usize, usize, usize),
        stride: usize,
        out: &mut [Px],
    ) {
        let (x0, y0, x1, y1) = to;
        let (w, h) = ((x1 - x0) as f32, (y1 - y0) as f32);
        let (sw, sh) = (size.0 as f32, size.1 as f32);
        let s = (w / sw).max(h / sh);
        let t = (
            x0 as f32 + (w - sw * s) / 2.0,
            y0 as f32 + (h - sh * s) / 2.0,
        );
        self.set(to, t, (s, s), size);
        for y in y0..y1 {
            let row = out[y * stride + x0..y * stride + x1].as_flattened_mut();
            self.row(src, y, 0, row);
        }
    }
}

/// Where the screen is in the output.
struct Place {
    hole: Hole,
    radius: f32,
    /// The shape of the window, when it is not the whole output.
    mask: Option<Mask>,
    /// The part of the area seen at full view when the picture follows the cursor.
    crop: Option<(f32, f32)>,
}

impl Place {
    fn new((w, h): (usize, usize), hole: Hole, radius: f32) -> Option<Self> {
        let whole = (hole.x0, hole.y0, hole.x1, hole.y1) == (0, 0, w, h) && radius <= 0.0;
        let mask = if whole {
            None
        } else {
            let mut m = Mask::new(w as u32, h as u32)?;
            let size = ((hole.x1 - hole.x0) as f32, (hole.y1 - hole.y0) as f32);
            m.fill_path(
                &rrect(hole.x0 as f32, hole.y0 as f32, size.0, size.1, radius)?,
                FillRule::Winding,
                true,
                Transform::identity(),
            );
            Some(m)
        };
        Some(Self {
            hole,
            radius,
            mask,
            crop: None,
        })
    }

    /// Rows `y0..h` of the output, following the cursor.
    fn follow((w, h): (usize, usize), y0: usize, area: (f32, f32)) -> Option<Self> {
        let hole = Hole {
            x0: 0,
            y0,
            x1: w,
            y1: h,
            r: 0,
        };
        let aspect = w as f32 / (h - y0) as f32;
        let mut me = Self::new((w, h), hole, 0.0)?;
        me.crop = Some((area.0.min(area.1 * aspect), area.1.min(area.0 / aspect)));
        Some(me)
    }
}

/// Where the screen goes, and where it goes under a camera.
fn places(out: (usize, usize), area: (f32, f32), look: &Look) -> Option<(Place, Option<Place>)> {
    let (w, h) = (out.0 as f32, out.1 as f32);
    let layout = (look.format != Format::Wide).then_some(look.layout);
    if matches!(layout, Some(Layout::Follow | Layout::CamTop)) {
        let low = if layout == Some(Layout::CamTop) && out.1 > 1 {
            let y0 = ((h * 0.4).round() as usize).clamp(1, out.1 - 1);
            Some(Place::follow(out, y0, area)?)
        } else {
            None
        };
        return Some((Place::follow(out, 0, area)?, low));
    }
    let framed = look.bg != Bg::None;
    let pad = if framed {
        look.pad.clamp(0.0, 20.0) / 100.0
    } else {
        0.0
    };
    let (x0, y0, x1, y1) = if layout.is_none() {
        let (x, y) = ((w * pad).round() as usize, (h * pad).round() as usize);
        (x, y, out.0 - x, out.1 - y)
    } else {
        let room = 1.0 - 2.0 * pad;
        let s = (w * room / area.0).min(h * room / area.1);
        let pw = ((area.0 * s).round() as usize).clamp(1, out.0);
        let ph = ((area.1 * s).round() as usize).clamp(1, out.1);
        let mid = if look.format == Format::Tall {
            0.457
        } else {
            0.5
        };
        let y = (h * mid - ph as f32 / 2.0).round().max(0.0) as usize;
        let (x, y) = ((out.0 - pw) / 2, y.min(out.1 - ph));
        (x, y, x + pw, y + ph)
    };
    let half = ((x1 - x0).min(y1 - y0)) as f32 / 2.0;
    let radius = if framed {
        (look.radius * w.min(h) / 1080.0).clamp(0.0, half)
    } else {
        0.0
    };
    let r = if radius > 0.0 {
        (radius.ceil() as usize + 1).min(half as usize)
    } else {
        0
    };
    let place = Place::new(out, Hole { x0, y0, x1, y1, r }, radius)?;
    Some((place, None))
}

/// `k` of 256 parts of the brightness of every pixel.
fn darken(row: &mut [Px], k: u32) {
    let k = k as u16;
    for b in row.as_flattened_mut() {
        *b = ((u16::from(*b) * k) >> 8) as u8;
    }
    for p in row {
        *p = (u32::from_le_bytes(*p) | 0xFF00_0000).to_le_bytes();
    }
}

/// The soft circle of the spotlight around whole pixels.
struct Light {
    /// Half of the side of the square.
    r: usize,
    /// How much of the darkness every pixel gets, 0..256.
    share: Vec<u16>,
    /// For every row, half the width of the part left as it is and of the whole circle.
    reach: Vec<(i64, i64)>,
}

impl Light {
    fn new(inner: f32) -> Self {
        let outer = inner * 1.2;
        let r = outer.ceil() as usize;
        let off = |i: usize| i as f32 + 0.5 - r as f32;
        let mut share = Vec::with_capacity(4 * r * r);
        for y in 0..2 * r {
            share.extend((0..2 * r).map(|x| {
                let d = off(x).hypot(off(y));
                let k = ((d - inner) / (outer - inner)).clamp(0.0, 1.0);
                (256.0 * k * k * (3.0 - 2.0 * k)).round() as u16
            }));
        }
        let half = |r: f32, y: usize| (r * r - off(y) * off(y)).max(0.0).sqrt();
        let reach = (0..2 * r)
            .map(|y| (half(inner, y) as i64, half(outer, y).ceil() as i64))
            .collect();
        Self { r, share, reach }
    }
}

/// A light on the picture: its middle, and how dark the rest is, 0..256.
#[derive(Clone, Copy)]
struct Spot<'a> {
    light: &'a Light,
    at: (i64, i64),
    dark: u32,
}

impl Spot<'_> {
    fn apply(&self, row: &mut [Px], x0: usize, y: usize) {
        let (r, side) = (self.light.r as i64, 2 * self.light.r);
        let rest = 256 - self.dark;
        let line = y as i64 - self.at.1 + r;
        if line < 0 || line >= side as i64 {
            darken(row, rest);
            return;
        }
        let line = line as usize;
        let (inner, outer) = self.light.reach[line];
        let end = row.len() as i64;
        let col = |x: i64| (self.at.0 + x - x0 as i64).clamp(0, end) as usize;
        let (a, b, c, d) = (col(-outer), col(-inner), col(inner), col(outer));
        darken(&mut row[..a], rest);
        darken(&mut row[d..], rest);
        let share = &self.light.share[line * side..][..side];
        for (from, to) in [(a, b), (c, d)] {
            if from < to {
                let i = (x0 as i64 + from as i64 - self.at.0 + r) as usize;
                for (p, &k) in row[from..to].iter_mut().zip(&share[i..]) {
                    *p = dim(*p, 256 - ((self.dark * u32::from(k)) >> 8));
                }
            }
        }
    }
}

pub struct Comp {
    src: (usize, usize),
    out: (usize, usize),
    area: (f32, f32),
    look: Look,
    /// Screen scale of the recording; multiplies the cursor and the effects.
    scale: f32,
    bgr: bool,
    main: Place,
    /// The screen under the camera.
    low: Option<Place>,
    back: Option<Backdrop>,
    art: Art,
    screen: Scaler,
    camera: Scaler,
    light: Option<Light>,
    disc: Option<Disc>,
    edge: Vec<Px>,
    pulses: Vec<(f32, f32)>,
}

impl Comp {
    /// For frames of `src` pixels that show an `area` (pixels of the screen), drawn as `out`
    /// pixels; `None` when a size is not drawable.
    pub fn new(
        src: (u32, u32),
        out: (u32, u32),
        area: (f32, f32),
        scale: f32,
        look: &Look,
        bgr: bool,
    ) -> Option<Self> {
        if src.0 == 0 || src.1 == 0 || out.0 == 0 || out.1 == 0 {
            return None;
        }
        let out = (out.0 as usize, out.1 as usize);
        let area = (area.0.max(1.0), area.1.max(1.0));
        let (main, low) = places(out, area, look)?;
        let back = if main.mask.is_some() {
            Some(Self::backdrop(out, &main, look, bgr)?)
        } else {
            None
        };
        Some(Self {
            src: (src.0 as usize, src.1 as usize),
            out,
            area,
            look: look.clone(),
            scale,
            bgr,
            main,
            low,
            back,
            art: Art::new()?,
            screen: Scaler::default(),
            camera: Scaler::default(),
            light: None,
            disc: None,
            edge: Vec::new(),
            pulses: Vec::new(),
        })
    }

    fn backdrop(out: (usize, usize), main: &Place, look: &Look, bgr: bool) -> Option<Backdrop> {
        let shadow = look.shadow && look.bg != Bg::None;
        Backdrop::new(
            &look.bg,
            look.alive,
            out,
            main.hole,
            main.radius,
            shadow,
            bgr,
        )
    }

    /// The same as a new one with `look` for the same sizes, but only what changed is made again.
    pub fn set_look(&mut self, look: &Look) {
        let window = |l: &Look| (l.format, l.layout, l.pad, l.radius, l.bg == Bg::None);
        if window(&self.look) != window(look)
            && let Some((main, low)) = places(self.out, self.area, look)
        {
            (self.main, self.low) = (main, low);
        }
        let kept = self.back.take().filter(|_| self.look.bg == look.bg);
        if self.main.mask.is_some() {
            self.back = match kept {
                Some(mut back) => {
                    let shadow = look.shadow && look.bg != Bg::None;
                    back.reshape(look.alive, self.main.hole, self.main.radius, shadow);
                    Some(back)
                }
                None => Self::backdrop(self.out, &self.main, look, self.bgr),
            };
        }
        self.look = look.clone();
    }

    pub fn fits(&self, src: (u32, u32), out: (u32, u32)) -> bool {
        let same = |a: (usize, usize), b: (u32, u32)| a == (b.0 as usize, b.1 as usize);
        same(self.src, src) && same(self.out, out)
    }

    /// The part of the area shown in `place`.
    fn seen(&self, place: &Place, m: &Moment) -> View {
        let (aw, ah) = self.area;
        let mut v = m.view;
        v.w = v.w.clamp(1.0, aw);
        v.h = v.h.clamp(1.0, ah);
        let Some(crop) = place.crop else {
            return v;
        };
        let zoom = (aw / v.w).max(1.0);
        let (w, h) = (crop.0 / zoom, crop.1 / zoom);
        let (x, y) = m
            .motion
            .follow(self.area, crop, self.look.level, m.t, zoom)
            .unwrap_or((v.x + v.w / 2.0, v.y + v.h / 2.0));
        View {
            x: (x - w / 2.0).min(aw - w).max(0.0),
            y: (y - h / 2.0).min(ah - h).max(0.0),
            w,
            h,
        }
    }

    /// `frame` (BGRA or RGBA as built for) at the moment `m`, into `out`, which is resized to the
    /// picture.
    pub fn draw_into(&mut self, frame: &[u8], m: &Moment, out: &mut Vec<u8>) {
        let (w, h) = self.out;
        out.resize(w * h * 4, 0);
        let frame = frame.as_chunks::<4>().0;
        if frame.len() < self.src.0 * self.src.1 {
            out.as_chunks_mut::<4>().0.fill([0, 0, 0, 255]);
            return;
        }
        let cam = m.cam.as_ref().and_then(|c| {
            let (size, px) = ((c.w as usize, c.h as usize), c.px.as_chunks::<4>().0);
            let good = size.0 > 0 && size.1 > 0 && px.len() >= size.0 * size.1;
            ((self.look.cam.on || self.low.is_some()) && good).then_some((px, size))
        });
        let place = match (&self.low, cam) {
            (Some(low), Some(_)) => low,
            _ => &self.main,
        };
        let seen = self.seen(place, m);
        let hole = place.hole;
        let scale = (
            (hole.x1 - hole.x0) as f32 / seen.w,
            (hole.y1 - hole.y0) as f32 / seen.h,
        );
        let map = Map {
            origin: (
                hole.x0 as f32 - seen.x * scale.0,
                hole.y0 as f32 - seen.y * scale.1,
            ),
            scale,
            unit: scale.0.min(scale.1) * self.scale,
        };
        let t = m.t as f32;
        let shown = if self.look.hide_idle {
            cursor::visibility(m.motion, m.clicks, t)
        } else {
            1.0
        };

        let px = out.as_chunks_mut::<4>().0;
        if let Some(back) = &mut self.back {
            self.pulses.clear();
            let first = m.clicks.partition_point(|c| c.t < t - SHAKE);
            let near = m.clicks[first..].iter().take_while(|c| c.t <= t);
            self.pulses
                .extend(near.map(|c| (map.at((c.x, c.y)).0, t - c.t)));
            back.draw(frame, self.src, m.t, &self.pulses, px);
        }
        let dark = (256.0 * 0.6 * shown) as u32;
        let spot = if self.look.style == CursorStyle::Spotlight && dark > 0 {
            let (x, y) = map.at(m.motion.at(t));
            let light = self
                .light
                .get_or_insert_with(|| Light::new(0.28 * w.min(h) as f32));
            Some(Spot {
                light,
                at: (x.round() as i64, y.round() as i64),
                dark,
            })
        } else {
            None
        };
        let per = (
            self.area.0 / self.src.0 as f32,
            self.area.1 / self.src.1 as f32,
        );
        let scale = (scale.0 * per.0, scale.1 * per.1);
        let screen = &mut self.screen;
        blit(
            screen,
            frame,
            self.src,
            map.origin,
            scale,
            w,
            px,
            place,
            &mut self.edge,
            spot,
        );
        if let (Some(low), Some((cam, size))) = (&self.low, cam) {
            let to = (0, 0, w, low.hole.y0);
            self.camera.cover(cam, size, to, w, px);
        }

        let Some(mut pixmap) = PixmapMut::from_bytes(out, w as u32, h as u32) else {
            return;
        };
        let mut cv = Canvas {
            px: &mut pixmap,
            mask: place.mask.as_ref(),
            bgr: self.bgr,
        };
        studio_click::draw(&mut cv, m.clicks, &self.look, &map, t);
        let (art, look, area) = (&self.art, &self.look, self.area.0);
        cursor::draw(art, &mut cv, look, &map, m.motion, m.clicks, t, shown, area);
        if self.low.is_none()
            && let Some((cam, size)) = cam
        {
            let px = pixmap.data_mut().as_chunks_mut::<4>().0;
            let key = [look.cam.x, look.cam.y, look.cam.size];
            let kept = self.disc.take().filter(|d| d.key == key);
            let disc = kept.unwrap_or_else(|| Disc::new(key, self.out));
            disc.draw(&mut self.camera, cam, size, w, px, &mut self.edge);
            self.disc = Some(disc);
        }
        if look.caps.on && !m.words.is_empty() {
            captions::draw(&mut pixmap, m.words, &look.caps, m.t, self.bgr);
        }
    }
}

/// The frame, scaled and moved, into its window: a plain copy at scale 1; round corners are
/// blended with what is there.
#[allow(clippy::too_many_arguments)]
fn blit(
    scaler: &mut Scaler,
    frame: &[Px],
    src: (usize, usize),
    t: (f32, f32),
    s: (f32, f32),
    w: usize,
    out: &mut [Px],
    place: &Place,
    edge: &mut Vec<Px>,
    spot: Option<Spot<'_>>,
) {
    let Hole { x0, y0, x1, y1, r } = place.hole;
    let shift = ((s.0 - 1.0).abs() < 1e-3 && (s.1 - 1.0).abs() < 1e-3)
        .then(|| {
            (
                x0 as i64 - t.0.round() as i64,
                y0 as i64 - t.1.round() as i64,
            )
        })
        .filter(|&(x, y)| {
            x >= 0 && y >= 0 && x as usize + (x1 - x0) <= src.0 && y as usize + (y1 - y0) <= src.1
        });
    if shift.is_none() {
        scaler.set((x0, y0, x1, y1), t, s, src);
    }
    for y in y0..y1 {
        let row = &mut out[y * w + x0..y * w + x1];
        let n = row.len();
        let corner = place
            .mask
            .as_ref()
            .filter(|_| y < y0 + r || y + r >= y1)
            .map(|m| &m.data()[y * w + x0..y * w + x1]);
        if corner.is_some() {
            edge.clear();
            edge.extend_from_slice(&row[..r]);
            edge.extend_from_slice(&row[n - r..]);
        }
        if let Some((sx, sy)) = shift {
            let from = (sy as usize + y - y0) * src.0 + sx as usize;
            for (o, p) in row.iter_mut().zip(&frame[from..from + n]) {
                *o = [p[0], p[1], p[2], 255];
            }
        } else {
            scaler.row(frame, y, 0, row.as_flattened_mut());
        }
        if let Some(spot) = spot {
            spot.apply(row, x0, y);
        }
        if let Some(cover) = corner {
            for (i, &under) in edge.iter().enumerate() {
                let x = if i < r { i } else { n - 2 * r + i };
                let k = u32::from(cover[x]);
                row[x] = mix(under, row[x], k + (k >> 7));
            }
        }
    }
}

/// The circle of the camera with a white rim and a soft shadow.
struct Disc {
    /// Place and size from the look.
    key: [f32; 3],
    mid: (f32, f32),
    r: f32,
    /// The camera picture and everything with the shadow: `x0, y0, x1, y1`.
    face: (usize, usize, usize, usize),
    all: (usize, usize, usize, usize),
    /// For every pixel the brightness left by the shadow, the white of the rim and the cover of
    /// the circle, 0..256.
    cells: Vec<[u16; 3]>,
    /// For every row the first and last column touched, and between them the ones where there is
    /// only the camera: `first, from, to, last`.
    rows: Vec<[usize; 4]>,
}

impl Disc {
    fn new(key: [f32; 3], (w, h): (usize, usize)) -> Self {
        const PLAIN: [u16; 3] = [256, 0, 256];
        let (fw, fh) = (w as f32, h as f32);
        let short = fw.min(fh);
        let r = (key[2].clamp(0.1, 0.6) * short / 2.0).max(0.5);
        let cx = (key[0] * fw).min(fw - r).max(r);
        let cy = (key[1] * fh).min(fh - r).max(r);
        let (rim, soft, drop) = (0.01 * short, 0.05 * short, 0.012 * short);
        let clip = |a: f32, b: f32, end: usize| {
            let to = (b.ceil().max(1.0) as usize).min(end);
            ((a.max(0.0) as usize).min(to - 1), to)
        };
        let (x0, x1) = clip(cx - r, cx + r, w);
        let (y0, y1) = clip(cy - r, cy + r, h);
        let (left, right) = clip(cx - r - soft, cx + r + soft, w);
        let (top, bottom) = clip(cy - r - soft, cy + r + soft + drop, h);
        let mut cells = Vec::with_capacity((right - left) * (bottom - top));
        let mut rows = Vec::with_capacity(bottom - top);
        for y in top..bottom {
            let dy = y as f32 + 0.5 - cy;
            let start = cells.len();
            cells.extend((left..right).map(|x| {
                let dx = x as f32 + 0.5 - cx;
                let d = (dx * dx + dy * dy).sqrt();
                let mut cell = [256, 0, 0];
                if d > r - 1.0 {
                    let far = (dx * dx + (dy - drop) * (dy - drop)).sqrt() - r;
                    let k = (1.0 - far / soft).clamp(0.0, 1.0);
                    cell[0] = (256.0 * (1.0 - 0.45 * k * k)) as u16;
                }
                if d < r + 0.5 && (y0..y1).contains(&y) && (x0..x1).contains(&x) {
                    cell[1] = ((d - r + rim + 0.5).clamp(0.0, 1.0) * 256.0) as u16;
                    cell[2] = ((r + 0.5 - d).min(1.0) * 256.0) as u16;
                }
                cell
            }));
            let row = &cells[start..];
            let first = |f: &dyn Fn(&[u16; 3]) -> bool| row.iter().position(f);
            let last = |f: &dyn Fn(&[u16; 3]) -> bool| row.iter().rposition(f).map(|i| i + 1);
            let touched = |c: &[u16; 3]| *c != [256, 0, 0];
            let plain = |c: &[u16; 3]| *c == PLAIN;
            let a = first(&touched).unwrap_or(0);
            let b = last(&touched).unwrap_or(a);
            let c = first(&plain).unwrap_or(a);
            let d = last(&plain).unwrap_or(c);
            rows.push([a, c, d, b].map(|x| x + left));
        }
        Self {
            key,
            mid: (cx, cy),
            r,
            face: (x0, y0, x1, y1),
            all: (left, top, right, bottom),
            cells,
            rows,
        }
    }

    fn draw(
        &self,
        scaler: &mut Scaler,
        cam: &[Px],
        size: (usize, usize),
        w: usize,
        out: &mut [Px],
        line: &mut Vec<Px>,
    ) {
        let (x0, y0, x1, y1) = self.face;
        let s = 2.0 * self.r / size.0.min(size.1) as f32;
        let t = (
            self.mid.0 - size.0 as f32 * s / 2.0,
            self.mid.1 - size.1 as f32 * s / 2.0,
        );
        scaler.set(self.face, t, (s, s), size);
        line.clear();
        line.resize(x1 - x0, [0; 4]);
        let (left, top, right, _) = self.all;
        let cells = self.cells.chunks_exact(right - left);
        for ((y, &[first, from, to, last]), cells) in (top..).zip(&self.rows).zip(cells) {
            if (y0..y1).contains(&y) {
                scaler.row(cam, y, 0, line.as_flattened_mut());
            }
            let row = &mut out[y * w..][..w];
            if from < to {
                row[from..to].copy_from_slice(&line[from - x0..to - x0]);
            }
            for (a, b) in [(first, from), (to, last)] {
                for x in a..b {
                    let [shade, white, cover] = cells[x - left].map(u32::from);
                    let under = dim(row[x], shade);
                    row[x] = if cover > 0 {
                        mix(under, mix(line[x - x0], [255; 4], white), cover)
                    } else {
                        under
                    };
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::look::ClickFx;
    use crate::studio::{Sample, Shape, Track};
    use crate::studio_bg::{period, tone};

    const W: u32 = 160;
    const H: u32 = 90;
    const FULL: View = View {
        x: 0.0,
        y: 0.0,
        w: 160.0,
        h: 90.0,
    };

    /// Still at `at` for four seconds, or going right from it.
    fn motion(at: (i32, i32), speed: i32, shape: Shape) -> Motion {
        Track {
            w: W,
            h: H,
            scale: 1.0,
            samples: (0..250)
                .map(|i| Sample {
                    t_ms: i * 16,
                    x: at.0 + i as i32 * speed,
                    y: at.1,
                    buttons: 0,
                    shape,
                })
                .collect(),
        }
        .motion(false)
    }

    fn hidden() -> Motion {
        motion((80, 45), 0, Shape::Hidden)
    }

    fn moment<'a>(t: f64, motion: &'a Motion, clicks: &'a [Click]) -> Moment<'a> {
        Moment {
            t,
            view: FULL,
            motion,
            clicks,
            words: &[],
            cam: None,
        }
    }

    fn solid(rgba: Px, w: u32, h: u32) -> Vec<u8> {
        rgba.repeat((w * h) as usize)
    }

    fn px(img: &[u8], w: u32, x: u32, y: u32) -> Px {
        let i = ((y * w + x) * 4) as usize;
        [img[i], img[i + 1], img[i + 2], img[i + 3]]
    }

    fn plain() -> Look {
        Look {
            bg: Bg::None,
            ..Look::default()
        }
    }

    fn shot(look: &Look, out: (u32, u32), frame: &[u8], m: &Moment, bgr: bool) -> Vec<u8> {
        let mut c = Comp::new((W, H), out, (160.0, 90.0), 1.0, look, bgr).unwrap();
        let mut v = Vec::new();
        c.draw_into(frame, m, &mut v);
        assert_eq!(v.len(), (out.0 * out.1 * 4) as usize);
        assert!(v.as_chunks::<4>().0.iter().all(|p| p[3] >= 254));
        v
    }

    fn all_bgs() -> Vec<Bg> {
        let mut v = vec![
            Bg::None,
            Bg::Solid([10, 20, 30]),
            Bg::Image("no such file".into()),
        ];
        v.extend(Bg::LIVE);
        v.extend(Bg::STILL);
        v
    }

    #[test]
    fn comp_is_send() {
        fn send<T: Send>() {}
        send::<Comp>();
    }

    #[test]
    fn picture_sits_in_the_padding_and_bgr_swaps_colours() {
        let look = Look {
            bg: Bg::Solid([200, 100, 50]),
            pad: 10.0,
            shadow: false,
            ..Look::default()
        };
        let m = hidden();
        for bgr in [false, true] {
            let v = shot(
                &look,
                (W, H),
                &solid([9, 8, 7, 255], W, H),
                &moment(0.0, &m, &[]),
                bgr,
            );
            assert_eq!(px(&v, W, 80, 45), [9, 8, 7, 255]);
            assert_eq!(px(&v, W, 0, 0), tone([200, 100, 50], bgr));
        }
        let missing = Look {
            bg: Bg::Image("no such file".into()),
            ..look
        };
        let v = shot(
            &missing,
            (W, H),
            &solid([9; 4], W, H),
            &moment(0.0, &m, &[]),
            false,
        );
        assert_eq!(px(&v, W, 0, 0), [0x1C, 0x1D, 0x20, 255]);
    }

    #[test]
    fn no_background_passes_the_frame_through() {
        let mut f = solid([10, 20, 30, 255], W, H);
        f[0..4].copy_from_slice(&[200, 100, 50, 255]);
        let m = hidden();
        assert_eq!(shot(&plain(), (W, H), &f, &moment(0.0, &m, &[]), false), f);
    }

    #[test]
    fn zoom_shows_the_viewed_part() {
        let mut f = solid([0, 0, 255, 255], W, H);
        for (i, p) in f.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if i as u32 % W < W / 2 {
                p.copy_from_slice(&[255, 0, 0, 255]);
            }
        }
        let motion = hidden();
        let mut m = moment(0.0, &motion, &[]);
        m.view = View {
            w: 80.0,
            h: 45.0,
            ..FULL
        };
        let v = shot(&plain(), (W, H), &f, &m, false);
        assert_eq!(px(&v, W, 150, 80), [255, 0, 0, 255]);
    }

    #[test]
    fn shrinking_averages_the_pixels() {
        let f: Vec<Px> = (0..64 * 64)
            .map(|i| [if (i + i / 64) % 2 == 0 { 255 } else { 0 }; 4])
            .collect();
        let mut out = vec![[0; 4]; 16 * 16];
        Scaler::default().cover(&f, (64, 64), (0, 0, 16, 16), 16, &mut out);
        assert!(out.iter().all(|p| p[0].abs_diff(128) < 3), "{:?}", out[0]);
        let mut a = Axis::default();
        for s in [0.01, 0.3, 0.55, 0.69, 1.0, 1.7, 40.0] {
            a.set(0, 50, 3.3, s, 37);
            assert!(
                a.weight
                    .chunks(a.taps)
                    .all(|w| w.iter().sum::<u16>() == 256)
            );
            assert!(a.first.iter().all(|f| f + a.taps <= 37));
        }
    }

    /// The middle of the target style is the hot spot; a square around the same point of the frame
    /// has to be drawn around it.
    #[test]
    fn hot_spot_is_on_the_same_point_of_the_frame() {
        let black = solid([0, 0, 0, 255], W, H);
        let mut marked = black.clone();
        for y in 34..46 {
            for x in 54..66 {
                let i = ((y * W + x) * 4) as usize;
                marked[i + 1] = 255;
            }
        }
        let shown = motion((60, 40), 0, Shape::Arrow);
        let gone = motion((60, 40), 0, Shape::Hidden);
        let cam = solid([0, 0, 90, 255], 40, 30);
        let middle = |v: &[u8], w: u32, channel: usize| {
            let (mut n, mut sx, mut sy) = (0.0f32, 0.0f32, 0.0f32);
            for (i, p) in v.as_chunks::<4>().0.iter().enumerate() {
                if p[channel] > 100 && p[1 - channel] < 90 {
                    n += 1.0;
                    sx += (i as u32 % w) as f32 + 0.5;
                    sy += (i as u32 / w) as f32 + 0.5;
                }
            }
            assert!(n > 0.0);
            (sx / n, sy / n)
        };
        let formats = [
            (Format::Wide, (W, H)),
            (Format::Wide, (320, 180)),
            (Format::Tall, (270, 480)),
            (Format::Square, (270, 270)),
        ];
        for (format, out) in formats {
            for &layout in Layout::ALL {
                let look = Look {
                    format,
                    layout,
                    bg: Bg::Solid([0, 0, 0]),
                    style: CursorStyle::Cross,
                    tint: [255, 0, 0],
                    cursor: 1.0,
                    ..Look::default()
                };
                let find = |frame: &[u8], motion: &Motion, channel: usize| {
                    let mut m = moment(1.0, motion, &[]);
                    if layout == Layout::CamTop {
                        m.cam = Some(CamFrame {
                            px: &cam,
                            w: 40,
                            h: 30,
                        });
                    }
                    middle(&shot(&look, out, frame, &m, false), out.0, channel)
                };
                let want = find(&marked, &gone, 1);
                let got = find(&black, &shown, 0);
                assert!(
                    (want.0 - got.0).abs() < 1.0 && (want.1 - got.1).abs() < 1.0,
                    "{format:?} {layout:?}: {want:?} {got:?}"
                );
            }
        }
    }

    #[test]
    fn live_backgrounds_loop_and_can_stand_still() {
        let f = solid([90, 60, 30, 255], W, H);
        let m = hidden();
        for bg in Bg::LIVE {
            let look = Look {
                bg,
                pad: 20.0,
                ..Look::default()
            };
            let at = |look: &Look, t: f64| shot(look, (W, H), &f, &moment(t, &m, &[]), false);
            let (a, b) = (at(&look, 0.7), at(&look, 0.7 + period(&look.bg)));
            assert!(
                a.iter().zip(&b).all(|(a, b)| a.abs_diff(*b) <= 3),
                "{:?}",
                look.bg
            );
            if look.bg != Bg::Blur {
                assert_ne!(a, at(&look, 1.9), "{:?}", look.bg);
            }
            let still = Look {
                alive: false,
                ..look
            };
            assert_eq!(at(&still, 0.7), at(&still, 1.9));
        }
    }

    #[test]
    fn strings_shake_after_a_click() {
        let look = Look {
            bg: Bg::Strings,
            pad: 20.0,
            click: ClickFx::None,
            ..Look::default()
        };
        let (m, f) = (hidden(), solid([9, 9, 9, 255], W, H));
        let click = [Click {
            t: 1.0,
            x: 80.0,
            y: 45.0,
        }];
        let at = |t, c: &[Click]| shot(&look, (W, H), &f, &moment(t, &m, c), false);
        assert_ne!(at(1.1, &click), at(1.1, &[]));
        assert_eq!(at(2.5, &click), at(2.5, &[]));
    }

    #[test]
    fn idle_cursor_fades_and_comes_back() {
        let t = Track {
            w: W,
            h: H,
            scale: 1.0,
            samples: [(0, 10), (100, 60), (5000, 60), (5100, 120)]
                .map(|(t_ms, x)| Sample {
                    t_ms,
                    x,
                    y: 10,
                    buttons: 0,
                    shape: Shape::Arrow,
                })
                .to_vec(),
        };
        let m = t.motion(false);
        let v = |t| cursor::visibility(&m, &[], t);
        assert_eq!((v(0.0), v(1.0), v(3.5), v(5.05)), (1.0, 1.0, 0.0, 1.0));
        assert!((0.1..0.9).contains(&v(2.25)), "{}", v(2.25));
        assert!((0.1..0.9).contains(&v(4.85)), "{}", v(4.85));
    }

    #[test]
    fn every_look_draws_at_any_size() {
        let clicks = [Click {
            t: 1.0,
            x: 80.0,
            y: 45.0,
        }];
        let f = solid([90, 60, 30, 255], W, H);
        let cam = solid([200, 160, 120, 255], 40, 30);
        let draw = |look: &Look, out, shape, t| {
            let motion = motion((20, 45), 1, shape);
            let mut m = moment(t, &motion, &clicks);
            m.cam = Some(CamFrame {
                px: &cam,
                w: 40,
                h: 30,
            });
            shot(look, out, &f, &m, false)
        };
        let sizes = [(2, 2), (160, 90), (54, 96), (1, 7)];
        for bg in all_bgs() {
            for &format in Format::ALL {
                for &layout in Layout::ALL {
                    for out in sizes {
                        let look = Look {
                            bg: bg.clone(),
                            format,
                            layout,
                            ..Look::default()
                        };
                        draw(&look, out, Shape::Arrow, 1.1);
                    }
                }
            }
        }
        for &style in CursorStyle::ALL {
            for shape in [Shape::Arrow, Shape::Hand, Shape::IBeam, Shape::Other] {
                for t in [0.0, 1.05, 3.0] {
                    let look = Look {
                        style,
                        hide_idle: true,
                        ..plain()
                    };
                    let v = draw(&look, (160, 90), shape, t);
                    let mut gone = look.clone();
                    gone.click = ClickFx::None;
                    if t == 0.0 {
                        assert_ne!(v, draw(&gone, (160, 90), Shape::Hidden, t), "{style:?}");
                    }
                    draw(&look, (2, 2), shape, t);
                }
            }
        }
        for &click in ClickFx::ALL {
            let look = Look { click, ..plain() };
            let none = Look {
                click: ClickFx::None,
                ..plain()
            };
            for t in [1.0, 1.1, 1.3, 1.69] {
                let v = draw(&look, (160, 90), Shape::Hidden, t);
                let bare = draw(&none, (160, 90), Shape::Hidden, t);
                let quiet = matches!(click, ClickFx::Press | ClickFx::None);
                if quiet || t == 1.1 {
                    assert_eq!(v == bare, quiet, "{click:?}");
                }
            }
        }
    }

    #[test]
    fn set_look_is_the_same_as_a_new_one() {
        let f: Vec<u8> = (0..W * H * 4).map(|i| (i * 7 % 251) as u8).collect();
        let cam = solid([200, 160, 120, 255], 40, 30);
        let motion = motion((20, 45), 1, Shape::Arrow);
        let clicks = [Click {
            t: 1.0,
            x: 80.0,
            y: 45.0,
        }];
        let mut m = moment(1.1, &motion, &clicks);
        m.cam = Some(CamFrame {
            px: &cam,
            w: 40,
            h: 30,
        });
        let base = Look::default();
        let with = |f: &dyn Fn(&mut Look)| {
            let mut l = base.clone();
            f(&mut l);
            l
        };
        let looks = [
            base.clone(),
            with(&|l| l.pad = 15.0),
            with(&|l| l.radius = 40.0),
            with(&|l| l.shadow = false),
            with(&|l| l.alive = false),
            with(&|l| l.bg = Bg::Image("no such file".into())),
            with(&|l| (l.bg, l.pad) = (Bg::Image("no such file".into()), 12.0)),
            with(&|l| l.bg = Bg::Paper),
            with(&|l| l.bg = Bg::None),
            with(&|l| l.style = CursorStyle::Spotlight),
            with(&|l| (l.cam.x, l.cam.size) = (0.3, 0.5)),
            with(&|l| l.cam.on = false),
            with(&|l| l.format = Format::Tall),
            with(&|l| (l.format, l.layout) = (Format::Tall, Layout::Fit)),
            with(&|l| (l.format, l.layout) = (Format::Square, Layout::CamTop)),
        ];
        let out = (W, H);
        for a in &looks {
            for b in &looks {
                let mut c = Comp::new((W, H), out, (160.0, 90.0), 1.0, a, false).unwrap();
                let mut v = Vec::new();
                c.draw_into(&f, &m, &mut v);
                c.set_look(b);
                c.draw_into(&f, &m, &mut v);
                assert!(v == shot(b, out, &f, &m, false), "{a:?} -> {b:?}");
            }
        }
    }

    #[test]
    fn a_frame_does_not_depend_on_the_one_before() {
        let f: Vec<u8> = (0..W * H * 4).map(|i| (i * 7 % 251) as u8).collect();
        let m = motion((20, 45), 1, Shape::Arrow);
        for bg in Bg::LIVE {
            let look = Look {
                bg,
                ..Look::default()
            };
            let mut c = Comp::new((W, H), (W, H), (160.0, 90.0), 1.0, &look, true).unwrap();
            let mut v = Vec::new();
            c.draw_into(&f, &moment(0.3, &m, &[]), &mut v);
            c.draw_into(&f, &moment(2.1, &m, &[]), &mut v);
            assert_eq!(v, shot(&look, (W, H), &f, &moment(2.1, &m, &[]), true));
        }
    }

    /// Pictures of every choice for a look by eye, and the time of a 1440p frame:
    /// `SNAP_PREVIEW=<folder> cargo test --release -p snapling-core render_looks -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn render_looks() {
        let dir = std::path::PathBuf::from(std::env::var("SNAP_PREVIEW").unwrap());
        std::fs::create_dir_all(&dir).unwrap();
        let (w, h) = (2560u32, 1440u32);
        let mut frame = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let tile = x > 500 && y > 260 && (x - 500) % 340 < 230 && (y - 260) % 420 < 280;
                let c = match (tile, y < 90, x < 420) {
                    (true, ..) => [70, 90 + (x / 40) as u8, 120],
                    (_, true, _) => [38, 40, 46],
                    (_, _, true) => [30, 31, 36],
                    _ => [23, 24, 28],
                };
                frame.extend([c[0], c[1], c[2], 255]);
            }
        }
        let (cw, ch) = (640u32, 360u32);
        let cam: Vec<u8> = (0..cw * ch)
            .flat_map(|i| {
                let (x, y) = ((i % cw) as f32 - 320.0, (i / cw) as f32 - 150.0);
                if x.hypot(y) < 80.0 {
                    [217, 185, 155, 255]
                } else if x.hypot(y - 230.0) < 140.0 {
                    [47, 59, 69, 255]
                } else {
                    [138, 122, 102, 255]
                }
            })
            .collect();
        let path = |shape| Track {
            w,
            h,
            scale: 1.0,
            samples: (0..300)
                .map(|i| Sample {
                    t_ms: i * 16,
                    x: 1100 + 700i32.min(i as i32 * 6),
                    y: 700 - 200i32.min(i as i32),
                    buttons: 0,
                    shape,
                })
                .collect(),
        };
        let save = |name: &str, look: &Look, shape: Shape, t: f64, view: Option<View>| {
            let motion = path(shape).motion(true);
            let at = motion.at(1.5);
            let clicks = [Click {
                t: 1.5,
                x: at.0,
                y: at.1,
            }];
            let out = look.out_size(w, h);
            let area = (w as f32, h as f32);
            let mut c = Comp::new((w, h), out, area, 1.0, look, false).unwrap();
            let m = Moment {
                t,
                view: view.unwrap_or(View {
                    x: 0.0,
                    y: 0.0,
                    w: area.0,
                    h: area.1,
                }),
                motion: &motion,
                clicks: &clicks,
                words: &[],
                cam: Some(CamFrame {
                    px: &cam,
                    w: cw,
                    h: ch,
                }),
            };
            let mut v = Vec::new();
            c.draw_into(&frame, &m, &mut v);
            let began = std::time::Instant::now();
            for _ in 0..20 {
                c.draw_into(&frame, &m, &mut v);
            }
            eprintln!("{name}: {:.1} ms", began.elapsed().as_secs_f64() * 50.0);
            let file = dir.join(format!("{name}.png"));
            image::save_buffer(file, &v, out.0, out.1, image::ColorType::Rgba8).unwrap();
        };
        let mut alone = Look::default();
        alone.cam.on = false;
        for bg in all_bgs() {
            let name = match &bg {
                Bg::Solid(_) => "bg_Solid".into(),
                Bg::Image(_) => "bg_Image".into(),
                b => format!("bg_{b:?}"),
            };
            let look = Look {
                bg,
                ..alone.clone()
            };
            save(&name, &look, Shape::Arrow, 1.7, None);
        }
        let close = View {
            x: 1500.0,
            y: 420.0,
            w: 427.0,
            h: 240.0,
        };
        for &style in CursorStyle::ALL {
            let look = Look {
                style,
                click: ClickFx::None,
                ..alone.clone()
            };
            let shapes = [Shape::Arrow, Shape::Hand, Shape::IBeam];
            for (shape, t) in shapes.into_iter().zip([1.6, 1.6, 3.5]) {
                save(
                    &format!("cursor_{style:?}_{shape:?}"),
                    &look,
                    shape,
                    t,
                    Some(close),
                );
            }
        }
        for &click in ClickFx::ALL {
            let look = Look {
                click,
                ..alone.clone()
            };
            for (i, t) in [1.56, 1.68, 1.9].into_iter().enumerate() {
                save(
                    &format!("click_{click:?}_{i}"),
                    &look,
                    Shape::Arrow,
                    t,
                    Some(close),
                );
            }
        }
        for format in [Format::Tall, Format::Square] {
            for &layout in Layout::ALL {
                let look = Look {
                    format,
                    layout,
                    ..Look::default()
                };
                save(
                    &format!("layout_{format:?}_{layout:?}"),
                    &look,
                    Shape::Arrow,
                    2.0,
                    None,
                );
            }
        }
        save(
            "layout_Wide_camera",
            &Look::default(),
            Shape::Arrow,
            2.0,
            None,
        );
    }
}
