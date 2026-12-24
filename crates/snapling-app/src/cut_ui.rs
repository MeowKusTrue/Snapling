//! Mini video editor: cut pieces out of a recording, change the speed, save a copy beside it.
use crate::studio_ui::{Scene, StudioUi};
use crate::ui;
use eframe::egui::{self, Frame, Key, Modifiers};
use egui_phosphor::regular as icon;
use snapling_core::cut::Edit;
use snapling_core::i18n::{t, tf};
use snapling_core::studio::{Look, Seg};
use snapling_core::{history, storage};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

const SPEEDS: [(f64, &str); 4] = [(0.5, "0.5×"), (1.0, "1×"), (1.5, "1.5×"), (2.0, "2×")];
type Saved = Result<(PathBuf, u64), String>;
type Shown = Result<egui::ColorImage, String>;
const FRAME: Duration = Duration::from_micros(16_667);
const DEBOUNCE: Duration = Duration::from_millis(300);
const UNDO_MAX: usize = 100;

struct Ask {
    at: f64,
    width: u32,
    scene: Option<Scene>,
}

#[derive(Clone, PartialEq)]
struct Snap {
    edit: Edit,
    segs: Vec<Seg>,
    look: Look,
}

/// Decodes and composes off the UI thread; every request gets one answer.
fn preview_thread(path: PathBuf, ctx: egui::Context) -> (mpsc::Sender<Ask>, mpsc::Receiver<Shown>) {
    let (ask, asks) = mpsc::channel::<Ask>();
    let (tx, shown) = mpsc::channel();
    std::thread::spawn(move || {
        let mut open: Option<(u32, snapling_win::export::Preview)> = None;
        let mut held: Option<(f64, u32, u32, Vec<u8>)> = None;
        let mut comp = None;
        while let Ok(mut ask) = asks.recv() {
            while let Ok(last) = asks.try_recv() {
                ask = last;
            }
            let mut picture = || -> Shown {
                if open.as_ref().is_none_or(|o| o.0 != ask.width) {
                    (open, held) = (None, None);
                    let preview = snapling_win::export::Preview::open(&path, ask.width)?;
                    open = Some((ask.width, preview));
                }
                if held.as_ref().is_none_or(|h| h.0 != ask.at) {
                    let (_, preview) = open.as_mut().ok_or("no preview")?;
                    let (w, h, px) = preview.frame(ask.at)?;
                    held = Some((ask.at, w, h, px));
                }
                let (_, w, h, px) = held.as_ref().ok_or("no frame")?;
                let composed = ask
                    .scene
                    .as_ref()
                    .and_then(|s| s.compose(&mut comp, ask.at, *w, *h, px));
                Ok(egui::ColorImage::from_rgba_unmultiplied(
                    [*w as usize, *h as usize],
                    composed.as_deref().unwrap_or(px),
                ))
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

pub fn run(file: &Path) {
    let path = file.to_path_buf();
    let probe = std::thread::spawn(move || snapling_win::export::duration(&path))
        .join()
        .unwrap_or_else(|_| Err("panic".into()));
    let seconds = match probe {
        Ok(s) if s > 0.0 => s,
        Ok(_) => return snapling_win::warn_wait(t("Видео пустое.")),
        Err(e) => {
            return snapling_win::warn_wait(&tf("Не удалось открыть видео.\n{e}", &[("e", &e)]));
        }
    };
    let src = file.to_path_buf();
    let opts = eframe::NativeOptions {
        viewport: ui::viewport_saved(
            "cut",
            t("Snapling — Обрезка видео"),
            [900.0, 640.0],
            [640.0, 420.0],
        )
        .with_active(true),
        ..Default::default()
    };
    if let Err(e) = eframe::run_native(
        "Snapling Cut",
        opts,
        Box::new(move |cc| {
            ui::init(cc);
            Ok(Box::new(Cutter::new(&cc.egui_ctx, src, seconds)))
        }),
    ) {
        snapling_win::warn_wait(&e.to_string());
    }
}

struct Cutter {
    src: PathBuf,
    edit: Edit,
    pos: f64,
    asked: f64,
    playing: bool,
    mark: Option<f64>,
    /// Seconds of the `Ctrl+Alt+F12` marks from `<video>.marks`.
    marks: Vec<f64>,
    studio: Option<StudioUi>,
    join: Option<PathBuf>,
    /// The picture is out of date even at the same position.
    dirty: bool,
    busy: bool,
    sent: Instant,
    /// Preview width in pixels, 0 until the image area is known.
    width: u32,
    grow: Option<(u32, Instant)>,
    tex: Option<egui::TextureHandle>,
    ask: mpsc::Sender<Ask>,
    frames: mpsc::Receiver<Shown>,
    undo: Vec<Snap>,
    redo: Vec<Snap>,
    kept: Snap,
    progress: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
    saving: Option<mpsc::Receiver<Saved>>,
    closing: bool,
    done: Option<PathBuf>,
    status: String,
}

impl Cutter {
    fn new(ctx: &egui::Context, src: PathBuf, seconds: f64) -> Self {
        let (ask, frames) = preview_thread(src.clone(), ctx.clone());
        let studio = StudioUi::load(&src, seconds);
        let marks = std::fs::read_to_string(snapling_core::studio::marks_path(&src))
            .map(|s| snapling_core::studio::marks_parse(&s))
            .unwrap_or_default()
            .into_iter()
            .map(|ms| f64::from(ms) / 1000.0)
            .filter(|s| *s <= seconds)
            .collect();
        let edit = Edit::new(seconds);
        let kept = Snap {
            edit: edit.clone(),
            segs: studio.as_ref().map_or_else(Vec::new, |s| s.segs.clone()),
            look: studio.as_ref().map_or_else(Look::default, |s| s.look),
        };
        Self {
            marks,
            src,
            edit,
            pos: 0.0,
            asked: 0.0,
            playing: false,
            mark: None,
            studio,
            join: None,
            dirty: true,
            busy: false,
            sent: Instant::now(),
            width: 0,
            grow: None,
            tex: None,
            ask,
            frames,
            undo: Vec::new(),
            redo: Vec::new(),
            kept,
            progress: Arc::new(AtomicU32::new(0)),
            cancel: Arc::new(AtomicBool::new(false)),
            saving: None,
            closing: false,
            done: None,
            status: String::new(),
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(shown) = self.frames.try_recv() {
            self.busy = false;
            match shown {
                Ok(img) => match &mut self.tex {
                    Some(tex) => tex.set(img, egui::TextureOptions::LINEAR),
                    None => {
                        self.tex = Some(ctx.load_texture("cut", img, egui::TextureOptions::LINEAR));
                    }
                },
                Err(e) if self.tex.is_none() => {
                    self.status = tf("Не удалось открыть видео.\n{e}", &[("e", &e)]);
                }
                Err(_) => {}
            }
        }
        if self.playing {
            let dt = f64::from(ctx.input(|i| i.unstable_dt)).min(0.25);
            (self.pos, self.playing) = self.edit.advance(self.pos, dt);
            ctx.request_repaint_after(FRAME);
        }
        let res = self.saving.as_ref().map(|rx| rx.try_recv());
        match res {
            Some(Ok(Ok((path, bytes)))) => {
                let size = format!("{:.1}", bytes as f64 / 1e6);
                self.status = tf("Готово: {n} МБ", &[("n", &size)]);
                self.done = Some(path);
                self.saving = None;
            }
            Some(Ok(Err(e))) if e == snapling_win::export::CANCELLED => {
                self.status = t("Сохранение отменено").into();
                self.saving = None;
            }
            Some(Ok(Err(e))) => {
                self.status = tf("Не удалось сохранить.\n{e}", &[("e", &e)]);
                self.saving = None;
            }
            Some(Err(mpsc::TryRecvError::Disconnected)) => self.saving = None,
            Some(Err(mpsc::TryRecvError::Empty)) => {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
            None => {}
        }
    }

    /// Asks for the next picture once the previous one arrived, at most 60 a second.
    fn request(&mut self, ctx: &egui::Context) {
        let stale = self.dirty || (self.pos - self.asked).abs() > 1e-3;
        if self.busy || self.width == 0 || !stale {
            return;
        }
        let wait = FRAME.saturating_sub(self.sent.elapsed());
        if !wait.is_zero() {
            ctx.request_repaint_after(wait);
            return;
        }
        let ask = Ask {
            at: self.pos,
            width: self.width,
            scene: self.studio.as_ref().map(StudioUi::scene),
        };
        if self.ask.send(ask).is_ok() {
            self.busy = true;
            self.dirty = false;
            self.asked = self.pos;
            self.sent = Instant::now();
        }
    }

    /// The preview grows with the image area, after it stops changing.
    fn follow(&mut self, ctx: &egui::Context, points: f32) {
        let px = (points * ctx.pixels_per_point()).ceil() as u32;
        let want = px.div_ceil(320).clamp(1, 6) * 320;
        if want <= self.width {
            self.grow = None;
            return;
        }
        let since = match self.grow {
            Some((w, since)) if w == want => since,
            _ => Instant::now(),
        };
        if self.width == 0 || since.elapsed() >= DEBOUNCE {
            (self.width, self.grow, self.dirty) = (want, None, true);
        } else {
            self.grow = Some((want, since));
        }
        ctx.request_repaint_after(DEBOUNCE);
    }

    fn snap(&self) -> Snap {
        Snap {
            edit: self.edit.clone(),
            segs: self
                .studio
                .as_ref()
                .map_or_else(Vec::new, |s| s.segs.clone()),
            look: self.studio.as_ref().map_or_else(Look::default, |s| s.look),
        }
    }

    /// Makes an undo step of what changed since the last one.
    fn commit(&mut self) {
        let now = self.snap();
        if now == self.kept {
            return;
        }
        if now.look != self.kept.look
            && let Some(s) = &self.studio
        {
            s.remember();
        }
        self.undo.push(std::mem::replace(&mut self.kept, now));
        if self.undo.len() > UNDO_MAX {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub fn undo(&mut self) {
        self.commit();
        if let Some(to) = self.undo.pop() {
            self.redo.push(self.kept.clone());
            self.restore(to);
        }
    }

    pub fn redo(&mut self) {
        self.commit();
        if let Some(to) = self.redo.pop() {
            self.undo.push(self.kept.clone());
            self.restore(to);
        }
    }

    fn restore(&mut self, to: Snap) {
        self.edit = to.edit.clone();
        if let Some(s) = &mut self.studio {
            s.restore(to.segs.clone(), to.look);
            s.remember();
        }
        self.kept = to;
        self.mark = None;
        self.dirty = true;
    }

    pub fn toggle_play(&mut self) {
        let ranges = self.edit.keep_ranges();
        if !self.playing
            && let (Some(first), Some(last)) = (ranges.first(), ranges.last())
            && self.pos >= last.1 - 1e-3
        {
            self.pos = first.0;
        }
        self.playing = !self.playing;
    }

    pub fn cancel_save(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    fn keys(&mut self, ctx: &egui::Context) {
        if self.saving.is_some() {
            return;
        }
        let chord = |k: Key, m: Modifiers| {
            ctx.input_mut(|i| {
                let before = i.events.len();
                i.events.retain(|e| {
                    !matches!(e, egui::Event::Key { key, physical_key, pressed: true, modifiers, .. }
                        if (*key == k || *physical_key == Some(k)) && modifiers.matches_logically(m))
                });
                i.events.len() < before
            })
        };
        let hit = |k: Key| chord(k, Modifiers::NONE);
        let dur = self.edit.duration;
        if chord(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT) | chord(Key::Y, Modifiers::COMMAND)
        {
            self.redo();
        }
        if chord(Key::Z, Modifiers::COMMAND) {
            self.undo();
        }
        if hit(Key::Space) {
            self.toggle_play();
        }
        if hit(Key::ArrowLeft) {
            self.pos = (self.pos - 1.0).max(0.0);
        }
        if hit(Key::ArrowRight) {
            self.pos = (self.pos + 1.0).min(dur);
        }
        if hit(Key::Comma)
            && let Some(m) = self.marks.iter().rev().find(|m| **m < self.pos - 0.05)
        {
            self.pos = *m;
        }
        if hit(Key::Period)
            && let Some(m) = self.marks.iter().find(|m| **m > self.pos + 0.05)
        {
            self.pos = *m;
        }
        if hit(Key::I) | hit(Key::OpenBracket) {
            self.edit.in_s = self.pos.min(self.edit.out_s);
        }
        if hit(Key::O) | hit(Key::CloseBracket) {
            self.edit.out_s = self.pos.max(self.edit.in_s);
        }
    }

    fn save(&mut self, ctx: &egui::Context) {
        let stem = self
            .src
            .file_stem()
            .map(|s| s.to_string_lossy().to_string());
        let studio = self
            .studio
            .as_ref()
            .map(|s| (s.track.clone(), s.look, s.segs.clone()));
        let suffix = if studio.is_some() {
            t("студия")
        } else {
            t("обрезано")
        };
        let name = format!("{} ({suffix}).mp4", stem.unwrap_or_default());
        let (join, duration) = (self.join.clone(), self.edit.duration);
        let dst = storage::unique(self.src.with_file_name(name));
        let (src, ranges, speed) = (self.src.clone(), self.edit.keep_ranges(), self.edit.speed);
        let marks = self.edit.map_marks(&self.marks);
        let (tx, rx) = mpsc::channel();
        let (progress, ctx) = (self.progress.clone(), ctx.clone());
        progress.store(0, Ordering::Relaxed);
        self.cancel.store(false, Ordering::Relaxed);
        let cancel = self.cancel.clone();
        std::thread::spawn(move || {
            let report = |f: f32| {
                progress.store((f * 1000.0) as u32, Ordering::Relaxed);
                ctx.request_repaint();
                !cancel.load(Ordering::Relaxed)
            };
            let done = match &studio {
                Some((track, look, segs)) => snapling_win::studio_render::render(
                    &snapling_win::studio_render::Job {
                        src: &src,
                        join: join.as_deref(),
                        track,
                        look,
                        segs,
                        duration,
                        ranges: &ranges,
                        speed,
                    },
                    &dst,
                    report,
                ),
                None => {
                    snapling_win::export::cut(&src, &dst, &ranges, speed, join.as_deref(), report)
                }
            };
            if let Ok((out, _)) = &done {
                if !marks.is_empty() {
                    let ms: Vec<u32> = marks.iter().map(|s| (s * 1000.0) as u32).collect();
                    let _ = std::fs::write(
                        snapling_core::studio::marks_path(out),
                        snapling_core::studio::marks_to_text(&ms),
                    );
                }
                add_to_gallery(out);
            }
            let _ = tx.send(done);
            ctx.request_repaint();
        });
        self.saving = Some(rx);
        self.done = None;
        self.playing = false;
        self.status = t("Сохраняю…").into();
    }

    fn timeline(&mut self, ui: &mut egui::Ui) {
        let p = ui::pal(ui.ctx());
        ui.spacing_mut().slider_width = ui.available_width() - 24.0;
        let end = self.edit.duration;
        if ui
            .add(egui::Slider::new(&mut self.pos, 0.0..=end).show_value(false))
            .changed()
        {
            self.playing = false;
        }
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 8.0), egui::Sense::hover());
        let x = |s: f64| rect.left() + rect.width() * (s / end) as f32;
        ui.painter().rect_filled(rect, 4.0, p.line);
        for (a, b) in self.edit.keep_ranges() {
            let part = egui::Rect::from_x_y_ranges(x(a)..=x(b), rect.y_range());
            ui.painter().rect_filled(part, 4.0, ui::ACCENT);
        }
        for m in &self.marks {
            let tick = egui::Rect::from_x_y_ranges(
                x(*m) - 1.0..=x(*m) + 1.0,
                rect.expand2(egui::vec2(0.0, 3.0)).y_range(),
            );
            ui.painter().rect_filled(tick, 1.0, p.warn);
        }
        if let Some(m) = self.mark {
            let line = egui::Rect::from_x_y_ranges(
                x(m) - 1.0..=x(m) + 1.0,
                rect.expand2(egui::vec2(0.0, 3.0)).y_range(),
            );
            ui.painter().rect_filled(line, 1.0, p.text);
        }
        if let Some(s) = self.studio.as_mut() {
            ui.add_space(4.0);
            self.dirty |= s.blocks(ui, self.pos);
        }
        ui.horizontal(|ui| {
            let now = format!("{} / {}", clock(self.pos), clock(end));
            ui.label(
                egui::RichText::new(now)
                    .font(ui::mono(ui::TEXT_S))
                    .color(p.soft),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let out = clock(self.edit.output_seconds());
                ui.label(egui::RichText::new(tf("Итог: {t}", &[("t", &out)])).color(p.muted));
            });
        });
    }

    fn controls(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let p = ui::pal(&ctx);
        self.timeline(ui);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let glyph = if self.playing {
                icon::PAUSE
            } else {
                icon::PLAY
            };
            if ui::ghost_icon(ui, glyph, 32.0, t("Пробел")).clicked() {
                self.toggle_play();
            }
            if ui::tone(ui, t("Начало ["), None, ui::BTN_S).clicked() {
                self.edit.in_s = self.pos.min(self.edit.out_s);
            }
            if ui::tone(ui, t("Конец ]"), None, ui::BTN_S).clicked() {
                self.edit.out_s = self.pos.max(self.edit.in_s);
            }
            if ui::tone(ui, t("Вырезать кусок"), None, ui::BTN_S).clicked() {
                match self.mark.take() {
                    None => {
                        let at = clock(self.pos);
                        self.status = tf(
                            "Начало куска: {t}. Перейдите к концу и нажмите снова.",
                            &[("t", &at)],
                        );
                        self.mark = Some(self.pos);
                    }
                    Some(a) => {
                        let (a, b) = (a.min(self.pos), a.max(self.pos));
                        if b - a > 0.05 {
                            self.edit.removed.push((a, b));
                        }
                        self.status.clear();
                    }
                }
            }
            if ui::ghost_icon(
                ui,
                icon::ARROW_COUNTER_CLOCKWISE,
                32.0,
                t("Вернуть последний кусок"),
            )
            .clicked()
                && self.mark.take().is_none()
            {
                self.edit.removed.pop();
            }
            let shown = SPEEDS
                .iter()
                .find(|s| s.0 == self.edit.speed)
                .map_or("1×", |s| s.1);
            egui::ComboBox::from_id_salt("speed")
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    for (v, label) in SPEEDS {
                        ui.selectable_value(&mut self.edit.speed, v, label);
                    }
                })
                .response
                .on_hover_text(t("Звук сохраняется только при скорости 1×"));
            if ui::tone(ui, t("Склеить"), None, ui::BTN_S).clicked()
                && let Some(file) = snapling_win::pick_mp4()
            {
                self.join = Some(PathBuf::from(file));
            }
            if let Some(name) = self.join.as_ref().and_then(|j| j.file_name()) {
                ui.label(egui::RichText::new(name.to_string_lossy()).color(p.muted));
                if ui::ghost_icon(ui, icon::X, 32.0, t("Убрать склейку")).clicked() {
                    self.join = None;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let ready = !self.edit.keep_ranges().is_empty();
                ui.add_enabled_ui(ready, |ui| {
                    if ui::primary(ui, t("Сохранить"), None, ui::BTN_S).clicked() {
                        self.save(&ctx);
                    }
                });
                if let Some(path) = &self.done
                    && ui::tone(ui, t("Показать"), None, ui::BTN_S).clicked()
                {
                    use std::os::windows::process::CommandExt;
                    let arg = format!("/select,\"{}\"", path.display());
                    let _ = std::process::Command::new("explorer").raw_arg(arg).spawn();
                }
            });
        });
        if self.saving.is_some() {
            let part = self.progress.load(Ordering::Relaxed) as f32 / 1000.0;
            ui.add_space(6.0);
            ui.add(
                egui::ProgressBar::new(part)
                    .desired_height(6.0)
                    .fill(ui::ACCENT),
            );
        } else if !self.status.is_empty() {
            ui.add_space(6.0);
            ui.label(egui::RichText::new(&self.status).color(p.muted));
        }
    }
}

fn clock(s: f64) -> String {
    let d = (s * 10.0).round() as u64;
    format!("{}:{:02}.{}", d / 600, d / 10 % 60, d % 10)
}

impl eframe::App for Cutter {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        ui::preview(&ctx);
        ui::remember_window(&ctx, "cut");
        if self.saving.is_some() && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.cancel_save();
            self.closing = true;
        }
        if self.saving.is_none() && ctx.input(|i| i.key_pressed(Key::Escape)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        self.keys(&ctx);
        self.poll(&ctx);
        if self.closing && self.saving.is_none() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ui::title_bar(ui, t("Обрезка видео"));
        let p = ui::pal(&ctx);
        egui::Panel::bottom("cut-controls")
            .show_separator_line(false)
            .frame(Frame::new().fill(p.bg).inner_margin(16))
            .show(ui, |ui| {
                ui.add_enabled_ui(self.saving.is_none(), |ui| self.controls(ui));
            });
        if let Some(s) = self.studio.as_mut() {
            let (pos, idle, mut redraw) = (self.pos, self.saving.is_none(), false);
            egui::Panel::right("studio-panel")
                .exact_size(250.0)
                .frame(Frame::new().fill(p.bg).inner_margin(12))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.add_enabled_ui(idle, |ui| redraw = s.panel(ui, pos));
                    });
                });
            self.dirty |= redraw;
        }
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.well))
            .show(ui, |ui| {
                self.follow(&ctx, ui.available_width());
                if let Some(tex) = &self.tex {
                    ui.centered_and_justified(|ui| ui.add(egui::Image::new(tex).shrink_to_fit()));
                }
            });
        if !ctx.input(|i| i.pointer.any_down()) {
            self.commit();
        }
        self.request(&ctx);
    }
}
