//! Blurred areas of a video that follow what is under them: where each one is over time, the
//! search that finds it from frame to frame, and the blur itself. Boxes are `[x, y, w, h]` in
//! shares of the source frame, so they do not care about the size a frame is read at.

use crate::i18n::t;
use serde::{Deserialize, Serialize};
use std::path::Path;

pub type Frac = [f32; 4];

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Key {
    pub t: f64,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Set by hand: tracking stops here.
    pub manual: bool,
    /// The search did not find it; the box is the last good one, grown.
    pub lost: bool,
}

impl Key {
    pub fn new(t: f64, r: Frac, lost: bool) -> Self {
        let [x, y, w, h] = r;
        Self {
            t,
            x,
            y,
            w,
            h,
            manual: false,
            lost,
        }
    }

    fn rect(&self) -> Frac {
        [self.x, self.y, self.w, self.h]
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Area {
    pub id: u32,
    pub oval: bool,
    /// Cubes instead of a soft blur.
    pub cubes: bool,
    pub start: f64,
    pub end: f64,
    /// Sorted by time.
    pub keys: Vec<Key>,
}

const SAME: f64 = 1e-4;
/// Keys come every frame or so: this long without one is a stretch nothing was searched in.
const GAP: f64 = 1.2;
/// An area holds this much longer on both ends: the last frame of a video may be stamped past
/// its length.
const EDGE: f64 = 0.12;

fn union(a: Frac, b: Frac) -> Frac {
    let (x, y) = (a[0].min(b[0]), a[1].min(b[1]));
    let right = (a[0] + a[2]).max(b[0] + b[2]);
    let bottom = (a[1] + a[3]).max(b[1] + b[3]);
    [x, y, right - x, bottom - y]
}

/// `r` with `m` more on every side.
pub fn grown(r: Frac, m: f32) -> Frac {
    [r[0] - m, r[1] - m, r[2] + 2.0 * m, r[3] + 2.0 * m]
}

impl Area {
    /// The box at `t` and whether it is a guess; `None` outside the area's time.
    pub fn at(&self, t: f64) -> Option<(Frac, bool)> {
        if t < self.start - EDGE || t > self.end + EDGE {
            return None;
        }
        let (r, lost) = self.guess(t)?;
        let bridge = if lost { self.bridge(t) } else { None };
        Some((bridge.map_or(r, |b| union(r, b)), lost))
    }

    /// Where a lost thing is if it went straight to the place it was found at.
    fn bridge(&self, t: f64) -> Option<Frac> {
        let i = self.keys.partition_point(|k| k.t <= t + SAME);
        let a = self.keys[..i].iter().rev().find(|k| !k.lost)?;
        let b = self.keys[i..].iter().find(|k| !k.lost)?;
        let k = ((t - a.t) / (b.t - a.t).max(SAME)) as f32;
        let mix = |a: f32, b: f32| a + (b - a) * k;
        let r = [mix(a.x, b.x), mix(a.y, b.y), mix(a.w, b.w), mix(a.h, b.h)];
        Some(grown(r, a.w.max(b.w) * 0.1))
    }

    fn guess(&self, t: f64) -> Option<(Frac, bool)> {
        let i = self.keys.partition_point(|k| k.t <= t + SAME);
        let a = self.keys.get(i.saturating_sub(1))?;
        // Held past the first or the last key, and a guess when that is far.
        let held = |far: f64| {
            if far > GAP {
                (grown(a.rect(), lost_margin(far)), true)
            } else {
                (a.rect(), a.lost)
            }
        };
        let Some(b) = self.keys.get(i) else {
            return Some(held(t - a.t));
        };
        if i == 0 || (t - a.t).abs() <= SAME {
            return Some(held(a.t - t));
        }
        // Between a sure box and a guess both are covered.
        if a.lost || b.lost {
            return Some((union(a.rect(), b.rect()), true));
        }
        let k = ((t - a.t) / (b.t - a.t).max(SAME)) as f32;
        let mix = |a: f32, b: f32| a + (b - a) * k;
        Some((
            [mix(a.x, b.x), mix(a.y, b.y), mix(a.w, b.w), mix(a.h, b.h)],
            false,
        ))
    }

    /// Puts `key` in its place, over one of the same moment.
    pub fn put(&mut self, key: Key) {
        let i = self.keys.partition_point(|k| k.t < key.t - SAME);
        match self.keys.get_mut(i) {
            Some(old) if (old.t - key.t).abs() <= SAME => *old = key,
            _ => self.keys.insert(i, key),
        }
    }

    /// Takes the box set by hand at `t`. Gives how far forward and back it has to be searched
    /// for again: up to the next box set by hand, and back over the lost piece before `t`.
    pub fn fix(&mut self, t: f64, r: Frac) -> (f64, f64) {
        let guess = self.at(t).is_some_and(|a| a.1);
        let ahead = self.keys.iter().find(|k| k.manual && k.t > t + SAME);
        let to = ahead.map_or(self.end, |k| k.t).max(t);
        let back = if self.keys.is_empty() {
            self.start.min(t)
        } else if guess {
            let mut sure = self.keys.iter().rev();
            let sure = sure.find(|k| !k.lost && k.t < t - SAME);
            sure.map_or(self.start, |k| k.t)
        } else {
            t
        };
        let next = ahead.is_some();
        self.keys.retain(|k| {
            // With no box set by hand ahead, keys past the end go too: stretching the area
            // later must not bring them back.
            let inner = k.t > back + SAME && (!next || k.t < to - SAME);
            !inner && (k.t - t).abs() > SAME
        });
        let mut key = Key::new(t, r, false);
        key.manual = true;
        self.put(key);
        (to, back)
    }

    /// Stretches of seconds where the box is a guess.
    pub fn lost_runs(&self) -> Vec<(f64, f64)> {
        let mut raw = Vec::new();
        if let Some(k) = self
            .keys
            .first()
            .filter(|k| k.lost || k.t - self.start > GAP)
        {
            raw.push((self.start, k.t));
        }
        for p in self.keys.windows(2) {
            if p[0].lost || p[1].lost {
                raw.push((p[0].t, p[1].t));
            }
        }
        if let Some(k) = self.keys.last().filter(|k| k.lost || self.end - k.t > GAP) {
            raw.push((k.t, self.end));
        }
        let mut out: Vec<(f64, f64)> = Vec::new();
        for (a, b) in raw {
            let (a, b) = (a.max(self.start), b.min(self.end));
            if b <= a {
                continue;
            }
            match out.last_mut() {
                Some(l) if a <= l.1 + SAME => l.1 = l.1.max(b),
                _ => out.push((a, b)),
            }
        }
        out
    }

    /// Stretches never searched, as `(from a sure key, until)`: left by a closed window or an
    /// edge pulled out.
    pub fn gaps(&self) -> Vec<(f64, f64)> {
        let mut out = Vec::new();
        for p in self.keys.windows(2) {
            let (a, b) = (p[0], p[1]);
            if b.t - a.t > GAP && a.lost != b.lost {
                out.push(if b.lost { (a.t, b.t) } else { (b.t, a.t) });
            }
        }
        let sure = |k: &&Key| !k.lost;
        if self.keys.last().is_some_and(|k| self.end - k.t > GAP)
            && let Some(k) = self.keys.iter().rev().find(sure)
        {
            out.push((k.t, self.end));
        }
        if self.keys.first().is_some_and(|k| k.t - self.start > GAP)
            && let Some(k) = self.keys.iter().find(sure)
        {
            out.push((k.t, self.start));
        }
        out
    }

    /// Drops the guesses from `from` to `until`, to be searched again; the box at `from`.
    pub fn reopen(&mut self, from: f64, until: f64) -> Option<Frac> {
        let (lo, hi) = (from.min(until) - SAME, from.max(until) + SAME);
        self.keys.retain(|k| !(k.lost && k.t >= lo && k.t <= hi));
        let at = self.keys.iter().find(|k| (k.t - from).abs() <= SAME);
        at.map(Key::rect)
    }
}

/// The areas kept beside `video` in its `.studio.json`. An error means there may be areas that
/// cannot be read, or were lost somewhere and not accepted so, and nothing should be made of the
/// video.
pub fn load(video: &Path) -> Result<Vec<Area>, String> {
    let text = match std::fs::read(crate::studio::work_path(video)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // Put aside as unreadable and nothing whole written since.
            let mut bad = crate::studio::work_path(video).into_os_string();
            bad.push(".bad");
            if Path::new(&bad).is_file() {
                return Err(t("Правки этого видео не прочитались. Открой его в студии").into());
            }
            return Ok(Vec::new());
        }
        Err(e) => return Err(e.to_string()),
    };
    let v: serde_json::Value = serde_json::from_slice(&text).map_err(|e| e.to_string())?;
    let size = std::fs::metadata(video).map_or(0, |m| m.len());
    if v["size"].as_u64() != Some(size) || v["blurs"].is_null() {
        return Ok(Vec::new());
    }
    let areas: Vec<Area> = serde_json::from_value(v["blurs"].clone()).map_err(|e| e.to_string())?;
    if v["lost_ok"] != true && areas.iter().any(|a| !a.lost_runs().is_empty()) {
        return Err(t("Есть куски, где область потерялась. Поправь их в студии").into());
    }
    Ok(areas)
}

/// Blurs every area of `areas` seen at `t` in a frame of four bytes a pixel.
pub fn apply(px: &mut [u8], w: u32, h: u32, areas: &[Area], t: f64) {
    let (w, h) = (w as usize, h as usize);
    if px.len() < w * h * 4 {
        return;
    }
    for a in areas {
        let Some((r, _)) = a.at(t) else {
            continue;
        };
        // Wider than asked for: the search is a few pixels off at times.
        let (gx, gy) = (r[2] * 0.04 * w as f32 + 2.0, r[3] * 0.04 * h as f32 + 2.0);
        let (left, top) = (r[0] * w as f32 - gx, r[1] * h as f32 - gy);
        let (right, bottom) = ((r[0] + r[2]) * w as f32 + gx, (r[1] + r[3]) * h as f32 + gy);
        // Cells a third of the shorter side: a face or a number is not read through them.
        let cell = (((right - left).min(bottom - top) / 3.0) as usize).max(8);
        let x0 = (left.max(0.0) as usize).min(w);
        let y0 = (top.max(0.0) as usize).min(h);
        let x1 = (right.ceil().max(0.0) as usize).min(w);
        let y1 = (bottom.ceil().max(0.0) as usize).min(h);
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        let (bw, bh) = (x1 - x0, y1 - y0);
        let mut buf = Vec::with_capacity(bw * bh * 4);
        for y in y0..y1 {
            buf.extend_from_slice(&px[(y * w + x0) * 4..(y * w + x1) * 4]);
        }
        mosaic(&mut buf, bw, bh, cell);
        if !a.cubes {
            let mut mid = buf.clone();
            crate::annotate::blur_pass(&buf, &mut mid, bw, bh, cell / 2, true);
            crate::annotate::blur_pass(&mid, &mut buf, bw, bh, cell / 2, false);
        }
        let (cx, cy) = ((left + right) / 2.0, (top + bottom) / 2.0);
        let (rx, ry) = ((right - left) / 2.0, (bottom - top) / 2.0);
        for y in y0..y1 {
            let (mut from, mut to) = (x0, x1);
            if a.oval {
                let dy = (y as f32 + 0.5 - cy) / ry;
                let half = rx * (1.0 - dy * dy).max(0.0).sqrt();
                from = ((cx - half).max(0.0) as usize).clamp(x0, x1);
                to = ((cx + half).ceil().max(0.0) as usize).clamp(from, x1);
            }
            let s = ((y - y0) * bw + from - x0) * 4;
            px[(y * w + from) * 4..(y * w + to) * 4].copy_from_slice(&buf[s..s + (to - from) * 4]);
        }
    }
}

/// Averages cells of about `cell` pixels; none is smaller, so no pixel stays as it was.
fn mosaic(px: &mut [u8], w: usize, h: usize, cell: usize) {
    let (nx, ny) = ((w / cell).max(1), (h / cell).max(1));
    for j in 0..ny {
        let (y0, y1) = (j * h / ny, (j + 1) * h / ny);
        for i in 0..nx {
            let (x0, x1) = (i * w / nx, (i + 1) * w / nx);
            let mut sum = [0u32; 4];
            for y in y0..y1 {
                for p in px[(y * w + x0) * 4..(y * w + x1) * 4].as_chunks::<4>().0 {
                    for c in 0..4 {
                        sum[c] += u32::from(p[c]);
                    }
                }
            }
            let n = ((x1 - x0) * (y1 - y0)).max(1) as u32;
            let avg = sum.map(|s| (s / n) as u8);
            for y in y0..y1 {
                for p in px[(y * w + x0) * 4..(y * w + x1) * 4]
                    .as_chunks_mut::<4>()
                    .0
                {
                    *p = avg;
                }
            }
        }
    }
}

/// Brightness of a frame.
pub struct Gray {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

impl Gray {
    pub fn from_rgba(w: u32, h: u32, rgba: &[u8]) -> Self {
        let (w, h) = (w as usize, h as usize);
        let px = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .take(w * h)
            .map(|p| {
                ((77 * u32::from(p[0]) + 150 * u32::from(p[1]) + 29 * u32::from(p[2])) >> 8) as u8
            })
            .collect();
        Self { w, h, px }
    }

    /// Averaged over squares of `k` pixels.
    fn small(&self, k: usize) -> Picture {
        let (w, h) = (self.w / k, self.h / k);
        let mut px = vec![0.0; w * h];
        for y in 0..h * k {
            for x in 0..w * k {
                px[y / k * w + x / k] += f32::from(self.px[y * self.w + x]);
            }
        }
        let n = (k * k) as f32;
        px.iter_mut().for_each(|v| *v /= n);
        Picture { w, h, px }
    }
}

#[derive(Clone)]
struct Picture {
    w: usize,
    h: usize,
    px: Vec<f32>,
}

impl Picture {
    /// The `w`×`h` pixels at `(x, y)` of this one, shown at the size `to`.
    fn cut(&self, x: f32, y: f32, w: f32, h: f32, to: (usize, usize)) -> Picture {
        let mut px = Vec::with_capacity(to.0 * to.1);
        let (sx, sy) = (w / to.0 as f32, h / to.1 as f32);
        for j in 0..to.1 {
            let v = (y + (j as f32 + 0.5) * sy - 0.5).clamp(0.0, (self.h - 1) as f32);
            let (v0, fv) = (v as usize, v.fract());
            let v1 = (v0 + 1).min(self.h - 1);
            for i in 0..to.0 {
                let u = (x + (i as f32 + 0.5) * sx - 0.5).clamp(0.0, (self.w - 1) as f32);
                let (u0, fu) = (u as usize, u.fract());
                let u1 = (u0 + 1).min(self.w - 1);
                let at = |a: usize, b: usize| self.px[b * self.w + a];
                let up = at(u0, v0) + (at(u1, v0) - at(u0, v0)) * fu;
                let low = at(u0, v1) + (at(u1, v1) - at(u0, v1)) * fu;
                px.push(up + (low - up) * fv);
            }
        }
        Picture {
            w: to.0,
            h: to.1,
            px,
        }
    }

    /// The same with a mean of zero, and its length.
    fn centred(&self) -> (Vec<f32>, f32) {
        let mean = self.px.iter().sum::<f32>() / self.px.len().max(1) as f32;
        let px: Vec<f32> = self.px.iter().map(|v| v - mean).collect();
        let len = px.iter().map(|v| v * v).sum::<f32>().sqrt();
        (px, len)
    }
}

/// Normalised cross-correlation of the centred `t` with the pixels of `p` at `(x, y)`.
fn ncc(p: &Picture, x: usize, y: usize, t: &(Vec<f32>, f32), w: usize) -> f32 {
    let (mut sum, mut squares, mut both) = (0.0f32, 0.0f32, 0.0f32);
    for (j, row) in t.0.chunks_exact(w).enumerate() {
        let from = (y + j) * p.w + x;
        for (v, k) in p.px[from..from + w].iter().zip(row) {
            sum += v;
            squares += v * v;
            both += v * k;
        }
    }
    let spread = (squares - sum * sum / t.0.len() as f32).max(0.0).sqrt();
    // A flat patch looks like anything.
    if spread < 2.0 * (t.0.len() as f32).sqrt() || t.1 <= 0.0 {
        return 0.0;
    }
    both / (spread * t.1)
}

/// The best place of `t` among top left corners within `reach` of `near`, every `step` pixels.
fn search(
    p: &Picture,
    t: &(Vec<f32>, f32),
    size: (usize, usize),
    near: (f32, f32),
    reach: usize,
    step: usize,
) -> Option<(f32, usize, usize)> {
    let range = |c: f32, side: usize, full: usize| -> Option<(usize, usize)> {
        let last = full.checked_sub(side)? as isize;
        let c = c.round() as isize;
        let from = (c - reach as isize).clamp(0, last);
        let to = (c + reach as isize).clamp(0, last);
        Some((from as usize, to as usize))
    };
    let (x0, x1) = range(near.0, size.0, p.w)?;
    let (y0, y1) = range(near.1, size.1, p.h)?;
    let mut best: Option<(f32, usize, usize)> = None;
    for y in (y0..=y1).step_by(step) {
        for x in (x0..=x1).step_by(step) {
            let s = ncc(p, x, y, t, size.0);
            if best.is_none_or(|b| s > b.0) {
                best = Some((s, x, y));
            }
        }
    }
    best
}

/// The top of the hill between the cells around the best one.
fn finer(
    p: &Picture,
    t: &(Vec<f32>, f32),
    size: (usize, usize),
    (x, y): (usize, usize),
) -> (f32, f32) {
    let at = |x: usize, y: usize| ncc(p, x, y, t, size.0);
    let top = |a: f32, b: f32, c: f32| {
        let bend = a - 2.0 * b + c;
        if bend < -1e-6 {
            ((a - c) / (2.0 * bend)).clamp(-0.5, 0.5)
        } else {
            0.0
        }
    };
    let mid = at(x, y);
    let dx = if x > 0 && x + size.0 < p.w {
        top(at(x - 1, y), mid, at(x + 1, y))
    } else {
        0.0
    };
    let dy = if y > 0 && y + size.1 < p.h {
        top(at(x, y - 1), mid, at(x, y + 1))
    } else {
        0.0
    };
    (x as f32 + dx, y as f32 + dy)
}

/// A score this high is the same thing.
const SURE: f32 = 0.6;
const FOUND_AGAIN: f32 = 0.7;

/// Follows one box from frame to frame.
pub struct Tracker {
    /// The frames are searched shrunk this many times.
    k: usize,
    /// The box to start with and its place from the middle of the patch, in frame shares.
    asked: Frac,
    off: (f32, f32),
    first: Picture,
    now: Picture,
    /// Middle of the patch in shrunk pixels.
    mid: (f32, f32),
    vel: (f32, f32),
    scale: f32,
    lost: f64,
    last: Frac,
}

/// Score, scale, left, top and size of the best match.
type Hit = (f32, f32, usize, usize, (usize, usize));

impl Tracker {
    pub fn new(frame: &Gray, r: Frac) -> Self {
        let (w, h) = (r[2] * frame.w as f32, r[3] * frame.h as f32);
        let k = ((w.max(h) / 40.0).min(w.min(h) / 10.0).ceil() as usize).max(1);
        let small = frame.small(k);
        let side = |v: f32, full: usize| ((v / k as f32).round() as usize).clamp(4, full.max(4));
        let size = (side(w, small.w), side(h, small.h));
        let at = |from: f32, len: usize, full: usize| {
            ((from / k as f32).round() as usize).min(full.saturating_sub(len))
        };
        let x = at(r[0] * frame.w as f32, size.0, small.w);
        let y = at(r[1] * frame.h as f32, size.1, small.h);
        let first = small.cut(x as f32, y as f32, size.0 as f32, size.1 as f32, size);
        let mid = (
            x as f32 + size.0 as f32 / 2.0,
            y as f32 + size.1 as f32 / 2.0,
        );
        let off = (
            r[0] + r[2] / 2.0 - mid.0 * k as f32 / frame.w as f32,
            r[1] + r[3] / 2.0 - mid.1 * k as f32 / frame.h as f32,
        );
        Self {
            k,
            asked: r,
            off,
            now: first.clone(),
            first,
            mid,
            vel: (0.0, 0.0),
            scale: 1.0,
            lost: 0.0,
            last: r,
        }
    }

    /// The box in the next frame, `dt` seconds on, and whether it was lost there.
    pub fn step(&mut self, frame: &Gray, dt: f64) -> (Frac, bool) {
        let small = frame.small(self.k);
        let base = (self.first.w, self.first.h);
        let lost = self.lost > 0.0;
        let reach = (base.0.max(base.1) / 2).clamp(6, 24);
        let (reach, step, scales): (usize, usize, &[f32]) = if lost {
            let wider = (reach as f64 * (1.0 + 4.0 * self.lost)) as usize;
            (wider.min(reach * 4), 2, &[1.0])
        } else {
            (reach, 1, &[1.0, 0.96, 1.04])
        };
        let near = if lost {
            self.mid
        } else {
            (self.mid.0 + self.vel.0, self.mid.1 + self.vel.1)
        };
        let mut best: Option<Hit> = None;
        for &f in scales {
            let scale = (self.scale * f).clamp(0.5, 2.0);
            let side = |v: usize| ((v as f32 * scale).round() as usize).max(4);
            let size = (side(base.0), side(base.1));
            let t = self
                .now
                .cut(0.0, 0.0, base.0 as f32, base.1 as f32, size)
                .centred();
            let corner = |c: f32, side: usize| c - side as f32 / 2.0;
            let from = (corner(near.0, size.0), corner(near.1, size.1));
            let Some(mut hit) = search(&small, &t, size, from, reach, step) else {
                continue;
            };
            if step > 1 {
                let at = (hit.1 as f32, hit.2 as f32);
                hit = search(&small, &t, size, at, step - 1, 1).unwrap_or(hit);
            }
            // Another size only when it is clearly better.
            let edge = if f == 1.0 { 0.0 } else { 0.02 };
            if best.is_none_or(|b| hit.0 - edge > b.0) {
                best = Some((hit.0 - edge, scale, hit.1, hit.2, size));
            }
        }
        let flat = self.first.centred().1 < 6.0 * (self.first.px.len() as f32).sqrt();
        let need = if lost { FOUND_AGAIN } else { SURE };
        if let Some((score, scale, x, y, size)) = best
            && score >= need
            && !flat
        {
            // What was drawn has the last word on the place while it is still recognised: the
            // pattern of the last frames creeps by a cell now and then.
            let whole = (0.0, 0.0, base.0 as f32, base.1 as f32);
            let shown = |p: &Picture| p.cut(whole.0, whole.1, whole.2, whole.3, size).centred();
            let drawn = shown(&self.first);
            let near = (x as f32, y as f32);
            let (x, y) = match search(&small, &drawn, size, near, 2, 1) {
                Some((score, x, y)) if score >= 0.7 => finer(&small, &drawn, size, (x, y)),
                _ => finer(&small, &shown(&self.now), size, (x, y)),
            };
            let patch = small.cut(x, y, size.0 as f32, size.1 as f32, base);
            let t = patch.centred();
            // Against what was drawn, so the pattern cannot wander off to something else.
            let like = ncc(&patch, 0, 0, &self.first.centred(), base.0);
            if like >= 0.35 && t.1 > 0.0 {
                let mid = (x + size.0 as f32 / 2.0, y + size.1 as f32 / 2.0);
                self.vel = if lost {
                    (0.0, 0.0)
                } else {
                    (
                        (self.vel.0 + mid.0 - self.mid.0) / 2.0,
                        (self.vel.1 + mid.1 - self.mid.1) / 2.0,
                    )
                };
                (self.mid, self.scale, self.lost) = (mid, scale, 0.0);
                if score >= 0.8 {
                    for (a, b) in self.now.px.iter_mut().zip(&patch.px) {
                        *a += (b - *a) * 0.1;
                    }
                }
                let (w, h) = (self.asked[2] * scale, self.asked[3] * scale);
                let cx = mid.0 * self.k as f32 / frame.w as f32 + self.off.0 * scale;
                let cy = mid.1 * self.k as f32 / frame.h as f32 + self.off.1 * scale;
                self.last = [cx - w / 2.0, cy - h / 2.0, w, h];
                return (self.last, false);
            }
        }
        self.lost += dt.abs().max(1e-3);
        self.vel = (0.0, 0.0);
        (grown(self.last, lost_margin(self.lost)), true)
    }
}

/// How much is added around a box not seen for `seconds`.
pub fn lost_margin(seconds: f64) -> f32 {
    (0.01 + 0.08 * seconds as f32).min(0.15)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_frame_and_the_way_out_of_a_hiding_place_are_covered() {
        let mut a = Area {
            end: 4.0,
            ..Default::default()
        };
        let at = |x: f32| [x, 0.4, 0.1, 0.1];
        a.put(Key::new(0.0, at(0.1), false));
        a.put(Key::new(1.0, at(0.2), true));
        a.put(Key::new(3.0, at(0.25), true));
        a.put(Key::new(4.0, at(0.8), false));
        assert!(a.at(4.07).is_some() && a.at(4.5).is_none());
        // Three quarters of the way from 0.1 to 0.8.
        let ([x, _, w, _], lost) = a.at(3.0).unwrap();
        assert!(lost && x <= 0.25 && x + w >= 0.725, "{x} {w}");
        assert!(!a.at(4.0).unwrap().1);
    }

    const W: usize = 320;
    const H: usize = 180;

    fn noise(x: usize, y: usize) -> u8 {
        let v = (x as u32)
            .wrapping_mul(374_761_393)
            .wrapping_add((y as u32).wrapping_mul(668_265_263));
        ((v ^ (v >> 13)).wrapping_mul(1_274_126_177) >> 24) as u8
    }

    /// A patterned box of 48×36 at `at` over a quiet background, under a grey wall when `hidden`.
    fn frame(at: (usize, usize), hidden: bool) -> Gray {
        let mut px = vec![0u8; W * H];
        for y in 0..H {
            for x in 0..W {
                px[y * W + x] = 100 + noise(x / 6, y / 6) / 16;
            }
        }
        for y in 0..36 {
            for x in 0..48 {
                px[(at.1 + y) * W + at.0 + x] = noise(x / 5 + 900, y / 5);
            }
        }
        if hidden {
            for y in at.1 - 6..at.1 + 42 {
                for x in at.0 - 6..at.0 + 54 {
                    px[y * W + x] = 90;
                }
            }
        }
        Gray { w: W, h: H, px }
    }

    fn frac(x: usize, y: usize) -> Frac {
        [
            x as f32 / W as f32,
            y as f32 / H as f32,
            48.0 / W as f32,
            36.0 / H as f32,
        ]
    }

    fn off(r: Frac, x: usize, y: usize) -> f32 {
        let dx = r[0] * W as f32 - x as f32;
        let dy = r[1] * H as f32 - y as f32;
        dx.abs().max(dy.abs())
    }

    #[test]
    fn a_moving_pattern_is_followed() {
        let mut tracker = Tracker::new(&frame((40, 40), false), frac(40, 40));
        for i in 1..30 {
            let at = (40 + 5 * i, 40 + 2 * i);
            let (r, lost) = tracker.step(&frame(at, false), 0.033);
            assert!(!lost && off(r, at.0, at.1) <= 4.0, "step {i}: {r:?}");
        }
    }

    #[test]
    fn a_hidden_thing_is_lost_and_found() {
        let mut tracker = Tracker::new(&frame((60, 60), false), frac(60, 60));
        for i in 1..24 {
            let at = (60 + 2 * i, 60);
            let hidden = (8..14).contains(&i);
            let (r, lost) = tracker.step(&frame(at, hidden), 0.033);
            if hidden {
                assert!(lost, "step {i}");
                assert!(r[2] > 48.0 / W as f32);
            } else if !(8..=16).contains(&i) {
                assert!(!lost && off(r, at.0, at.1) <= 4.0, "step {i}: {r:?}");
            }
        }
    }

    #[test]
    fn a_flat_place_is_lost() {
        let flat = || Gray {
            w: W,
            h: H,
            px: vec![128; W * H],
        };
        let mut tracker = Tracker::new(&flat(), frac(100, 60));
        assert!(tracker.step(&flat(), 0.033).1);
    }

    fn area(keys: Vec<Key>) -> Area {
        Area {
            end: 10.0,
            keys,
            ..Area::default()
        }
    }

    #[test]
    fn the_box_goes_between_keys_and_covers_a_lost_piece() {
        let key = |t, x, lost| Key::new(t, [x, 0.1, 0.1, 0.1], lost);
        let mut a = area(vec![
            key(0.0, 0.1, false),
            key(1.0, 0.2, false),
            key(2.0, 0.3, false),
            key(3.0, 0.3, true),
            key(4.0, 0.6, false),
        ]);
        a.end = 4.5;
        let (r, lost) = a.at(0.5).unwrap();
        assert!((r[0] - 0.15).abs() < 1e-6 && !lost);
        let (r, lost) = a.at(3.5).unwrap();
        assert!(lost && r[0] <= 0.3 && r[0] + r[2] >= 0.7 - 1e-6);
        assert_eq!(a.lost_runs(), [(2.0, 4.0)]);
        assert!(a.at(10.5).is_none());
        // Pulled past the last key: the tail is a guess and is to be searched.
        assert!(a.gaps().is_empty());
        a.end = 10.0;
        assert!(a.at(9.0).unwrap().1);
        assert_eq!(a.lost_runs(), [(2.0, 10.0)]);
        assert_eq!(a.gaps(), [(4.0, 10.0)]);
    }

    #[test]
    fn a_box_set_by_hand_clears_the_lost_piece() {
        let key = |t, lost| Key::new(t, [0.1; 4], lost);
        let mut a = area(vec![
            key(0.0, false),
            key(1.0, false),
            key(2.0, true),
            key(3.0, true),
            key(4.0, true),
        ]);
        assert_eq!(a.fix(3.0, [0.5; 4]), (10.0, 1.0));
        assert_eq!(a.keys.len(), 3);
        // The key past `t` is gone, and what follows waits for the search.
        assert_eq!(a.lost_runs(), [(3.0, 10.0)]);
        assert!(a.keys[2].manual);
        // The next fix before it stops there.
        assert_eq!(a.fix(1.0, [0.2; 4]).0, 3.0);
    }

    #[test]
    fn unreadable_or_lost_areas_stop_an_export() {
        let dir = std::env::temp_dir().join(format!("snapling-track-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let video = dir.join("a.mp4");
        std::fs::write(&video, b"video").unwrap();
        let work = crate::studio::work_path(&video);
        let mut bad = work.clone().into_os_string();
        bad.push(".bad");
        assert!(load(&video).unwrap().is_empty());
        std::fs::write(&bad, b"{").unwrap();
        assert!(load(&video).is_err());
        let lost = area(vec![Key::new(0.0, [0.1; 4], true)]);
        let write = |ok: bool| {
            let v = serde_json::json!({ "size": 5, "blurs": [&lost], "lost_ok": ok });
            std::fs::write(&work, v.to_string()).unwrap();
        };
        write(false);
        assert!(load(&video).is_err());
        write(true);
        assert_eq!(load(&video).unwrap().len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn nothing_under_an_area_stays_as_it_was() {
        let (w, h) = (120usize, 80usize);
        for (oval, cubes) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut px: Vec<u8> = (0..w * h)
                .flat_map(|i| [if (i + i / w) % 2 == 0 { 0 } else { 255 }; 4])
                .collect();
            let mut a = area(vec![Key::new(0.0, [0.25, 0.25, 0.5, 0.5], false)]);
            (a.oval, a.cubes) = (oval, cubes);
            apply(&mut px, w as u32, h as u32, &[a], 1.0);
            for y in 20..60 {
                for x in 30..90 {
                    let (dx, dy) = ((x as f32 - 59.5) / 30.0, (y as f32 - 39.5) / 20.0);
                    if !oval || dx * dx + dy * dy <= 1.0 {
                        let v = px[(y * w + x) * 4];
                        assert!(v > 0 && v < 255, "{oval} {cubes} at {x},{y}");
                    }
                }
            }
        }
    }
}
