//! «Студия» in the cut window: the look, zoom pieces and words of a studio recording, the picture
//! they make for the preview, and what is kept beside the video between launches.
use crate::studio_sound::Sounds;
use crate::ui;
use eframe::egui::{self, Id};
use serde_json::{Value, json};
use snapling_core::captions;
use snapling_core::cut::Edit;
use snapling_core::look::{Layout, Look, Word};
use snapling_core::mix::Mix;
use snapling_core::studio::{self, Click, Motion, Plan, Seg, Track};
use snapling_core::studio_comp::{CamFrame, Comp, Moment};
use snapling_core::track::Area;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

const LOOK_KEY: &str = "studio-look-2";

/// Everything undo goes over and `<video>.studio.json` keeps.
#[derive(Clone, PartialEq)]
pub struct Work {
    pub edit: Edit,
    pub join: Option<PathBuf>,
    pub segs: Vec<Seg>,
    pub words: Vec<Word>,
    pub look: Look,
    pub mix: Mix,
    pub blurs: Vec<Area>,
    /// The video was to be saved with pieces where an area is lost.
    pub lost_ok: bool,
}

pub use snapling_core::studio::work_path;

impl Work {
    /// `size`: bytes of the video.
    fn to_json(&self, size: u64) -> String {
        let e = &self.edit;
        let segs: Vec<_> = self.segs.iter().map(|s| (s.start, s.end)).collect();
        json!({
            "duration": e.duration,
            "size": size,
            "in": e.in_s,
            "out": e.out_s,
            "removed": e.removed,
            "splits": e.splits,
            "speed": e.speed,
            "join": self.join,
            "segs": segs,
            "words": self.words,
            "mix": self.mix,
            "look": self.look,
            "blurs": self.blurs,
            "lost_ok": self.lost_ok,
        })
        .to_string()
    }

    /// Whether `v` was written for a video of this length and size.
    fn ours(v: &Value, duration: f64, size: u64) -> bool {
        v["size"].as_u64() == Some(size)
            && v["duration"]
                .as_f64()
                .is_some_and(|d| (d - duration).abs() < 0.01)
    }

    /// Times are brought inside `duration`; `None` when `v` is broken. `shared` is the look of a
    /// file written before the look was kept per video.
    fn from_json(v: &Value, duration: f64, shared: Look) -> Option<Self> {
        let time = |v: &Value| v.as_f64().map(|s| s.clamp(0.0, duration));
        let list = |key: &str| v[key].as_array().cloned().unwrap_or_default();
        let pairs = |key: &str| -> Vec<(f64, f64)> {
            list(key)
                .iter()
                .filter_map(|p| Some((time(&p[0])?, time(&p[1])?)))
                .collect()
        };
        let mut edit = Edit::new(duration);
        (edit.in_s, edit.out_s) = (time(&v["in"])?, time(&v["out"])?);
        edit.removed = pairs("removed");
        edit.splits = list("splits").iter().filter_map(time).collect();
        edit.splits.sort_by(f64::total_cmp);
        edit.speed = v["speed"].as_f64().unwrap_or(1.0).clamp(0.5, 2.0);
        if edit.keep_ranges().is_empty() {
            edit = Edit::new(duration);
        }
        let segs = pairs("segs")
            .into_iter()
            .map(|(start, end)| Seg { start, end })
            .collect();
        let mut words: Vec<Word> = serde_json::from_value(v["words"].clone()).ok()?;
        words.retain(|w| w.start >= 0.0 && w.end >= w.start && w.start < duration);
        words.sort_by(|a, b| a.start.total_cmp(&b.start));
        for at in words.iter_mut().filter_map(|w| w.at.as_mut()) {
            *at = inside(*at);
        }
        let mut mix: Mix = serde_json::from_value(v["mix"].clone()).unwrap_or_default();
        mix.tidy(duration);
        // Areas that cannot be read must not be dropped quietly: the whole file is then bad.
        let blurs: Vec<Area> = match v.get("blurs") {
            Some(b) => serde_json::from_value(b.clone()).ok()?,
            None => Vec::new(),
        };
        Some(Self {
            blurs,
            lost_ok: v["lost_ok"].as_bool().unwrap_or(false),
            edit,
            mix,
            join: v["join"]
                .as_str()
                .map(PathBuf::from)
                .filter(|p| p.is_file()),
            segs: studio::merge(segs, duration),
            words,
            look: Look::from_json(&v["look"].to_string()).unwrap_or(shared),
        })
    }

    /// The work of another video under the same name is ignored, a broken file is put aside as
    /// `.bad`. An error means there is work that must not be written over.
    pub fn load(video: &Path, duration: f64) -> std::io::Result<Option<Self>> {
        let path = work_path(video);
        let text = match std::fs::read(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let v = serde_json::from_slice::<Value>(&text).ok();
        if v.as_ref()
            .is_some_and(|v| v.is_object() && !Self::ours(v, duration, bytes(video)))
        {
            return Ok(None);
        }
        let work = v.and_then(|v| Self::from_json(&v, duration, last_look()));
        if work.is_none() {
            let mut bad = path.clone().into_os_string();
            bad.push(".bad");
            std::fs::rename(&path, bad)?;
        }
        Ok(work)
    }

    /// Whole or not at all.
    pub fn save(&self, video: &Path) -> std::io::Result<()> {
        let path = work_path(video);
        let mut tmp = path.clone().into_os_string();
        tmp.push(format!(".{}.tmp", std::process::id()));
        std::fs::write(&tmp, self.to_json(bytes(video)))
            .and_then(|()| std::fs::rename(&tmp, &path))
            .inspect_err(|_| {
                let _ = std::fs::remove_file(&tmp);
            })
    }
}

/// The look used last, for a video without its own.
fn last_look() -> Look {
    ui::state_get_str(LOOK_KEY)
        .and_then(|s| Look::from_json(&s))
        .unwrap_or_default()
}

/// Shares of the picture where the middle of subtitles may be.
fn inside(at: (f32, f32)) -> (f32, f32) {
    (at.0.clamp(0.05, 0.95), at.1.clamp(0.05, 0.95))
}

fn bytes(file: &Path) -> u64 {
    std::fs::metadata(file).map_or(0, |m| m.len())
}

pub struct StudioUi {
    pub track: Track,
    pub look: Look,
    pub segs: Vec<Seg>,
    pub words: Vec<Word>,
    pub mix: Mix,
    pub sounds: Sounds,
    pub duration: f64,
    /// The camera recording beside the video.
    pub cam: Option<PathBuf>,
    /// Moving the subtitles moves only the line under the playhead.
    pub own: bool,
    motion: Arc<Motion>,
    pub clicks: Arc<[Click]>,
    /// The words that stay, made from `heard` and `cut`.
    said: Arc<[Word]>,
    heard: Vec<Word>,
    cut: Vec<(f64, f64)>,
    /// The look and pieces of the last picture.
    built: (Look, Vec<Seg>),
}

/// What the preview thread needs to make one picture.
pub struct Scene {
    motion: Arc<Motion>,
    clicks: Arc<[Click]>,
    words: Arc<[Word]>,
    look: Look,
    segs: Vec<Seg>,
    duration: f64,
    area: (f32, f32),
    scale: f32,
}

/// What the preview thread keeps from one picture to the next.
#[derive(Default)]
pub struct Held {
    comp: Option<(Look, Comp)>,
    /// With the smoothing, zoom level and pieces it was made from.
    plan: Option<(bool, f32, Vec<Seg>, Plan)>,
}

impl Scene {
    pub fn wants_cam(&self) -> bool {
        self.look.cam.on || self.look.layout == Layout::CamTop
    }

    /// `rgba` of size `src` shown at `at` seconds, with the look applied, as a picture of size
    /// `out`.
    pub fn compose(
        &self,
        held: &mut Held,
        at: f64,
        src: (u32, u32),
        out: (u32, u32),
        rgba: &[u8],
        cam: Option<CamFrame<'_>>,
    ) -> Option<Vec<u8>> {
        match &mut held.comp {
            Some((look, comp)) if comp.fits(src, out) => {
                if *look != self.look {
                    comp.set_look(&self.look);
                    *look = self.look.clone();
                }
            }
            old => {
                *old = Comp::new(src, out, self.area, self.scale, &self.look, false)
                    .map(|c| (self.look.clone(), c));
            }
        }
        let (_, comp) = held.comp.as_mut()?;
        let (smooth, level) = (self.look.smooth, self.look.level);
        let segs: &[Seg] = if self.look.zoom { &self.segs } else { &[] };
        if !held
            .plan
            .as_ref()
            .is_some_and(|p| p.0 == smooth && p.1 == level && p.2 == segs)
        {
            let plan = Plan::new(self.area, &self.motion, segs, level, self.duration);
            held.plan = Some((smooth, level, segs.to_vec(), plan));
        }
        let plan = &held.plan.as_ref()?.3;
        let mut px = Vec::new();
        let moment = Moment {
            t: at,
            view: plan.at(at),
            motion: &self.motion,
            clicks: &self.clicks,
            words: &self.words,
            cam,
        };
        comp.draw_into(rgba, &moment, &mut px);
        Some(px)
    }
}

impl StudioUi {
    /// The studio of `video`, when its cursor log is beside it.
    pub fn load(
        video: &Path,
        duration: f64,
        work: Option<&Work>,
        ctx: &egui::Context,
    ) -> Option<Self> {
        let track = Track::load(video)?;
        let look = work.map_or_else(last_look, |w| w.look.clone());
        let segs = work.map_or_else(
            || studio::from_clicks(&track.clicks(), duration),
            |w| w.segs.clone(),
        );
        let words = work.map_or_else(Vec::new, |w| w.words.clone());
        let motion = Arc::new(track.motion(look.smooth));
        let cam = studio::cam_path(video);
        Some(Self {
            mix: work.map_or_else(Mix::default, |w| w.mix.clone()),
            sounds: Sounds::new(video, ctx),
            clicks: track.clicks().into(),
            built: (look.clone(), segs.clone()),
            said: Arc::from([]),
            heard: Vec::new(),
            cut: Vec::new(),
            track,
            look,
            segs,
            words,
            duration,
            cam: cam.is_file().then_some(cam),
            own: false,
            motion,
        })
    }

    /// Rebuilds what the changed look, words and kept ranges feed; `true` when the picture is old.
    pub fn sync(&mut self, cut: &[(f64, f64)]) -> bool {
        let said = self.cut != cut || self.heard != self.words;
        if said {
            self.cut = cut.to_vec();
            self.heard = self.words.clone();
            self.said = captions::kept(&self.words, cut).into();
        }
        let (look, segs) = &self.built;
        if *look == self.look && *segs == self.segs {
            return said;
        }
        if look.smooth != self.look.smooth {
            self.motion = Arc::new(self.track.motion(self.look.smooth));
        }
        self.built = (self.look.clone(), self.segs.clone());
        true
    }

    /// Whether `w` is in a removed part.
    pub fn gone(&self, w: &Word) -> bool {
        !self.cut.iter().any(|r| w.start >= r.0 && w.start < r.1)
    }

    /// Pixels of the finished video.
    pub fn size(&self) -> (f32, f32) {
        let (w, h) = self.look.out_size(self.track.w, self.track.h);
        (w.max(2) as f32, h.max(2) as f32)
    }

    /// The words up at second `t`.
    pub fn line_at(&self, t: f64) -> Option<Range<usize>> {
        let said = &self.said;
        let list = captions::groups(said, captions::per(&self.look.caps));
        let i = list.iter().rposition(|g| said[g.start].start <= t)?;
        if t >= captions::span(said, &list, i).1 {
            return None;
        }
        let find = |w: &Word| {
            let same = |o: &Word| o.start == w.start && o.text == w.text;
            self.words.iter().position(same)
        };
        let (from, to) = (find(&said[list[i].start])?, find(&said[list[i].end - 1])?);
        (from <= to).then_some(from..to + 1)
    }

    /// Centre, width and height of the subtitles at `t` in pixels of [`Self::size`], not turned.
    pub fn frame(&self, t: f64) -> Option<[f32; 4]> {
        if !self.look.caps.on {
            return None;
        }
        let line = captions::kept(&self.words[self.line_at(t)?], &self.cut);
        captions::frame_of(self.size(), &line, &self.look.caps, t)
    }

    /// Whether the line has a place of its own.
    pub fn pinned(&self, line: &Range<usize>) -> bool {
        self.words[line.clone()].iter().any(|w| w.at.is_some())
    }

    /// Takes the line back to the common place.
    pub fn unpin(&mut self, line: Range<usize>) {
        for w in &mut self.words[line] {
            w.at = None;
        }
    }

    /// The line that moves alone at `t`: with a place of its own already or by `own`.
    pub fn alone(&self, t: f64) -> Option<Range<usize>> {
        self.line_at(t)
            .filter(|l| self.own || self.words[l.start].at.is_some())
    }

    /// Where the subtitles of `t` are set to be, shares of the picture.
    pub fn spot(&self, t: f64) -> (f32, f32) {
        let c = &self.look.caps;
        self.line_at(t)
            .and_then(|l| self.words[l.start].at)
            .unwrap_or((c.x, c.y))
    }

    pub fn set_spot(&mut self, t: f64, at: (f32, f32)) {
        let at = inside(at);
        if let Some(line) = self.alone(t) {
            captions::place_line(&mut self.words, line, Some(at));
        } else if !self.own {
            (self.look.caps.x, self.look.caps.y) = at;
        }
    }

    /// Puts the middle of the subtitles seen at `t` to `to`, shares of the picture, as near as
    /// they fit.
    pub fn move_to(&mut self, t: f64, to: (f32, f32)) {
        let (w, h) = self.size();
        for _ in 0..8 {
            let Some([x, y, ..]) = self.frame(t) else {
                return;
            };
            let (dx, dy) = (to.0 - x / w, to.1 - y / h);
            if dx.abs().max(dy.abs()) < 1e-5 {
                return;
            }
            let was = self.spot(t);
            self.set_spot(t, (was.0 + dx, was.1 + dy));
        }
    }

    /// Keeps the look for videos that have none of their own.
    pub fn remember(&self) {
        ui::state_set_str(LOOK_KEY, &self.look.to_json());
    }

    pub fn music_lost(&self) -> bool {
        self.mix.music.is_some() && self.sounds.lost()
    }

    pub fn scene(&self) -> Scene {
        Scene {
            motion: self.motion.clone(),
            clicks: self.clicks.clone(),
            words: self.said.clone(),
            look: self.look.clone(),
            segs: self.segs.clone(),
            duration: self.duration,
            area: (self.track.w as f32, self.track.h as f32),
            scale: self.track.scale,
        }
    }
}

/// Windows Settings → Accessibility → Animation effects.
pub fn moves() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let mut on = 1i32;
        let to = Some((&raw mut on).cast());
        let _ =
            unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, to, Default::default()) };
        on != 0
    })
}

/// 0..1 towards `on` in 160 ms, at once when the system has animations off.
pub fn ease(ctx: &egui::Context, id: Id, on: bool) -> f32 {
    let time = if moves() { 0.16 } else { 0.0 };
    ctx.animate_bool_with_time_and_easing(id, on, time, egui::emath::easing::cubic_out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_round_trips_and_stays_inside() {
        let mut edit = Edit::new(10.0);
        edit.removed.push((2.0, 3.0));
        edit.splits.push(5.0);
        edit.speed = 1.5;
        let work = Work {
            edit,
            join: None,
            segs: vec![Seg {
                start: 1.0,
                end: 2.0,
            }],
            words: vec![Word {
                start: 0.5,
                end: 0.9,
                text: "да".into(),
                at: Some((0.2, 0.3)),
            }],
            look: Look::default(),
            mix: Mix {
                music: Some(snapling_core::mix::Music::new(
                    "a.mp3".into(),
                    "a".into(),
                    9.0,
                )),
                ..Mix::default()
            },
            blurs: vec![Area {
                end: 2.0,
                keys: vec![snapling_core::track::Key::new(0.5, [0.1; 4], true)],
                ..Area::default()
            }],
            lost_ok: true,
        };
        let v: Value = serde_json::from_str(&work.to_json(7)).unwrap();
        assert!(Work::from_json(&v, 10.0, Look::default()) == Some(work));
        assert!(Work::ours(&v, 10.0, 7));
        assert!(!Work::ours(&v, 10.0, 8) && !Work::ours(&v, 4.0, 7));
        let short = Work::from_json(&v, 4.0, Look::default()).unwrap();
        assert_eq!(short.edit.out_s, 4.0);
        assert!(Work::from_json(&json!({}), 4.0, Look::default()).is_none());
    }

    #[test]
    fn work_that_cannot_be_read_is_not_missing() {
        let dir = std::env::temp_dir().join(format!("snapling-work-{}", std::process::id()));
        let video = dir.join("a.mp4");
        // A folder in place of the file: it is there and does not read.
        std::fs::create_dir_all(work_path(&video)).unwrap();
        let blocked = Work::load(&video, 5.0).is_err();
        let missing = matches!(Work::load(&dir.join("b.mp4"), 5.0), Ok(None));
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(blocked && missing);
    }

    #[test]
    fn each_video_keeps_its_look() {
        let padded = |pad: f32| Look {
            pad,
            ..Look::default()
        };
        let old = json!({ "in": 0.0, "out": 5.0, "words": [] });
        let mut one = Work::from_json(&old, 5.0, padded(7.0)).unwrap();
        assert_eq!(one.look, padded(7.0));
        one.look = padded(3.0);
        let kept: Value = serde_json::from_str(&one.to_json(1)).unwrap();
        let again = Work::from_json(&kept, 5.0, padded(9.0)).unwrap();
        assert_eq!(again.look, padded(3.0));
    }
}
