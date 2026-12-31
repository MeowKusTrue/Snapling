//! The video window: «Обрезка» cuts pieces out of a recording, joins and speeds it up; «Студия» adds
//! the look, zoom, camera and subtitles of a studio recording. Saves a copy beside the video.
use crate::blur_ui::{BlurUi, Change};
use crate::studio_panel::{self, Panel, Tab, rail};
use crate::studio_sound::{self, Shelf};
use crate::studio_timeline::{self, Pick, Timeline, clock};
use crate::studio_ui::{Held, Scene, StudioUi, Work, ease};
use crate::ui::{self, ACCENT};
use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, Frame, Id, Key, Layout, Modifiers, Pos2, Rect,
    Response, RichText, Sense, Stroke, Vec2, pos2, vec2,
};
use egui_phosphor::regular as icon;
use snapling_core::cut::Edit;
use snapling_core::i18n::{t, tf};
use snapling_core::look::{self, Bg, Format, Look, Word};
use snapling_core::mix::Mix;
use snapling_core::studio;
use snapling_core::studio_comp::CamFrame;
use snapling_core::track::{self, Area};
use snapling_core::{captions, history, storage};
use snapling_win::play::Player;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

const SPEEDS: [(f64, &str); 4] = [(0.5, "0.5×"), (1.0, "1×"), (1.5, "1.5×"), (2.0, "2×")];
type Saved = Result<(PathBuf, u64), String>;
type Shown = Result<egui::ColorImage, String>;
const FRAME: Duration = Duration::from_micros(16_667);
const DEBOUNCE: Duration = Duration::from_millis(300);
const WRITE_AFTER: Duration = Duration::from_millis(600);
const UNDO_MAX: usize = 100;
const VOLUME_KEY: &str = "cut-volume";
/// Edges of the free part of a TikTok picture that is 200 wide.
const ZONE: [f32; 4] = [6.0, 36.0, 158.0, 298.0];
const ARROWS: [(Key, f32, f32); 4] = [
    (Key::ArrowLeft, -1.0, 0.0),
    (Key::ArrowRight, 1.0, 0.0),
    (Key::ArrowUp, 0.0, -1.0),
    (Key::ArrowDown, 0.0, 1.0),
];
/// Text on orange.
const INK: Color32 = Color32::from_rgb(0x0E, 0x0E, 0x10);

struct Ask {
    at: f64,
    width: u32,
    out: (u32, u32),
    scene: Option<Scene>,
    blurs: Vec<Area>,
}

fn image(size: (u32, u32), px: &[u8]) -> egui::ColorImage {
    egui::ColorImage::from_rgba_unmultiplied([size.0 as usize, size.1 as usize], px)
}

/// Decodes and composes off the UI thread; every request gets one answer.
fn preview_thread(
    path: PathBuf,
    cam: Option<PathBuf>,
    ctx: egui::Context,
) -> (mpsc::Sender<Ask>, mpsc::Receiver<Shown>) {
    use snapling_win::export::Preview;
    let (ask, asks) = mpsc::channel::<Ask>();
    let (tx, shown) = mpsc::channel();
    std::thread::spawn(move || {
        let mut open: Option<(u32, Preview)> = None;
        let mut held: Option<(f64, u32, u32, Vec<u8>)> = None;
        let mut kept = Held::default();
        let mut face: Option<Option<Preview>> = None;
        while let Ok(mut ask) = asks.recv() {
            while let Ok(last) = asks.try_recv() {
                ask = last;
            }
            let mut picture = || -> Shown {
                if open.as_ref().is_none_or(|o| o.0 != ask.width) {
                    (open, held) = (None, None);
                    open = Some((ask.width, Preview::open(&path, ask.width)?));
                }
                if held.as_ref().is_none_or(|h| h.0 != ask.at) {
                    let (_, preview) = open.as_mut().ok_or("no preview")?;
                    let (w, h, px) = preview.frame(ask.at)?;
                    held = Some((ask.at, w, h, px));
                }
                let (_, w, h, px) = held.as_ref().ok_or("no frame")?;
                let blurred;
                let px = if ask.blurs.is_empty() {
                    px
                } else {
                    let mut own = px.clone();
                    track::apply(&mut own, *w, *h, &ask.blurs, ask.at);
                    blurred = own;
                    &blurred
                };
                let Some(scene) = &ask.scene else {
                    return Ok(image((*w, *h), px));
                };
                let shot = cam.as_ref().filter(|_| scene.wants_cam()).and_then(|cam| {
                    face.get_or_insert_with(|| Preview::open(cam, 720).ok())
                        .as_mut()?
                        .frame(ask.at)
                        .ok()
                });
                let cam = shot
                    .as_ref()
                    .map(|(w, h, px)| CamFrame { px, w: *w, h: *h });
                let done = scene.compose(&mut kept, ask.at, (*w, *h), ask.out, px, cam);
                Ok(match done {
                    Some(px) => image(ask.out, &px),
                    None => image((*w, *h), px),
                })
            };
            if tx.send(picture()).is_err() {
                break;
            }
            ctx.request_repaint();
        }
    });
    (ask, shown)
}

/// Puts a saved video into the gallery.
fn add_to_gallery(file: &Path) {
    let size = snapling_win::export::frame_at(file, 0.0, u32::MAX).map_or((0, 0), |f| (f.0, f.1));
    let entry = history::Entry::new(
        history::time_string(snapling_win::local_stamp()),
        &file.to_string_lossy(),
        size,
        "",
        "record",
        "",
    );
    let _ = history::append(
        &crate::app_dir("LOCALAPPDATA").join("history.jsonl"),
        &entry,
    );
}

/// Opens the sound off the UI thread; `mix` for a studio.
fn listen(src: &Path, mix: Option<Mix>, ctx: &egui::Context) -> mpsc::Receiver<Option<Player>> {
    let (tx, rx) = mpsc::channel();
    let (src, ctx) = (src.to_path_buf(), ctx.clone());
    std::thread::spawn(move || {
        let _ = tx.send(Player::open(&src, mix.as_ref()));
        ctx.request_repaint();
    });
    rx
}

type Opened = Result<((f64, u32), (u32, u32)), String>;

pub fn run(file: &Path) {
    let path = file.to_path_buf();
    let probe = std::thread::spawn(move || -> Opened {
        let info = snapling_win::export::info(&path)?;
        let size = snapling_win::export::first_frame(&path, u32::MAX);
        Ok((info, size.map_or((1920, 1080), |f| (f.0, f.1))))
    })
    .join()
    .unwrap_or_else(|_| Err("panic".into()));
    let (info, size) = match probe {
        Ok((i, size)) if i.0 > 0.0 => (i, size),
        Ok(_) => return snapling_win::warn_wait(t("Видео пустое.")),
        Err(e) => {
            return snapling_win::warn_wait(&tf("Не удалось открыть видео.\n{e}", &[("e", &e)]));
        }
    };
    let src = file.to_path_buf();
    let title = if studio::sidecar(file).is_file() {
        t("Snapling — Студия")
    } else {
        t("Snapling — Обрезка видео")
    };
    let opts = eframe::NativeOptions {
        viewport: ui::viewport_saved("cut", title, [1184.0, 820.0], [860.0, 600.0])
            .with_active(true),
        ..Default::default()
    };
    if let Err(e) = eframe::run_native(
        "Snapling Cut",
        opts,
        Box::new(move |cc| {
            ui::init(cc);
            Ok(Box::new(Cutter::new(&cc.egui_ctx, src, info, size)))
        }),
    ) {
        snapling_win::warn_wait(&e.to_string());
    }
}

/// Pixels the preview is decoded and composed at.
#[derive(Clone, Copy, PartialEq, Default)]
struct Shot {
    width: u32,
    out: (u32, u32),
}

#[derive(Clone, Copy, PartialEq)]
enum Grab {
    Move,
    Size,
    Turn,
}

/// The subtitles as they were when the pointer went down on them.
#[derive(Clone, Copy)]
struct Grip {
    grab: Grab,
    from: Pos2,
    mid: Pos2,
    size: f32,
    angle: f32,
}

/// The subtitles on the stage: middle and half the size in points, turn in radians.
struct Block {
    mid: Pos2,
    half: Vec2,
    angle: f32,
}

impl Block {
    fn new(frame: [f32; 4], size: (f32, f32), angle: f32, pic: Rect) -> Self {
        let [x, y, w, h] = frame;
        let k = pic.size() / vec2(size.0, size.1);
        Self {
            mid: pic.min + vec2(x, y) * k,
            half: vec2(w, h) * k / 2.0 + vec2(4.0, 4.0),
            angle: angle.to_radians(),
        }
    }

    fn turned(&self, v: Vec2) -> Pos2 {
        self.mid + egui::emath::Rot2::from_angle(self.angle) * v
    }

    fn corners(&self) -> [Pos2; 4] {
        let (x, y) = (self.half.x, self.half.y);
        [(-x, -y), (x, -y), (x, y), (-x, y)].map(|(x, y)| self.turned(vec2(x, y)))
    }

    /// Where the turning handle hangs: above, or below when there is no room.
    fn knob(&self, room: Rect) -> Pos2 {
        let far = self.half.y + 22.0;
        let up = self.turned(vec2(0.0, -far));
        if room.shrink(8.0).contains(up) {
            up
        } else {
            self.turned(vec2(0.0, far))
        }
    }

    fn grab(&self, at: Pos2, handles: bool, room: Rect) -> Option<Grab> {
        if handles && self.knob(room).distance(at) < 11.0 {
            return Some(Grab::Turn);
        }
        if handles && self.corners().iter().any(|c| c.distance(at) < 10.0) {
            return Some(Grab::Size);
        }
        let v = egui::emath::Rot2::from_angle(-self.angle) * (at - self.mid);
        (v.x.abs() <= self.half.x && v.y.abs() <= self.half.y).then_some(Grab::Move)
    }

    /// Half the size of the upright box around it.
    fn around(&self) -> Vec2 {
        let (sin, cos) = self.angle.sin_cos();
        let (x, y) = (self.half.x, self.half.y);
        vec2(
            (x * cos).abs() + (y * sin).abs(),
            (x * sin).abs() + (y * cos).abs(),
        )
    }
}

/// Where a middle at `at` jumps to and the guide line it jumps for: the centre, the thirds or a
/// side of the block, `half` long, on one of `edges`.
fn snap(at: f32, half: f32, edges: Option<(f32, f32)>, reach: f32) -> Option<(f32, f32)> {
    let lines = [0.5, 1.0 / 3.0, 2.0 / 3.0].map(|l| (l, l));
    let sides = edges.map(|(a, b)| [(a + half, a), (b - half, b)]);
    lines
        .into_iter()
        .chain(sides.into_iter().flatten())
        .filter(|l| (l.0 - at).abs() <= reach)
        .min_by(|a, b| (a.0 - at).abs().total_cmp(&(b.0 - at).abs()))
}

/// Degrees a turn stops at: level when near it, every 15 when `even`.
fn turn(deg: f32, even: bool) -> f32 {
    let deg = (deg + 180.0).rem_euclid(360.0) - 180.0;
    let deg = if even {
        (deg / 15.0).round() * 15.0
    } else if deg.abs() < 2.0 {
        0.0
    } else {
        deg
    };
    deg.clamp(-30.0, 30.0)
}

struct Cutter {
    src: PathBuf,
    /// Pixels of the recording.
    video: (u32, u32),
    fps: f64,
    edit: Edit,
    pos: f64,
    asked: f64,
    playing: bool,
    /// Seconds of the `Ctrl+Alt+F12` marks from `<video>.marks`.
    marks: Vec<f64>,
    studio: Option<StudioUi>,
    panel: Panel,
    timeline: Timeline,
    join: Option<PathBuf>,
    /// The picture is out of date even at the same position.
    dirty: bool,
    busy: bool,
    sent: Instant,
    shot: Shot,
    grow: Option<(Shot, Instant)>,
    tex: Option<egui::TextureHandle>,
    ask: mpsc::Sender<Ask>,
    frames: mpsc::Receiver<Shown>,
    player: Option<Player>,
    opening: Option<mpsc::Receiver<Option<Player>>>,
    /// What the player mixes now.
    mixed: Mix,
    /// The music a player was last opened for.
    tried: Option<PathBuf>,
    shelf: Shelf,
    volume: f32,
    muted: bool,
    /// The TikTok buttons drawn over the picture.
    safe: bool,
    /// The subtitles are selected on the stage.
    chosen: bool,
    grip: Option<Grip>,
    undo: Vec<Work>,
    redo: Vec<Work>,
    kept: Work,
    /// What the last saved video was made from.
    clean: Work,
    /// The file beside the video is older than the edit since then.
    unwritten: Option<Instant>,
    progress: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
    saving: Option<(mpsc::Receiver<Saved>, Work)>,
    closing: bool,
    asking: bool,
    /// The window may close without asking.
    leave: bool,
    /// The last write of the work failed.
    lost: bool,
    /// Bottom right corner of the close button, where the question grows from.
    cross: Pos2,
    /// Blurred areas of the recording.
    blurs: Vec<Area>,
    blur: BlurUi,
    /// What the last asked picture was made with: the raw frame or not, and the areas.
    drawn: (bool, Vec<Area>),
    /// The question about lost pieces before saving is up.
    warned: bool,
    /// Areas whose edges were pulled out and are to be searched there.
    stretched: Vec<u32>,
    /// The work beside the video did not read; nothing is written or saved until told to go on.
    unread: bool,
    /// Bottom right corner of the save button, where that question grows from.
    save_at: Pos2,
    done: Option<(PathBuf, String)>,
    error: String,
    /// When the made video was put into the clipboard, to say so for a moment.
    copied: Option<Instant>,
}

impl Cutter {
    fn new(ctx: &egui::Context, src: PathBuf, info: (f64, u32), video: (u32, u32)) -> Self {
        let (seconds, fps) = info;
        let work = Work::load(&src, seconds);
        let blocked = work.is_err();
        let work = work.unwrap_or_default();
        let mut bad = studio::work_path(&src).into_os_string();
        bad.push(".bad");
        let unread = blocked || !studio::work_path(&src).is_file() && Path::new(&bad).is_file();
        let studio = StudioUi::load(&src, seconds, work.as_ref(), ctx);
        let cam = studio.as_ref().and_then(|s| s.cam.clone());
        let (ask, frames) = preview_thread(src.clone(), cam, ctx.clone());
        let marks = std::fs::read_to_string(studio::marks_path(&src))
            .map(|s| studio::marks_parse(&s))
            .unwrap_or_default()
            .into_iter()
            .map(|ms| f64::from(ms) / 1000.0)
            .filter(|s| *s <= seconds)
            .collect();
        let mut kept = work.unwrap_or_else(|| Work {
            edit: Edit::new(seconds),
            join: None,
            segs: Vec::new(),
            words: Vec::new(),
            look: Look::default(),
            mix: Mix::default(),
            blurs: Vec::new(),
            lost_ok: false,
        });
        if let Some(s) = &studio {
            (kept.segs, kept.look) = (s.segs.clone(), s.look.clone());
        }
        let (edit, join) = (kept.edit.clone(), kept.join.clone());
        let opening = listen(&src, studio.as_ref().map(|s| s.mix.clone()), ctx);
        let blurs = kept.blurs.clone();
        let sound = ui::state_get(VOLUME_KEY);
        Self {
            panel: Panel::new(&src),
            timeline: Timeline::new(&src, seconds, ctx),
            marks,
            src,
            video,
            fps: f64::from(fps.max(1)),
            pos: edit.keep_ranges().first().map_or(0.0, |r| r.0),
            edit,
            asked: 0.0,
            playing: false,
            studio,
            join,
            dirty: true,
            busy: false,
            sent: Instant::now(),
            shot: Shot::default(),
            grow: None,
            tex: None,
            ask,
            frames,
            player: None,
            opening: Some(opening),
            mixed: kept.mix.clone(),
            tried: kept.mix.music.as_ref().map(|m| m.path.clone()),
            shelf: Shelf::new(),
            volume: sound.first().map_or(1.0, |v| v.clamp(0.0, 1.0)),
            muted: sound.get(1).is_some_and(|m| *m != 0.0),
            safe: false,
            chosen: false,
            grip: None,
            undo: Vec::new(),
            redo: Vec::new(),
            clean: kept.clone(),
            kept,
            unwritten: None,
            progress: Arc::new(AtomicU32::new(0)),
            cancel: Arc::new(AtomicBool::new(false)),
            saving: None,
            closing: false,
            asking: false,
            leave: false,
            lost: false,
            cross: Pos2::ZERO,
            blurs,
            blur: BlurUi::default(),
            drawn: (false, Vec::new()),
            warned: false,
            stretched: Vec::new(),
            unread,
            save_at: Pos2::ZERO,
            done: None,
            error: String::new(),
            copied: None,
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        loop {
            let shown = match self.frames.try_recv() {
                Ok(shown) => shown,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    if self.error.is_empty() {
                        self.error = t("Просмотр остановился. Откройте окно заново.").into();
                    }
                    break;
                }
            };
            self.busy = false;
            match shown {
                Ok(img) => match &mut self.tex {
                    Some(tex) => tex.set(img, egui::TextureOptions::LINEAR),
                    None => {
                        self.tex = Some(ctx.load_texture("cut", img, egui::TextureOptions::LINEAR));
                    }
                },
                Err(e) if self.tex.is_none() => {
                    self.error = tf("Не удалось открыть видео.\n{e}", &[("e", &e)]);
                }
                Err(_) => {}
            }
        }
        if let Some(rx) = &self.opening {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {}
                res => {
                    self.player = res.ok().flatten();
                    self.opening = None;
                    if let Some(p) = &self.player {
                        p.set_mix(&self.mixed);
                    }
                    self.set_volume();
                    self.sound();
                }
            }
        }
        if self.playing {
            match self.player.as_ref().and_then(Player::position) {
                Some(at) => self.pos = at.clamp(0.0, self.edit.duration),
                None => {
                    let dt = f64::from(ctx.input(|i| i.unstable_dt)).min(0.25);
                    (self.pos, self.playing) = self.edit.advance(self.pos, dt);
                }
            }
            ctx.request_repaint_after(FRAME);
        }
        if let Some(s) = &mut self.studio
            && self.panel.speech.poll(ctx, s)
        {
            self.timeline.let_go();
        }
        self.mix(ctx);
        self.poll_save(ctx);
        // What is found goes into the last undo step too: it is no change of its own.
        if let Some(res) = self.blur.poll(&mut self.blurs, &mut self.kept.blurs) {
            self.unwritten = Some(Instant::now());
            if let Err(e) = res {
                self.error = tf("Не удалось проследить за областью.\n{e}", &[("e", &e)]);
            }
        }
        if let Some(since) = self.unwritten {
            let left = WRITE_AFTER.saturating_sub(since.elapsed());
            if left.is_zero() {
                self.write();
            } else {
                ctx.request_repaint_after(left);
            }
        }
    }

    /// The player follows the levels and the music at once.
    fn mix(&mut self, ctx: &egui::Context) {
        let Some(s) = &mut self.studio else {
            return;
        };
        s.sounds.poll(s.mix.music.as_ref());
        if self.mixed != s.mix {
            self.mixed = s.mix.clone();
            match &self.player {
                Some(p) => p.set_mix(&self.mixed),
                None => self.tried = None,
            }
        }
        // A silent recording gets its first sound.
        let music = self.mixed.music.as_ref().map(|m| &m.path);
        if self.player.is_none()
            && self.opening.is_none()
            && music.is_some()
            && music != self.tried.as_ref()
        {
            self.tried = music.cloned();
            self.opening = Some(listen(&self.src, Some(self.mixed.clone()), ctx));
        }
    }

    fn poll_save(&mut self, ctx: &egui::Context) {
        let Some((rx, _)) = &self.saving else {
            return;
        };
        let res = match rx.try_recv() {
            Ok(res) => res,
            Err(mpsc::TryRecvError::Empty) => {
                return ctx.request_repaint_after(Duration::from_millis(100));
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(t("Внутренняя ошибка, попробуйте ещё раз").into())
            }
        };
        let made = self.saving.take().map(|s| s.1);
        match res {
            Ok((path, bytes)) => {
                let size = format!("{:.1}", bytes as f64 / 1e6);
                self.done = Some((path, tf("Сохранено, {n} МБ", &[("n", &size)])));
                self.clean = made.unwrap_or_else(|| self.kept.clone());
            }
            Err(e) if e == snapling_win::export::CANCELLED => {}
            Err(e) => {
                self.error = tf("Не удалось сохранить.\n{e}", &[("e", &e)]);
                self.closing = false;
            }
        }
    }

    /// Asks for the next picture once the previous one arrived, at most 60 a second.
    fn request(&mut self, ctx: &egui::Context) {
        let stale = self.dirty || (self.pos - self.asked).abs() > 1e-3;
        if self.busy || self.shot.width == 0 || !stale {
            return;
        }
        let wait = FRAME.saturating_sub(self.sent.elapsed());
        if !wait.is_zero() {
            ctx.request_repaint_after(wait);
            return;
        }
        let ask = Ask {
            at: self.pos,
            width: self.shot.width,
            out: self.shot.out,
            scene: self
                .studio
                .as_ref()
                .filter(|_| !self.blurring())
                .map(StudioUi::scene),
            blurs: self.blurs.clone(),
        };
        if self.ask.send(ask).is_ok() {
            self.busy = true;
            self.dirty = false;
            self.asked = self.pos;
            self.sent = Instant::now();
        }
    }

    /// Pixels of the finished video.
    fn out_size(&self) -> (u32, u32) {
        let (w, h) = self.video;
        self.studio
            .as_ref()
            .map_or((w, h), |s| s.look.out_size(w, h))
    }

    /// Areas are drawn and moved on the raw frame: the studio picture zooms and moves it.
    fn blurring(&self) -> bool {
        let picked = matches!(self.timeline.pick, Pick::Blur(i) if i < self.blurs.len());
        self.blur.drawing || (picked && !self.playing)
    }

    /// A box drawn or moved on the frame: searched for from here.
    fn placed(&mut self, ctx: &egui::Context, change: Change) {
        self.pause();
        self.commit();
        let i = match change.id {
            Some(id) => self.blurs.iter().position(|a| a.id == id),
            None => {
                let id = self.blurs.iter().map(|a| a.id + 1).max().unwrap_or(0);
                self.blurs.push(Area {
                    id,
                    oval: self.blur.oval,
                    cubes: self.blur.cubes,
                    start: 0.0,
                    end: self.edit.duration,
                    keys: Vec::new(),
                });
                Some(self.blurs.len() - 1)
            }
        };
        let Some(i) = i else {
            return;
        };
        let at = self.pos.min(self.edit.duration - 0.05).max(0.0);
        let area = &mut self.blurs[i];
        self.blur
            .follow(&self.src, area, (at, change.rect), self.fps, ctx);
        self.blur.drawing = false;
        self.timeline.pick = Pick::Blur(i);
        self.commit();
    }

    /// Searches what area `id` never went over.
    fn go_on(&mut self, ctx: &egui::Context, id: u32) {
        let Some(area) = self.blurs.iter_mut().find(|a| a.id == id) else {
            return;
        };
        self.blur.resume(&self.src, area, self.fps, ctx);
        if let Some(kept) = self.kept.blurs.iter_mut().find(|a| a.id == id) {
            kept.clone_from(area);
        }
        self.unwritten = Some(Instant::now());
    }

    /// The first area lost somewhere in what stays of the video, and that second.
    fn lost_piece(&self) -> Option<(usize, f64)> {
        let keep = self.edit.keep_ranges();
        self.blurs.iter().enumerate().find_map(|(i, a)| {
            let at = a.lost_runs().into_iter().find_map(|(from, to)| {
                let seen = keep.iter().find(|r| from < r.1 && to > r.0)?;
                Some(from.max(seen.0))
            })?;
            Some((i, at))
        })
    }

    /// The size of the picture in a stage of `room` points. The pixels behind it follow after
    /// the stage stops changing, at once for another format.
    fn follow(&mut self, ctx: &egui::Context, room: Vec2) -> Vec2 {
        let (w, h) = if self.blurring() {
            self.video
        } else {
            self.out_size()
        };
        let (w, h) = (w.max(2) as f32, h.max(2) as f32);
        let ppp = ctx.pixels_per_point();
        let k = (room.x * ppp / w).min(room.y * ppp / h).clamp(0.01, 1.0);
        let even = |v: f32| ((v * k) as u32 & !1).max(16);
        let out = (even(w), even(h));
        // A tall picture shows a slice of the recording, so that one is read at its height.
        let (vw, vh) = (self.video.0.max(1) as f32, self.video.1.max(1) as f32);
        let need = (out.0 as f32).max(out.1 as f32 * vw / vh) as u32;
        let want = Shot {
            width: need.div_ceil(320).clamp(1, 6) * 320,
            out,
        };
        let size = vec2(w, h) * k / ppp;
        if want == self.shot {
            self.grow = None;
            return size;
        }
        let since = match self.grow {
            Some((s, since)) if s == want => since,
            _ => Instant::now(),
        };
        let shape = |s: (u32, u32)| s.0 as f32 / s.1.max(1) as f32;
        let other = (shape(self.shot.out) / shape(out) - 1.0).abs() > 0.05;
        if self.shot.width == 0 || other || since.elapsed() >= DEBOUNCE {
            (self.shot, self.grow, self.dirty) = (want, None, true);
        } else {
            self.grow = Some((want, since));
            ctx.request_repaint_after(DEBOUNCE);
        }
        size
    }

    fn snap(&self) -> Work {
        let mut now = self.kept.clone();
        (now.edit, now.join) = (self.edit.clone(), self.join.clone());
        now.blurs = self.blurs.clone();
        if let Some(s) = &self.studio {
            (now.segs, now.words) = (s.segs.clone(), s.words.clone());
            (now.look, now.mix) = (s.look.clone(), s.mix.clone());
        }
        now
    }

    /// Whether the cut differs from the last undo step, and whether the look does.
    fn changed(&self) -> (bool, bool) {
        let k = &self.kept;
        let cut = self.edit != k.edit || self.join != k.join || self.blurs != k.blurs;
        self.studio.as_ref().map_or((cut, false), |s| {
            (
                cut || s.segs != k.segs || s.words != k.words || s.mix != k.mix,
                s.look != k.look,
            )
        })
    }

    /// Takes the subtitle line still being typed.
    fn flush(&mut self) {
        if let Some(s) = &mut self.studio {
            self.panel.speech.flush(s);
        }
    }

    /// Makes an undo step of what changed since the last one.
    fn commit(&mut self) {
        let (cut, look) = self.changed();
        if !cut && !look {
            return;
        }
        let mut now = self.snap();
        for a in &now.blurs {
            let old = self.kept.blurs.iter().find(|o| o.id == a.id);
            if old.is_some_and(|o| a.start < o.start - 1e-6 || a.end > o.end + 1e-6) {
                self.stretched.push(a.id);
            }
        }
        // What was accepted as lost is not what there is now.
        now.lost_ok &= now.blurs == self.kept.blurs;
        let again = now.edit != self.kept.edit;
        self.undo.push(std::mem::replace(&mut self.kept, now));
        if self.undo.len() > UNDO_MAX {
            self.undo.remove(0);
        }
        self.redo.clear();
        // A «cannot do that» hint is answered by an edit that went through; other errors stay.
        let hints = [
            t("Здесь обрезать нельзя: от видео ничего не останется."),
            t("Это единственный кусок. Сначала разрежьте видео."),
            t("Поставь указатель внутрь куска"),
        ];
        if hints.iter().any(|h| self.error == *h) {
            self.error.clear();
        }
        self.done = None;
        self.asking = false;
        self.warned = false;
        self.keep(cut, look);
        if again {
            self.sound();
        }
    }

    /// The new state goes to disk.
    fn keep(&mut self, cut: bool, look: bool) {
        if look && let Some(s) = &self.studio {
            s.remember();
        }
        if cut || look {
            self.unwritten = Some(Instant::now());
        }
    }

    fn write(&mut self) {
        if self.unwritten.take().is_none() || self.unread {
            return;
        }
        let done = self.kept.save(&self.src);
        self.lost = done.is_err();
        if let Err(e) = done {
            self.error = tf("Не удалось сохранить правки.\n{e}", &[("e", &e)]);
        }
    }

    fn undo(&mut self) {
        self.commit();
        if let Some(to) = self.undo.pop() {
            self.redo.push(self.kept.clone());
            self.restore(to);
        }
    }

    fn redo(&mut self) {
        self.commit();
        if let Some(to) = self.redo.pop() {
            self.undo.push(self.kept.clone());
            self.restore(to);
        }
    }

    fn restore(&mut self, to: Work) {
        self.edit = to.edit.clone();
        self.join = to.join.clone();
        self.blur.stop();
        self.blurs = to.blurs.clone();
        if let Some(s) = &mut self.studio {
            (s.segs, s.words) = (to.segs.clone(), to.words.clone());
            (s.look, s.mix) = (to.look.clone(), to.mix.clone());
        }
        self.kept = to;
        self.panel.speech.forget();
        self.timeline.let_go();
        self.done = None;
        self.keep(true, true);
        self.sound();
    }

    /// (Re)starts the sound where the playhead is.
    fn sound(&self) {
        if let Some(p) = &self.player
            && self.playing
        {
            p.play(self.pos, self.edit.speed, &self.edit.keep_ranges());
        }
    }

    fn set_volume(&self) {
        if let Some(p) = &self.player {
            p.set_volume(if self.muted { 0.0 } else { self.volume });
        }
    }

    fn pause(&mut self) {
        self.playing = false;
        if let Some(p) = &self.player {
            p.stop();
        }
    }

    fn toggle_play(&mut self) {
        if self.playing {
            return self.pause();
        }
        let ranges = self.edit.keep_ranges();
        if let (Some(first), Some(last)) = (ranges.first(), ranges.last())
            && self.pos >= last.1 - 1e-3
        {
            self.pos = first.0;
        }
        self.playing = true;
        self.sound();
    }

    fn seek(&mut self, to: f64) {
        self.pos = to.clamp(0.0, self.edit.duration);
        self.sound();
    }

    fn step(&mut self, frames: f64) {
        self.pause();
        self.seek(((self.pos * self.fps).round() + frames) / self.fps);
    }

    fn split(&mut self) {
        if self.edit.split(self.pos) {
            self.timeline.pick = Pick::None;
        } else {
            self.error = t("Поставь указатель внутрь куска").into();
        }
    }

    fn add_zoom(&mut self) {
        if let Some(s) = &mut self.studio {
            studio::add_at(&mut s.segs, self.pos, self.edit.duration);
            s.look.zoom = true;
            let at = s
                .segs
                .iter()
                .position(|z| self.pos >= z.start && self.pos <= z.end);
            self.timeline.pick = at.map_or(Pick::None, Pick::Zoom);
        }
    }

    fn add_music(&mut self) {
        self.pause();
        self.panel.open(Tab::Sound);
        self.shelf.show_up();
    }

    /// Moves the subtitles by pixels of the finished video.
    fn nudge(&mut self, x: f32, y: f32) {
        let (w, h) = self.out_size();
        if let Some(s) = &mut self.studio
            && let Some([cx, cy, ..]) = s.frame(self.pos)
        {
            let (sw, sh) = s.size();
            s.move_to(self.pos, (cx / sw + x / w as f32, cy / sh + y / h as f32));
        }
    }

    /// Removes what is picked on the timeline, or the piece under the playhead.
    fn delete(&mut self) {
        let pieces = self.edit.pieces();
        let at = match (self.timeline.pick, &mut self.studio) {
            (Pick::Music, Some(s)) => {
                s.mix.music = None;
                None
            }
            (Pick::Blur(i), _) if i < self.blurs.len() => {
                self.blurs.remove(i);
                None
            }
            (Pick::Zoom(i), Some(s)) if i < s.segs.len() => {
                s.segs.remove(i);
                None
            }
            (Pick::Line(w), Some(s)) => {
                let list = captions::groups(&s.words, captions::per(&s.look.caps));
                if let Some(range) = list.into_iter().find(|r| r.contains(&w)) {
                    s.words.drain(range);
                    self.panel.speech.forget();
                }
                None
            }
            (Pick::Piece(i), _) if i < pieces.len() => {
                Some(f64::midpoint(pieces[i].0, pieces[i].1))
            }
            _ => Some(self.pos),
        };
        self.timeline.pick = Pick::None;
        let Some(at) = at else {
            return;
        };
        if pieces.len() < 2 {
            self.error = t("Это единственный кусок. Сначала разрежьте видео.").into();
        } else {
            self.edit.remove_piece(at);
        }
    }

    fn cancel_save(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    fn keys(&mut self, ctx: &egui::Context) {
        if self.saving.is_some() {
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.cancel_save();
            }
            return;
        }
        // Other alphabets go by the place of the key, Latin layouts by its letter.
        let latin = |k: Key| matches!(k.name().as_bytes(), [c] if c.is_ascii_alphabetic());
        let chord = |k: Key, m: Modifiers| {
            ctx.input_mut(|i| {
                let before = i.events.len();
                i.events.retain(|e| {
                    !matches!(e, egui::Event::Key { key, physical_key, pressed: true, modifiers, .. }
                        if (*key == k || (*physical_key == Some(k) && !latin(*key))) && modifiers.matches_logically(m))
                });
                i.events.len() < before
            })
        };
        if chord(Key::S, Modifiers::COMMAND) {
            self.save(ctx);
            return;
        }
        // The window with the music takes Esc itself.
        if self.shelf.open || self.panel.speech.typing() || ctx.text_edit_focused() {
            return;
        }
        let hit = |k: Key| chord(k, Modifiers::NONE);
        if !egui::Popup::is_any_open(ctx) && hit(Key::Escape) {
            if self.warned {
                self.warned = false;
            } else if self.asking {
                self.asking = false;
            } else if self.blur.drawing || matches!(self.timeline.pick, Pick::Blur(_)) {
                self.blur.drawing = false;
                self.timeline.pick = Pick::None;
            } else if self.chosen {
                self.chosen = false;
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        if chord(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT) | chord(Key::Y, Modifiers::COMMAND)
        {
            self.redo();
        }
        if chord(Key::Z, Modifiers::COMMAND) {
            self.undo();
        }
        let picked = self.chosen
            && !self.playing
            && !ctx.egui_wants_keyboard_input()
            && self
                .studio
                .as_ref()
                .is_some_and(|s| s.frame(self.pos).is_some());
        if picked {
            for (key, x, y) in ARROWS {
                if chord(key, Modifiers::SHIFT) {
                    self.nudge(x * 10.0, y * 10.0);
                } else if hit(key) {
                    self.nudge(x, y);
                }
            }
        }
        // Space and arrows belong to a focused button or slider.
        if !ctx.egui_wants_keyboard_input() {
            if hit(Key::Space) {
                self.toggle_play();
            }
            if hit(Key::ArrowLeft) {
                self.seek(self.pos - 1.0);
            }
            if hit(Key::ArrowRight) {
                self.seek(self.pos + 1.0);
            }
        }
        if hit(Key::K) {
            self.toggle_play();
        }
        if hit(Key::J) {
            self.seek(self.pos - 5.0);
        }
        if hit(Key::L) {
            self.seek(self.pos + 5.0);
        }
        if chord(Key::Comma, Modifiers::SHIFT)
            && let Some(m) = self.marks.iter().rev().find(|m| **m < self.pos - 0.05)
        {
            self.seek(*m);
        }
        if chord(Key::Period, Modifiers::SHIFT)
            && let Some(m) = self.marks.iter().find(|m| **m > self.pos + 0.05)
        {
            self.seek(*m);
        }
        if hit(Key::Comma) {
            self.step(-1.0);
        }
        if hit(Key::Period) {
            self.step(1.0);
        }
        if hit(Key::Home) {
            self.seek(self.edit.keep_ranges().first().map_or(0.0, |r| r.0));
        }
        if hit(Key::End) {
            self.pause();
            self.seek(self.edit.keep_ranges().last().map_or(0.0, |r| r.1));
        }
        let trimmed = if hit(Key::I) | hit(Key::OpenBracket) {
            self.edit.set_in(self.pos)
        } else if hit(Key::O) | hit(Key::CloseBracket) {
            self.edit.set_out(self.pos)
        } else {
            true
        };
        if !trimmed {
            self.error = t("Здесь обрезать нельзя: от видео ничего не останется.").into();
        }
        if hit(Key::S) {
            self.split();
        }
        if hit(Key::Delete) {
            self.delete();
        }
        if hit(Key::Z) {
            self.add_zoom();
        }
        if self.studio.is_some() && hit(Key::M) {
            self.add_music();
        }
    }

    /// A picture dropped on the window becomes the background, a sound the music.
    fn dropped(&mut self, ctx: &egui::Context) {
        let file = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .next()
        });
        if let (Some(file), Some(s)) = (file, &mut self.studio)
            && self.saving.is_none()
        {
            let kind = file.extension().map(|e| e.to_string_lossy().to_lowercase());
            if matches!(kind.as_deref(), Some("png" | "jpg" | "jpeg" | "webp")) {
                s.look.bg = Bg::Image(file.to_string_lossy().into());
                self.panel.open(Tab::Bg);
            } else if matches!(
                kind.as_deref(),
                Some("mp3" | "wav" | "m4a" | "aac" | "flac" | "wma")
            ) {
                studio_sound::take_file(s, &file);
                self.panel.open(Tab::Sound);
            }
        }
    }

    fn save(&mut self, ctx: &egui::Context) {
        self.pause();
        self.flush();
        self.commit();
        if self.unread {
            return;
        }
        if self.studio.as_ref().is_some_and(StudioUi::music_lost) {
            self.error =
                t("Файл музыки не читается. Замените музыку или уберите её во вкладке «Звук».")
                    .into();
            return;
        }
        if self.blur.busy() {
            self.error = t("Подожди, я ещё веду область.").into();
            return;
        }
        if !self.kept.lost_ok && self.lost_piece().is_some() {
            self.warned = true;
            return;
        }
        self.warned = false;
        let stem = self
            .src
            .file_stem()
            .map(|s| s.to_string_lossy().to_string());
        let studio = self
            .studio
            .as_ref()
            .map(|s| (s.track.clone(), s.cam.clone()));
        let suffix = if studio.is_some() {
            t("студия")
        } else {
            t("обрезано")
        };
        let name = format!("{} ({suffix}).mp4", stem.unwrap_or_default());
        let work = self.kept.clone();
        let duration = self.edit.duration;
        let dst = storage::unique(self.src.with_file_name(name));
        let (src, ranges, speed) = (self.src.clone(), self.edit.keep_ranges(), self.edit.speed);
        let marks = self.edit.map_marks(&self.marks);
        let words = captions::kept(&work.words, &ranges);
        let (tx, rx) = mpsc::channel();
        let (progress, ctx) = (self.progress.clone(), ctx.clone());
        progress.store(0, Ordering::Relaxed);
        self.cancel.store(false, Ordering::Relaxed);
        let cancel = self.cancel.clone();
        self.saving = Some((rx, work.clone()));
        std::thread::spawn(move || {
            let report = |f: f32| {
                progress.store((f * 1000.0) as u32, Ordering::Relaxed);
                ctx.request_repaint();
                !cancel.load(Ordering::Relaxed)
            };
            let join = work.join.as_deref();
            let done = match &studio {
                Some((track, cam)) => snapling_win::studio_render::render(
                    &snapling_win::studio_render::Job {
                        src: &src,
                        join,
                        cam: cam.as_deref(),
                        words: &words,
                        track,
                        look: &work.look,
                        segs: &work.segs,
                        duration,
                        ranges: &ranges,
                        speed,
                        mix: &work.mix,
                        blurs: &work.blurs,
                    },
                    &dst,
                    report,
                ),
                None => {
                    snapling_win::export::cut(&src, &dst, &ranges, speed, join, &work.blurs, report)
                }
            };
            if let Ok((out, _)) = &done {
                for old in [
                    studio::work_path(out),
                    studio::marks_path(out),
                    studio::sidecar(out),
                ] {
                    let _ = std::fs::remove_file(old);
                }
                if !marks.is_empty() {
                    let ms: Vec<u32> = marks.iter().map(|s| (s * 1000.0) as u32).collect();
                    let _ = std::fs::write(studio::marks_path(out), studio::marks_to_text(&ms));
                }
                add_to_gallery(out);
            }
            let _ = tx.send(done);
            ctx.request_repaint();
        });
        self.done = None;
        self.asking = false;
        self.error.clear();
        if self.studio.is_some() {
            // The exported look stays with the video even when nothing else was changed.
            self.unwritten = Some(Instant::now());
        }
    }

    /// The subtitles beside the video, with the times of the saved one.
    fn save_srt(&mut self) {
        let Some(s) = &self.studio else {
            return;
        };
        let text = captions::to_srt(
            &said_after(&self.edit, &s.words),
            captions::per(&s.look.caps),
        );
        let path = storage::unique(self.src.with_extension("srt"));
        match std::fs::write(&path, text) {
            Ok(()) => {
                // Edits that did not reach the disk are still worth saying.
                if !self.lost {
                    self.error.clear();
                }
                self.done = Some((path, t("Субтитры сохранены").into()));
            }
            Err(e) => self.error = tf("Не удалось сохранить.\n{e}", &[("e", &e)]),
        }
    }

    fn top(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let p = ui::pal(&ctx);
        let idle = self.saving.is_none();
        let (mut undo, mut redo, mut save) = (false, false, false);
        ui::drag_area(ui, ui.max_rect());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            self.cross = ui.scope(ui::caption_buttons).response.rect.right_bottom();
            ui.add_space(4.0);
            ui.add_enabled_ui(idle, |ui| {
                let button = ui::primary(ui, t("Сохранить видео"), None, ui::BTN_S);
                self.save_at = button.rect.right_bottom();
                save = button.clicked();
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.add_space(8.0);
                let (back, forth) = (icon::ARROW_COUNTER_CLOCKWISE, icon::ARROW_CLOCKWISE);
                let can = !self.redo.is_empty();
                redo = ui::rail_button(ui, forth, false, can, t("Повторить (Ctrl+Y)")).clicked();
                let can = !self.undo.is_empty();
                undo = ui::rail_button(ui, back, false, can, t("Отменить (Ctrl+Z)")).clicked();
                ui.add_space(8.0);
                if let Some(s) = &mut self.studio {
                    let names: Vec<_> = Format::ALL.iter().map(|f| t(f.title())).collect();
                    let now = Format::ALL.iter().position(|f| *f == s.look.format);
                    if let Some(i) = ui::segmented(ui, &names, now.unwrap_or(0), ui::BTN_S) {
                        s.look.format = Format::ALL[i];
                    }
                }
            });
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add_space(16.0);
                ui::draw_logo(ui, 16.0);
                let title = if self.studio.is_some() {
                    t("Студия")
                } else {
                    t("Обрезка видео")
                };
                ui.label(RichText::new(title).font(ui::semi(ui::TEXT_S)));
                let name = self
                    .src
                    .file_stem()
                    .map(|n| n.to_string_lossy().to_string());
                if ui.available_width() > 40.0 {
                    ui::short(ui, RichText::new(name.unwrap_or_default()).color(p.muted));
                }
            });
        });
        if undo {
            self.undo();
        }
        if redo {
            self.redo();
        }
        if save {
            self.save(&ctx);
        }
    }

    fn transport(&mut self, ui: &mut egui::Ui) {
        let p = ui::pal(ui.ctx());
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::hover());
        let left = ui.painter().text(
            row.left_center(),
            Align2::LEFT_CENTER,
            clock(self.pos),
            ui::mono(ui::TEXT_S),
            p.text,
        );
        ui.painter().text(
            left.right_center() + vec2(8.0, 0.0),
            Align2::LEFT_CENTER,
            format!("/ {}", clock(self.edit.duration)),
            ui::mono(ui::TEXT_S),
            p.muted,
        );
        let mid = Rect::from_center_size(row.center(), vec2(120.0, 40.0));
        let line = Layout::left_to_right(Align::Center);
        let part = egui::UiBuilder::new().max_rect(mid).layout(line);
        ui.scope_builder(part, |ui| {
            if ui::ghost_icon(ui, icon::CARET_LEFT, 32.0, t("Кадр назад (,)")).clicked() {
                self.step(-1.0);
            }
            if play_button(ui, self.playing).clicked() {
                self.toggle_play();
            }
            if ui::ghost_icon(ui, icon::CARET_RIGHT, 32.0, t("Кадр вперёд (.)")).clicked()
            {
                self.step(1.0);
            }
        });
        let side = Rect::from_min_max(pos2(mid.right(), row.top()), row.max);
        let line = Layout::right_to_left(Align::Center);
        let part = egui::UiBuilder::new().max_rect(side).layout(line);
        ui.scope_builder(part, |ui| {
            let shown = SPEEDS.iter().find(|s| s.0 == self.edit.speed);
            let speed = ui::tone(ui, shown.map_or("1×", |s| s.1), Some(52.0), ui::BTN_S)
                .on_hover_text(t("Скорость"));
            egui::Popup::menu(&speed).show(|ui| {
                ui.set_min_width(72.0);
                for (v, label) in SPEEDS {
                    ui.selectable_value(&mut self.edit.speed, v, label);
                }
            });
            self.loudness(ui);
        });
    }

    /// The speaker; its slider slides out while the pointer is over them.
    fn loudness(&mut self, ui: &mut egui::Ui) {
        let none = self.player.is_none() && self.opening.is_none();
        let (glyph, tip) = if none {
            (icon::SPEAKER_X, t("В записи нет звука"))
        } else if self.muted || self.volume == 0.0 {
            (icon::SPEAKER_X, t("Включить звук"))
        } else {
            (icon::SPEAKER_HIGH, t("Выключить звук"))
        };
        let id = Id::new("cut-loudness");
        let was = ui.data(|d| d.get_temp::<Rect>(id));
        let r = ui
            .add_enabled_ui(!none, |ui| ui::ghost_icon(ui, glyph, 32.0, tip))
            .inner;
        let over = !none
            && (r.hovered()
                || was.is_some_and(|w| ui.rect_contains_pointer(w))
                || (was.is_some() && ui.input(|i| i.pointer.any_down())));
        let k = ease(ui.ctx(), id, over);
        let mut store = r.clicked();
        if store {
            self.muted = !self.muted;
        }
        if k > 0.0 {
            let mut v = if self.muted { 0.0 } else { self.volume };
            let s = rail(ui, &mut v, 0.0..=1.0, 0.01, 96.0 * k);
            if s.changed() {
                (self.volume, self.muted) = (v, false);
                self.set_volume();
            }
            store |= s.drag_stopped() || (s.changed() && !s.dragged());
            ui.data_mut(|d| d.insert_temp(id, s.rect.union(r.rect).expand(4.0)));
        } else {
            ui.data_mut(|d| d.remove::<Rect>(id));
        }
        if store {
            self.set_volume();
            ui::state_set(VOLUME_KEY, &[self.volume, f32::from(u8::from(self.muted))]);
        }
    }

    fn tools(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let p = ui::pal(&ctx);
        let studio = self.studio.is_some();
        let joined = self
            .join
            .as_ref()
            .and_then(|j| j.file_name())
            .map(|n| n.to_string_lossy().chars().take(24).collect::<String>());
        let (join_icon, join_text) = match &joined {
            Some(name) => (icon::X, name.as_str()),
            None => (icon::LINK, t("Склеить с видео")),
        };
        let mut list = vec![
            (icon::SPLIT_HORIZONTAL, t("Разрезать"), "S"),
            (icon::TRASH, t("Удалить кусок"), "Del"),
        ];
        if studio {
            list.push((icon::MAGNIFYING_GLASS_PLUS, t("Добавить зум"), "Z"));
            list.push((icon::SUBTITLES, t("Субтитры по речи"), ""));
            list.push((icon::MUSIC_NOTES, t("Добавить музыку"), "M"));
        }
        list.push((icon::EYE_SLASH, t("Размыть область"), ""));
        list.push((join_icon, join_text, ""));
        let need: f32 = list.iter().map(|b| tool_width(ui, b.1, b.2) + 8.0).sum();
        let small = ctx.content_rect().width() < 1000.0 || need + 170.0 > ui.available_width();
        let mut hit = None;
        ui.horizontal(|ui| {
            for (i, (glyph, text, key)) in list.iter().enumerate() {
                let mut r = tool(ui, glyph, text, key, small);
                if joined.is_some() && i + 1 == list.len() {
                    r = r.on_hover_text(t("Убрать склейку"));
                }
                if r.clicked() {
                    hit = Some(i);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let out = clock(self.edit.output_seconds());
                ui.label(RichText::new(out).font(ui::mono(ui::TEXT_S)).color(p.text));
                let text = if studio {
                    let (w, h) = self.out_size();
                    format!("{w}×{h} ·")
                } else {
                    t("Получится").into()
                };
                ui.label(RichText::new(text).color(p.muted));
            });
        });
        match hit {
            Some(i) if i + 2 == list.len() => {
                self.pause();
                self.timeline.pick = Pick::None;
                self.blur.drawing = true;
            }
            Some(0) => self.split(),
            Some(1) => self.delete(),
            Some(2) if studio => self.add_zoom(),
            Some(3) if studio => {
                self.panel.open(Tab::Text);
                let empty = self.studio.as_ref().is_some_and(|s| s.words.is_empty());
                if empty && self.panel.speech.idle() && self.panel.speech.ready() {
                    self.panel.speech.start(&ctx);
                }
            }
            Some(4) if studio => self.add_music(),
            Some(_) if self.join.is_some() => self.join = None,
            Some(_) => self.join = snapling_win::pick_mp4().map(PathBuf::from),
            None => {}
        }
    }

    fn controls(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.y = 0.0;
        self.transport(ui);
        ui.add_space(8.0);
        let seek = self.timeline.show(
            ui,
            &mut self.edit,
            self.studio.as_mut(),
            &self.marks,
            &mut self.blurs,
            self.pos,
            self.playing,
        );
        if let Some(to) = seek {
            self.pause();
            self.pos = to;
        }
        ui.add_space(12.0);
        self.tools(ui);
    }

    /// The subtitles under the pointer: outline, handles and everything they are dragged by. The
    /// answer is whether they are up and whether the pointer is theirs.
    fn subtitles(&mut self, ui: &egui::Ui, r: &Response, pic: Rect) -> (bool, bool) {
        let ctx = ui.ctx().clone();
        let quiet = !r.hovered() && !self.chosen && self.grip.is_none();
        if quiet || self.saving.is_some() {
            self.grip = None;
            return (false, false);
        }
        if self.grip.is_some() && (r.dragged() || r.clicked()) {
            if self.playing {
                self.pause();
            }
            self.chosen = true;
        }
        let Some(s) = self.studio.as_mut() else {
            return (false, false);
        };
        let Some(frame) = s.frame(self.pos) else {
            self.grip = None;
            return (false, false);
        };
        let size = s.size();
        let room = r.rect;
        let block = Block::new(frame, size, s.look.caps.angle, pic);
        let hover = r.hover_pos().and_then(|m| {
            let found = block.grab(m, self.chosen, room);
            found.map(|grab| (grab, m))
        });
        let (pointer, pressed, down, keys) = ctx.input(|i| {
            let p = &i.pointer;
            let at = p.interact_pos();
            (at, p.primary_pressed(), p.primary_down(), i.modifiers)
        });
        if pressed && r.is_pointer_button_down_on() {
            self.grip = pointer.and_then(|from| {
                Some(Grip {
                    grab: block.grab(from, self.chosen, room)?,
                    from,
                    mid: block.mid,
                    size: s.look.caps.size,
                    angle: s.look.caps.angle,
                })
            });
        }
        let mut guides = (None, None);
        if let (Some(g), Some(m)) = (self.grip, pointer)
            && r.dragged()
        {
            match g.grab {
                Grab::Move => {
                    let to = (g.mid + (m - g.from) - pic.min) / pic.size();
                    let (half, reach) = (block.around() / pic.size(), vec2(6.0, 6.0) / pic.size());
                    let tall = s.look.format == Format::Tall;
                    let high = 200.0 * size.1 / size.0;
                    let x = tall.then_some((ZONE[0] / 200.0, ZONE[2] / 200.0));
                    let y = tall.then_some((ZONE[1] / high, ZONE[3] / high));
                    if !keys.alt {
                        guides = (
                            snap(to.x, half.x, x, reach.x),
                            snap(to.y, half.y, y, reach.y),
                        );
                    }
                    let at = |g: Option<(f32, f32)>, free: f32| g.map_or(free, |g| g.0);
                    s.move_to(self.pos, (at(guides.0, to.x), at(guides.1, to.y)));
                }
                Grab::Size => {
                    let k = m.distance(g.mid) / g.from.distance(g.mid).max(1.0);
                    s.look.caps.size = (g.size * k).clamp(0.5, 2.0);
                }
                Grab::Turn => {
                    let by = (m - g.mid).angle() - (g.from - g.mid).angle();
                    s.look.caps.angle = turn(g.angle + by.to_degrees(), keys.shift);
                }
            }
        }
        if r.clicked()
            && self.grip.is_some()
            && let Some(line) = s.line_at(self.pos)
        {
            self.timeline.pick = Pick::Line(line.start);
            self.panel.open(Tab::Text);
        }
        let taken = self.grip.is_some() || hover.is_some();
        let grab = self.grip.map(|g| g.grab).or(hover.map(|h| h.0));
        if let (Some(grab), Some(m)) = (grab, pointer) {
            let d = m - block.mid;
            ctx.set_cursor_icon(match grab {
                Grab::Move => CursorIcon::Move,
                Grab::Size if d.x * d.y > 0.0 => CursorIcon::ResizeNwSe,
                Grab::Size => CursorIcon::ResizeNeSw,
                Grab::Turn if self.grip.is_some() => CursorIcon::Grabbing,
                Grab::Turn => CursorIcon::Grab,
            });
        }
        if taken || (self.chosen && !self.playing) {
            let block = s.frame(self.pos).map_or(block, |frame| {
                Block::new(frame, size, s.look.caps.angle, pic)
            });
            let paint = ui.painter().with_clip_rect(room);
            let line = Stroke::new(1.0, ACCENT);
            if let Some((_, x)) = guides.0 {
                paint.vline(pic.left() + x * pic.width(), pic.y_range(), line);
            }
            if let Some((_, y)) = guides.1 {
                paint.hline(pic.x_range(), pic.top() + y * pic.height(), line);
            }
            draw_block(&paint, &block, self.chosen, room);
        }
        if !down {
            self.grip = None;
        }
        (true, taken)
    }

    fn stage(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let p = ui::pal(&ctx);
        let room = ui.max_rect();
        let size = self.follow(&ctx, (room.size() - vec2(48.0, 32.0)).max(vec2(32.0, 32.0)));
        let pic = Rect::from_center_size(room.center(), size);
        let r = ui.interact(room, Id::new("cut-stage"), Sense::click_and_drag());
        match &self.tex {
            Some(tex) => {
                let uv = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
                ui.painter().image(tex.id(), pic, uv, Color32::WHITE);
            }
            None if self.error.is_empty() => ui::skeleton(ui, pic, 6.0),
            None => {}
        }
        let blurring = self.blurring();
        let (seen, taken) = if blurring {
            self.grip = None;
            (false, true)
        } else {
            self.subtitles(ui, &r, pic)
        };
        if r.clicked() && self.saving.is_none() && !taken {
            if seen && self.chosen {
                self.chosen = false;
            } else {
                self.toggle_play();
            }
        }
        let idle = self.saving.is_none();
        if blurring {
            if idle {
                let area = match self.timeline.pick {
                    Pick::Blur(i) => self.blurs.get_mut(i),
                    _ => None,
                };
                let (change, outside) = self.blur.stage(ui, &r, pic, area, self.pos);
                if outside {
                    self.timeline.pick = Pick::None;
                }
                if let Some(change) = change {
                    self.placed(&ctx, change);
                }
                if let Some(id) = self.blur.more.take() {
                    self.go_on(&ctx, id);
                }
            }
            return;
        }
        let Some(s) = &mut self.studio else {
            return;
        };
        let (part, held) = (r.drag_delta() / pic.size(), r.dragged() && idle && !taken);
        let over = r.hover_pos().is_some_and(|m| pic.contains(m) && !taken) || held;
        let split = s.look.format != Format::Wide && s.look.layout == look::Layout::CamTop;
        let guide = Stroke::new(1.5, Color32::from_white_alpha(if held { 220 } else { 120 }));
        match self.panel.tab {
            Tab::Cam if s.cam.is_some() && s.look.cam.on && !split && over => {
                let c = &mut s.look.cam;
                if held {
                    c.x = (c.x + part.x).clamp(0.0, 1.0);
                    c.y = (c.y + part.y).clamp(0.0, 1.0);
                }
                let mid = pic.min + vec2(c.x, c.y) * pic.size();
                let radius = c.size * pic.size().min_elem() / 2.0;
                ui.painter()
                    .with_clip_rect(pic)
                    .circle_stroke(mid, radius + 2.0, guide);
                ctx.set_cursor_icon(if held {
                    CursorIcon::Grabbing
                } else {
                    CursorIcon::Grab
                });
            }
            _ => {}
        }
        if s.look.format == Format::Tall {
            let k = ease(&ctx, Id::new("cut-safe"), self.safe);
            if k > 0.0 {
                safe_zone(ui, pic, k);
            }
            let at = Rect::from_min_size(room.min + vec2(12.0, 12.0), vec2(36.0, 36.0));
            ui.painter().rect_filled(at, 8.0, p.bg);
            ui.scope_builder(egui::UiBuilder::new().max_rect(at), |ui| {
                let tip = t("Безопасная зона: что закроют кнопки TikTok");
                if ui::rail_button(ui, icon::DEVICE_MOBILE, self.safe, true, tip).clicked() {
                    self.safe = !self.safe;
                }
            });
        }
    }

    /// The card over the stage: saving, an error or the result.
    fn message(&mut self, ctx: &egui::Context, stage: Rect) {
        let saving = self.saving.is_some();
        if !saving && !self.unread && self.error.is_empty() && self.done.is_none() {
            return;
        }
        let p = ui::pal(ctx);
        let wide = (stage.width() - 32.0).min(560.0);
        egui::Area::new(Id::new("cut-message"))
            .order(egui::Order::Foreground)
            .pivot(Align2::CENTER_BOTTOM)
            .fixed_pos(stage.center_bottom() - vec2(0.0, 16.0))
            .show(ctx, |ui| {
                Frame::new()
                    .fill(p.card)
                    .stroke(Stroke::new(1.0, p.line))
                    .corner_radius(12)
                    .inner_margin(16)
                    .show(ui, |ui| {
                        ui.set_width(wide - 32.0);
                        if saving {
                            self.saving_card(ui);
                        } else if self.unread {
                            self.unread_card(ui);
                        } else if !self.error.is_empty() {
                            self.error_card(ui);
                        } else {
                            self.done_card(ui);
                        }
                    });
            });
    }

    fn saving_card(&mut self, ui: &mut egui::Ui) {
        let p = ui::pal(ui.ctx());
        let part = self.progress.load(Ordering::Relaxed) as f32 / 1000.0;
        line(ui, |ui| {
            if ui::tone(ui, t("Отмена"), None, ui::BTN_S).clicked() {
                self.cancel_save();
            }
            let text = format!("{:.0} %", part * 100.0);
            ui.label(RichText::new(text).font(ui::mono(ui::TEXT_S)));
            ui.add(
                egui::ProgressBar::new(part)
                    .desired_width(ui.available_width())
                    .desired_height(6.0)
                    .fill(ACCENT),
            );
        });
        let hint = t("Окно можно закрыть: сохранение остановится, недописанный файл удалится.");
        ui::wrapped(ui, RichText::new(hint).size(ui::TEXT_XS).color(p.muted));
    }

    /// The question under the close button when the video was not saved since the last change.
    fn question(&mut self, ctx: &egui::Context) {
        let text = if self.blur.busy() {
            t("Я ещё веду область. Недоведённое останется красным")
        } else if self.lost || self.unread {
            t("Правки не записались и пропадут")
        } else {
            t("Видео ещё не сохранено, правки останутся")
        };
        let (mut save, mut close) = (false, false);
        let corner = self.cross + vec2(-4.0, 4.0);
        let area = bubble(ctx, "cut-ask", corner, self.asking, |ui| {
            ui::wrapped(ui, RichText::new(text));
            ui.add_space(8.0);
            line(ui, |ui| {
                close = ui::tone(ui, t("Закрыть"), None, ui::BTN_S).clicked();
                save = ui::primary(ui, t("Сохранить видео"), None, ui::BTN_S).clicked();
            });
        });
        if close {
            self.leave = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if save {
            self.save(ctx);
        } else if area.is_some_and(|a| a.clicked_elsewhere()) {
            self.asking = false;
        }
    }

    /// The question under the save button when an area was lost somewhere.
    fn warning(&mut self, ctx: &egui::Context) {
        let (mut show, mut save) = (false, false);
        let corner = self.save_at + vec2(0.0, 4.0);
        let area = bubble(ctx, "cut-lost", corner, self.warned, |ui| {
            ui::wrapped(ui, RichText::new(t("Есть куски, где область потерялась")));
            ui.add_space(8.0);
            line(ui, |ui| {
                save = ui::tone(ui, t("Сохранить так"), None, ui::BTN_S).clicked();
                show = ui::primary(ui, t("Показать"), None, ui::BTN_S).clicked();
            });
        });
        if show && let Some((i, at)) = self.lost_piece() {
            self.warned = false;
            self.pause();
            self.pos = at;
            self.timeline.pick = Pick::Blur(i);
        } else if save {
            self.kept.lost_ok = true;
            self.unwritten = Some(Instant::now());
            self.save(ctx);
        } else if area.is_some_and(|a| a.clicked_elsewhere()) {
            self.warned = false;
        }
    }

    fn unread_card(&mut self, ui: &mut egui::Ui) {
        let p = ui::pal(ui.ctx());
        let text = t("Правки не прочитались. Размытия в них могло не стать");
        ui::wrapped(ui, RichText::new(text).color(p.warn));
        ui.add_space(8.0);
        line(ui, |ui| {
            if ui::tone(ui, t("Продолжить без них"), None, ui::BTN_S).clicked() {
                // A whole file beside the video: the one put aside is out of the way.
                self.unread = false;
                self.unwritten = Some(Instant::now());
                self.write();
            }
        });
    }

    fn error_card(&mut self, ui: &mut egui::Ui) {
        let p = ui::pal(ui.ctx());
        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            let close = ui::ghost_icon(ui, icon::X, ui::BTN_S, t("Скрыть")).clicked();
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui::wrapped(ui, RichText::new(&self.error).color(p.warn));
            });
            if close {
                self.error.clear();
            }
        });
    }

    fn done_card(&mut self, ui: &mut egui::Ui) {
        let Some((path, text)) = self.done.clone() else {
            return;
        };
        line(ui, |ui| {
            if ui::ghost_icon(ui, icon::X, ui::BTN_S, t("Скрыть")).clicked() {
                self.done = None;
            }
            if ui::tone(ui, t("В папке"), None, ui::BTN_S).clicked() {
                use std::os::windows::process::CommandExt;
                let arg = format!("/select,\"{}\"", path.display());
                let _ = std::process::Command::new("explorer").raw_arg(arg).spawn();
            }
            let shown = Duration::from_millis(1500);
            let left = self.copied.and_then(|at| shown.checked_sub(at.elapsed()));
            if let Some(left) = left {
                ui.ctx().request_repaint_after(left);
            }
            let label = if left.is_some() {
                t("Скопировано")
            } else {
                t("Копировать")
            };
            if ui::tone(ui, label, None, ui::BTN_S).clicked() {
                match snapling_win::copy_file(&path) {
                    Ok(()) => {
                        self.copied = Some(Instant::now());
                        ui.ctx().request_repaint();
                    }
                    Err(e) => self.error = e,
                }
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui::short(ui, RichText::new(text));
            });
        });
    }
}

/// A small card that grows from the button above its right edge; `None` while closed.
fn bubble(
    ctx: &egui::Context,
    id: &str,
    corner: Pos2,
    open: bool,
    body: impl FnOnce(&mut egui::Ui),
) -> Option<Response> {
    let k = ease(ctx, Id::new(id), open);
    let seen = Id::new((id, "seen"));
    let was = ctx.data_mut(|d| std::mem::replace(d.get_temp_mut_or(seen, false), open));
    if !open {
        return None;
    }
    let p = ui::pal(ctx);
    let area = egui::Area::new(Id::new((id, "area")))
        .order(egui::Order::Foreground)
        .pivot(Align2::RIGHT_TOP)
        .fixed_pos(corner)
        .show(ctx, |ui| {
            ui.set_opacity(k);
            Frame::new()
                .fill(p.card)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(12)
                .inner_margin(12)
                .show(ui, |ui| {
                    ui.set_width(260.0);
                    body(ui);
                });
        })
        .response;
    let scale = 0.85 + 0.15 * k;
    let from = corner.to_vec2() * (1.0 - scale);
    ctx.set_transform_layer(area.layer_id, egui::emath::TSTransform::new(from, scale));
    // The click that opened it is still "elsewhere" in this pass.
    was.then_some(area)
}

/// A row of a card, filled from the right.
fn line(ui: &mut egui::Ui, body: impl FnOnce(&mut egui::Ui)) {
    let size = vec2(ui.available_width(), ui::BTN_S);
    ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), body);
}

/// The words that survive the cuts, with the times of the finished video.
fn said_after(edit: &Edit, words: &[Word]) -> Vec<Word> {
    captions::kept(words, &edit.keep_ranges())
        .into_iter()
        .filter_map(|w| {
            let start = *edit.map_marks(&[w.start]).first()?;
            Some(Word {
                start,
                end: start + (w.end - w.start) / edit.speed.max(0.1),
                text: w.text,
                at: w.at,
            })
        })
        .collect()
}

/// The orange button: the triangle and the bars melt into each other.
fn play_button(ui: &mut egui::Ui, playing: bool) -> Response {
    let (rect, r) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::click());
    let down = ease(ui.ctx(), r.id.with("down"), r.is_pointer_button_down_on());
    let over = ease(ui.ctx(), r.id.with("over"), r.hovered());
    let fill = ACCENT.lerp_to_gamma(Color32::WHITE, 0.14 * over);
    let paint = ui.painter();
    paint.rect_filled(rect.shrink(down), 10.0, fill);
    let k = ease(ui.ctx(), r.id.with("playing"), playing);
    let mid = rect.center();
    let tri = 1.0 - 0.4 * k;
    let points = [(-4.5, -7.0), (7.0, 0.0), (-4.5, 7.0)].map(|(x, y)| mid + vec2(x, y) * tri);
    paint.add(egui::Shape::convex_polygon(
        points.to_vec(),
        INK.gamma_multiply(1.0 - k),
        Stroke::NONE,
    ));
    for x in [-4.0, 4.0] {
        let bar = Rect::from_center_size(mid + vec2(x, 0.0), vec2(4.0, 14.0 * (0.6 + 0.4 * k)));
        paint.rect_filled(bar, 1.0, INK.gamma_multiply(k));
    }
    ui::focus_ring(ui, &r, rect, 10.0);
    let name = if playing {
        t("Пауза")
    } else {
        t("Играть")
    };
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, name));
    r.on_hover_text(t("Пробел"))
}

fn text_width(ui: &egui::Ui, text: &str, font: egui::FontId) -> f32 {
    let g = ui
        .painter()
        .layout_no_wrap(text.into(), font, Color32::WHITE);
    g.size().x
}

/// Points a tool button takes with its caption.
fn tool_width(ui: &egui::Ui, text: &str, key: &str) -> f32 {
    let key = if key.is_empty() {
        0.0
    } else {
        text_width(ui, key, ui::mono(11.0)) + 10.0
    };
    48.0 + text_width(ui, text, ui::semi(13.0)) + key
}

/// A tool with an icon, a caption and its key; only the icon when `small`.
fn tool(ui: &mut egui::Ui, glyph: &str, text: &str, key: &str, small: bool) -> Response {
    let p = ui::pal(ui.ctx());
    let wide = if small {
        40.0
    } else {
        tool_width(ui, text, key)
    };
    let (rect, r) = ui.allocate_exact_size(vec2(wide, 32.0), Sense::click());
    let over = ease(ui.ctx(), r.id.with("over"), r.hovered());
    let down = ease(ui.ctx(), r.id.with("down"), r.is_pointer_button_down_on());
    let on = if ui.is_enabled() { 1.0 } else { 0.5 };
    let paint = ui.painter();
    let fill = p.tone.lerp_to_gamma(p.ghost, over);
    paint.rect_filled(rect.shrink(down), 8.0, fill);
    let color = p.text.gamma_multiply(on);
    let mid = rect.center().y;
    let x = if small {
        rect.center().x
    } else {
        rect.left() + 20.0
    };
    let font = ui::icon_font(16.0);
    paint.text(pos2(x, mid), Align2::CENTER_CENTER, glyph, font, color);
    if !small {
        let at = pos2(rect.left() + 36.0, mid);
        let font = ui::semi(13.0);
        paint.text(at, Align2::LEFT_CENTER, text, font, color);
        let at = pos2(rect.right() - 12.0, mid);
        let soft = p.muted.gamma_multiply(on);
        paint.text(at, Align2::RIGHT_CENTER, key, ui::mono(11.0), soft);
    }
    ui::focus_ring(ui, &r, rect, 8.0);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, text));
    if !small {
        r
    } else if key.is_empty() {
        r.on_hover_text(text)
    } else {
        r.on_hover_text(format!("{text} ({key})"))
    }
}

/// The outline of the subtitles, with the handles when `chosen`.
fn draw_block(paint: &egui::Painter, block: &Block, chosen: bool, room: Rect) {
    let corners = block.corners();
    let shade = Stroke::new(3.0, Color32::from_black_alpha(70));
    let color = if chosen {
        ACCENT
    } else {
        Color32::from_white_alpha(200)
    };
    let line = Stroke::new(1.0, color);
    paint.add(egui::Shape::closed_line(corners.to_vec(), shade));
    paint.add(egui::Shape::closed_line(corners.to_vec(), line));
    if !chosen {
        return;
    }
    let knob = block.knob(room);
    let mid = |a: usize, b: usize| corners[a] + (corners[b] - corners[a]) / 2.0;
    let (top, low) = (mid(0, 1), mid(3, 2));
    let from = if knob.distance(top) < knob.distance(low) {
        top
    } else {
        low
    };
    paint.line_segment([from, knob], line);
    let rim = Stroke::new(1.5, ACCENT);
    for (at, radius) in corners.into_iter().map(|c| (c, 4.5)).chain([(knob, 5.5)]) {
        paint.circle(at, radius, Color32::WHITE, rim);
    }
}

/// Where TikTok draws its buttons and text; only on the screen, never in the video.
fn safe_zone(ui: &egui::Ui, pic: Rect, k: f32) {
    let s = pic.width() / 200.0;
    let at = |x: f32, y: f32| pic.min + vec2(x, y) * s;
    let paint = ui.painter().with_clip_rect(pic);
    let white = Color32::WHITE.gamma_multiply(0.85 * k);
    for (y, radius) in [(190.0, 9.0), (220.0, 8.0), (248.0, 8.0)] {
        paint.circle_filled(at(180.0, y), radius * s, white);
    }
    for (y, w, a) in [(312.0, 86.0, 1.0), (326.0, 120.0, 0.5)] {
        let bar = Rect::from_min_size(at(12.0, y), vec2(w, 7.0) * s);
        paint.rect_filled(bar, 3.0 * s, white.gamma_multiply(a));
    }
    let zone = Rect::from_min_max(at(ZONE[0], ZONE[1]), at(ZONE[2], ZONE[3]));
    let path = [
        zone.left_top(),
        zone.right_top(),
        zone.right_bottom(),
        zone.left_bottom(),
        zone.left_top(),
    ];
    let line = Stroke::new(1.5, ACCENT.gamma_multiply(k));
    paint.extend(egui::Shape::dashed_line(&path, line, 6.0, 5.0));
}

impl eframe::App for Cutter {
    #[cfg(debug_assertions)]
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        ui::scripted_mouse(ctx, raw);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        ui::preview(&ctx);
        ui::remember_window(&ctx, "cut");
        ui::frame_edges(&ctx);
        if !self.leave && ctx.input(|i| i.viewport().close_requested()) {
            if self.saving.is_some() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.cancel_save();
                self.closing = true;
            } else {
                self.flush();
                self.commit();
                if self.lost {
                    self.unwritten = Some(Instant::now());
                }
                self.write();
                if self.lost || self.blur.busy() || self.kept != self.clean {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    self.asking = true;
                }
            }
        }
        self.keys(&ctx);
        self.dropped(&ctx);
        self.poll(&ctx);
        ui::set_busy(self.saving.is_some() || self.unwritten.is_some());
        if self.closing && self.saving.is_none() {
            self.leave = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let p = ui::pal(&ctx);
        let bare = Frame::new().fill(p.bg);
        egui::Panel::top("cut-top")
            .exact_size(48.0)
            .frame(bare)
            .show(ui, |ui| self.top(ui));
        let idle = self.saving.is_none();
        let tall = 10.0 + 40.0 + 8.0 + 12.0 + 32.0 + 14.0;
        egui::Panel::bottom("cut-controls")
            .exact_size(tall + studio_timeline::height(self.studio.as_ref(), self.blurs.len()))
            .frame(bare)
            .show(ui, |ui| {
                let inner = ui.max_rect().shrink2(vec2(20.0, 0.0));
                let inner = inner.with_min_y(inner.top() + 10.0);
                ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                    ui.add_enabled_ui(idle, |ui| self.controls(ui));
                });
            });
        let mut srt = false;
        if let Some(s) = self.studio.as_mut() {
            egui::Panel::right("studio-tabs")
                .exact_size(studio_panel::RAIL)
                .resizable(false)
                .frame(bare)
                .show(ui, |ui| {
                    let inner = ui.max_rect().shrink2(vec2(6.0, 10.0));
                    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                        egui::ScrollArea::vertical()
                            .scroll_bar_visibility(
                                egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                            )
                            .show(ui, |ui| self.panel.tabs(ui));
                    });
                });
            let mut seek = None;
            egui::Panel::right("studio-panel")
                .exact_size(studio_panel::WIDTH)
                .resizable(false)
                .frame(bare)
                .show(ui, |ui| {
                    ui.add_enabled_ui(idle, |ui| {
                        let pick = &mut self.timeline.pick;
                        seek = self.panel.show(ui, s, pick, self.pos, &mut srt);
                    });
                });
            if let Some(to) = seek {
                self.pause();
                self.pos = to;
            }
        }
        if self.panel.tab != Tab::Text {
            self.flush();
        }
        if srt {
            self.save_srt();
        }
        let stage = egui::CentralPanel::default()
            .frame(Frame::new().fill(p.well))
            .show(ui, |ui| {
                self.stage(ui);
                ui.max_rect()
            })
            .inner;
        self.message(&ctx, stage);
        self.question(&ctx);
        self.warning(&ctx);
        if let Some(s) = self.studio.as_mut() {
            self.shelf.show(&ctx, s);
            if std::mem::take(&mut s.sounds.want) {
                self.add_music();
            }
        }
        // A held arrow is one step back, like a drag.
        let nudging = self.chosen && ctx.input(|i| ARROWS.iter().any(|a| i.key_down(a.0)));
        if !nudging && !ctx.input(|i| i.pointer.any_down()) {
            self.commit();
        }
        for id in std::mem::take(&mut self.stretched) {
            self.go_on(&ctx, id);
        }
        if let Some(s) = self.studio.as_mut() {
            self.dirty |= s.sync(&self.edit.keep_ranges());
        }
        let raw = self.blurring();
        if self.drawn.0 != raw || self.drawn.1 != self.blurs {
            self.drawn = (raw, self.blurs.clone());
            self.dirty = true;
        }
        self.request(&ctx);
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.flush();
        self.commit();
        self.write();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subtitles_stick_to_the_guides() {
        assert_eq!(snap(0.49, 0.1, None, 0.02), Some((0.5, 0.5)));
        assert_eq!(snap(0.42, 0.1, None, 0.02), None);
        let (at, line) = snap(0.12, 0.1, Some((0.03, 0.79)), 0.02).unwrap();
        assert!((at - 0.13).abs() < 1e-6 && line == 0.03);
    }

    #[test]
    fn turns_stop_at_level_and_steps() {
        assert_eq!(turn(1.5, false), 0.0);
        assert_eq!(turn(-7.0, false), -7.0);
        assert_eq!(turn(20.0, true), 15.0);
        assert_eq!(turn(359.0, false), 0.0);
        assert_eq!(turn(80.0, false), 30.0);
    }

    #[test]
    fn subtitles_follow_the_cuts() {
        let mut edit = Edit::new(10.0);
        edit.removed.push((2.0, 4.0));
        edit.speed = 2.0;
        let word = |start: f64| Word {
            start,
            end: start + 1.0,
            text: String::new(),
            at: None,
        };
        let out = said_after(&edit, &[word(1.0), word(3.0), word(6.0)]);
        let times: Vec<_> = out.iter().map(|w| (w.start, w.end)).collect();
        assert_eq!(times, [(0.5, 1.0), (2.0, 2.5)]);
    }
}
