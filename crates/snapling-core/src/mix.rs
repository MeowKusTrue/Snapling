//! The sound of a studio video: levels of the recorded tracks and the music under them.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// What the volume sliders reach, dB. The lower end is silence.
pub const DB: (f32, f32) = (-40.0, 12.0);
/// Shortest music, seconds of the recording.
pub const MUSIC_MIN: f64 = 0.5;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Level {
    pub db: f32,
    pub mute: bool,
    pub mono: bool,
}

impl Level {
    pub fn gain(&self) -> f32 {
        if self.mute || self.db <= DB.0 {
            0.0
        } else {
            10f32.powf(self.db / 20.0)
        }
    }

    fn tidy(&mut self) {
        self.db = if self.db.is_finite() {
            self.db.clamp(DB.0, DB.1)
        } else {
            0.0
        };
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Music {
    pub path: PathBuf,
    pub name: String,
    #[serde(default)]
    pub level: Level,
    /// Where it sounds, seconds of the recording. It runs on over the cuts and is not sped up.
    pub at: f64,
    pub end: f64,
    /// Seconds of the file skipped at its start.
    #[serde(default)]
    pub skip: f64,
    /// Quieter while somebody speaks.
    pub duck: bool,
    pub fade: bool,
    pub looped: bool,
}

impl Music {
    pub fn new(path: PathBuf, name: String, duration: f64) -> Self {
        Self {
            path,
            name,
            level: Level {
                db: -14.0,
                ..Level::default()
            },
            at: 0.0,
            end: duration,
            skip: 0.0,
            duck: true,
            fade: true,
            looped: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Mix {
    /// The computer, or everything in a recording with one track.
    pub system: Level,
    pub mic: Level,
    pub music: Option<Music>,
}

impl Mix {
    /// Nothing differs from the sound as recorded.
    pub fn plain(&self) -> bool {
        let same = |l: &Level| l.gain() == 1.0 && !l.mono;
        self.music.is_none() && same(&self.system) && same(&self.mic)
    }

    /// Brings numbers of a file back into range.
    pub fn tidy(&mut self, duration: f64) {
        self.system.tidy();
        self.mic.tidy();
        if let Some(m) = &mut self.music {
            m.level.tidy();
            m.at = m.at.clamp(0.0, duration);
            m.end = m.end.clamp(0.0, duration);
            m.skip = m.skip.max(0.0);
        }
        self.music
            .take_if(|m| m.end - m.at < MUSIC_MIN.min(duration) || !m.skip.is_finite());
    }
}

/// Second `t` of the recording in the finished video.
pub fn out_second(t: f64, ranges: &[(f64, f64)], speed: f64) -> f64 {
    let kept: f64 = ranges.iter().map(|&(a, b)| (t.min(b) - a).max(0.0)).sum();
    kept / speed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels() {
        let l = |db, mute| Level {
            db,
            mute,
            mono: false,
        };
        assert_eq!(l(0.0, false).gain(), 1.0);
        assert!((l(6.0, false).gain() - 1.995).abs() < 0.01);
        assert_eq!((l(0.0, true).gain(), l(DB.0, false).gain()), (0.0, 0.0));
    }

    #[test]
    fn plain_and_tidy() {
        let mut m = Mix::default();
        assert!(m.plain());
        m.mic.mono = true;
        assert!(!m.plain());
        m.system.db = 900.0;
        m.music = Some(Music::new("a.mp3".into(), "a".into(), 10.0));
        m.tidy(4.0);
        assert_eq!((m.system.db, m.music.as_ref().unwrap().end), (DB.1, 4.0));
        m.music.as_mut().unwrap().at = 9.0;
        m.tidy(4.0);
        assert!(m.music.is_none());
    }

    #[test]
    fn music_runs_over_the_cuts() {
        let r = [(0.0, 1.0), (2.0, 4.0)];
        let at = |t| out_second(t, &r, 2.0);
        assert_eq!((at(0.5), at(1.5), at(3.0), at(9.0)), (0.25, 0.5, 1.0, 1.5));
    }
}
