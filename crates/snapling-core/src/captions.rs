//! Subtitles over a studio picture: which words are up, how they are laid out and animated.
//! Everything follows from the time given, so frames can be drawn in any order and in parallel.

use crate::annotate::{FontRef, Pt, text_path_in, text_size_in};
use crate::look::{CapMotion, CapStyle, Caps, PlateFx, PlateShape, Word, WordFx};
use ab_glyph::Font;
use std::collections::HashMap;
use std::f32::consts::PI;
use std::ops::Range;
use std::sync::{Arc, LazyLock, Mutex};
use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Mask, Paint, Path,
    PathBuilder, Pixmap, PixmapMut, PixmapPaint, Point, Rect, SpreadMode, Stroke, Transform,
};

/// A silence longer than this starts a new group.
const PAUSE: f64 = 0.6;
/// How long a group stays after its last word.
const HOLD: f64 = 0.8;
const IN: f64 = 0.2;
const OUT: f64 = 0.12;
/// Between letters of `CapMotion::Letters`, for one letter to come in and for all of them.
const LETTER: f64 = 0.018;
const LETTER_IN: f64 = 0.14;
const LETTERS: f64 = 0.35;
const GLIDE: f64 = 0.12;
const DARK: [u8; 3] = [0x11, 0x11, 0x11];
const WHITE: [u8; 3] = [255; 3];
/// Cached outlines are this many pixels per em.
const UNIT: f32 = 100.0;

/// The words said inside `ranges` (seconds, end not included), cut short where a range ends.
/// The place of a line goes to its first word that is left.
// ponytail: a line is taken to end with its sentence, at a pause or at the next placed word;
// pass the words per line in if a whole cut line must not hand its place on.
pub fn kept(words: &[Word], ranges: &[(f64, f64)]) -> Vec<Word> {
    let mut out = Vec::new();
    let mut place = None;
    for (i, w) in words.iter().enumerate() {
        if i > 0 && parted(&words[i - 1], w) {
            place = None;
        }
        place = w.at.or(place);
        if let Some((_, end)) = ranges.iter().find(|r| (r.0..r.1).contains(&w.start)) {
            out.push(Word {
                end: w.end.min(*end),
                at: place.take(),
                ..w.clone()
            });
        }
    }
    out
}

/// A pause, the end of a sentence or a line with its own place lies between two words.
fn parted(a: &Word, b: &Word) -> bool {
    b.at.is_some() || b.start - a.end > PAUSE || ends_sentence(&a.text)
}

/// Words at once in this style.
pub fn per(caps: &Caps) -> u32 {
    match caps.style {
        CapStyle::Single => 1,
        _ => caps.words,
    }
}

/// Words shown together: at most `per`, split at pauses, after a sentence and
/// before a word with its own place.
pub fn groups(words: &[Word], per: u32) -> Vec<Range<usize>> {
    let per = per.max(1) as usize;
    let mut out = Vec::new();
    let mut from = 0;
    for i in 1..=words.len() {
        if i == words.len() || i - from == per || parted(&words[i - 1], &words[i]) {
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
            at: None,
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
    let place = old[0].at;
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
    let len = out.len();
    place_line(&mut out, 0..len, place);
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
    // Marks that only join or colour emoji.
    let chars: Vec<char> = text
        .chars()
        .filter(|c| !matches!(c, '\u{FE0F}' | '\u{200D}'))
        .collect();
    let mut fonts = vec![FontRef::try_from_slice(bytes).expect("bundled font")];
    let has = |f: &FontRef<'_>| chars.iter().all(|&c| f.glyph_id(c).0 != 0);
    if !has(&fonts[0]) {
        let more = [
            "Segoe UI",
            "Noto Sans",
            "Microsoft YaHei",
            "Noto Sans CJK SC",
        ];
        fonts.extend(more.into_iter().filter_map(crate::fonts::font));
        // One font for the whole word when there is such a font.
        if let Some(i) = fonts.iter().position(has) {
            fonts.swap(0, i);
        }
        let emoji = ["Segoe UI Emoji", "Noto Emoji"];
        fonts.extend(emoji.into_iter().filter_map(crate::fonts::font));
    }
    let pick = |c: char| fonts.iter().position(|f| f.glyph_id(c).0 != 0).unwrap_or(0);
    let mut all = PathBuilder::new();
    let mut x = 0.0;
    for run in chars.chunk_by(|a, b| pick(*a) == pick(*b)) {
        let font = &fonts[pick(run[0])];
        let run: String = run.iter().collect();
        // ab_glyph sizes a font by its height, not by its em.
        let px = UNIT * font.height_unscaled() / font.units_per_em().unwrap_or(1000.0);
        let ascent = font.ascent_unscaled() / font.height_unscaled() * px;
        if let Some(p) = text_path_in(font, &run, Pt { x, y: -ascent }, px) {
            all.push_path(&p);
        }
        x += text_size_in(font, &run, px).0;
    }
    let fill = all.finish();
    let grow = |em: f32| fill.as_ref().and_then(|p| stroked(p, em));
    Shape {
        w: x / UNIT,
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

/// From `a` over `peak` to `b`.
fn settle(p: f32, a: f32, peak: f32, b: f32) -> f32 {
    if p < 0.5 {
        a + (peak - a) * out_cubic(p * 2.0)
    } else {
        let q = (p - 0.5) * 2.0;
        peak + (b - peak) * q * q * (3.0 - 2.0 * q)
    }
}

fn part(t: f64, from: f64, len: f64) -> f32 {
    ((t - from) / len.max(0.001)).clamp(0.0, 1.0) as f32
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
    balance(widths, gap, room, fill_lines(widths, gap, room).len())
}

/// At most `n` lines, as narrow as they get.
fn balance(widths: &[f32], gap: f32, room: f32, n: usize) -> Vec<Range<usize>> {
    let (mut lo, mut hi) = (widths.iter().copied().fold(0.0, f32::max), room);
    for _ in 0..12 {
        let mid = (lo + hi) / 2.0;
        if fill_lines(widths, gap, mid).len() <= n {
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

/// Moves by itself: offset in pixels, turn in degrees, scale.
#[derive(Debug, Clone, Copy)]
struct Pose {
    dx: f32,
    dy: f32,
    rot: f32,
    s: f32,
}

const REST: Pose = Pose {
    dx: 0.0,
    dy: 0.0,
    rot: 0.0,
    s: 1.0,
};

impl Pose {
    fn and(self, o: Pose) -> Pose {
        Pose {
            dx: self.dx + o.dx,
            dy: self.dy + o.dy,
            rot: self.rot + o.rot,
            s: self.s * o.s,
        }
    }

    fn weak(self, k: f32) -> Pose {
        Pose {
            dx: self.dx * k,
            dy: self.dy * k,
            rot: self.rot * k,
            s: 1.0 + (self.s - 1.0) * k,
        }
    }

    fn about(self, x: f32, y: f32) -> Transform {
        Transform::from_translate(x + self.dx, y + self.dy)
            .pre_rotate(self.rot)
            .pre_scale(self.s, self.s)
            .pre_translate(-x, -y)
    }
}

/// A plate before it gets its shape: left, right, middle and height.
#[derive(Debug, Clone, Copy)]
struct Bar {
    l: f32,
    r: f32,
    y: f32,
    h: f32,
}

fn lerp(a: f32, b: f32, p: f32) -> f32 {
    a + (b - a) * p
}

impl Bar {
    fn toward(self, o: Bar, p: f32) -> Bar {
        Bar {
            l: lerp(self.l, o.l, p),
            r: lerp(self.r, o.r, p),
            y: lerp(self.y, o.y, p),
            h: lerp(self.h, o.h, p),
        }
    }

    fn scaled(self, x: f32, y: f32) -> Bar {
        let (mid, half) = ((self.l + self.r) / 2.0, (self.r - self.l) / 2.0 * x);
        Bar {
            l: mid - half,
            r: mid + half,
            h: self.h * y,
            ..self
        }
    }

    /// The first share `p` of it.
    fn head(self, p: f32) -> Bar {
        Bar {
            r: lerp(self.l, self.r, p),
            ..self
        }
    }

    /// Without the first share `p`.
    fn tail(self, p: f32) -> Bar {
        Bar {
            l: lerp(self.l, self.r, p),
            ..self
        }
    }

    fn put(self, b: &mut PathBuilder, shape: PlateShape, em: f32) {
        let (w, h) = (self.r - self.l, self.h);
        if w < 0.5 || h < 0.5 {
            return;
        }
        let (top, bottom) = (self.y - h / 2.0, self.y + h / 2.0);
        let r = match shape {
            PlateShape::Round => 0.3 * em,
            PlateShape::Pill => h / 2.0,
            PlateShape::Square => 0.0,
            PlateShape::Slant => {
                let lean = (SLANT * h / 2.0).min(w / 2.0);
                b.move_to(self.l + lean, top);
                b.line_to(self.r + lean, top);
                b.line_to(self.r - lean, bottom);
                b.line_to(self.l - lean, bottom);
                b.close();
                return;
            }
        };
        rounded(b, self.l, top, w, h, r);
    }

    fn path(self, shape: PlateShape, em: f32) -> Option<Path> {
        let mut b = PathBuilder::new();
        self.put(&mut b, shape, em);
        b.finish()
    }

    /// A felt-tip stroke over the bar, from share `a` of its length to share `b`.
    fn marker(self, a: f32, b: f32, seed: f32, em: f32) -> Option<Path> {
        if b - a < 0.01 {
            return None;
        }
        const N: usize = 14;
        let (l, r) = (self.l - 0.08 * em, self.r + 0.16 * em);
        let mid = (l + r) / 2.0;
        let rough = |u: f32, s: f32| {
            ((u * 9.0 + s).sin() * 0.035 + (u * 23.0 + s * 1.7).sin() * 0.018) * em
        };
        let edge = |i: usize, side: f32| {
            let u = lerp(a, b, i as f32 / N as f32);
            let x = lerp(l, r, u);
            let y = self.y + side * self.h * 0.46 + rough(u, seed + side) - (x - mid) * 0.052;
            (x, y)
        };
        let nib = |u: f32, out: f32| {
            let x = lerp(l, r, u);
            (x + out * em, self.y - (x - mid) * 0.052)
        };
        let mut p = PathBuilder::new();
        let start = nib(a, -0.07);
        p.move_to(start.0, start.1);
        for (x, y) in (0..=N)
            .map(|i| edge(i, -1.0))
            .chain([nib(b, 0.07)])
            .chain((0..=N).rev().map(|i| edge(i, 1.0)))
        {
            p.line_to(x, y);
        }
        p.close();
        p.finish()
    }
}

/// Lean of a slanted plate, about 10 degrees.
const SLANT: f32 = 0.176;
/// Space between a word and the ends of its plate, em.
const PAD: f32 = 0.22;
const UNSUNG: f32 = 0.75;

/// A word of the group on the picture: left edge and middle of its line, width, in pixels.
#[derive(Clone)]
struct Spot {
    x: f32,
    y: f32,
    w: f32,
    row: usize,
    shape: Arc<Shape>,
}

/// A group laid out, not turned and not moving.
struct Block {
    face: Face,
    /// Pixels in an em.
    size: f32,
    /// Between words, pixels.
    gap: f32,
    spots: Vec<Spot>,
    /// Left edge, middle and width of every line.
    rows: Vec<(f32, f32, f32)>,
    /// Centre x and y, width and height with the plates.
    frame: [f32; 4],
}

/// The group on screen at `t`: its words, when it comes and goes.
fn shown<'a>(words: &'a [Word], caps: &Caps, t: f64) -> Option<(&'a [Word], f64, f64)> {
    if !caps.on {
        return None;
    }
    let list = groups(words, per(caps));
    let i = list.iter().rposition(|g| words[g.start].start <= t)?;
    let (from, to) = span(words, &list, i);
    (t < to).then(|| (&words[list[i].clone()], from, to))
}

/// Centre of a block of `size` held inside 0..`full` with a margin.
fn inside(c: f32, size: f32, margin: f32, full: f32) -> f32 {
    let half = size / 2.0 + margin;
    if half * 2.0 > full {
        full / 2.0
    } else {
        c.clamp(half, full - half)
    }
}

fn arrange(said: &[Word], caps: &Caps, (w, h): (f32, f32)) -> Block {
    let style = caps.style;
    // Font, size as a share of the shorter side, line height and word gap in em.
    let (face, share, line, gap) = match style {
        CapStyle::Box => (Face::Extra, 0.052, 1.32, 0.46),
        CapStyle::Karaoke => (Face::Extra, 0.052, 1.27, 0.28),
        CapStyle::Single => (Face::Extra, 0.088, 1.25, 0.28),
        CapStyle::Plate => (Face::Semi, 0.042, 1.47, 0.27),
        CapStyle::Typed => (Face::Mono, 0.042, 1.45, 0.6),
        CapStyle::Quiet => (Face::Semi, 0.034, 1.4, 0.27),
    };
    // What the plates add to the text on each side and to its height.
    let (side, extra) = match style {
        CapStyle::Plate => (0.5, ROW - line),
        _ => (PAD, 0.0),
    };
    let (x, y) = said[0].at.unwrap_or((caps.x, caps.y));
    let tall = h > w * 1.3;
    let y = if style == CapStyle::Quiet && !tall {
        (y + 0.18).min(0.93)
    } else {
        y
    };
    // The buttons of TikTok take the right edge of the lower half.
    let right = if tall && y > 0.5 { 0.82 } else { 0.92 };
    let mid = ((0.08 + right) / 2.0 + x - 0.5) * w;
    let room = (right - 0.08) * w;
    let shapes: Vec<_> = said.iter().map(|w| shape(face, &w.text)).collect();
    let widths: Vec<f32> = shapes.iter().map(|s| s.w).collect();
    let widest = widths.iter().copied().fold(0.0, f32::max);
    let long = |l: &Range<usize>| {
        widths[l.clone()].iter().sum::<f32>() + l.len().saturating_sub(1) as f32 * gap
    };
    let (sin, cos) = caps.angle.to_radians().sin_cos();
    let (sin, cos) = (sin.abs(), cos.abs());
    let outer = |lines: &[Range<usize>], size: f32| {
        let wide = lines.iter().map(long).fold(0.0, f32::max) + side * 2.0;
        let high = lines.len() as f32 * line + extra;
        (wide * size, high * size)
    };
    let turned = |(bw, bh): (f32, f32)| (bw * cos + bh * sin, bw * sin + bh * cos);

    let most = if tall { 3 } else { 2 };
    let phone = if tall { 1.3 } else { 1.0 };
    let mut size = w.min(h) * share * phone * caps.size;
    let mut lines = even_lines(&widths, gap, room / size);
    for _ in 0..60 {
        let (tw, th) = turned(outer(&lines, size));
        if widest <= room / size && lines.len() <= most && tw <= w * 0.96 && th <= h * 0.96 {
            break;
        }
        size *= 0.94;
        lines = even_lines(&widths, gap, room / size);
    }
    // Close to a side more, shorter lines keep it where it was put.
    let margin = 0.02 * w;
    let free = 2.0 * (mid - margin).min(w - margin - mid);
    let mut n = lines.len();
    while n < said.len().min(4) && turned(outer(&lines, size)).0 > free {
        n += 1;
        lines = balance(&widths, gap, room / size, n);
    }

    let (bw, bh) = outer(&lines, size);
    let (tw, th) = turned((bw, bh));
    let cx = inside(mid, tw, margin, w);
    let cy = inside(y * h, th, (0.03 * h - extra * size / 2.0).max(0.02 * h), h);
    let mut spots = Vec::with_capacity(said.len());
    let mut rows = Vec::with_capacity(lines.len());
    for (row, l) in lines.iter().enumerate() {
        let wide = long(l) * size;
        let y = cy + (row as f32 + 0.5 - lines.len() as f32 / 2.0) * line * size;
        let mut x = cx - wide / 2.0;
        rows.push((x, y, wide));
        for shape in &shapes[l.clone()] {
            let w = shape.w * size;
            spots.push(Spot {
                x,
                y,
                w,
                row,
                shape: shape.clone(),
            });
            x += w + gap * size;
        }
    }
    Block {
        face,
        size,
        gap: gap * size,
        spots,
        rows,
        frame: [cx, cy, bw, bh],
    }
}

/// Height of a line of `CapStyle::Plate`, em.
const ROW: f32 = 1.8;

/// Centre x, centre y, width and height in pixels of the block up at `t` in a picture of `size`,
/// before it is turned by `Caps::angle` about its centre.
pub fn frame_of(size: (f32, f32), words: &[Word], caps: &Caps, t: f64) -> Option<[f32; 4]> {
    let (said, ..) = shown(words, caps, t)?;
    Some(arrange(said, caps, size).frame)
}

/// Puts the line of words `range` at `at`, or back where all lines are.
pub fn place_line(words: &mut [Word], range: Range<usize>, at: Option<(f32, f32)>) {
    let range = range.start.min(words.len())..range.end.min(words.len());
    if range.start >= range.end {
        return;
    }
    let line = &mut words[range];
    line.iter_mut().for_each(|w| w.at = None);
    line[0].at = at;
}

/// How the whole group moves, before the turn, and how solid it is.
fn entrance(caps: &Caps, b: &Block, t: f64, from: f64, to: f64, end: f64) -> (Transform, f32) {
    let p = part(t, from, IN);
    // Leaves only in the time after its last word.
    let out = OUT.min(to - end);
    let left = if out > 0.02 { part(to, t, out) } else { 1.0 };
    let (gone, e, quick) = (1.0 - left, out_cubic(p), (p * 3.0).min(1.0));
    let [cx, cy, _, high] = b.frame;
    let (mut pose, mut pivot) = (REST, cy);
    let alpha = match caps.motion {
        CapMotion::Pop => {
            let peak = if caps.style == CapStyle::Single {
                1.06
            } else {
                1.03
            };
            pose.s = settle(p, 0.8, peak, 1.0) * (1.0 - 0.1 * gone);
            quick
        }
        CapMotion::Rise => {
            pose.dy = ((1.0 - e) * 0.7 - gone * 0.35) * b.size;
            e
        }
        CapMotion::Drop => {
            let p = part(t, from, 0.26);
            pose.dy = -((1.0 - spring(p)) * 1.5 + gone * 0.6) * b.size;
            quick
        }
        CapMotion::Slide => {
            let p = part(t, from, 0.24);
            pose.dx = ((out_cubic(p) - 1.0) * 2.4 + gone * 1.2) * b.size;
            e
        }
        CapMotion::Zoom => {
            pose.s = 1.6 - 0.6 * e + 0.3 * gone;
            p
        }
        CapMotion::Swing => {
            let p = part(t, from, 0.7);
            pivot = cy - high / 2.0;
            pose.rot = -13.0 * (p * 3.0 * PI).cos() * (1.0 - p).powi(2) + 7.0 * gone;
            quick
        }
        CapMotion::Fade => e,
        CapMotion::Words | CapMotion::Letters if caps.style == CapStyle::Typed => e,
        CapMotion::Words | CapMotion::Letters => 1.0,
        CapMotion::Still => return (Transform::identity(), 1.0),
    };
    (pose.about(cx, pivot), alpha * left)
}

/// What `Caps::word` makes of word `i` while word `now` is said; the one before settles back.
fn word_pose(caps: &Caps, said: &[Word], i: usize, now: usize, em: f32, t: f64) -> Pose {
    let still = caps.motion == CapMotion::Still || caps.style == CapStyle::Typed;
    if still || i > now || i + 1 < now {
        return REST;
    }
    let from = said[i].start;
    let mut pose = REST;
    match caps.word {
        WordFx::None => return REST,
        WordFx::Grow => pose.s = settle(part(t, from, 0.2), 1.0, 1.19, 1.14),
        WordFx::Hop => pose.dy = -0.22 * em * (PI * part(t, from, 0.24)).sin().max(0.0),
        WordFx::Tilt => {
            let p = part(t, from, 0.34);
            pose.rot = -5.0 * (p * 10.0).min(1.0) * (p * 1.5 * PI).cos() * (1.0 - p);
        }
        WordFx::Shake => {
            let p = part(t, from, 0.36);
            let (a, fade) = (p * 0.36 * 2.0 * PI, (1.0 - p).powi(2));
            pose.dx = (a * 9.0).sin() * 0.07 * em * fade;
            pose.dy = (a * 7.0).sin() * 0.035 * em * fade;
            pose.rot = (a * 8.0).sin() * 2.0 * fade;
        }
    }
    if i == now {
        pose
    } else {
        pose.weak(1.0 - part(t, said[now].start, 0.1))
    }
}

/// Something to draw with letters in it: a word, or one letter of it.
struct Glyph {
    shape: Arc<Shape>,
    at: Transform,
    alpha: f32,
    word: usize,
    /// Where it begins in its word and how wide the word is, em.
    off: f32,
    wide: f32,
}

/// Plates of `CapStyle::Box`: those below the letters with their strength, and the one the
/// letters change colour on.
type Plates = (Vec<(Path, f32)>, Vec<Path>);

fn plates(caps: &Caps, said: &[Word], spots: &[Spot], now: usize, em: f32, t: f64) -> Plates {
    let still = caps.motion == CapMotion::Still;
    let pad = PAD * em;
    let home = |i: usize| {
        let s = &spots[i];
        Bar {
            l: s.x - pad,
            r: s.x + s.w + pad,
            y: s.y,
            h: 1.22 * em,
        }
    };
    let pose = |i: usize| word_pose(caps, said, i, now, em, t);
    // A plate that belongs to a word moves as the word does.
    let with = |path: Option<Path>, i: usize| {
        let b = home(i);
        path?.transform(pose(i).about((b.l + b.r) / 2.0, b.y))
    };
    let cur = home(now);
    let prev = now.checked_sub(1).map(home);
    let near = prev.filter(|p| p.y == cur.y);
    let start = said[now].start;
    let dt = if still { 1e6 } else { t - start };
    // Every move is over before the next word begins.
    let limit = said.get(now + 1).map_or(f64::MAX, |n| n.start - start);
    let go = |delay: f64, len: f64, total: f64| {
        let k = (limit / total).min(1.0);
        part(dt, delay * k, len * k)
    };
    let (this, last) = (Some(now), now.checked_sub(1));
    let stretch = |prev: Option<Bar>, near: Option<Bar>, cur: Bar| {
        let front = out_cubic(go(0.0, 0.14, 0.23));
        let back = out_cubic(go(0.09, 0.14, 0.23));
        let thin = 1.0 - 0.16 * (PI * go(0.0, 0.23, 0.23)).sin();
        match (near, prev) {
            (Some(a), _) => {
                let b = Bar {
                    l: lerp(a.l, cur.l, back),
                    r: lerp(a.r, cur.r, front),
                    h: cur.h * thin,
                    ..cur
                };
                vec![(b, None)]
            }
            (None, Some(a)) => vec![(a.tail(front), last), (cur.head(back), this)],
            (None, None) => vec![(cur.head(front), this)],
        }
    };
    // Between two words the plate still carries what is left of the first one's move.
    let both = match now {
        0 => pose(0),
        _ => pose(now).and(pose(now - 1)),
    };
    let carried = |b: Bar, word: Option<usize>, shape: PlateShape| {
        let path = b.path(shape, em);
        match word {
            Some(i) => with(path, i),
            None => path?.transform(both.about((b.l + b.r) / 2.0, b.y)),
        }
    };
    let mut under = Vec::new();
    let bars = match caps.plate {
        PlateFx::Glide | PlateFx::Frame | PlateFx::Trail => {
            if caps.plate == PlateFx::Trail {
                for i in 0..now {
                    let path = with(home(i).path(caps.shape, em), i);
                    under.extend(path.map(|p| (p, 0.35)));
                }
            }
            match (near, prev) {
                (Some(a), _) => vec![(a.toward(cur, spring(go(0.0, GLIDE, GLIDE))), None)],
                (None, Some(a)) => {
                    let p = go(0.0, 0.2, 0.2);
                    let away = 1.0 - out_cubic((p * 2.0).min(1.0));
                    let come = spring((p * 1.5 - 0.5).max(0.0));
                    vec![(a.scaled(away, away), last), (cur.scaled(come, come), this)]
                }
                (None, None) => {
                    let s = 0.6 + 0.4 * spring(go(0.0, IN, IN));
                    vec![(cur.scaled(s, s), this)]
                }
            }
        }
        PlateFx::Stretch => stretch(prev, near, cur),
        PlateFx::Under => {
            let line = |b: Bar| Bar {
                l: b.l + pad * 0.8,
                r: b.r - pad * 0.8,
                y: b.y + 0.57 * em,
                h: 0.14 * em,
            };
            for (b, word) in stretch(prev.map(line), near.map(line), line(cur)) {
                under.extend(carried(b, word, PlateShape::Pill).map(|p| (p, 1.0)));
            }
            Vec::new()
        }
        PlateFx::Jump => {
            let (p, land) = (go(0.0, 0.18, 0.3), go(0.18, 0.12, 0.3));
            let from = prev.unwrap_or(cur.scaled(0.6, 0.6));
            let press = 0.2 * (PI * land).sin().max(0.0);
            let b = from.toward(cur, p * p * (3.0 - 2.0 * p));
            let arc = 0.5 * em * 4.0 * p * (1.0 - p);
            let b = Bar {
                y: b.y - arc + b.h * press / 2.0,
                ..b.scaled(1.0 + press * 0.35, 1.0 - press)
            };
            vec![(b, None)]
        }
        PlateFx::Burst => {
            let away = 1.0 - go(0.0, 0.1, 0.22);
            let come = settle(go(0.0, 0.22, 0.22), 0.3, 1.12, 1.0);
            let old = prev.map(|a| (a.scaled(away, away), last));
            old.into_iter()
                .chain([(cur.scaled(come, come), this)])
                .collect()
        }
        PlateFx::Fill => {
            let share = part(dt, 0.0, (said[now].end - start).max(0.08));
            let old = prev.map(|a| (a.tail(go(0.0, 0.1, 0.1)), last));
            old.into_iter().chain([(cur.head(share), this)]).collect()
        }
        PlateFx::Flip => {
            let p = go(0.0, 0.2, 0.2);
            vec![match prev {
                Some(a) if p < 0.5 => (a.scaled(1.0, (p * PI).cos()), last),
                Some(_) => (cur.scaled(1.0, ((p - 0.5) * PI).sin()), this),
                None => (cur.scaled(1.0, (p * PI / 2.0).sin()), this),
            }]
        }
        PlateFx::Marker => {
            let seed = |i: usize| (said[i].start * 97.0 % 6.0) as f32;
            let new = cur.marker(0.0, out_cubic(go(0.0, 0.14, 0.14)), seed(now), em);
            let old = prev
                .zip(last)
                .and_then(|(a, i)| with(a.marker(go(0.0, 0.1, 0.14), 1.0, seed(i), em), i));
            return (under, old.into_iter().chain(with(new, now)).collect());
        }
    };
    let over = bars
        .into_iter()
        .filter_map(|(b, word)| carried(b, word, caps.shape))
        .collect();
    (under, over)
}

/// Whole pixels of a `w`×`h` picture that the rectangle covers once moved.
fn area(tr: Transform, r: Rect, w: u32, h: u32) -> Option<(i32, i32, u32, u32)> {
    let mut p = [
        Point::from_xy(r.left(), r.top()),
        Point::from_xy(r.right(), r.top()),
        Point::from_xy(r.right(), r.bottom()),
        Point::from_xy(r.left(), r.bottom()),
    ];
    tr.map_points(&mut p);
    let low = |v: [f32; 4]| v.into_iter().fold(f32::MAX, f32::min).floor() - 1.0;
    let high = |v: [f32; 4]| v.into_iter().fold(f32::MIN, f32::max).ceil() + 1.0;
    let (xs, ys) = (p.map(|p| p.x), p.map(|p| p.y));
    let (x0, y0) = (low(xs).max(0.0) as i32, low(ys).max(0.0) as i32);
    let (x1, y1) = (high(xs).min(w as f32) as i32, high(ys).min(h as f32) as i32);
    (x1 > x0 && y1 > y0).then(|| (x0, y0, (x1 - x0) as u32, (y1 - y0) as u32))
}

struct Pen<'a, 'b> {
    px: &'a mut PixmapMut<'b>,
    bgr: bool,
    /// Moves and turns the whole group.
    group: Transform,
}

impl Pen<'_, '_> {
    fn color(&self, c: [u8; 3], a: f32) -> Color {
        let [r, g, b] = if self.bgr { [c[2], c[1], c[0]] } else { c };
        Color::from_rgba8(r, g, b, (a.clamp(0.0, 1.0) * 255.0).round() as u8)
    }

    fn paint(&self, c: [u8; 3], a: f32) -> Paint<'static> {
        let mut paint = Paint::default();
        paint.set_color(self.color(c, a));
        paint
    }

    fn fill(&mut self, path: &Path, c: [u8; 3], a: f32, at: Transform) {
        let paint = self.paint(c, a);
        let tr = self.group.pre_concat(at);
        self.px.fill_path(path, &paint, FillRule::Winding, tr, None);
    }

    fn shadow(&mut self, g: &Glyph, a: f32) {
        let at = g.at.pre_translate(0.0, 0.05 * UNIT);
        for (path, k) in g.shape.halo.iter().zip([0.1, 0.16, 0.24]) {
            if let Some(p) = path {
                self.fill(p, [0; 3], k * a * g.alpha, at);
            }
        }
    }

    fn text(&mut self, g: &Glyph, c: [u8; 3], a: f32) {
        if let Some(p) = &g.shape.fill {
            self.fill(p, c, a * g.alpha, g.at);
        }
    }

    /// Letters only where the plates are, or only where they are not, inside `r`.
    fn clipped(&mut self, r: Rect, on: &[Path], glyphs: &[Glyph], c: [u8; 3], within: bool) {
        let Some((x, y, w, h)) = area(self.group, r, self.px.width(), self.px.height()) else {
            return;
        };
        let (Some(mut mask), Some(mut layer)) = (Mask::new(w, h), Pixmap::new(w, h)) else {
            return;
        };
        let tr = self.group.post_translate(-x as f32, -y as f32);
        for p in on {
            mask.fill_path(p, FillRule::Winding, true, tr);
        }
        if !within {
            mask.invert();
        }
        for g in glyphs {
            if let Some(p) = &g.shape.fill {
                let (paint, at) = (self.paint(c, g.alpha), tr.pre_concat(g.at));
                layer.fill_path(p, &paint, FillRule::Winding, at, Some(&mask));
            }
        }
        self.lay(&layer, x, y, 1.0);
    }

    fn lay(&mut self, layer: &Pixmap, x: i32, y: i32, opacity: f32) {
        let paint = PixmapPaint {
            opacity,
            ..PixmapPaint::default()
        };
        let id = Transform::identity();
        self.px.draw_pixmap(x, y, layer.as_ref(), &paint, id, None);
    }

    /// Coloured up to share `p` of the width, half white after it.
    fn sung(&mut self, g: &Glyph, c: [u8; 3], p: f32) {
        let edge = p * 1.12;
        let stops = vec![
            GradientStop::new((edge - 0.12).max(0.0), self.color(c, g.alpha)),
            GradientStop::new(edge.min(1.0), self.color(WHITE, UNSUNG * g.alpha)),
        ];
        let (a, b) = (
            Point::from_xy(0.0, 0.0),
            Point::from_xy(g.shape.w * UNIT, 0.0),
        );
        let id = Transform::identity();
        if let Some(path) = &g.shape.fill
            && let Some(shader) = LinearGradient::new(a, b, stops, SpreadMode::Pad, id)
        {
            let paint = Paint {
                shader,
                ..Paint::default()
            };
            let tr = self.group.pre_concat(g.at);
            self.px.fill_path(path, &paint, FillRule::Winding, tr, None);
        }
    }
}

/// One moment of a group, ready to be drawn.
struct Scene<'a> {
    caps: &'a Caps,
    said: &'a [Word],
    block: Block,
    glyphs: Vec<Glyph>,
    now: usize,
    from: f64,
    t: f64,
}

impl<'a> Scene<'a> {
    fn new(caps: &'a Caps, said: &'a [Word], size: (f32, f32), from: f64, t: f64) -> Self {
        let mut s = Self {
            caps,
            said,
            block: arrange(said, caps, size),
            glyphs: Vec::new(),
            now: said.iter().rposition(|w| w.start <= t).unwrap_or(0),
            from,
            t,
        };
        s.spread();
        s.glyphs = if caps.style == CapStyle::Typed {
            s.typed_letters()
        } else {
            s.set_words()
        };
        s
    }

    fn place(&self, x: f32, y: f32) -> Transform {
        let (em, k) = (self.block.size, self.block.size / UNIT);
        // The middle of the letters sits on the middle of the line.
        Transform::from_row(k, 0.0, 0.0, k, x, y + 0.34 * em)
    }

    /// Neighbours make way for a word that has grown.
    fn spread(&mut self) {
        let em = self.block.size;
        for j in self.now.saturating_sub(1)..=self.now {
            let s = word_pose(self.caps, self.said, j, self.now, em, self.t).s;
            let (half, row) = (
                self.block.spots[j].w / 2.0 + PAD * em,
                self.block.spots[j].row,
            );
            let by = (half * (s - 1.0) - 0.3 * self.block.gap).max(0.0);
            for (i, spot) in self.block.spots.iter_mut().enumerate() {
                if spot.row == row && i != j {
                    spot.x += if i < j { -by } else { by };
                }
            }
        }
    }

    fn set_words(&self) -> Vec<Glyph> {
        let mut out = Vec::new();
        let em = self.block.size;
        let (t, motion) = (self.t, self.caps.motion);
        let count: usize = self.said.iter().map(|w| w.text.chars().count()).sum();
        let step = LETTER.min((LETTERS - LETTER_IN) / count.saturating_sub(1).max(1) as f64);
        let apart = motion == CapMotion::Letters && t < self.from + LETTERS;
        let mut n = 0;
        for (i, (s, w)) in self.block.spots.iter().zip(self.said).enumerate() {
            let mut pose = word_pose(self.caps, self.said, i, self.now, em, t);
            let mut alpha = 1.0;
            if motion == CapMotion::Words {
                let at = if i == 0 { self.from } else { w.start - 0.1 };
                let p = part(t, at.max(self.from), 0.16);
                pose.dy += (1.0 - out_cubic(p)) * 0.45 * em;
                pose.s *= 0.8 + 0.2 * spring(p);
                alpha = out_cubic(p);
            }
            let at = pose.about(s.x + s.w / 2.0, s.y);
            let wide = s.shape.w;
            if !apart {
                out.push(Glyph {
                    shape: s.shape.clone(),
                    at: at.pre_concat(self.place(s.x, s.y)),
                    alpha,
                    word: i,
                    off: 0.0,
                    wide,
                });
                continue;
            }
            let mut off = 0.0;
            for c in w.text.chars() {
                let letter = shape(self.block.face, c.encode_utf8(&mut [0; 4]));
                let e = out_cubic(part(t, self.from + n as f64 * step, LETTER_IN));
                let y = s.y + (1.0 - e) * 0.45 * em;
                let (next, x) = (off + letter.w, s.x + off * em);
                out.push(Glyph {
                    shape: letter,
                    at: at.pre_concat(self.place(x, y)),
                    alpha: e,
                    word: i,
                    off,
                    wide,
                });
                off = next;
                n += 1;
            }
        }
        out
    }

    fn typed_letters(&self) -> Vec<Glyph> {
        let mut out = Vec::new();
        for (i, w) in self.said[..=self.now].iter().enumerate() {
            let s = self.block.spots[i].clone();
            let n = w.text.chars().count();
            let p = part(self.t, w.start, w.end - w.start);
            let typed = ((p * n as f32).floor() as usize + 1).min(n);
            let mut off = 0.0;
            for c in w.text.chars().take(typed) {
                let letter = shape(self.block.face, c.encode_utf8(&mut [0; 4]));
                let next = off + letter.w;
                out.push(Glyph {
                    shape: letter,
                    at: self.place(s.x + off * self.block.size, s.y),
                    alpha: 1.0,
                    word: i,
                    off,
                    wide: s.shape.w,
                });
                off = next;
            }
        }
        out
    }

    fn paint(&self, mut pen: Pen<'_, '_>) {
        let (caps, t, em) = (self.caps, self.t, self.block.size);
        let id = Transform::identity();
        // Words and letters come in one by one, so the plates have to appear by themselves.
        let solid = match caps.motion {
            CapMotion::Words | CapMotion::Letters => part(t, self.from, 0.12),
            _ => 1.0,
        };
        if caps.style == CapStyle::Plate {
            let mut b = PathBuilder::new();
            for &(x, y, wide) in &self.block.rows {
                let row = Bar {
                    l: x - 0.5 * em,
                    r: x + wide + 0.5 * em,
                    y,
                    h: ROW * em,
                };
                row.put(&mut b, caps.shape, em * 1.33);
            }
            if let Some(path) = b.finish() {
                pen.fill(&path, DARK, solid, id);
            }
        }
        let (shadow, edge) = match caps.style {
            CapStyle::Box => (1.0, 0.6),
            CapStyle::Karaoke => (1.0, 0.85),
            CapStyle::Single => (0.8, 1.0),
            CapStyle::Plate => (0.0, 0.0),
            CapStyle::Typed => (1.0, 0.0),
            CapStyle::Quiet => (1.3, 0.0),
        };
        for g in &self.glyphs {
            if shadow > 0.0 {
                pen.shadow(g, shadow);
            }
            if edge > 0.0
                && let Some(p) = &g.shape.edge
            {
                pen.fill(p, DARK, edge * g.alpha, g.at);
            }
        }
        match caps.style {
            CapStyle::Box => self.paint_plates(&mut pen, solid),
            CapStyle::Karaoke => {
                for g in &self.glyphs {
                    let w = &self.said[g.word];
                    let len = match caps.motion {
                        CapMotion::Still => 0.0,
                        _ => (w.end - w.start).max(0.08),
                    };
                    let p = part(t, w.start, len) * g.wide - g.off;
                    let p = (p / g.shape.w.max(0.01)).clamp(0.0, 1.0);
                    if p <= 0.0 {
                        pen.text(g, WHITE, UNSUNG);
                    } else if p >= 1.0 {
                        pen.text(g, caps.tint, 1.0);
                    } else {
                        pen.sung(g, caps.tint, p);
                    }
                }
            }
            _ => {
                for g in &self.glyphs {
                    pen.text(g, WHITE, 1.0);
                }
            }
        }
        if caps.style == CapStyle::Typed {
            self.caret(&mut pen);
        }
    }

    fn paint_plates(&self, pen: &mut Pen<'_, '_>, solid: f32) {
        let (caps, em) = (self.caps, self.block.size);
        let id = Transform::identity();
        let spots = &self.block.spots;
        let (under, over) = plates(caps, self.said, spots, self.now, em, self.t);
        for (path, a) in &under {
            pen.fill(path, caps.tint, a * solid, id);
        }
        let bounds = over.iter().map(Path::bounds).reduce(|a, b| {
            let (l, t) = (a.left().min(b.left()), a.top().min(b.top()));
            let (r, b) = (a.right().max(b.right()), a.bottom().max(b.bottom()));
            Rect::from_ltrb(l, t, r, b).unwrap_or(a)
        });
        if caps.plate == PlateFx::Frame {
            let line = Stroke {
                width: (0.075 * em).max(1.0),
                line_join: LineJoin::Round,
                ..Stroke::default()
            };
            if let Some(all) = self.reach() {
                pen.clipped(all, &over, &self.glyphs, WHITE, false);
            }
            if let Some(r) = bounds {
                pen.clipped(r, &over, &self.glyphs, caps.tint, true);
            }
            let paint = pen.paint(caps.tint, solid);
            for path in &over {
                pen.px.stroke_path(path, &paint, &line, pen.group, None);
            }
            return;
        }
        for g in &self.glyphs {
            pen.text(g, WHITE, 1.0);
        }
        for path in &over {
            pen.fill(path, caps.tint, solid, id);
        }
        if let Some(r) = bounds {
            pen.clipped(r, &over, &self.glyphs, ink(caps.tint), true);
        }
    }

    fn caret(&self, pen: &mut Pen<'_, '_>) {
        let em = self.block.size;
        let s = &self.block.spots[self.now];
        let x = self
            .glyphs
            .iter()
            .rfind(|g| g.word == self.now)
            .map_or(s.x, |g| s.x + (g.off + g.shape.w) * em);
        let idle = self.t - self.said[self.now].end;
        if idle < 0.0 || idle.rem_euclid(0.8) < 0.45 {
            let (high, wide) = (1.2 * em, (0.1 * em).max(1.5));
            if let Some(r) = Rect::from_xywh(x + 0.12 * em, s.y - high / 2.0, wide, high) {
                let path = PathBuilder::from_rect(r);
                pen.fill(&path, self.caps.tint, 1.0, Transform::identity());
            }
        }
    }

    /// Everything the group may paint on, with room for words that move.
    fn reach(&self) -> Option<Rect> {
        let ([cx, cy, w, h], room) = (self.block.frame, 1.2 * self.block.size);
        let (w, h) = (w / 2.0 + room, h / 2.0 + room);
        Rect::from_ltrb(cx - w, cy - h, cx + w, cy + h)
    }
}

/// Subtitles of moment `t` over the picture. Words cut out of the video must be gone already,
/// see [`kept`]: then nothing said before a cut stays up after it for longer than its hold.
pub fn draw(px: &mut PixmapMut<'_>, words: &[Word], caps: &Caps, t: f64, bgr: bool) {
    let Some((said, from, to)) = shown(words, caps, t) else {
        return;
    };
    let (w, h) = (px.width(), px.height());
    let scene = Scene::new(caps, said, (w as f32, h as f32), from, t);
    let [cx, cy, ..] = scene.block.frame;
    let (motion, alpha) = entrance(caps, &scene.block, t, from, to, said[said.len() - 1].end);
    let group = Transform::from_rotate_at(caps.angle, cx, cy).pre_concat(motion);
    if alpha >= 1.0 {
        scene.paint(Pen { px, bgr, group });
        return;
    }
    // Faded as one picture, so the letters under a plate do not show through.
    let Some((x, y, w, h)) = scene.reach().and_then(|r| area(group, r, w, h)) else {
        return;
    };
    let Some(mut layer) = Pixmap::new(w, h) else {
        return;
    };
    scene.paint(Pen {
        px: &mut layer.as_mut(),
        bgr,
        group: group.post_translate(-x as f32, -y as f32),
    });
    Pen { px, bgr, group }.lay(&layer, x, y, alpha.max(0.0));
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
            at: None,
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
    fn emoji_marks_take_no_room() {
        let w = |text| build(Face::Extra, text).w;
        assert_eq!(w("да\u{FE0F}\u{200D}"), w("да"));
        assert_eq!(w("\u{FE0F}"), 0.0);
    }

    #[test]
    fn emoji_come_from_an_emoji_font() {
        let known = ["Segoe UI Emoji", "Noto Emoji"];
        if !known.iter().any(|f| crate::fonts::font(f).is_some()) {
            return;
        }
        let of = |text| build(Face::Extra, text);
        let (fire, word) = (of("\u{1F525}"), of("да\u{1F525}"));
        // A character of private use has no glyph anywhere.
        let bounds = |s: &Shape| s.fill.as_ref().map(Path::bounds);
        assert_ne!(bounds(&fire), bounds(&of("\u{10FFFD}")));
        assert!((word.w - of("да").w - fire.w).abs() < 1e-3);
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

    #[test]
    fn a_placed_line_keeps_its_place() {
        let mut w = said();
        place_line(&mut w, 0..4, Some((0.2, 0.3)));
        assert_eq!(w[0].at, Some((0.2, 0.3)));
        assert!(w[1..].iter().all(|w| w.at.is_none()));
        let cut = kept(&w, &[(0.9, 9.0)]);
        assert_eq!((cut[0].text.as_str(), cut[0].at), ("сделать", w[0].at));
        assert!(cut[1..].iter().all(|w| w.at.is_none()));
        assert!(kept(&w, &[(2.05, 9.0)]).iter().all(|w| w.at.is_none()));
        set_text(&mut w, 0..4, "вот это можно сделать");
        assert_eq!((w[0].text.as_str(), w[0].at), ("вот", Some((0.2, 0.3))));
        assert!(w[1..].iter().all(|w| w.at.is_none()));
        w[2].at = Some((0.9, 0.9));
        assert_eq!(groups(&w, 4)[..2], [0..2, 2..4]);
        place_line(&mut w, 0..4, None);
        assert!(w.iter().all(|w| w.at.is_none()));
        place_line(&mut w, 9..12, Some((0.0, 0.0)));
    }

    #[test]
    fn the_frame_holds_what_is_painted() {
        let places = [
            (0.5, 0.72, 0.0),
            (0.05, 0.05, 0.0),
            (0.95, 0.95, 30.0),
            (0.2, 0.5, -20.0),
            (0.9, 0.3, 12.0),
        ];
        for (pw, ph) in [(270u32, 480u32), (480, 270)] {
            let (fw, fh) = (pw as f32, ph as f32);
            for &style in CapStyle::ALL {
                for (x, y, angle) in places {
                    let angle: f32 = angle;
                    let mut w = said();
                    place_line(&mut w, 0..4, Some((x, y)));
                    let caps = Caps {
                        style,
                        angle,
                        motion: CapMotion::Still,
                        ..Caps::default()
                    };
                    let info = format!("{style:?} {pw}x{ph} {x} {y} {angle}");
                    assert!(frame_of((fw, fh), &w, &caps, -1.0).is_none());
                    let [cx, cy, bw, bh] = frame_of((fw, fh), &w, &caps, 1.9).unwrap();
                    let (sin, cos) = angle.to_radians().sin_cos();
                    let tw = (bw * cos + bh * sin.abs()) / 2.0;
                    let th = (bw * sin.abs() + bh * cos) / 2.0;
                    let (mx, my) = (fw * 0.019, fh * 0.019);
                    assert!(cx - tw >= mx && cx + tw <= fw - mx, "{info}");
                    assert!(cy - th >= my && cy + th <= fh - my, "{info}");
                    let mut pm = Pixmap::new(pw, ph).unwrap();
                    draw(&mut pm.as_mut(), &w, &caps, 1.9, false);
                    let mut far = 0.0f32;
                    for (i, p) in pm.pixels().iter().enumerate() {
                        if p.alpha() < 100 {
                            continue;
                        }
                        let dx = (i as u32 % pw) as f32 + 0.5 - cx;
                        let dy = (i as u32 / pw) as f32 + 0.5 - cy;
                        let (u, v) = (dx * cos + dy * sin, dy * cos - dx * sin);
                        assert!(u.abs() <= bw / 2.0 + 3.0, "{info}: {u} of {bw}");
                        assert!(v.abs() <= bh / 2.0 + 3.0, "{info}: {v} of {bh}");
                        far = far.max(u.abs());
                    }
                    assert!(far >= bw * 0.3, "{info}: {far} of {bw}");
                }
            }
        }
    }

    #[test]
    fn every_plate_draws_at_any_time() {
        let w = said();
        for &plate in PlateFx::ALL {
            for &shape in PlateShape::ALL {
                for &word in WordFx::ALL {
                    let caps = Caps {
                        plate,
                        shape,
                        word,
                        size: 2.0,
                        angle: 7.0,
                        ..Caps::default()
                    };
                    for t in [0.0, 0.03, 0.5, 0.55, 1.0, 1.05, 1.12, 1.5, 1.98, 2.05] {
                        let mut pm = Pixmap::new(108, 192).unwrap();
                        draw(&mut pm.as_mut(), &w, &caps, t, true);
                        let seen = pm.data().iter().any(|&b| b != 0);
                        assert!(seen || t < 0.01, "{plate:?} {shape:?} {word:?} {t}");
                    }
                }
            }
        }
    }

    #[test]
    fn letters_are_never_grey_under_a_moving_plate() {
        let w = said();
        for &plate in PlateFx::ALL {
            let caps = Caps {
                plate,
                ..Caps::default()
            };
            let grey = |t: f64| {
                let mut pm = Pixmap::new(1080, 600).unwrap();
                pm.fill(Color::BLACK);
                draw(&mut pm.as_mut(), &w, &caps, t, false);
                pm.pixels()
                    .iter()
                    .filter(|p| {
                        let (r, g, b) = (p.red(), p.green(), p.blue());
                        r.abs_diff(g) < 14 && g.abs_diff(b) < 14 && (90..200).contains(&g)
                    })
                    .count()
            };
            let calm = grey(0.85);
            for t in [0.52, 0.55, 0.58] {
                let n = grey(t);
                assert!(n <= calm * 3 / 2 + 100, "{plate:?} {t}: {n}, calm {calm}");
            }
        }
    }

    #[test]
    fn still_means_still() {
        let w = said();
        for &plate in PlateFx::ALL {
            for &word in WordFx::ALL {
                let caps = Caps {
                    plate,
                    word,
                    motion: CapMotion::Still,
                    ..Caps::default()
                };
                let shot = |t: f64| {
                    let mut pm = Pixmap::new(192, 108).unwrap();
                    draw(&mut pm.as_mut(), &w, &caps, t, false);
                    pm.take()
                };
                assert!(shot(0.5) == shot(0.85), "{plate:?} {word:?}");
                assert!(shot(0.45) != shot(0.5), "{plate:?} {word:?}");
            }
        }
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
        let mut slowest = (std::time::Duration::ZERO, String::new());
        let mut shot = |caps: &Caps, (pw, ph): (u32, u32), t: f64, name: &str| {
            let mut pm = Pixmap::new(pw, ph).unwrap();
            pm.fill(Color::from_rgba8(0x5B, 0x6B, 0x62, 255));
            let from = std::time::Instant::now();
            draw(&mut pm.as_mut(), &w, caps, t, false);
            let took = from.elapsed();
            if ph == 1920 && took > slowest.0 {
                slowest = (took, format!("{name} {t}"));
            }
            pm
        };
        let big = Caps {
            size: 3.2,
            ..Caps::default()
        };
        let spots = arrange(&w[..4], &big, (640.0, 240.0)).spots;
        let next = |same: bool| {
            let i = (1..4).find(|&i| (spots[i].row == spots[i - 1].row) == same);
            i.map_or(0.5, |i| w[i].start) - 0.04
        };
        let mut strips = Vec::new();
        for &plate in PlateFx::ALL {
            let caps = Caps {
                plate,
                ..big.clone()
            };
            strips.push((format!("plate-{plate:?}-word"), caps.clone(), next(true)));
            strips.push((format!("plate-{plate:?}-line"), caps, next(false)));
        }
        for &shape in PlateShape::ALL {
            let caps = Caps {
                shape,
                ..big.clone()
            };
            strips.push((format!("shape-{shape:?}"), caps, next(true)));
        }
        for &word in WordFx::ALL {
            let caps = Caps {
                word,
                ..big.clone()
            };
            strips.push((format!("word-{word:?}"), caps, next(true)));
        }
        for &motion in CapMotion::ALL {
            let caps = Caps {
                motion,
                ..big.clone()
            };
            strips.push((format!("motion-{motion:?}"), caps, 0.0));
        }
        for (name, caps, from) in &strips {
            let full = Caps {
                size: 1.0,
                ..caps.clone()
            };
            let mut data = Vec::new();
            for i in 0..8 {
                let t = from + f64::from(i) * 0.04;
                data.extend_from_slice(shot(caps, (640, 240), t, name).data());
                shot(&full, (1080, 1920), t, name);
            }
            let kind = image::ExtendedColorType::Rgba8;
            let file = dir.join(format!("{name}.png"));
            image::save_buffer(file, &data, 640, 240 * 8, kind).unwrap();
        }
        println!("slowest 1080x1920: {slowest:?}");
    }
}
