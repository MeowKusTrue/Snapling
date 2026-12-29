//! The mixer of the studio: the tracks of a recording and music under them, made block by block
//! for the speakers and for the export alike.

use crate::audio::{CHANNELS, RATE};
use crate::export::{seconds_of, seek_to};
use crate::play::{Sound, Stretch, frame_at, gain, pieces};
use snapling_core::i18n::tf;
use snapling_core::mix::{Level, Mix, Music, out_second};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

const CH: usize = CHANNELS as usize;
/// 10 ms, in frames: what one step makes.
const BLOCK: i64 = RATE as i64 / 100;
/// Timestamps are rounded: this close is the next sample, in frames.
const NEAR: i64 = RATE as i64 / 1000;
/// Fades of the music, seconds.
const FADE: f64 = 1.5;
/// Peak of the voice that turns the music down, and how far.
const VOICE: f32 = 0.03;
const DUCKED: f32 = 0.3;

/// A sound file read at any place, quiet where it has nothing.
struct Lane {
    sound: Sound,
    /// The frame after the last one given.
    pos: Option<i64>,
    held: Option<(Vec<f32>, i64)>,
    /// Where the next samples of the file belong.
    next: Option<i64>,
    over: bool,
    failed: Option<String>,
}

impl Lane {
    fn open(path: &Path, nth: usize) -> Result<Self, String> {
        Ok(Self {
            sound: Sound::open(path, nth)?,
            pos: None,
            held: None,
            next: None,
            over: false,
            failed: None,
        })
    }

    /// Fills `out` with what sounds from frame `at` on.
    fn read(&mut self, at: i64, out: &mut [f32]) {
        out.fill(0.0);
        if self.pos != Some(at) {
            self.held = None;
            self.next = None;
            self.over = seek_to(&self.sound.reader, at as f64 / f64::from(RATE)).is_err();
        }
        let end = at + (out.len() / CH) as i64;
        self.pos = Some(end);
        while !self.over {
            let Some((f, from)) = self.held.take().or_else(|| self.fetch()) else {
                self.over = true;
                return;
            };
            let to = from + (f.len() / CH) as i64;
            let (a, b) = (from.max(at), to.min(end));
            if a < b {
                let n = (b - a) as usize * CH;
                let (d, s) = ((a - at) as usize * CH, (a - from) as usize * CH);
                out[d..d + n].copy_from_slice(&f[s..s + n]);
            }
            if to > end {
                self.held = Some((f, from));
                return;
            }
        }
    }

    fn fetch(&mut self) -> Option<(Vec<f32>, i64)> {
        let (f, at) = match self.sound.next() {
            Ok(got) => got?,
            Err(e) => {
                self.failed = Some(e);
                return None;
            }
        };
        let at = self.next.filter(|n| (n - at).abs() <= NEAR).unwrap_or(at);
        self.next = Some(at + (f.len() / CH) as i64);
        Some((f, at))
    }
}

/// The open files of a video being mixed.
pub(crate) struct Voices {
    /// One track, or the computer and the microphone.
    lanes: Vec<Lane>,
    /// With its length in frames; `None` inside when it does not open.
    music: Option<(PathBuf, Option<(Lane, i64)>)>,
    failed: Option<String>,
}

impl Voices {
    /// `split`: a file with three tracks has the computer and the microphone in the last two.
    /// A file without sound still plays its music.
    pub(crate) fn open(src: &Path, split: bool) -> Self {
        let nth = match tracks(src) {
            0 => 0..0,
            3 if split => 1..3,
            _ => 0..1,
        };
        let open = |nth: std::ops::Range<usize>| nth.map(|n| Lane::open(src, n)).collect();
        let (lanes, failed) = match open(nth) {
            Ok(lanes) => (lanes, None),
            // All in one is better than one of the two.
            Err(e) => (open(0..1).unwrap_or_default(), Some(e)),
        };
        Self {
            lanes,
            music: None,
            failed,
        }
    }

    pub(crate) fn silent(&self) -> bool {
        self.lanes.is_empty()
    }

    /// What went wrong since the last question: the speakers go on in silence, an export stops.
    pub(crate) fn failure(&mut self) -> Option<String> {
        let music = self.music.as_mut().and_then(|m| m.1.as_mut());
        let lanes = self.lanes.iter_mut().chain(music.map(|m| &mut m.0));
        let read = lanes.filter_map(|l| l.failed.take()).last();
        self.failed.take().or(read)
    }

    /// Music that did not open may be there by now.
    pub(crate) fn retry(&mut self) {
        self.music.take_if(|m| m.1.is_none());
    }

    fn music(&mut self, m: &Music) -> Option<&mut (Lane, i64)> {
        if self.music.as_ref().is_none_or(|(p, _)| *p != m.path) {
            let open = || {
                let lane = Lane::open(&m.path, 0).ok()?;
                let len = frame_at(seconds_of(&lane.sound.reader, &m.path)?);
                (len > i64::from(RATE) / 10).then_some((lane, len))
            };
            let got = open();
            if got.is_none() {
                self.failed = Some(tf("Не читается музыка: {name}", &[("name", &m.name)]));
            }
            self.music = Some((m.path.clone(), got));
        }
        self.music.as_mut()?.1.as_mut()
    }
}

/// Whether Windows can read the sound of `src`.
pub fn readable(src: &Path) -> bool {
    Sound::open(src, 0).is_ok()
}

/// Sound tracks of `src`.
pub fn tracks(src: &Path) -> usize {
    (0..4).take_while(|&n| Sound::open(src, n).is_ok()).count()
}

/// How loud `src` is, 0..1 for every 1/`per_second` of a second. Blocking.
pub fn peaks(src: &Path, nth: usize, per_second: u32) -> Result<Vec<f32>, String> {
    let mut sound = Sound::open(src, nth)?;
    let step = i64::from(RATE / per_second.max(1));
    let mut out: Vec<f32> = Vec::new();
    while let Some((f, at)) = sound.next()? {
        for (i, v) in f.as_chunks::<2>().0.iter().enumerate() {
            let slot = ((at.max(0) + i as i64) / step) as usize;
            if slot >= out.len() {
                // A broken timestamp must not take all the memory: a day at most.
                if slot > 86_400 * per_second as usize {
                    return Ok(out);
                }
                out.resize(slot + 1, 0.0);
            }
            out[slot] = out[slot].max(v[0].abs()).max(v[1].abs());
        }
    }
    Ok(out)
}

/// Loud parts are bent below full scale instead of cut off.
fn soft(v: f32) -> f32 {
    const KNEE: f32 = 0.9;
    let a = v.abs();
    if a <= KNEE {
        v
    } else {
        v.signum() * (KNEE + (1.0 - KNEE) * ((a - KNEE) / (1.0 - KNEE)).tanh())
    }
}

/// One run over the kept pieces.
pub(crate) struct Pass {
    ranges: Vec<(f64, f64)>,
    speed: f64,
    left: VecDeque<(i64, i64)>,
    /// The piece being read and the next frame of it.
    now: Option<(i64, i64, i64)>,
    tone: Stretch,
    /// Gains reached so far: they glide to those asked for.
    gains: [f32; 2],
    music: f32,
    duck: f32,
    /// Frames of quiet since the last word.
    quiet: i64,
    /// The next frame of the finished video.
    pub(crate) at: i64,
}

impl Pass {
    pub(crate) fn new(from: f64, speed: f64, ranges: &[(f64, f64)], mix: &Mix) -> Self {
        Self {
            ranges: ranges.to_vec(),
            speed,
            left: pieces(from, ranges),
            now: None,
            tone: Stretch::new(speed),
            gains: [mix.system.gain(), mix.mic.gain()],
            music: mix.music.as_ref().map_or(0.0, |m| m.level.gain()),
            duck: 1.0,
            quiet: i64::MAX / 2,
            at: frame_at(out_second(from, ranges, speed)),
        }
    }

    /// Adds the next block to `out` and says which second of the recording it begins at; `None`
    /// when everything is there.
    pub(crate) fn step(
        &mut self,
        v: &mut Voices,
        mix: &Mix,
        out: &mut VecDeque<f32>,
    ) -> Option<f64> {
        let (a, b, pos) = match self.now {
            Some(n) if n.2 < n.1 => n,
            _ => {
                let (a, b) = self.left.pop_front()?;
                (a, b, a)
            }
        };
        let n = (b - pos).min(BLOCK);
        self.now = Some((a, b, pos + n));
        let mut sum = vec![0.0f32; n as usize * CH];
        let mut buf = sum.clone();
        let mut key = 0.0f32;
        let levels = [mix.system, mix.mic];
        let last = v.lanes.len().saturating_sub(1);
        for (i, lane) in v.lanes.iter_mut().enumerate() {
            lane.read(pos, &mut buf);
            self.gains[i] = apply(&mut buf, levels[i], self.gains[i]);
            if i == last {
                key = buf.iter().fold(0.0, |m, x| m.max(x.abs()));
            }
            sum.iter_mut().zip(&buf).for_each(|(s, x)| *s += x);
        }
        for (i, f) in sum.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let g = gain(pos + i as i64, a, b);
            f[0] *= g;
            f[1] *= g;
        }
        let mut made = VecDeque::new();
        self.tone.push(&sum, &mut made);
        let made = made.make_contiguous();
        if let Some(m) = &mix.music {
            self.bed(v, m, key, made);
        } else {
            self.music = 0.0;
        }
        self.at += (made.len() / CH) as i64;
        out.extend(made.iter().map(|&x| soft(x)));
        Some(pos as f64 / f64::from(RATE))
    }

    /// Adds the music to `made`, which begins at `self.at`.
    fn bed(&mut self, v: &mut Voices, m: &Music, key: f32, made: &mut [f32]) {
        let n = (made.len() / CH) as i64;
        if n == 0 {
            return;
        }
        let (from_duck, duck) = (self.duck, self.follow(key, n, m.duck));
        let edge = |t| frame_at(out_second(t, &self.ranges, self.speed));
        let (a, mut b) = (edge(m.at), edge(m.end));
        let Some((lane, len)) = v.music(m) else {
            return;
        };
        let skip = frame_at(m.skip).min(*len - 1);
        if !m.looped {
            b = b.min(a + *len - skip);
        }
        let start = self.at;
        if start + n <= a || start >= b {
            self.music = m.level.gain();
            return;
        }
        let mut bed = vec![0.0f32; made.len()];
        let mut i = (a - start).max(0);
        while i < n && start + i < b {
            let at = (skip + start + i - a).rem_euclid(*len);
            let to = (i + *len - at).min(n).min(b - start);
            lane.read(at, &mut bed[i as usize * CH..to as usize * CH]);
            i = to;
        }
        self.music = apply(&mut bed, m.level, self.music);
        let fade = if m.fade {
            frame_at(FADE).min((b - a) / 2).max(1)
        } else {
            i64::from(RATE) / 200
        };
        for (i, (d, s)) in made
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(bed.as_chunks::<2>().0)
            .enumerate()
        {
            let at = start + i as i64;
            let edge = ((at - a).min(b - 1 - at) as f32 / fade as f32).clamp(0.0, 1.0);
            let g = edge * (from_duck + (duck - from_duck) * i as f32 / n as f32);
            d[0] += s[0] * g;
            d[1] += s[1] * g;
        }
    }

    /// The ducking after `n` more frames with a voice as loud as `key`.
    fn follow(&mut self, key: f32, n: i64, on: bool) -> f32 {
        self.quiet = if key > VOICE { 0 } else { self.quiet + n };
        // Pauses between words do not count.
        let low = on && self.quiet < i64::from(RATE) / 2;
        let (goal, seconds) = if low { (DUCKED, 0.12) } else { (1.0, 0.5) };
        let k = 1.0 - (-(n as f32) / (RATE as f32 * seconds)).exp();
        self.duck += (goal - self.duck) * k;
        self.duck
    }
}

/// Volume and channels of a block; the gain glides from `was` and is returned.
fn apply(buf: &mut [f32], l: Level, was: f32) -> f32 {
    let goal = l.gain();
    let n = (buf.len() / CH).max(1) as f32;
    for (i, f) in buf.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        if l.mono {
            *f = [(f[0] + f[1]) / 2.0; 2];
        }
        let g = was + (goal - was) * (i + 1) as f32 / n;
        f[0] *= g;
        f[1] *= g;
    }
    goal
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A WAV of `seconds` with `left` and `right` as constant levels.
    fn wav(name: &str, seconds: f64, left: f32, right: f32) -> PathBuf {
        let n = (seconds * f64::from(RATE)) as u32;
        let mut b = Vec::new();
        b.extend(b"RIFF");
        b.extend((36 + n * 4).to_le_bytes());
        b.extend(b"WAVEfmt ");
        b.extend(16u32.to_le_bytes());
        b.extend(1u16.to_le_bytes());
        b.extend(2u16.to_le_bytes());
        b.extend(RATE.to_le_bytes());
        b.extend((RATE * 4).to_le_bytes());
        b.extend(4u16.to_le_bytes());
        b.extend(16u16.to_le_bytes());
        b.extend(b"data");
        b.extend((n * 4).to_le_bytes());
        for _ in 0..n {
            for v in [left, right] {
                b.extend(((v * 32767.0) as i16).to_le_bytes());
            }
        }
        let p =
            std::env::temp_dir().join(format!("snapling-mix-{}-{name}.wav", std::process::id()));
        std::fs::write(&p, b).unwrap();
        p
    }

    fn whole(src: &Path, mix: &Mix, from: f64, speed: f64, ranges: &[(f64, f64)]) -> Vec<f32> {
        let mut v = Voices::open(src, true);
        let mut pass = Pass::new(from, speed, ranges, mix);
        let mut out = VecDeque::new();
        while pass.step(&mut v, mix, &mut out).is_some() {}
        out.into()
    }

    fn at(s: &[f32], second: f64) -> [f32; 2] {
        let i = (second * f64::from(RATE)) as usize * CH;
        [s[i], s[i + 1]]
    }

    fn near(a: [f32; 2], b: [f32; 2]) {
        assert!(
            (a[0] - b[0]).abs() < 0.01 && (a[1] - b[1]).abs() < 0.01,
            "{a:?} is not {b:?}"
        );
    }

    #[test]
    fn levels_cuts_and_music() {
        let src = wav("voice", 4.0, 0.4, 0.2);
        let song = wav("song", 0.5, 0.1, 0.1);
        let ranges = [(0.0, 1.0), (2.0, 4.0)];
        let mut mix = Mix::default();
        let s = whole(&src, &mix, 0.0, 1.0, &ranges);
        // The very last frame waits for one after it.
        assert_eq!(s.len(), (3 * RATE as usize - 1) * CH);
        near(at(&s, 0.5), [0.4, 0.2]);

        mix.system.mono = true;
        mix.system.db = -6.0206;
        near(at(&whole(&src, &mix, 0.0, 1.0, &ranges), 1.5), [0.15; 2]);

        // Looped over the cut from the 0.5th second of the recording to its third.
        let mut m = Music::new(song.clone(), String::new(), 4.0);
        (m.level.db, m.at, m.end) = (0.0, 0.5, 3.0);
        (m.duck, m.fade) = (false, false);
        mix = Mix {
            music: Some(m),
            ..Mix::default()
        };
        let s = whole(&src, &mix, 0.0, 1.0, &ranges);
        near(at(&s, 0.3), [0.4, 0.2]);
        near(at(&s, 0.7), [0.5, 0.3]);
        near(at(&s, 1.8), [0.5, 0.3]);
        near(at(&s, 2.2), [0.4, 0.2]);
        // Begun in the middle it is the same.
        let late = whole(&src, &mix, 2.5, 1.0, &ranges);
        near(at(&late, 0.3), [0.5, 0.3]);
        near(at(&late, 0.7), [0.4, 0.2]);

        let m = mix.music.as_mut().unwrap();
        m.looped = false;
        near(at(&whole(&src, &mix, 0.0, 1.0, &ranges), 1.8), [0.4, 0.2]);
        let m = mix.music.as_mut().unwrap();
        (m.looped, m.duck) = (true, true);
        near(at(&whole(&src, &mix, 0.0, 1.0, &ranges), 1.8), [0.43, 0.23]);
        // Twice as fast is half as long; the music keeps its tempo.
        let s = whole(&src, &mix, 0.0, 2.0, &ranges);
        assert!((s.len() as i64 / 2 - 72_000).abs() <= 2);
        let _ = std::fs::remove_file(src);
        let _ = std::fs::remove_file(song);
    }

    #[test]
    fn lost_music_is_told_once_and_tried_again() {
        let src = wav("alone", 0.2, 0.1, 0.1);
        let song = Path::new("nothing.mp3");
        let m = Music::new(song.into(), String::new(), 1.0);
        let mut v = Voices::open(&src, true);
        assert!(v.failure().is_none() && v.music(&m).is_none());
        assert!(v.failure().is_some() && v.music(&m).is_none() && v.failure().is_none());
        v.retry();
        assert!(v.music(&m).is_none() && v.failure().is_some());
        drop(v);
        let _ = std::fs::remove_file(src);
    }

    #[test]
    fn an_export_mixes_the_tracks_and_the_music() {
        let src = std::env::temp_dir().join(format!("snapling-mix-{}-in.mp4", std::process::id()));
        let dst = src.with_extension("out.mp4");
        let _rm = crate::Rm(vec![src.clone(), dst.clone()]);
        crate::record::split_sample(&src, (320, 240), 4);
        assert_eq!(tracks(&src), 3);
        // Everything, the computer and the voice, also when Windows lists them otherwise.
        for (nth, want) in [(0, [0.2, 0.6]), (1, [0.2, 0.2]), (2, [0.0, 0.4])] {
            let v = peaks(&src, nth, 10).unwrap();
            assert!(
                (v[5] - want[0]).abs() < 0.05 && (v[15] - want[1]).abs() < 0.06,
                "{nth}"
            );
        }
        let level = |mix: &Mix, dst: &Path| {
            let (out, _) = crate::export::cut_fx(
                &src,
                dst,
                &[(0.0, 4.0)],
                1.0,
                None,
                &[],
                None,
                Some(mix),
                |_| true,
            )
            .unwrap();
            assert_eq!(tracks(&out), 1);
            let v = peaks(&out, 0, 10).unwrap();
            let _ = std::fs::remove_file(out);
            // The middle of the first second, without a voice, and of the second, with it.
            let mid = |a: usize| v[a + 3..a + 7].iter().fold(0.0f32, |m, x| m.max(*x));
            (mid(0), mid(10), v.len())
        };
        let near = |a: f32, b: f32| assert!((a - b).abs() < 0.05, "{a} is not {b}");
        let mut mix = Mix::default();
        mix.mic.mute = true;
        let (quiet, talk, n) = level(&mix, &dst);
        near(quiet, 0.2);
        near(talk, 0.2);
        assert!((39..=42).contains(&n), "{n}");
        mix.mic.mute = false;
        mix.system.mute = true;
        let (quiet, talk, _) = level(&mix, &dst);
        near(quiet, 0.0);
        near(talk, 0.4);
        let song = wav("bed", 1.0, 0.3, 0.3);
        let mut m = Music::new(song.clone(), "a".into(), 4.0);
        (m.level.db, m.duck, m.fade) = (0.0, false, false);
        mix.mic.mute = true;
        mix.music = Some(m);
        let (quiet, talk, _) = level(&mix, &dst);
        near(quiet, 0.3);
        near(talk, 0.3);
        std::fs::remove_file(&song).unwrap();
        let lost = crate::export::cut_fx(
            &src,
            &dst,
            &[(0.0, 4.0)],
            1.0,
            None,
            &[],
            None,
            Some(&mix),
            |_| true,
        );
        assert!(lost.is_err(), "saved without its music");
    }

    #[test]
    fn soft_never_passes_full_scale() {
        assert_eq!(soft(0.5), 0.5);
        assert!(soft(3.0) <= 1.0 && soft(-3.0) >= -1.0 && soft(1.0) > 0.95);
    }

    #[test]
    fn a_missing_file_is_silence() {
        let s = whole(
            Path::new("nothing.mp4"),
            &Mix::default(),
            0.0,
            1.0,
            &[(0.0, 0.1)],
        );
        assert!(s.len() == 9598 && s.iter().all(|&x| x == 0.0));
    }
}
