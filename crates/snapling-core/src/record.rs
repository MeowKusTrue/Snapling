//! Screen recording that needs no system: a GIF written frame by frame, and long shots stitched
//! from what scrolled past.

use crate::export::GifStep;
use crate::ocr::resize;
use color_quant::NeuQuant;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

/// Longer side of a GIF: bigger ones grow far faster than they gain.
const GIF_SIDE: u32 = 960;
/// Quality of the color reduction, 1 best and slowest, 30 fast enough for live capture.
const GIF_SPEED: i32 = 30;

/// Each frame holds only what changed since the one before, so a still screen costs little.
pub struct GifWriter<W: Write = BufWriter<File>> {
    enc: gif::Encoder<W>,
    src: (u32, u32),
    size: (u32, u32),
    colors: u16,
    slack: u8,
    speed: i32,
    /// Milliseconds the frames so far fell short of (or, below 0, ran over).
    late: i64,
    /// RGBA painted so far, before the color reduction.
    shown: Vec<u8>,
}

/// Size of a GIF for a `width`×`height` capture.
pub fn gif_size(width: u32, height: u32) -> (u32, u32) {
    let k = (GIF_SIDE as f32 / width.max(height) as f32).min(1.0);
    let side = |v: u32| ((v as f32 * k) as u32).max(1);
    (side(width), side(height))
}

impl GifWriter {
    pub fn new(path: &Path, width: u32, height: u32) -> Result<Self, String> {
        let file = File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let to = gif_size(width, height);
        let live = GifStep {
            scale: 1.0,
            fps: 0,
            colors: 256,
            slack: 0,
        };
        Self::over(BufWriter::new(file), (width, height), to, &live, GIF_SPEED)
    }

    pub fn finish(self) -> Result<(), String> {
        let out = self.enc.into_inner().map_err(|e| e.to_string())?;
        let file = out.into_inner().map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())
    }
}

impl<W: Write> GifWriter<W> {
    /// Frames of `src` go into `out` as big as `size` with the colors and slack of `step`;
    /// `speed`: 1 is the best color reduction, 30 the fastest.
    pub fn over(
        out: W,
        src: (u32, u32),
        size: (u32, u32),
        step: &GifStep,
        speed: i32,
    ) -> Result<Self, String> {
        let side = |v: u32| u16::try_from(v).map_err(|e| e.to_string());
        let mut enc =
            gif::Encoder::new(out, side(size.0)?, side(size.1)?, &[]).map_err(|e| e.to_string())?;
        enc.set_repeat(gif::Repeat::Infinite)
            .map_err(|e| e.to_string())?;
        Ok(Self {
            enc,
            src,
            size,
            colors: step.colors,
            slack: step.slack,
            speed,
            late: 0,
            shown: Vec::new(),
        })
    }

    /// One BGRA frame shown for `ms`.
    pub fn push(&mut self, bgra: &[u8], ms: u32) -> Result<(), String> {
        let (w, h) = self.size;
        let mut rgba = if self.size == self.src {
            bgra.to_vec()
        } else {
            resize(bgra, self.src.0, self.src.1, w, h)
        };
        for px in rgba.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
            px[3] = 255;
        }
        let (x, y, fw, fh) = self.changed(&mut rgba);
        let (buffer, palette, clear) = reduce(&rgba, self.colors, self.speed);
        // GIF counts in hundredths: what rounding took goes to the next frame.
        let due = i64::from(ms) + self.late;
        let delay = ((due + 5) / 10).clamp(2, i64::from(u16::MAX)) as u16;
        self.late = due - i64::from(delay) * 10;
        let frame = gif::Frame {
            delay,
            dispose: gif::DisposalMethod::Keep,
            transparent: clear,
            left: x as u16,
            top: y as u16,
            width: fw as u16,
            height: fh as u16,
            palette: Some(palette),
            buffer: buffer.into(),
            ..Default::default()
        };
        self.enc.write_frame(&frame).map_err(|e| e.to_string())
    }

    /// Cuts `rgba` down to the box of what changed, clears the pixels in it that did not, and
    /// gives its place and size.
    fn changed(&mut self, rgba: &mut Vec<u8>) -> (usize, usize, usize, usize) {
        let (w, h) = (self.size.0 as usize, self.size.1 as usize);
        if self.shown.is_empty() {
            self.shown.clone_from(rgba);
            return (0, 0, w, h);
        }
        let slack = self.slack;
        let (mut x0, mut x1, mut y0, mut y1) = (w, 0, h, 0);
        let rows = rgba.chunks_exact_mut(w * 4);
        for (y, (now, was)) in rows.zip(self.shown.chunks_exact_mut(w * 4)).enumerate() {
            if now == was {
                now.fill(0);
                continue;
            }
            let pairs = now.as_chunks_mut::<4>().0.iter_mut();
            for (x, (n, o)) in pairs.zip(was.as_chunks_mut::<4>().0).enumerate() {
                if (0..3).all(|c| n[c].abs_diff(o[c]) <= slack) {
                    *n = [0; 4];
                } else {
                    *o = *n;
                    (x0, x1) = (x0.min(x), x1.max(x + 1));
                    (y0, y1) = (y0.min(y), y1.max(y + 1));
                }
            }
        }
        if x1 == 0 {
            // Nothing new, but the time goes on.
            *rgba = vec![0; 4];
            return (0, 0, 1, 1);
        }
        *rgba = rgba[y0 * w * 4..y1 * w * 4]
            .chunks_exact(w * 4)
            .flat_map(|row| &row[x0 * 4..x1 * 4])
            .copied()
            .collect();
        (x0, y0, x1 - x0, y1 - y0)
    }
}

/// Pixels a palette learns from at least.
const LEARN: usize = 8000;

/// Palette numbers of `rgba`, the palette and the number that stands for clear pixels.
fn reduce(rgba: &[u8], colors: u16, speed: i32) -> (Vec<u8>, Vec<u8>, Option<u8>) {
    let px = rgba.as_chunks::<4>().0;
    let clear = px.iter().any(|p| p[3] == 0);
    let most = usize::from(colors) - usize::from(clear);
    let mut known: HashMap<[u8; 4], u8> = HashMap::new();
    let mut palette: Vec<u8> = Vec::new();
    let mut out = Vec::with_capacity(px.len());
    // The number of the clear pixels is known only after the colors: 255 fits no color then.
    let mut last = ([0u8; 4], 255u8);
    let mut exact = true;
    for p in px {
        if p[3] == 0 {
            out.push(255);
            continue;
        }
        if *p != last.0 {
            let next = known.len();
            let i = match known.entry(*p) {
                Entry::Occupied(e) => *e.get(),
                Entry::Vacant(_) if next >= most => {
                    exact = false;
                    break;
                }
                Entry::Vacant(e) => {
                    palette.extend_from_slice(&p[..3]);
                    *e.insert(next as u8)
                }
            };
            last = (*p, i);
        }
        out.push(last.1);
    }
    if !exact {
        // `color_quant` takes 64 colors or more.
        let net = most.max(64);
        let solid: Vec<u8>;
        let learn = if clear {
            let kept = px.iter().filter(|p| p[3] != 0);
            solid = kept.flatten().copied().collect();
            &solid
        } else {
            rgba
        };
        // A small patch has too few pixels to learn from every thirtieth one, or even from each
        // of them once.
        let n = learn.len() / 4;
        let speed = speed.min((n / LEARN).max(1) as i32);
        let again: Vec<u8>;
        let learn = if n < LEARN {
            again = learn.repeat(LEARN.div_ceil(n));
            &again
        } else {
            learn
        };
        let quant = NeuQuant::new(speed, net, learn);
        palette = quant.color_map_rgb();
        known.clear();
        out.clear();
        last = ([0; 4], 255);
        for p in px {
            if p[3] == 0 {
                out.push(255);
                continue;
            }
            if *p != last.0 {
                let i = *known.entry(*p).or_insert_with(|| quant.index_of(p) as u8);
                last = (*p, i);
            }
            out.push(last.1);
        }
    }
    if !clear {
        return (out, palette, None);
    }
    let hole = (palette.len() / 3) as u8;
    palette.extend_from_slice(&[0; 3]);
    for (i, p) in out.iter_mut().zip(px) {
        if p[3] == 0 {
            *i = hole;
        }
    }
    (out, palette, Some(hole))
}

/// Rows at least this many must line up, or two frames are not the same page.
const MIN_OVERLAP: usize = 16;
/// Rows that may differ inside an overlap: a blinking caret, a playing animation.
const MISS_RATE: usize = 20;

/// The second look allows this many, but only for frames that share a good part of the view.
const ROUGH_RATE: usize = 7;

/// Whole pixels at a time: a frame is hashed many times a second.
fn row_hash(row: &[u8]) -> u64 {
    row.as_chunks::<4>()
        .0
        .iter()
        .fold(0xcbf29ce484222325, |h: u64, px| {
            let h = (h ^ u64::from(u32::from_le_bytes(*px))).wrapping_mul(0x100000001b3);
            h ^ (h >> 29)
        })
}

/// A shot of equal width that grows down as the page scrolls. Rows that stay put, sticky headers
/// and footers, are not repeated.
pub struct Stitcher {
    width: usize,
    height: usize,
    out: Vec<u8>,
    /// Hash of every row of `out`.
    page: Vec<u64>,
    last: Vec<u64>,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Added {
    /// New rows went in.
    Grew(usize),
    /// The picture did not move: the end of the page.
    Same,
    /// Scrolled back to what is already there.
    Back,
    /// No overlap: it scrolled too far or the page changed.
    Lost,
}

impl Stitcher {
    fn hashes(&self, bgra: &[u8]) -> Vec<u64> {
        // The right edge is left out: a scrollbar moves on every step.
        let row = self.width * 4;
        let used = row - (row / 20).min(row.saturating_sub(4));
        bgra.chunks_exact(row)
            .map(|r| row_hash(&r[..used]))
            .collect()
    }

    pub fn new(bgra: &[u8], width: u32, height: u32) -> Self {
        let mut s = Self {
            width: width as usize,
            height: height as usize,
            out: bgra.to_vec(),
            page: Vec::new(),
            last: Vec::new(),
        };
        s.last = s.hashes(bgra);
        s.page.clone_from(&s.last);
        s
    }

    pub fn rows(&self) -> usize {
        self.out.len() / (self.width * 4)
    }

    pub fn add(&mut self, bgra: &[u8]) -> Added {
        let h = self.height;
        if bgra.len() != self.width * h * 4 {
            return Added::Lost;
        }
        let next = self.hashes(bgra);
        let top = self
            .last
            .iter()
            .zip(&next)
            .take_while(|(a, b)| a == b)
            .count();
        if top == h {
            return Added::Same;
        }
        let bottom = self
            .last
            .iter()
            .rev()
            .zip(next.iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let end = h - bottom;
        if self.known(&next[top..end]) {
            return Added::Back;
        }
        let Some(shift) = self.find_shift(&next, top, end) else {
            // Something moves on a page that stands still: a video, a caret.
            let other = self.last.iter().zip(&next).filter(|(a, b)| a != b).count();
            return if other * 4 <= h {
                Added::Same
            } else {
                Added::Lost
            };
        };
        let row = self.width * 4;
        self.out.truncate(self.out.len() - bottom * row);
        self.out.extend_from_slice(&bgra[(end - shift) * row..]);
        self.page.truncate(self.page.len() - bottom);
        self.page.extend_from_slice(&next[end - shift..]);
        self.last = next;
        Added::Grew(shift)
    }

    /// The scrolled part of a frame lies whole inside the page made so far.
    fn known(&self, band: &[u64]) -> bool {
        let n = band.len();
        if n < MIN_OVERLAP * 2 || n > self.page.len() {
            return false;
        }
        let (body, tail) = band.split_at(n - MIN_OVERLAP);
        // A frame that went down has new rows at its end: those must match without a miss.
        (0..=self.page.len() - n).rev().any(|at| {
            let part = &self.page[at..at + n];
            part[body.len()..] == *tail
                && body.iter().zip(part).filter(|(a, b)| a != b).count() * 50 <= n
        })
    }

    /// Smallest move down that lines the scrolled part of two frames up; when none is close,
    /// the best of the rough ones.
    fn find_shift(&self, next: &[u64], top: usize, end: usize) -> Option<usize> {
        let band = end.checked_sub(top)?;
        let misses = |shift: usize, limit: usize| {
            (0..band - shift)
                .filter(|i| self.last[top + shift + i] != next[top + i])
                .take(limit + 1)
                .count()
        };
        let close = (1..band.saturating_sub(MIN_OVERLAP) + 1).find(|&shift| {
            let overlap = band - shift;
            let limit = overlap / MISS_RATE;
            // A few empty rows line up with anything.
            misses(shift, limit) <= limit
                && (overlap * 4 >= band || {
                    let rows = &next[top..top + overlap];
                    rows.iter().collect::<std::collections::HashSet<_>>().len() >= 4
                })
        });
        close.or_else(|| {
            (1..(band * 3 / 4).min(band.saturating_sub(MIN_OVERLAP) + 1))
                .filter_map(|shift| {
                    let overlap = band - shift;
                    let limit = overlap / ROUGH_RATE;
                    let n = misses(shift, limit);
                    let same = (0..overlap).map(|i| (self.last[top + shift + i], next[top + i]));
                    let mut rows: Vec<u64> = same.filter(|r| r.0 == r.1).map(|r| r.0).collect();
                    // Mostly empty places line up with each other too.
                    let varied = n <= limit && {
                        rows.sort_unstable();
                        rows.dedup();
                        rows.len() >= 4
                    };
                    varied.then_some((n * 1000 / overlap, shift))
                })
                .min()
                .map(|(_, shift)| shift)
        })
    }

    pub fn finish(self) -> (Vec<u8>, u32, u32) {
        let rows = self.rows() as u32;
        (self.out, self.width as u32, rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page where every row differs; `at` is the top of the view into it.
    fn view(at: usize, w: usize, h: usize, header: usize, footer: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for y in 0..h {
            let line = if y < header {
                1_000_000 + y
            } else if y >= h - footer {
                2_000_000 + y
            } else {
                at + y
            };
            for x in 0..w {
                let v = (line * 37 + line / 251 + x) as u32;
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        out
    }

    #[test]
    fn scrolled_frames_join_without_repeats() {
        let (w, h) = (40, 200);
        let mut s = Stitcher::new(&view(0, w, h, 0, 0), w as u32, h as u32);
        assert_eq!(s.add(&view(60, w, h, 0, 0)), Added::Grew(60));
        assert_eq!(s.add(&view(130, w, h, 0, 0)), Added::Grew(70));
        assert_eq!(s.add(&view(130, w, h, 0, 0)), Added::Same);
        let (px, _, rows) = s.finish();
        assert_eq!(rows, 330);
        assert_eq!(px, view(0, w, 330, 0, 0));
    }

    #[test]
    fn sticky_header_and_footer_stay_single() {
        let (w, h) = (40, 200);
        let (head, foot) = (30, 20);
        let mut s = Stitcher::new(&view(0, w, h, head, foot), w as u32, h as u32);
        assert_eq!(s.add(&view(50, w, h, head, foot)), Added::Grew(50));
        let (px, _, rows) = s.finish();
        assert_eq!(rows, 250);
        let row = w * 4;
        assert_eq!(px[..row], view(0, w, h, head, foot)[..row], "the header");
        let last = (rows as usize - 1) * row;
        assert_eq!(
            px[last..],
            view(0, w, h, head, foot)[(h - 1) * row..],
            "the footer"
        );
    }

    #[test]
    fn a_jump_past_the_view_is_lost_not_glued() {
        let (w, h) = (40, 100);
        let mut s = Stitcher::new(&view(0, w, h, 0, 0), w as u32, h as u32);
        assert_eq!(s.add(&view(5000, w, h, 0, 0)), Added::Lost);
        assert_eq!(s.rows(), 100);
    }

    #[test]
    fn going_back_adds_nothing_and_the_page_goes_on() {
        let (w, h) = (40, 200);
        let mut s = Stitcher::new(&view(0, w, h, 0, 0), w as u32, h as u32);
        for at in [100, 200, 300] {
            assert_eq!(s.add(&view(at, w, h, 0, 0)), Added::Grew(100));
        }
        assert_eq!(s.add(&view(40, w, h, 0, 0)), Added::Back);
        assert_eq!(s.add(&view(900, w, h, 0, 0)), Added::Lost);
        assert_eq!(s.add(&view(280, w, h, 0, 0)), Added::Back);
        assert_eq!(s.add(&view(380, w, h, 0, 0)), Added::Grew(80));
        let (px, _, rows) = s.finish();
        assert_eq!(rows, 580);
        assert_eq!(px, view(0, w, 580, 0, 0));
    }

    #[test]
    fn a_playing_picture_stops_nothing() {
        let (w, h) = (40, 200);
        let playing = |at: usize, frame: usize| {
            let mut v = view(at, w, h, 0, 0);
            // 20 rows of the page that change on every frame.
            for y in (120..140).filter(|y| (at..at + h).contains(y)) {
                v[(y - at) * w * 4..][..w * 4].fill((frame * 50 + y) as u8);
            }
            v
        };
        let mut s = Stitcher::new(&playing(0, 0), w as u32, h as u32);
        assert_eq!(s.add(&playing(0, 1)), Added::Same);
        assert_eq!(s.add(&playing(50, 2)), Added::Grew(50));
        assert_eq!(s.rows(), 250);
    }

    #[test]
    fn a_small_colorful_patch_keeps_its_colors() {
        let patch: Vec<u8> = (0..32 * 32)
            .flat_map(|i| [(i % 32 * 8) as u8, (i / 32 * 8) as u8, 120, 255])
            .collect();
        let (px, palette, _) = reduce(&patch, 256, GIF_SPEED);
        let far = px.iter().zip(patch.as_chunks::<4>().0).map(|(&i, p)| {
            let q = &palette[usize::from(i) * 3..];
            (0..3).map(|c| u32::from(p[c].abs_diff(q[c]))).sum::<u32>()
        });
        let mean = far.sum::<u32>() as f32 / 1024.0;
        assert!(mean < 16.0, "{mean}");
    }

    /// A black square runs over a colorful picture: only it is written again, and every frame
    /// reads back as it was drawn.
    #[test]
    fn a_gif_keeps_only_what_changed() {
        let frame = |at: usize, many: bool| -> Vec<u8> {
            (0..64 * 64)
                .flat_map(|i| {
                    let (x, y) = (i % 64, i / 64);
                    if (at..at + 8).contains(&x) && (20..28).contains(&y) {
                        [0, 0, 0, 255]
                    } else if many {
                        [x as u8 * 4, y as u8 * 4, 90, 255]
                    } else {
                        [(x / 16) as u8 * 60, 80, 90, 255]
                    }
                })
                .collect()
        };
        let step = crate::export::GIF_STEPS[0];
        let write = |many: bool, n: usize| {
            let mut out = Vec::new();
            let mut g = GifWriter::over(&mut out, (64, 64), (64, 64), &step, 10).unwrap();
            for i in 0..n {
                g.push(&frame(i / 2 * 8, many), 50).unwrap();
            }
            drop(g);
            out
        };
        assert!(write(true, 6).len() < write(true, 1).len() * 2);
        for many in [false, true] {
            use image::AnimationDecoder;
            let file = std::io::Cursor::new(write(many, 6));
            let gif = image::codecs::gif::GifDecoder::new(file).unwrap();
            let frames = gif.into_frames().collect_frames().unwrap();
            assert_eq!(frames.len(), 6);
            for (i, f) in frames.iter().enumerate() {
                let far = if many { 24 } else { 0 };
                for (p, q) in f
                    .buffer()
                    .as_raw()
                    .chunks(4)
                    .zip(frame(i / 2 * 8, many).chunks(4))
                {
                    let q = [q[2], q[1], q[0], 255];
                    assert!(
                        (0..4).all(|c| p[c].abs_diff(q[c]) <= far),
                        "{i} {p:?} {q:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_gif_runs_as_long_as_it_was_recorded() {
        use image::AnimationDecoder;
        let mut out = Vec::new();
        let step = crate::export::GIF_STEPS[0];
        let mut g = GifWriter::over(&mut out, (8, 8), (8, 8), &step, 10).unwrap();
        for i in 0..60u8 {
            g.push(&[i * 4, 0, 0, 255].repeat(64), 33).unwrap();
        }
        drop(g);
        let gif = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(out)).unwrap();
        let ms: u32 = gif
            .into_frames()
            .map(|f| f.unwrap().delay().numer_denom_ms().0)
            .sum();
        assert!(ms.abs_diff(60 * 33) <= 10, "{ms}");
    }

    #[test]
    fn gif_frames_are_written_and_big_ones_shrink() {
        assert_eq!(gif_size(1920, 1080), (960, 540));
        assert_eq!(gif_size(300, 200), (300, 200));
        let dir = std::env::temp_dir().join(format!("snapling-gif-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.gif");
        let mut g = GifWriter::new(&path, 64, 32).unwrap();
        for i in 0..3u8 {
            g.push(&[i * 40, 10, 200, 255].repeat(64 * 32), 66).unwrap();
        }
        g.finish().unwrap();
        let img = image::open(&path).unwrap();
        assert_eq!((img.width(), img.height()), (64, 32));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
