//! Subtitles over a studio picture: which words are up, how they are laid out and animated.
//! Everything follows from the time given, so frames can be drawn in any order and in parallel.

use crate::annotate::{FontRef, Pt, text_path_in, text_size_in};
use crate::look::{CapMotion, CapStyle, Caps, Word};
use ab_glyph::Font;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, LazyLock, Mutex};
use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, Path, PathBuilder,
    PixmapMut, Point, Rect, SpreadMode, Stroke, Transform,
};

/// A silence longer than this starts a new group.
const PAUSE: f64 = 0.6;
/// How long a group stays after its last word.
const HOLD: f64 = 0.8;
const IN: f64 = 0.2;
const OUT: f64 = 0.15;
const GLIDE: f64 = 0.12;
const DARK: [u8; 3] = [0x11, 0x11, 0x11];
const WHITE: [u8; 3] = [255; 3];
/// Cached outlines are this many pixels per em.
const UNIT: f32 = 100.0;

/// The words said inside `ranges` (seconds, end not included), cut short where a range ends.
pub fn kept(words: &[Word], ranges: &[(f64, f64)]) -> Vec<Word> {
    words
        .iter()
        .filter_map(|w| {
            let (_, end) = ranges.iter().find(|r| (r.0..r.1).contains(&w.start))?;
            Some(Word {
                end: w.end.min(*end),
                ..w.clone()
            })
        })
        .collect()
}

/// Words at once in this style.
pub fn per(caps: &Caps) -> u32 {
    match caps.style {
        CapStyle::Single => 1,
        _ => caps.words,
    }
}

/// Words shown together: at most `per`, split at pauses and after a sentence.
pub fn groups(words: &[Word], per: u32) -> Vec<Range<usize>> {
    let per = per.max(1) as usize;
    let mut out = Vec::new();
    let mut from = 0;
    for i in 1..=words.len() {
        if i == words.len()
            || i - from == per
            || words[i].start - words[i - 1].end > PAUSE
            || ends_sentence(&words[i - 1].text)
        {
            out.push(from..i);
            from = i;
        }
    }
    out
}

fn ends_sentence(s: &str) -> bool {
    s.trim_end_matches(['"', '\'', '»', '”', ')'])
        .ends_with(['.', '!', '?', '…'])
}

/// When group `i` of `list` is up.
pub fn span(words: &[Word], list: &[Range<usize>], i: usize) -> (f64, f64) {
    let g = &list[i];
    let end = words[g.end - 1].end + HOLD;
    let next = list.get(i + 1).map_or(f64::MAX, |n| words[n.start].start);
    (words[g.start].start, end.min(next))
}

/// SubRip text, one entry per group.
pub fn to_srt(words: &[Word], per: u32) -> String {
    let stamp = |t: f64| {
        let ms = (t.max(0.0) * 1000.0).round() as u64;
        let (s, ms) = (ms / 1000, ms % 1000);
        format!("{:02}:{:02}:{:02},{ms:03}", s / 3600, s / 60 % 60, s % 60)
    };
    let list = groups(words, per);
    let mut out = String::new();
    for (i, g) in list.iter().enumerate() {
        let (from, to) = span(words, &list, i);
        let text: Vec<&str> = words[g.clone()].iter().map(|w| w.text.as_str()).collect();
        let (a, b) = (stamp(from), stamp(to));
        out += &format!("{}\n{a} --> {b}\n{}\n\n", i + 1, text.join(" "));
    }
    out
}

/// Time from `a` to `b` shared out by the number of letters.
fn spread(texts: &[String], a: f64, b: f64, out: &mut Vec<Word>) {
    let total: usize = texts.iter().map(|t| t.chars().count()).sum();
    let mut done = 0;
    let at = |n: usize| {
        if n == total {
            b.max(a)
        } else {
            a + (b - a).max(0.0) * n as f64 / total as f64
        }
    };
    for text in texts {
        let start = at(done);
        done += text.chars().count();
        out.push(Word {
            start,
            end: at(done),
            text: text.clone(),
        });
    }
}

/// Puts the words of `text` in place of `range`. Words that stay keep their times, the new ones
/// share the time of those they replace.
pub fn set_text(words: &mut Vec<Word>, range: Range<usize>, text: &str) {
    let range = range.start.min(words.len())..range.end.min(words.len());
    if range.is_empty() {
        return;
    }
    let old = words[range.clone()].to_vec();
    let new: Vec<String> = text.split_whitespace().map(str::to_string).collect();
    let (n, m) = (old.len(), new.len());
    let mut common = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            common[i][j] = if old[i].text == new[j] {
                common[i + 1][j + 1] + 1
            } else {
                common[i + 1][j].max(common[i][j + 1])
            };
        }
    }
    let mut kept = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if old[i].text == new[j] {
            kept.push((i, j));
            i += 1;
            j += 1;
        } else if common[i + 1][j] >= common[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    kept.push((n, m));
    let mut out: Vec<Word> = Vec::new();
    let (mut i, mut j) = (0, 0);
    for (ki, kj) in kept {
        let mut texts = new[j..kj].to_vec();
        let mut keep = old.get(ki).cloned();
        if !texts.is_empty() {
            let (mut a, mut b) = if ki > i {
                (old[i].start, old[ki - 1].end)
            } else {
                (
                    out.last().map_or(old[0].start, |w| w.end),
                    keep.as_ref().map_or(old[n - 1].end, |w| w.start),
                )
            };
            // Typed between two words with no pause: a neighbour shares its time.
            if ki == i && b - a < 0.08 * texts.len() as f64 {
                if let Some(w) = out.pop() {
                    a = w.start;
                    texts.insert(0, w.text);
                } else if let Some(w) = keep.take() {
                    b = w.end;
                    texts.push(w.text);
                }
            }
            spread(&texts, a, b, &mut out);
        }
        out.extend(keep);
        (i, j) = (ki + 1, kj + 1);
    }
    words.splice(range, out);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Face {
    Extra,
    Semi,
    Mono,
}

/// A word with its baseline at 0, `UNIT` pixels per em.
struct Shape {
    /// Width in em.
    w: f32,
    fill: Option<Path>,
    /// Widening outlines that add up to a soft shadow.
    halo: [Option<Path>; 3],
    edge: Option<Path>,
}

fn stroked(path: &Path, em: f32) -> Option<Path> {
    let s = Stroke {
        width: em * UNIT,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    path.stroke(&s, 1.0)
}

fn build(face: Face, text: &str) -> Shape {
    let bytes: &'static [u8] = match face {
        Face::Extra => include_bytes!("../../../assets/fonts/Inter-ExtraBold.otf"),
        Face::Semi => include_bytes!("../../../assets/fonts/Inter-SemiBold.ttf"),
        Face::Mono => include_bytes!("../../../assets/fonts/JetBrainsMono-SemiBold.ttf"),
    };
    let own = FontRef::try_from_slice(bytes).expect("bundled font");
    let has = |f: &FontRef<'_>| text.chars().all(|c| f.glyph_id(c).0 != 0);
    // ponytail: the whole word changes font, mix fonts inside a word if that ever looks wrong.
    let font = if has(&own) {
        own
    } else {
        [
            "Segoe UI",
            "Noto Sans",
            "Microsoft YaHei",
            "Noto Sans CJK SC",
        ]
        .into_iter()
        .filter_map(crate::fonts::font)
        .find(has)
        .unwrap_or(own)
    };
    // ab_glyph sizes a font by its height, not by its em.
    let px = UNIT * font.height_unscaled() / font.units_per_em().unwrap_or(1000.0);
    let ascent = font.ascent_unscaled() / font.height_unscaled() * px;
    let fill = text_path_in(&font, text, Pt { x: 0.0, y: -ascent }, px);
    let grow = |em: f32| fill.as_ref().and_then(|p| stroked(p, em));
    Shape {
        w: text_size_in(&font, text, px).0 / UNIT,
        halo: [grow(0.34), grow(0.2), grow(0.08)],
        edge: grow(0.2),
        fill,
    }
}

fn shape(face: Face, text: &str) -> Arc<Shape> {
    type Cache = HashMap<(Face, String), Arc<Shape>>;
    static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);
    let key = (face, text.to_string());
    let lock = || CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = lock().get(&key) {
        return s.clone();
    }
    let made = Arc::new(build(face, text));
    let mut cache = lock();
    if cache.len() >= 1024 {
        cache.clear();
    }
    cache.insert(key, made.clone());
    made
}

fn out_cubic(p: f32) -> f32 {
    1.0 - (1.0 - p).powi(3)
}

/// From 0 to 1 and a little over on the way.
fn spring(p: f32) -> f32 {
    let q = p - 1.0;
    1.0 + 2.7 * q * q * q + 1.7 * q * q
}

/// Scale of a pop: 0.8, `peak`, 1.
fn pop(p: f32, peak: f32) -> f32 {
    if p < 0.5 {
        0.8 + (peak - 0.8) * out_cubic(p * 2.0)
    } else {
        let q = (p - 0.5) * 2.0;
        peak + (1.0 - peak) * q * q * (3.0 - 2.0 * q)
    }
}

fn part(t: f64, from: f64, len: f64) -> f32 {
    ((t - from) / len.max(0.001)).clamp(0.0, 1.0) as f32
}

fn mix(a: [u8; 3], b: [u8; 3], p: f32) -> [u8; 3] {
    std::array::from_fn(|i| {
        (f32::from(a[i]) + (f32::from(b[i]) - f32::from(a[i])) * p.clamp(0.0, 1.0)) as u8
    })
}

/// Text colour that reads on `c`.
fn ink(c: [u8; 3]) -> [u8; 3] {
    let l = 0.299 * f32::from(c[0]) + 0.587 * f32::from(c[1]) + 0.114 * f32::from(c[2]);
    if l > 140.0 { DARK } else { WHITE }
}

/// Lines filled word by word; widths, gap and room in the same unit.
fn fill_lines(widths: &[f32], gap: f32, room: f32) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let (mut from, mut x) = (0, 0.0);
    for (i, w) in widths.iter().enumerate() {
        if i > from && x + gap + w > room {
            out.push(from..i);
            from = i;
        }
        x = if i == from { *w } else { x + gap + w };
    }
    if from < widths.len() {
        out.push(from..widths.len());
    }
    out
}

/// The same number of lines, as even as they get.
fn even_lines(widths: &[f32], gap: f32, room: f32) -> Vec<Range<usize>> {
    let best = fill_lines(widths, gap, room);
    let (mut lo, mut hi) = (widths.iter().copied().fold(0.0, f32::max), room);
    for _ in 0..12 {
        let mid = (lo + hi) / 2.0;
        if fill_lines(widths, gap, mid).len() <= best.len() {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    fill_lines(widths, gap, hi)
}

fn rounded(b: &mut PathBuilder, x: f32, y: f32, w: f32, h: f32, r: f32) {
    let r = r.min(w / 2.0).min(h / 2.0);
    let k = 0.4477 * r;
    b.move_to(x + r, y);
    b.line_to(x + w - r, y);
    b.cubic_to(x + w - k, y, x + w, y + k, x + w, y + r);
    b.line_to(x + w, y + h - r);
    b.cubic_to(x + w, y + h - k, x + w - k, y + h, x + w - r, y + h);
    b.line_to(x + r, y + h);
    b.cubic_to(x + k, y + h, x, y + h - k, x, y + h - r);
    b.line_to(x, y + r);
    b.cubic_to(x, y + k, x + k, y, x + r, y);
    b.close();
}

struct Pen<'a, 'b> {
    px: &'a mut PixmapMut<'b>,
    bgr: bool,
    alpha: f32,
    /// Moves the whole group while it comes and goes.
    group: Transform,
}

impl Pen<'_, '_> {
    fn color(&self, c: [u8; 3], a: f32) -> Color {
        let [r, g, b] = if self.bgr { [c[2], c[1], c[0]] } else { c };
        let a = (self.alpha * a).clamp(0.0, 1.0);
        Color::from_rgba8(r, g, b, (a * 255.0).round() as u8)
    }

    fn fill(&mut self, path: &Path, c: [u8; 3], a: f32, at: Transform) {
        let mut paint = Paint::default();
        paint.set_color(self.color(c, a));
        let tr = self.group.pre_concat(at);
        self.px.fill_path(path, &paint, FillRule::Winding, tr, None);
    }

    fn shadow(&mut self, s: &Shape, a: f32, at: Transform) {
        if a <= 0.0 {
            return;
        }
        let at = at.pre_translate(0.0, 0.05 * UNIT);
        for (path, k) in s.halo.iter().zip([0.1, 0.16, 0.24]) {
            if let Some(p) = path {
                self.fill(p, [0; 3], k * a, at);
            }
        }
    }

    fn text(&mut self, s: &Shape, c: [u8; 3], a: f32, at: Transform) {
        if let Some(p) = &s.fill {
            self.fill(p, c, a, at);
        }
    }

    /// Coloured up to share `p` of the width, half white after it.
    fn sung(&mut self, s: &Shape, c: [u8; 3], p: f32, at: Transform) {
        let edge = p * 1.12;
        let stops = vec![
            GradientStop::new((edge - 0.12).max(0.0), self.color(c, 1.0)),
            GradientStop::new(edge.min(1.0), self.color(WHITE, UNSUNG)),
        ];
        let (a, b) = (Point::from_xy(0.0, 0.0), Point::from_xy(s.w * UNIT, 0.0));
        let id = Transform::identity();
        if let Some(path) = &s.fill
            && let Some(shader) = LinearGradient::new(a, b, stops, SpreadMode::Pad, id)
        {
            let paint = Paint {
                shader,
                ..Paint::default()
            };
            let tr = self.group.pre_concat(at);
            self.px.fill_path(path, &paint, FillRule::Winding, tr, None);
        }
    }
}

const UNSUNG: f32 = 0.75;

/// A word of the group on the picture: left edge and middle of its line, width, in pixels.
struct Spot {
    x: f32,
    y: f32,
    w: f32,
    shape: Arc<Shape>,
}

/// Subtitles of moment `t` over the picture. Words cut out of the video must be gone already,
/// see [`kept`]: then nothing said before a cut stays up after it for longer than its hold.
pub fn draw(px: &mut PixmapMut<'_>, words: &[Word], caps: &Caps, t: f64, bgr: bool) {
    if !caps.on {
        return;
    }
    let style = caps.style;
    let list = groups(words, per(caps));
    let Some(i) = list.iter().rposition(|g| words[g.start].start <= t) else {
        return;
    };
    let (from, to) = span(words, &list, i);
    if t >= to {
        return;
    }
    let said = &words[list[i].clone()];

    // Font, size as a share of the shorter side, line height and word gap in em.
    let (face, share, line, gap) = match style {
        CapStyle::Box => (Face::Extra, 0.052, 1.32, 0.46),
        CapStyle::Karaoke => (Face::Extra, 0.052, 1.27, 0.28),
        CapStyle::Single => (Face::Extra, 0.088, 1.25, 0.28),
        CapStyle::Plate => (Face::Semi, 0.042, 1.47, 0.27),
        CapStyle::Typed => (Face::Mono, 0.042, 1.45, 0.6),
        CapStyle::Quiet => (Face::Semi, 0.034, 1.4, 0.27),
    };
    let (w, h) = (px.width() as f32, px.height() as f32);
    let tall = h > w * 1.3;
    let y = if style == CapStyle::Quiet && !tall {
        (caps.y + 0.18).min(0.93)
    } else {
        caps.y
    };
    // The buttons of TikTok take the right edge of the lower half.
    let right = if tall && y > 0.5 { 0.82 } else { 0.92 };
    let (mid, room) = ((0.08 + right) / 2.0 * w, (right - 0.08) * w);
    let shapes: Vec<_> = said.iter().map(|w| shape(face, &w.text)).collect();
    let widths: Vec<f32> = shapes.iter().map(|s| s.w).collect();
    let widest = widths.iter().copied().fold(0.0, f32::max);
    let most = if tall { 3 } else { 2 };
    let phone = if tall { 1.3 } else { 1.0 };
    let mut size = w.min(h) * share * phone * caps.size;
    let mut em = room / size;
    for _ in 0..60 {
        if widest <= em && fill_lines(&widths, gap, em).len() <= most {
            break;
        }
        size *= 0.94;
        em = room / size;
    }
    let lines = even_lines(&widths, gap, em);

    let tall_text = lines.len() as f32 * line * size;
    let half = tall_text / 2.0;
    let center = (y * h).min(h * 0.97 - half).max(h * 0.03 + half);
    let mut spots = Vec::with_capacity(said.len());
    let mut rows = Vec::with_capacity(lines.len());
    for (n, l) in lines.iter().enumerate() {
        let gaps = (l.len() - 1) as f32 * gap;
        let wide = (widths[l.clone()].iter().sum::<f32>() + gaps) * size;
        let y = center - half + (n as f32 + 0.5) * line * size;
        let mut x = mid - wide / 2.0;
        rows.push((x, y, wide));
        for shape in &shapes[l.clone()] {
            let w = shape.w * size;
            spots.push(Spot {
                x,
                y,
                w,
                shape: shape.clone(),
            });
            x += w + gap * size;
        }
    }

    let p = part(t, from, IN);
    // Leaves only in the time after its last word.
    let out = OUT.min(to - said[said.len() - 1].end);
    let left = if out > 0.02 { part(to, t, out) } else { 1.0 };
    let (scale, shift, alpha) = match caps.motion {
        CapMotion::Pop => {
            let peak = if style == CapStyle::Single {
                1.06
            } else {
                1.03
            };
            let s = pop(p, peak) * (0.9 + 0.1 * left);
            (s, 0.0, (p * 3.0).min(1.0) * left)
        }
        CapMotion::Rise => {
            let dy = (1.0 - out_cubic(p)) * 0.7 - (1.0 - left) * 0.35;
            (1.0, dy * size, out_cubic(p) * left)
        }
        CapMotion::Fade => (1.0, 0.0, out_cubic(p) * left),
        CapMotion::Still => (1.0, 0.0, 1.0),
    };
    let mut pen = Pen {
        px,
        bgr,
        alpha,
        group: Transform::from_translate(mid, center + shift)
            .pre_scale(scale, scale)
            .pre_translate(-mid, -center),
    };
    let k = size / UNIT;
    // The middle of the letters sits on the middle of the line.
    let place = |x: f32, y: f32| Transform::from_row(k, 0.0, 0.0, k, x, y + 0.34 * size);
    let id = Transform::identity();
    let now = said.iter().rposition(|w| w.start <= t).unwrap_or(0);

    match style {
        CapStyle::Box => {
            let still = caps.motion == CapMotion::Still;
            let glide = match now {
                0 => IN,
                _ => GLIDE.min(said[now].start - said[now - 1].start),
            };
            let p = if still {
                1.0
            } else {
                part(t, said[now].start, glide)
            };
            for s in &spots {
                let at = place(s.x, s.y);
                pen.shadow(&s.shape, 1.0, at);
                if let Some(p) = &s.shape.edge {
                    pen.fill(p, DARK, 0.6, at);
                }
            }
            let cur = &spots[now];
            let prev = &spots[now.saturating_sub(1)];
            let e = spring(p);
            let lerp = |a: f32, b: f32| a + (b - a) * e;
            let pad = 0.22 * size;
            let (x, y) = (lerp(prev.x, cur.x), lerp(prev.y, cur.y));
            let (wide, high) = (lerp(prev.w, cur.w).max(1.0) + pad * 2.0, 1.22 * size);
            let grow = if now == 0 { 0.6 + 0.4 * e } else { 1.0 };
            let (gw, gh) = (wide * grow, high * grow);
            let mut b = PathBuilder::new();
            let left = x - pad + (wide - gw) / 2.0;
            rounded(&mut b, left, y - gh / 2.0, gw, gh, 0.3 * size);
            if let Some(path) = b.finish() {
                pen.fill(&path, caps.tint, 1.0, id);
            }
            let ink = ink(caps.tint);
            for (i, s) in spots.iter().enumerate() {
                let c = if i == now {
                    mix(WHITE, ink, p * 1.6)
                } else if i + 1 == now {
                    mix(ink, WHITE, p * 1.6)
                } else {
                    WHITE
                };
                pen.text(&s.shape, c, 1.0, place(s.x, s.y));
            }
        }
        CapStyle::Karaoke => {
            for (s, w) in spots.iter().zip(said) {
                let at = place(s.x, s.y);
                pen.shadow(&s.shape, 1.0, at);
                if let Some(p) = &s.shape.edge {
                    pen.fill(p, DARK, 0.85, at);
                }
                let p = part(t, w.start, (w.end - w.start).max(0.08));
                if p <= 0.0 {
                    pen.text(&s.shape, WHITE, UNSUNG, at);
                } else if p >= 1.0 {
                    pen.text(&s.shape, caps.tint, 1.0, at);
                } else {
                    pen.sung(&s.shape, caps.tint, p, at);
                }
            }
        }
        CapStyle::Single => {
            for s in &spots {
                let at = place(s.x, s.y);
                pen.shadow(&s.shape, 0.8, at);
                if let Some(p) = &s.shape.edge {
                    pen.fill(p, DARK, 1.0, at);
                }
                pen.text(&s.shape, WHITE, 1.0, at);
            }
        }
        CapStyle::Plate => {
            let mut b = PathBuilder::new();
            for (x, y, wide) in &rows {
                let (pad, high) = (0.5 * size, 1.8 * size);
                let (left, top) = (x - pad, y - high / 2.0);
                rounded(&mut b, left, top, wide + pad * 2.0, high, 0.4 * size);
            }
            if let Some(path) = b.finish() {
                pen.fill(&path, DARK, 1.0, id);
            }
            for s in &spots {
                pen.text(&s.shape, WHITE, 1.0, place(s.x, s.y));
            }
        }
        CapStyle::Typed => {
            let (mut x, mut y) = (rows[0].0, rows[0].1);
            for (s, w) in spots[..=now].iter().zip(said) {
                let n = w.text.chars().count();
                let p = part(t, w.start, w.end - w.start);
                let shown = ((p * n as f32).floor() as usize + 1).min(n);
                (x, y) = (s.x, s.y);
                for c in w.text.chars().take(shown) {
                    let letter = shape(face, c.encode_utf8(&mut [0; 4]));
                    pen.shadow(&letter, 1.0, place(x, y));
                    pen.text(&letter, WHITE, 1.0, place(x, y));
                    x += letter.w * size;
                }
            }
            let idle = t - said[now].end;
            if idle < 0.0 || idle.rem_euclid(0.8) < 0.45 {
                let (high, wide) = (1.2 * size, (0.1 * size).max(1.5));
                let left = x + 0.12 * size;
                if let Some(r) = Rect::from_xywh(left, y - high / 2.0, wide, high) {
                    pen.fill(&PathBuilder::from_rect(r), caps.tint, 1.0, id);
                }
            }
        }
        CapStyle::Quiet => {
            for s in &spots {
                let at = place(s.x, s.y);
                pen.shadow(&s.shape, 1.3, at);
                pen.text(&s.shape, WHITE, 1.0, at);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiny_skia::Pixmap;

    fn word(start: f64, end: f64, text: &str) -> Word {
        Word {
            start,
            end,
            text: text.into(),
        }
    }

    fn said() -> Vec<Word> {
        vec![
            word(0.0, 0.4, "это"),
            word(0.5, 0.9, "можно"),
            word(1.0, 1.5, "сделать"),
            word(1.5, 2.0, "проще."),
            word(2.1, 2.4, "Open"),
            word(3.4, 3.8, "folder"),
        ]
    }

    #[test]
    fn groups_split_on_count_sentence_and_pause() {
        let w = said();
        assert_eq!(groups(&w, 8), [0..4, 4..5, 5..6]);
        assert_eq!(groups(&w, 3), [0..3, 3..4, 4..5, 5..6]);
        assert_eq!(groups(&w, 0).len(), 6);
        assert!(groups(&[], 4).is_empty());
        let g = groups(&w, 8);
        assert_eq!(span(&w, &g, 0), (0.0, 2.1));
        assert!((span(&w, &g, 1).1 - 3.2).abs() < 1e-9);
    }

    #[test]
    fn kept_words_end_with_their_range() {
        let w = said();
        assert!(kept(&w, &[]).is_empty());
        let got = kept(&w, &[(0.0, 0.7), (1.5, 9.0)]);
        assert_eq!(got[..2], [w[0].clone(), word(0.5, 0.7, "можно")]);
        assert_eq!(got[2..], w[3..]);
        assert!(kept(&w, &[(0.1, 0.5)]).is_empty());
    }

    #[test]
    fn single_shows_one_word() {
        let mut caps = Caps::default();
        assert_eq!(per(&caps), caps.words);
        caps.style = CapStyle::Single;
        assert_eq!(per(&caps), 1);
    }

    #[test]
    fn a_group_does_not_outlive_a_long_cut() {
        let w = [word(0.0, 5.0, "до"), word(5.1, 5.4, "после")];
        let w = kept(&w, &[(0.0, 1.0), (3.0, 9.0)]);
        for &style in CapStyle::ALL {
            let caps = Caps {
                style,
                ..Caps::default()
            };
            let seen = |t: f64| {
                let mut pm = Pixmap::new(192, 108).unwrap();
                draw(&mut pm.as_mut(), &w, &caps, t, false);
                pm.data().iter().any(|&b| b != 0)
            };
            assert!(seen(0.9) && !seen(3.0) && !seen(5.0) && seen(5.3));
        }
    }

    #[test]
    fn srt_format() {
        let w = [word(1.0, 1.5, "a"), word(3661.25, 3662.0, "b")];
        assert_eq!(
            to_srt(&w, 4),
            "1\n00:00:01,000 --> 00:00:02,300\na\n\n2\n01:01:01,250 --> 01:01:02,800\nb\n\n"
        );
    }

    #[test]
    fn set_text_keeps_times_of_unchanged_words() {
        let mut w = said();
        set_text(&mut w, 0..4, "это нельзя сделать проще.");
        assert_eq!(w[1], word(0.5, 0.9, "нельзя"));
        assert_eq!((&w[0], &w[2..]), (&said()[0], &said()[2..]));

        set_text(&mut w, 0..4, "это нельзя сделать намного проще.");
        assert_eq!(w.len(), 7);
        assert_eq!(w[4].end, 2.0);
        assert!(w.windows(2).all(|p| p[0].end <= p[1].start + 1e-9));
        assert!(w.iter().all(|w| w.end > w.start));

        set_text(&mut w, 0..5, "да это проще.");
        assert_eq!(w[2], word(1.5, 2.0, "проще."));
        assert!(w[0].start == 0.0 && w[1].end == 0.4);

        set_text(&mut w, 0..3, " ");
        assert_eq!(w, said()[4..]);
        set_text(&mut w, 5..9, "x");
        assert_eq!(w.len(), 2);
    }

    #[test]
    fn lines_are_even_and_fit() {
        assert_eq!(even_lines(&[3.0, 3.0, 3.0, 3.0], 1.0, 12.0), [0..2, 2..4]);
        assert_eq!(even_lines(&[3.0], 1.0, 12.0).len(), 1);
    }

    #[test]
    fn every_style_draws_at_any_time() {
        let w = said();
        for &style in CapStyle::ALL {
            for &motion in CapMotion::ALL {
                let caps = Caps {
                    style,
                    motion,
                    size: 2.0,
                    words: 8,
                    ..Caps::default()
                };
                for (pw, ph) in [(108, 192), (192, 108)] {
                    let seen = |t: f64| {
                        let mut pm = Pixmap::new(pw, ph).unwrap();
                        draw(&mut pm.as_mut(), &w, &caps, t, true);
                        pm.data().iter().any(|&b| b != 0)
                    };
                    for i in -5..60 {
                        seen(f64::from(i) * 0.1);
                    }
                    assert!(seen(0.1) && seen(1.2), "{style:?} {motion:?}");
                    assert!(!seen(-0.1) && !seen(3.3) && !seen(5.0));
                }
            }
        }
        let mut pm = Pixmap::new(4, 4).unwrap();
        draw(&mut pm.as_mut(), &[], &Caps::default(), 0.0, false);
        let odd = [word(0.0, 0.0, ""), word(0.0, 0.0, "漢字")];
        draw(&mut pm.as_mut(), &odd, &Caps::default(), 0.0, false);
    }

    /// `SNAP_PREVIEW=<dir> cargo test -p snapling-core render_captions -- --ignored`
    #[test]
    #[ignore]
    fn render_captions() {
        let dir = std::path::PathBuf::from(std::env::var("SNAP_PREVIEW").expect("SNAP_PREVIEW"));
        std::fs::create_dir_all(&dir).unwrap();
        let w = said();
        for &style in CapStyle::ALL {
            let caps = Caps {
                style,
                ..Caps::default()
            };
            for (pw, ph) in [(1080, 1920), (1920, 1080)] {
                for t in [0.05, 0.56, 1.3, 1.95] {
                    let mut pm = Pixmap::new(pw, ph).unwrap();
                    pm.fill(Color::from_rgba8(0x5B, 0x6B, 0x62, 255));
                    let from = std::time::Instant::now();
                    draw(&mut pm.as_mut(), &w, &caps, t, false);
                    println!("{style:?} {pw}x{ph} {t}: {:?}", from.elapsed());
                    let file = dir.join(format!("{style:?}-{pw}x{ph}-{:.0}.png", t * 1000.0));
                    let kind = image::ExtendedColorType::Rgba8;
                    image::save_buffer(file, pm.data(), pw, ph, kind).unwrap();
                }
            }
        }
    }
}
