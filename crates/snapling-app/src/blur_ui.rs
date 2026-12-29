//! «Размыть область» in the cut window: drawing an area on the raw frame, moving it by hand, and
//! the threads that follow what is under it.
use crate::ui::{self, ACCENT};
use eframe::egui::{
    self, Align2, Color32, CursorIcon, Id, Pos2, Rect, Response, RichText, Stroke, pos2, vec2,
};
use snapling_core::i18n::{t, tf};
use snapling_core::track::{self, Area, Frac, Gray, Key, Tracker};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};

/// Frames read at once when going back: a reader only goes forward.
const CHUNK: usize = 60;
const BATCH: usize = 10;
const REACH: f32 = 10.0;

/// A box drawn or moved on the frame and let go; `id` is `None` for a new area.
pub struct Change {
    pub id: Option<u32>,
    pub rect: Frac,
}

struct Grip {
    id: Option<u32>,
    /// Which sides follow the pointer: -1, 0, 1; both zero moves or draws.
    side: (i8, i8),
    from: Pos2,
    was: Rect,
    now: Rect,
}

enum Msg {
    Keys(Vec<Key>, f32),
    Over(Result<(), String>),
}

struct Job {
    id: u32,
    /// Seconds it goes over.
    span: (f64, f64),
    /// The lost key that marks what is not reached yet.
    ahead: Key,
    done: f32,
    rx: Receiver<Msg>,
    stop: Arc<AtomicBool>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub struct BlurUi {
    pub drawing: bool,
    pub oval: bool,
    pub cubes: bool,
    /// The area whose «go on» was pressed.
    pub more: Option<u32>,
    grip: Option<Grip>,
    jobs: Vec<Job>,
}

fn screen(pic: Rect, r: Frac) -> Rect {
    let at = pic.min + vec2(r[0], r[1]) * pic.size();
    Rect::from_min_size(at, vec2(r[2], r[3]) * pic.size())
}

fn share(pic: Rect, r: Rect) -> Frac {
    let at = (r.min - pic.min) / pic.size();
    let size = r.size() / pic.size();
    [at.x, at.y, size.x, size.y]
}

fn handles(r: Rect) -> impl Iterator<Item = (Pos2, (i8, i8))> {
    [-1i8, 0, 1]
        .into_iter()
        .flat_map(|x| [-1i8, 0, 1].map(|y| (x, y)))
        .filter(|s| *s != (0, 0))
        .map(move |(x, y)| {
            let at = r.center() + vec2(f32::from(x), f32::from(y)) * r.size() / 2.0;
            (at, (x, y))
        })
}

fn outline(paint: &egui::Painter, r: Rect, oval: bool, lost: bool, color: Color32) {
    let mut points: Vec<Pos2> = if oval {
        (0..64)
            .map(|i| {
                let a = i as f32 / 64.0 * std::f32::consts::TAU;
                r.center() + vec2(a.cos(), a.sin()) * r.size() / 2.0
            })
            .collect()
    } else {
        vec![
            r.left_top(),
            r.right_top(),
            r.right_bottom(),
            r.left_bottom(),
        ]
    };
    points.push(points[0]);
    let line = Stroke::new(2.0, color);
    if lost {
        paint.extend(egui::Shape::dashed_line(&points, line, 8.0, 6.0));
    } else {
        paint.add(egui::Shape::line(points, line));
    }
}

impl BlurUi {
    pub fn busy(&self) -> bool {
        !self.jobs.is_empty()
    }

    fn progress(&self, id: u32) -> Option<f32> {
        let mine = self.jobs.iter().filter(|j| j.id == id);
        mine.map(|j| j.done).reduce(f32::min)
    }

    /// Stops all searches; what they did not reach stays marked as lost.
    pub fn stop(&mut self) {
        self.jobs.clear();
        self.grip = None;
    }

    /// Takes the box set by hand at `at` and searches from there, forward and back.
    pub fn follow(
        &mut self,
        src: &Path,
        area: &mut Area,
        (at, rect): (f64, Frac),
        fps: f64,
        ctx: &egui::Context,
    ) {
        let (to, back) = area.fix(at, rect);
        self.jobs
            .retain(|j| j.id != area.id || j.span.0 >= to || j.span.1 <= back);
        for until in [to, back] {
            self.start(src, area, (at, until), rect, fps, ctx);
        }
    }

    /// Searches what was never gone over.
    pub fn resume(&mut self, src: &Path, area: &mut Area, fps: f64, ctx: &egui::Context) {
        if self.progress(area.id).is_some() {
            return;
        }
        for (from, until) in area.gaps() {
            if let Some(rect) = area.reopen(from, until) {
                self.start(src, area, (from, until), rect, fps, ctx);
            }
        }
    }

    fn start(
        &mut self,
        src: &Path,
        area: &mut Area,
        (at, until): (f64, f64),
        rect: Frac,
        fps: f64,
        ctx: &egui::Context,
    ) {
        let dt = 1.0 / fps.clamp(1.0, 30.0);
        if (until - at).abs() < dt {
            return;
        }
        // Just short of the end, so a box set by hand there is not written over.
        let short = until - 0.001 * (until - at).signum();
        let ahead = Key::new(short, track::grown(rect, track::lost_margin(10.0)), true);
        area.put(ahead);
        let (tx, rx) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (src, halt, ctx) = (PathBuf::from(src), stop.clone(), ctx.clone());
        std::thread::spawn(move || {
            let done = search(&src, (at, until), rect, dt, &halt, &tx, &ctx);
            let _ = tx.send(Msg::Over(done));
            ctx.request_repaint();
        });
        self.jobs.push(Job {
            id: area.id,
            span: (at.min(until), at.max(until)),
            ahead,
            done: 0.0,
            rx,
            stop,
        });
    }

    /// Puts what was found into both lists. `Some` when a search ended.
    pub fn poll(&mut self, now: &mut [Area], kept: &mut [Area]) -> Option<Result<(), String>> {
        let mut ended = None;
        self.jobs.retain_mut(|job| {
            if !now.iter().any(|a| a.id == job.id) {
                return false;
            }
            loop {
                let msg = match job.rx.try_recv() {
                    Ok(m) => m,
                    Err(TryRecvError::Empty) => return true,
                    Err(TryRecvError::Disconnected) => {
                        Msg::Over(Err(t("Внутренняя ошибка, попробуйте ещё раз").into()))
                    }
                };
                let all = now.iter_mut().chain(kept.iter_mut());
                for area in all.filter(|a| a.id == job.id) {
                    match &msg {
                        Msg::Keys(keys, _) => keys.iter().for_each(|k| area.put(*k)),
                        Msg::Over(Ok(())) => area.keys.retain(|k| *k != job.ahead),
                        Msg::Over(Err(_)) => {}
                    }
                }
                match msg {
                    Msg::Keys(_, done) => job.done = done,
                    Msg::Over(res) => {
                        ended = Some(res);
                        return false;
                    }
                }
            }
        });
        ended
    }

    /// The selected area on the raw frame shown in `pic`, and the drawing of a new one. `r` is the
    /// whole stage.
    pub fn stage(
        &mut self,
        ui: &egui::Ui,
        r: &Response,
        pic: Rect,
        area: Option<&mut Area>,
        pos: f64,
    ) -> (Option<Change>, bool) {
        let ctx = ui.ctx().clone();
        let p = ui::pal(&ctx);
        let shown = area.as_ref().filter(|_| !self.drawing);
        let shown = shown.and_then(|a| {
            let (rect, lost) = a.at(pos)?;
            Some((a.id, a.oval, screen(pic, rect), lost))
        });
        let (mouse, pressed, down) = ctx.input(|i| {
            let p = &i.pointer;
            (p.interact_pos(), p.primary_pressed(), p.primary_down())
        });
        let under = |m: Pos2| -> Option<(i8, i8)> {
            let (_, _, rect, _) = shown?;
            let near = handles(rect).find(|h| h.0.distance(m) <= REACH);
            near.map(|h| h.1)
                .or_else(|| rect.contains(m).then_some((0, 0)))
        };
        let mut outside = false;
        if pressed
            && r.is_pointer_button_down_on()
            && let Some(m) = mouse
        {
            match (under(m), shown) {
                (Some(side), Some((id, _, was, _))) => {
                    self.grip = Some(Grip {
                        id: Some(id),
                        side,
                        from: m,
                        was,
                        now: was,
                    });
                }
                _ if self.drawing => {
                    let was = Rect::from_min_max(m, m);
                    self.grip = Some(Grip {
                        id: None,
                        side: (0, 0),
                        from: m,
                        was,
                        now: was,
                    });
                }
                _ => outside = true,
            }
        }
        if let (Some(g), Some(m)) = (&mut self.grip, mouse) {
            let by = m - g.from;
            g.now = if g.id.is_none() {
                Rect::from_two_pos(g.from, m).intersect(pic)
            } else if g.side == (0, 0) {
                g.was.translate(by)
            } else {
                let mut now = g.was;
                match g.side.0 {
                    -1 => now.min.x = (now.min.x + by.x).min(now.max.x - 8.0),
                    1 => now.max.x = (now.max.x + by.x).max(now.min.x + 8.0),
                    _ => {}
                }
                match g.side.1 {
                    -1 => now.min.y = (now.min.y + by.y).min(now.max.y - 8.0),
                    1 => now.max.y = (now.max.y + by.y).max(now.min.y + 8.0),
                    _ => {}
                }
                now
            };
        }
        let mut change = None;
        if !down
            && let Some(g) = self.grip.take()
            && g.now.width() >= 8.0
            && g.now.height() >= 8.0
            && (g.id.is_none() || g.now != g.was)
        {
            change = Some(Change {
                id: g.id,
                rect: share(pic, g.now),
            });
        }
        let paint = ui.painter().with_clip_rect(r.rect);
        if let Some(g) = &self.grip {
            let oval = shown.map_or(self.oval, |s| s.1);
            outline(&paint, g.now, oval, false, ACCENT);
        } else if let Some((_, oval, rect, lost)) = shown {
            let color = if lost { p.warn } else { ACCENT };
            outline(&paint, rect, oval, lost, color);
            for (at, _) in handles(rect) {
                paint.circle(at, 5.0, Color32::WHITE, Stroke::new(1.5, color));
            }
        }
        if let Some(side) = self
            .grip
            .as_ref()
            .map(|g| g.side)
            .or_else(|| mouse.filter(|_| r.hovered()).and_then(under))
        {
            ctx.set_cursor_icon(match side {
                (0, 0) => CursorIcon::Move,
                (0, _) => CursorIcon::ResizeVertical,
                (_, 0) => CursorIcon::ResizeHorizontal,
                (x, y) if x == y => CursorIcon::ResizeNwSe,
                _ => CursorIcon::ResizeNeSw,
            });
        } else if self.drawing && r.hovered() {
            ctx.set_cursor_icon(CursorIcon::Crosshair);
        }
        self.bar(&ctx, r.rect, area, pos);
        (change, outside)
    }

    /// Shape, kind and what is going on, at the top of the stage.
    fn bar(&mut self, ctx: &egui::Context, room: Rect, area: Option<&mut Area>, pos: f64) {
        let p = ui::pal(ctx);
        if let Some(a) = area.as_deref().filter(|_| !self.drawing) {
            (self.oval, self.cubes) = (a.oval, a.cubes);
        }
        let state = match area.as_deref().filter(|_| !self.drawing) {
            None => Some(t("Обведи область на кадре").to_string()),
            Some(a) => {
                if let Some(done) = self.progress(a.id) {
                    let n = (done * 100.0) as u32;
                    Some(tf("Веду область… {n} %", &[("n", &n)]))
                } else if a.at(pos).is_some_and(|k| k.1) {
                    Some(t("Потерял предмет, передвинь область").to_string())
                } else {
                    None
                }
            }
        };
        let unfinished = area
            .as_deref()
            .filter(|a| !self.drawing && self.progress(a.id).is_none() && !a.gaps().is_empty())
            .map(|a| a.id);
        egui::Area::new(Id::new("blur-bar"))
            .order(egui::Order::Middle)
            .pivot(Align2::CENTER_TOP)
            .fixed_pos(pos2(room.center().x, room.top() + 8.0))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(p.card)
                    .stroke(Stroke::new(1.0, p.line))
                    .corner_radius(12)
                    .inner_margin(6)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let shapes = [t("Овал"), t("Прямоугольник")];
                            let now = usize::from(!self.oval);
                            if let Some(i) = ui::segmented(ui, &shapes, now, ui::BTN_S) {
                                self.oval = i == 0;
                            }
                            let kinds = [t("Мягкое"), t("Кубики")];
                            let now = usize::from(self.cubes);
                            if let Some(i) = ui::segmented(ui, &kinds, now, ui::BTN_S) {
                                self.cubes = i == 1;
                            }
                            if let Some(text) = state {
                                ui.label(RichText::new(text).color(p.muted));
                            }
                            if let Some(id) = unfinished
                                && ui::tone(ui, t("Вести дальше"), None, ui::BTN_S).clicked()
                            {
                                self.more = Some(id);
                            }
                        });
                    });
            });
        if let Some(a) = area.filter(|_| !self.drawing) {
            (a.oval, a.cubes) = (self.oval, self.cubes);
        }
    }
}

/// Reads `src` from `from` towards `until`, either way, and sends where the box went.
fn search(
    src: &Path,
    (from, until): (f64, f64),
    rect: Frac,
    dt: f64,
    stop: &AtomicBool,
    tx: &Sender<Msg>,
    ctx: &egui::Context,
) -> Result<(), String> {
    let mut video = snapling_win::export::Preview::open(src, 720)?;
    let mut gray = move |at: f64| video.frame(at).map(|(w, h, px)| Gray::from_rgba(w, h, &px));
    let mut tracker = Tracker::new(&gray(from)?, rect);
    let way = (until - from).signum();
    let steps = (((until - from).abs() / dt - 0.5).max(0.0)) as usize;
    let time = |i: usize| (from + way * dt * i as f64).max(0.0);
    let mut batch = Vec::new();
    let mut held = Vec::new();
    for first in (1..=steps).step_by(CHUNK) {
        let last = (first + CHUNK - 1).min(steps);
        if way < 0.0 {
            for i in (first..=last).rev() {
                if stop.load(Ordering::Relaxed) {
                    return Ok(());
                }
                held.push(gray(time(i))?);
            }
        }
        for i in first..=last {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            let frame = match held.pop() {
                Some(f) => f,
                None => gray(time(i))?,
            };
            let (r, lost) = tracker.step(&frame, dt);
            batch.push(Key::new(time(i), r, lost));
            if batch.len() == BATCH || i == steps {
                let done = i as f32 / steps as f32;
                if tx
                    .send(Msg::Keys(std::mem::take(&mut batch), done))
                    .is_err()
                {
                    return Ok(());
                }
                ctx.request_repaint();
            }
        }
    }
    Ok(())
}
