//! Studio: the cursor log beside a recording, zoom segments, the smoothed cursor path.

pub use crate::look::{Bg, Look};
use crate::zoom::{Camera, View};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Shape {
    #[default]
    Arrow,
    Hand,
    IBeam,
    Other,
    Hidden,
}

impl Shape {
    fn code(self) -> u8 {
        self as u8
    }

    fn from_code(c: u8) -> Self {
        match c {
            0 => Shape::Arrow,
            1 => Shape::Hand,
            2 => Shape::IBeam,
            4 => Shape::Hidden,
            _ => Shape::Other,
        }
    }
}

pub const LEFT: u8 = 1;

/// The cursor `t_ms` after the first video frame; `x`, `y` in area pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub t_ms: u32,
    pub x: i32,
    pub y: i32,
    /// Bit 0 left, 1 right, 2 middle button held.
    pub buttons: u8,
    pub shape: Shape,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Click {
    pub t: f32,
    pub x: f32,
    pub y: f32,
}

/// What `<video>.cursor` holds: the recorded area and the cursor samples in time order.
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub w: u32,
    pub h: u32,
    /// Screen scale of the recorded monitor, 1.0 = 96 DPI.
    pub scale: f32,
    pub samples: Vec<Sample>,
}

impl Default for Track {
    fn default() -> Self {
        Self {
            w: 0,
            h: 0,
            scale: 1.0,
            samples: Vec::new(),
        }
    }
}

const HEAD: &str = "snapling-cursor 1";

/// The log of `video`.
pub fn sidecar(video: &Path) -> PathBuf {
    let mut s = video.as_os_str().to_owned();
    s.push(".cursor");
    PathBuf::from(s)
}

/// The marks of `video`: one millisecond value per line.
pub fn marks_path(video: &Path) -> PathBuf {
    let mut s = video.as_os_str().to_owned();
    s.push(".marks");
    PathBuf::from(s)
}

/// The unfinished studio work on `video`.
pub fn work_path(video: &Path) -> PathBuf {
    let mut s = video.as_os_str().to_owned();
    s.push(".studio.json");
    PathBuf::from(s)
}

/// The camera recorded beside `video`.
pub fn cam_path(video: &Path) -> PathBuf {
    video.with_extension("webcam.mp4")
}

/// Everything kept beside `video` that exists and has no use without it.
pub fn side_files(video: &Path) -> Vec<PathBuf> {
    if !video
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
    {
        return Vec::new();
    }
    [
        sidecar(video),
        marks_path(video),
        work_path(video),
        work_path(video).with_extension("json.bad"),
        cam_path(video),
    ]
    .into_iter()
    .filter(|p| p != video && p.is_file())
    .collect()
}

pub fn marks_to_text(ms: &[u32]) -> String {
    ms.iter().map(|m| format!("{m}\n")).collect()
}

/// Sorted, without duplicates; bad lines are skipped.
pub fn marks_parse(text: &str) -> Vec<u32> {
    let mut v: Vec<u32> = text.lines().filter_map(|l| l.trim().parse().ok()).collect();
    v.sort_unstable();
    v.dedup();
    v
}

impl Track {
    pub fn to_text(&self) -> String {
        use std::fmt::Write;
        let percent = (self.scale * 100.0).round() as u32;
        let mut out = format!("{HEAD} {} {} {percent}\n", self.w, self.h);
        for s in &self.samples {
            let _ = writeln!(
                out,
                "{} {} {} {} {}",
                s.t_ms,
                s.x,
                s.y,
                s.buttons,
                s.shape.code()
            );
        }
        out
    }

    /// `None` for a foreign header or an empty area; broken or out-of-order lines are skipped.
    pub fn parse(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        let head = lines.next()?.strip_prefix(HEAD)?;
        let mut it = head.split_whitespace().map(str::parse::<u32>);
        let (w, h) = (it.next()?.ok()?, it.next()?.ok()?);
        if w == 0 || h == 0 {
            return None;
        }
        let percent = it.next().and_then(Result::ok).unwrap_or(100);
        let scale = (percent as f32 / 100.0).clamp(0.5, 4.0);
        let mut samples: Vec<Sample> = Vec::new();
        for line in lines {
            let mut f = line.split_whitespace();
            let (Some(t), Some(x), Some(y), Some(b), Some(s)) =
                (f.next(), f.next(), f.next(), f.next(), f.next())
            else {
                continue;
            };
            let (Ok(t_ms), Ok(x), Ok(y), Ok(buttons), Ok(s)) =
                (t.parse(), x.parse(), y.parse(), b.parse(), s.parse())
            else {
                continue;
            };
            if samples.last().is_some_and(|l| l.t_ms > t_ms) {
                continue;
            }
            samples.push(Sample {
                t_ms,
                x,
                y,
                buttons,
                shape: Shape::from_code(s),
            });
        }
        Some(Self {
            w,
            h,
            scale,
            samples,
        })
    }

    /// The log beside `video`, when there is one with samples.
    pub fn load(video: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(sidecar(video)).ok()?;
        Self::parse(&text).filter(|t| !t.samples.is_empty())
    }

    pub fn save(&self, video: &Path) -> std::io::Result<()> {
        std::fs::write(sidecar(video), self.to_text())
    }

    /// Every moment a button went down.
    pub fn clicks(&self) -> Vec<Click> {
        let mut held = 0u8;
        let mut out = Vec::new();
        for s in &self.samples {
            let inside = (0..self.w as i32).contains(&s.x) && (0..self.h as i32).contains(&s.y);
            if s.buttons & !held != 0 && inside {
                out.push(Click {
                    t: s.t_ms as f32 / 1000.0,
                    x: s.x as f32,
                    y: s.y as f32,
                });
            }
            held = s.buttons;
        }
        out
    }

    /// The cursor over time, spring-smoothed when `smooth`.
    pub fn motion(&self, smooth: bool) -> Motion {
        let t: Vec<f32> = self
            .samples
            .iter()
            .map(|s| s.t_ms as f32 / 1000.0)
            .collect();
        let raw: Vec<(f32, f32)> = self
            .samples
            .iter()
            .map(|s| (s.x as f32, s.y as f32))
            .collect();
        Motion {
            p: if smooth { smoothed(&t, &raw) } else { raw },
            shape: self.samples.iter().map(|s| s.shape).collect(),
            t,
            lead: if smooth { 2.0 / OMEGA } else { 0.0 },
            follows: Mutex::default(),
        }
    }
}

/// Critically damped spring after the samples: no jitter, no overshoot worth seeing.
const OMEGA: f32 = 30.0;

pub fn smoothed(t: &[f32], raw: &[(f32, f32)]) -> Vec<(f32, f32)> {
    let Some(&first) = raw.first() else {
        return Vec::new();
    };
    let (mut pos, mut vel) = (first, (0.0f32, 0.0f32));
    let mut out = Vec::with_capacity(raw.len());
    out.push(pos);
    for i in 1..raw.len() {
        let dt = (t[i] - t[i - 1]).clamp(0.0, 2.0);
        let steps = ((dt * 240.0).ceil() as u32).max(1);
        let h = dt / steps as f32;
        for _ in 0..steps {
            vel.0 += (OMEGA * OMEGA * (raw[i].0 - pos.0) - 2.0 * OMEGA * vel.0) * h;
            vel.1 += (OMEGA * OMEGA * (raw[i].1 - pos.1) - 2.0 * OMEGA * vel.1) * h;
            pos.0 += vel.0 * h;
            pos.1 += vel.1 * h;
        }
        out.push(pos);
    }
    out
}

pub struct Motion {
    t: Vec<f32>,
    p: Vec<(f32, f32)>,
    shape: Vec<Shape>,
    /// How far the spring trails; positions are read that much ahead.
    lead: f32,
    follows: Mutex<Vec<([f32; 5], Arc<Follow>)>>,
}

/// The centre of a crop, `PLAN_FPS` times a second: at full view and at the zoom level.
type Follow = [Vec<(f32, f32)>; 2];

/// Speed of the crop after the cursor, and the share of the crop where the cursor does not move it.
const FOLLOW: f32 = 7.0;
const FOLLOW_DEAD: f32 = 0.35;

impl Motion {
    fn follow_path(&self, area: (f32, f32), crop: (f32, f32)) -> Vec<(f32, f32)> {
        let (hw, hh) = (crop.0 / 2.0, crop.1 / 2.0);
        let inside = |c: (f32, f32)| (c.0.min(area.0 - hw).max(hw), c.1.min(area.1 - hh).max(hh));
        let push = |c: f32, to: f32, dead: f32| (c - to - dead).max(0.0) + (c - to + dead).min(0.0);
        let h = 1.0 / PLAN_FPS as f32;
        let step = |at: &mut f32, vel: &mut f32, to: f32| {
            *vel += (FOLLOW * FOLLOW * (to - *at) - 2.0 * FOLLOW * *vel) * h;
            *at += *vel * h;
        };
        let mut to = inside(self.at(0.0));
        let (mut at, mut vel) = (to, (0.0, 0.0));
        let seconds = self.t.last().map_or(0.0, |t| t.min(36_000.0)) + 2.0;
        (0..=(seconds / h) as u32)
            .map(|i| {
                let c = self.at(i as f32 * h);
                to.0 += push(c.0, to.0, hw * FOLLOW_DEAD);
                to.1 += push(c.1, to.1, hh * FOLLOW_DEAD);
                to = inside(to);
                step(&mut at.0, &mut vel.0, to.0);
                step(&mut at.1, &mut vel.1, to.1);
                at
            })
            .collect()
    }

    /// Where the centre of a crop following the cursor is at `t`: `crop` is its size at full view,
    /// `zoom` how much smaller it is now, up to `level`. `None` without a cursor.
    pub fn follow(
        &self,
        area: (f32, f32),
        crop: (f32, f32),
        level: f32,
        t: f64,
        zoom: f32,
    ) -> Option<(f32, f32)> {
        if self.p.is_empty() {
            return None;
        }
        let level = level.max(1.01);
        let key = [area.0, area.1, crop.0, crop.1, level];
        let paths = {
            let mut kept = self.follows.lock().unwrap_or_else(|e| e.into_inner());
            let found = kept.iter().find(|f| f.0 == key).map(|f| f.1.clone());
            found.unwrap_or_else(|| {
                let new = Arc::new([
                    self.follow_path(area, crop),
                    self.follow_path(area, (crop.0 / level, crop.1 / level)),
                ]);
                if kept.len() >= 4 {
                    kept.remove(0);
                }
                kept.push((key, new.clone()));
                new
            })
        };
        let f = (t.max(0.0) + 2.0 / f64::from(FOLLOW)) * PLAN_FPS;
        let (i, k) = (f as usize, f.fract() as f32);
        let l = |a: f32, b: f32, k: f32| a + (b - a) * k;
        let at = |p: &[(f32, f32)]| {
            let last = p.len() - 1;
            let (a, b) = (p[i.min(last)], p[(i + 1).min(last)]);
            (l(a.0, b.0, k), l(a.1, b.1, k))
        };
        let (wide, near) = (at(&paths[0]), at(&paths[1]));
        let u = ((zoom - 1.0) / (level - 1.0)).clamp(0.0, 1.0);
        Some((l(wide.0, near.0, u), l(wide.1, near.1, u)))
    }

    fn index(&self, t: f32) -> usize {
        self.t.partition_point(|&s| s <= t).saturating_sub(1)
    }

    /// Where the cursor is at `t` seconds, between samples linearly.
    pub fn at(&self, t: f32) -> (f32, f32) {
        let Some(&last) = self.p.last() else {
            return (0.0, 0.0);
        };
        let t = t + self.lead;
        let i = self.index(t);
        let Some(&next) = self.p.get(i + 1) else {
            return last;
        };
        let (t0, t1) = (self.t[i], self.t[i + 1]);
        let k = if t1 > t0 {
            ((t - t0) / (t1 - t0)).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let a = self.p[i];
        (a.0 + (next.0 - a.0) * k, a.1 + (next.1 - a.1) * k)
    }

    pub fn shape(&self, t: f32) -> Shape {
        self.shape.get(self.index(t)).copied().unwrap_or_default()
    }
}

/// A stretch of the recording shown zoomed in, in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Seg {
    pub start: f64,
    pub end: f64,
}

const LEAD: f64 = 0.3;
const TAIL: f64 = 1.5;
const MIN: f64 = 0.5;
const ADDED: f64 = 3.0;
const STOP: f64 = 0.5;

/// Sorted, inside `0..duration`, no empty or overlapping pieces.
pub fn merge(mut v: Vec<Seg>, duration: f64) -> Vec<Seg> {
    for s in &mut v {
        s.start = s.start.clamp(0.0, duration);
        s.end = s.end.clamp(0.0, duration);
    }
    v.retain(|s| s.end - s.start > 1e-3);
    v.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut out: Vec<Seg> = Vec::new();
    for s in v {
        match out.last_mut() {
            Some(l) if s.start <= l.end => l.end = l.end.max(s.end),
            _ => out.push(s),
        }
    }
    out
}

/// A piece for every cluster of clicks: from just before the first to a while after the last.
pub fn from_clicks(clicks: &[Click], duration: f64) -> Vec<Seg> {
    let v = clicks
        .iter()
        // The last half second is the click on Stop.
        .filter(|c| f64::from(c.t) < duration - STOP)
        .map(|c| Seg {
            start: f64::from(c.t) - LEAD,
            end: f64::from(c.t) + TAIL,
        })
        .collect();
    merge(v, duration)
}

/// A new piece starting at `at`, joined to what it touches.
pub fn add_at(segs: &mut Vec<Seg>, at: f64, duration: f64) {
    let start = at.min(duration - ADDED).max(0.0);
    segs.push(Seg {
        start,
        end: start + ADDED,
    });
    *segs = merge(std::mem::take(segs), duration);
}

/// Moves one edge of piece `i` to `to`, not past its neighbours or closer than `MIN`;
/// a piece already shorter than that is not stretched.
pub fn set_edge(segs: &mut [Seg], i: usize, start_edge: bool, to: f64, duration: f64) {
    let (lo, hi) = (
        if i == 0 { 0.0 } else { segs[i - 1].end },
        segs.get(i + 1).map_or(duration, |n| n.start),
    );
    let s = &mut segs[i];
    if start_edge {
        s.start = to.clamp(lo, (s.end - MIN).max(s.start).max(lo));
    } else {
        s.end = to.clamp((s.start + MIN).min(s.end).min(hi), hi);
    }
}

const PLAN_FPS: f64 = 60.0;

/// The view of every moment of a recording, from the camera of live auto-zoom run over `segs`.
pub struct Plan {
    area: (f32, f32),
    views: Vec<View>,
}

impl Plan {
    pub fn new(area: (f32, f32), motion: &Motion, segs: &[Seg], level: f32, duration: f64) -> Self {
        let mut views = Vec::new();
        if !segs.is_empty() {
            let mut cam = Camera::new(area, level);
            let mut was = false;
            let mut next = 0;
            for i in 0..=(duration * PLAN_FPS).ceil() as u32 {
                let t = f64::from(i) / PLAN_FPS;
                while segs.get(next).is_some_and(|s| t >= s.end) {
                    next += 1;
                }
                let on = segs.get(next).is_some_and(|s| t >= s.start);
                let at = (if on && !was { t + LEAD } else { t }) as f32;
                views.push(cam.drive(t as f32, motion.at(at), on));
                was = on;
            }
        }
        Self { area, views }
    }

    pub fn at(&self, t: f64) -> View {
        let full = View {
            x: 0.0,
            y: 0.0,
            w: self.area.0,
            h: self.area.1,
        };
        let f = (t * PLAN_FPS).max(0.0);
        let i = f as usize;
        let (Some(a), Some(b)) = (self.views.get(i), self.views.get(i + 1)) else {
            return self.views.last().copied().unwrap_or(full);
        };
        let k = (f - i as f64) as f32;
        let l = |a: f32, b: f32| a + (b - a) * k;
        View {
            x: l(a.x, b.x),
            y: l(a.y, b.y),
            w: l(a.w, b.w),
            h: l(a.h, b.h),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(t_ms: u32, x: i32, y: i32, buttons: u8, shape: Shape) -> Sample {
        Sample {
            t_ms,
            x,
            y,
            buttons,
            shape,
        }
    }

    fn track() -> Track {
        Track {
            w: 1920,
            h: 1080,
            scale: 1.5,
            samples: vec![
                s(0, 10, 20, 0, Shape::Arrow),
                s(16, 12, 22, 1, Shape::Hand),
                s(33, 14, 24, 1, Shape::IBeam),
                s(50, -5, 30, 0, Shape::Other),
                s(66, 14, 24, 4, Shape::Hidden),
            ],
        }
    }

    #[test]
    fn text_round_trips() {
        let t = track();
        assert_eq!(Track::parse(&t.to_text()), Some(t));
    }

    #[test]
    fn parse_rejects_foreign_and_skips_junk() {
        assert_eq!(Track::parse("hello 1 2\n"), None);
        assert_eq!(Track::parse("snapling-cursor 1 0 0\n"), None);
        let t = Track::parse("snapling-cursor 1 100 50\n0 1 1 0 0\nx y\n5 2 2 0 0\n3 9 9 0 0\n")
            .unwrap();
        assert_eq!(t.samples.len(), 2);
        assert_eq!((t.w, t.h), (100, 50));
        assert_eq!(t.scale, 1.0);
        let scale = |head: &str| Track::parse(head).unwrap().scale;
        assert_eq!(scale("snapling-cursor 1 10 10 150\n"), 1.5);
        assert_eq!(scale("snapling-cursor 1 10 10 9000\n"), 4.0);
    }

    #[test]
    fn smoothed_cursor_keeps_up() {
        let t = Track {
            samples: (0..120)
                .map(|i| s(i * 16, i as i32 * 5, 0, 0, Shape::Arrow))
                .collect(),
            ..track()
        };
        let (m, raw) = (t.motion(true), t.motion(false));
        for at in [0.5, 1.0, 1.5] {
            assert!((m.at(at).0 - raw.at(at).0).abs() < 5.0);
        }
    }

    #[test]
    fn clicks_are_button_edges() {
        let c = track().clicks();
        assert_eq!(c.len(), 2);
        assert_eq!((c[0].t, c[0].x), (0.016, 12.0));
        assert_eq!(c[1].t, 0.066);
    }

    #[test]
    fn marks_round_trip() {
        assert_eq!(marks_parse(&marks_to_text(&[5, 1200])), [5, 1200]);
        assert_eq!(marks_parse("9\nx\n 3 \n9\n\n"), [3, 9]);
        assert_eq!(marks_path(Path::new("a.mp4")), Path::new("a.mp4.marks"));
    }

    #[test]
    fn sidecar_is_beside_video() {
        assert_eq!(sidecar(Path::new("a/b.mp4")), Path::new("a/b.mp4.cursor"));
    }

    fn click(t: f32) -> Click {
        Click { t, x: 0.0, y: 0.0 }
    }

    fn near(a: &[Seg], b: &[(f64, f64)]) -> bool {
        a.len() == b.len()
            && a.iter()
                .zip(b)
                .all(|(s, b)| (s.start - b.0).abs() < 1e-4 && (s.end - b.1).abs() < 1e-4)
    }

    #[test]
    fn click_clusters_merge_and_clamp() {
        let v = from_clicks(
            &[
                click(1.0),
                click(2.0),
                click(10.0),
                click(19.4),
                click(19.9),
            ],
            20.0,
        );
        assert!(near(&v, &[(0.7, 3.5), (9.7, 11.5), (19.1, 20.0)]), "{v:?}");
        assert_eq!(from_clicks(&[click(0.1)], 20.0)[0].start, 0.0);
        assert!(from_clicks(&[], 20.0).is_empty());
    }

    #[test]
    fn add_joins_and_stays_inside() {
        let mut v = vec![Seg {
            start: 1.0,
            end: 4.0,
        }];
        add_at(&mut v, 3.0, 20.0);
        assert_eq!(
            v,
            [Seg {
                start: 1.0,
                end: 6.0
            }]
        );
        add_at(&mut v, 19.5, 20.0);
        assert_eq!(
            v[1],
            Seg {
                start: 17.0,
                end: 20.0
            }
        );
        let mut short = Vec::new();
        add_at(&mut short, 1.0, 2.0);
        assert_eq!(
            short,
            [Seg {
                start: 0.0,
                end: 2.0
            }]
        );
    }

    #[test]
    fn edges_respect_neighbours() {
        let mut v = vec![
            Seg {
                start: 2.0,
                end: 4.0,
            },
            Seg {
                start: 6.0,
                end: 8.0,
            },
        ];
        set_edge(&mut v, 1, true, 3.0, 20.0);
        assert_eq!(v[1].start, 4.0);
        set_edge(&mut v, 1, true, 7.9, 20.0);
        assert_eq!(v[1].start, 7.5);
        set_edge(&mut v, 0, false, 99.0, 20.0);
        assert_eq!(v[0].end, 7.5);
        set_edge(&mut v, 1, false, 99.0, 10.0);
        assert_eq!(v[1].end, 10.0);
        set_edge(&mut v, 0, true, -3.0, 20.0);
        assert_eq!(v[0].start, 0.0);
    }

    #[test]
    fn a_short_piece_is_not_stretched() {
        let was = Seg {
            start: 2.0,
            end: 2.2,
        };
        let mut v = vec![was];
        set_edge(&mut v, 0, true, 2.0, 20.0);
        set_edge(&mut v, 0, false, 2.2, 20.0);
        set_edge(&mut v, 0, true, 2.1, 20.0);
        assert_eq!(v, [was]);
        set_edge(&mut v, 0, false, 3.0, 20.0);
        assert_eq!(v[0].end, 3.0);
    }

    #[test]
    fn smoothing_settles_without_jitter() {
        let t: Vec<f32> = (0..120).map(|i| i as f32 / 60.0).collect();
        let raw: Vec<(f32, f32)> = t
            .iter()
            .map(|&t| if t < 0.5 { (0.0, 0.0) } else { (100.0, 50.0) })
            .collect();
        let p = smoothed(&t, &raw);
        assert_eq!(p.len(), raw.len());
        assert_eq!(p[0], (0.0, 0.0));
        assert!(p.iter().all(|q| q.0 < 101.0 && q.0 > -0.01));
        assert!(p.windows(2).all(|w| w[1].0 >= w[0].0 - 1e-3));
        let last = p[p.len() - 1];
        assert!((last.0 - 100.0).abs() < 0.5 && (last.1 - 50.0).abs() < 0.5);
        assert!(p[31].0 < 50.0, "lags a step");
    }

    #[test]
    fn motion_interpolates_and_reads_shape() {
        let m = track().motion(false);
        assert_eq!(m.at(-1.0), (10.0, 20.0));
        let mid = m.at(0.008);
        assert!((mid.0 - 11.0).abs() < 1e-3 && (mid.1 - 21.0).abs() < 1e-3);
        assert_eq!(m.at(5.0), (14.0, 24.0));
        assert_eq!(m.shape(0.02), Shape::Hand);
        assert_eq!(m.shape(5.0), Shape::Hidden);
        assert_eq!(Track::default().motion(true).at(1.0), (0.0, 0.0));
    }

    #[test]
    fn crop_rests_near_the_cursor_and_stays_inside() {
        let t = Track {
            samples: (0..300)
                .map(|i| {
                    s(
                        i * 16,
                        if i < 100 { 960 } else { 1800 },
                        540,
                        0,
                        Shape::Arrow,
                    )
                })
                .collect(),
            ..track()
        };
        let m = t.motion(true);
        let at = |t, zoom| m.follow((1920.0, 1080.0), (607.5, 1080.0), 2.0, t, zoom);
        assert_eq!(at(0.5, 1.0), Some((960.0, 540.0)));
        assert!((at(4.0, 1.0).unwrap().0 - 1616.25).abs() < 1.0);
        assert!((at(4.0, 2.0).unwrap().0 - 1746.8).abs() < 1.0);
        assert_eq!(at(1.7, 1.0), at(1.7, 1.0));
        let none = Track::default().motion(true);
        assert_eq!(none.follow((9.0, 9.0), (5.0, 9.0), 2.0, 0.0, 1.0), None);
    }

    #[test]
    fn plan_zooms_only_inside_segments() {
        let t = Track {
            w: 1920,
            h: 1080,
            scale: 1.0,
            samples: (0..600)
                .map(|i| s(i * 16, 960, 540, 0, Shape::Arrow))
                .collect(),
        };
        let m = t.motion(true);
        let segs = [Seg {
            start: 2.0,
            end: 6.0,
        }];
        let plan = Plan::new((1920.0, 1080.0), &m, &segs, 2.0, 9.0);
        assert_eq!(plan.at(1.0).w, 1920.0);
        assert!((plan.at(5.0).w - 960.0).abs() < 5.0);
        assert!((plan.at(9.0).w - 1920.0).abs() < 5.0);
        let none = Plan::new((1920.0, 1080.0), &m, &[], 2.0, 9.0);
        assert_eq!(none.at(5.0).w, 1920.0);
    }
}
