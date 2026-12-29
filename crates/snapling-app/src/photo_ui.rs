//! Translation right on a picture: a paragraph under the cursor is marked and its translation
//! shows over it, or all of them lie on the picture at once. Lives in the gallery's big view and
//! in a window of its own (`snapling --translate-photo <raw>`).

use crate::ui;
use eframe::egui::{self, Color32, Key, Pos2, Rect, RichText, Sense, Stroke, pos2, vec2};
use snapling_core::annotate::{self, Element};
use snapling_core::history::{self, Entry};
use snapling_core::i18n::{t, tf};
use snapling_scene::live::{Act, Found, Lang};
use snapling_scene::session::Lookup;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

type Bgra = (Vec<u8>, u32, u32);

struct Block {
    /// The original text in the picture's pixels.
    at: [u32; 4],
    patch: Element,
    text: String,
    same: bool,
}

enum State {
    Going,
    Done,
    /// Already in the wanted language.
    Own(Lang),
    Nothing,
    Missing(String, u32),
    Fetching(Option<f32>, String),
    /// `true`: the download failed, not the reading.
    Failed(String, bool),
}

enum Said {
    Opened(Arc<Bgra>),
    Found(Found),
    Over,
}

pub struct Photo {
    shot: Option<Arc<Bgra>>,
    got: Receiver<Said>,
    stop: Arc<AtomicBool>,
    state: State,
    way: Option<(Lang, Lang)>,
    target: &'static str,
    force: bool,
    blocks: Vec<Block>,
    all: bool,
    /// The picture with every translation on it.
    laid: Option<egui::TextureHandle>,
    pinned: Option<usize>,
    copied: bool,
    copy: fn(&str) -> Result<(), String>,
    error: String,
}

impl Drop for Photo {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn run_read(
    ctx: &egui::Context,
    stop: &Arc<AtomicBool>,
    load: impl FnOnce() -> Result<Arc<Bgra>, String> + Send + 'static,
    look: impl FnOnce(&Bgra) -> Lookup + Send + 'static,
) -> Receiver<Said> {
    let (tx, rx) = channel();
    let (ctx, stop) = (ctx.clone(), stop.clone());
    std::thread::spawn(move || {
        let say = |said| {
            let _ = tx.send(said);
            ctx.request_repaint();
        };
        match load() {
            Ok(shot) => {
                say(Said::Opened(shot.clone()));
                let stopped = || stop.load(Ordering::Relaxed);
                crate::live::read(&look(&shot), &|f| say(Said::Found(f)), &stopped);
            }
            Err(text) => say(Said::Found(Found::Failed { text, fetch: false })),
        }
        say(Said::Over);
    });
    rx
}

fn look_of(shot: &Bgra, target: &'static str, force: bool, act: Act) -> Lookup {
    Lookup {
        seq: 0,
        width: shot.1,
        height: shot.2,
        bgra: shot.0.clone(),
        translate: true,
        target,
        force,
        act,
    }
}

impl Photo {
    pub fn new(
        ctx: &egui::Context,
        load: impl FnOnce() -> Result<Bgra, String> + Send + 'static,
    ) -> Self {
        let hooks = crate::text_hooks();
        let target = snapling_translate::lang_code(&hooks.target);
        let stop = Arc::new(AtomicBool::new(false));
        let got = run_read(
            ctx,
            &stop,
            || load().map(Arc::new),
            move |shot| look_of(shot, target, false, Act::Read),
        );
        Self {
            shot: None,
            got,
            stop,
            state: State::Going,
            way: None,
            target,
            force: false,
            blocks: Vec::new(),
            all: false,
            laid: None,
            pinned: None,
            copied: false,
            copy: hooks.copy_text,
            error: String::new(),
        }
    }

    fn again(&mut self, ctx: &egui::Context, act: Act) {
        let Some(shot) = self.shot.clone() else {
            return;
        };
        self.stop.store(true, Ordering::Relaxed);
        self.stop = Arc::new(AtomicBool::new(false));
        let (target, force) = (self.target, self.force);
        self.got = run_read(
            ctx,
            &self.stop,
            move || Ok(shot),
            move |shot| look_of(shot, target, force, act),
        );
        self.state = State::Going;
        self.blocks.clear();
        self.laid = None;
        self.pinned = None;
        self.copied = false;
    }

    /// `true`: the translation has just been finished.
    pub fn poll(&mut self) -> bool {
        let mut done = false;
        loop {
            let said = match self.got.try_recv() {
                Ok(said) => said,
                Err(TryRecvError::Empty) => break,
                // The reader is gone without a last word.
                Err(TryRecvError::Disconnected) => {
                    if matches!(self.state, State::Going | State::Fetching(..)) {
                        let text = t("Перевод прервался").to_string();
                        self.state = State::Failed(text, false);
                    }
                    break;
                }
            };
            let found = match said {
                Said::Opened(shot) => {
                    self.shot = Some(shot);
                    continue;
                }
                Said::Over => {
                    if matches!(self.state, State::Going) {
                        self.state = State::Done;
                        done = true;
                    }
                    continue;
                }
                Said::Found(found) => found,
            };
            match found {
                Found::Qr(_) => {}
                Found::Began { from, to, .. } => {
                    self.way = Some((from, to));
                    self.state = State::Going;
                }
                Found::Block {
                    at,
                    patch,
                    text,
                    same,
                } => {
                    self.blocks.push(Block {
                        at,
                        patch,
                        text,
                        same,
                    });
                    self.laid = None;
                }
                Found::Own { to } => self.state = State::Own(to),
                Found::Nothing => self.state = State::Nothing,
                Found::Missing { what, mb } => self.state = State::Missing(what, mb),
                Found::Fetching { ratio, text } => self.state = State::Fetching(ratio, text),
                Found::Failed { text, fetch } => self.state = State::Failed(text, fetch),
            }
        }
        done
    }

    fn texts(&self) -> String {
        let all: Vec<&str> = self.blocks.iter().map(|b| b.text.as_str()).collect();
        all.join("\n")
    }

    fn copy(&mut self, text: &str) {
        match (self.copy)(text) {
            Ok(()) => (self.copied, self.error) = (true, String::new()),
            Err(e) => self.error = e,
        }
    }

    /// Lets go of a pinned translation; `false`: there was none.
    pub fn unpin(&mut self) -> bool {
        self.pinned.take().is_some()
    }

    /// The line of controls.
    pub fn bar(&mut self, ui: &mut egui::Ui) {
        let p = ui::pal(ui.ctx());
        let ctx = ui.ctx().clone();
        let note = |ui: &mut egui::Ui, text: &str, color: Color32| {
            ui.label(RichText::new(text).size(ui::TEXT_S).color(color));
        };
        let line = egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true);
        ui.spacing_mut().interact_size.y = 32.0;
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 38.0), line, |ui| {
            let modes = [t("При наведении"), t("Всё сразу")];
            if let Some(i) = ui::segmented(ui, &modes, usize::from(self.all), 32.0) {
                self.all = i == 1;
                self.pinned = None;
            }
            self.languages(ui);
            match &self.state {
                State::Going => {
                    ui.spinner();
                    note(ui, t("Распознаю и перевожу…"), p.muted);
                }
                State::Done => {
                    if ui::tone(ui, t("Скопировать весь перевод"), None, 32.0).clicked()
                    {
                        self.copy(&self.texts());
                    }
                    if self.copied {
                        note(ui, t("Скопировано"), p.ok);
                    }
                }
                State::Own(to) => {
                    note(ui, t("Текст уже на нужном языке"), p.muted);
                    let name = tf("Перевести на {n}", &[("n", &to.name)]);
                    if ui::tone(ui, &name, None, 32.0).clicked() {
                        (self.target, self.force) = (to.code, true);
                        self.again(&ctx, Act::Read);
                    }
                }
                State::Nothing => note(ui, t("Текста на снимке нет"), p.muted),
                State::Missing(what, mb) => {
                    note(ui, what, p.muted);
                    let name = tf("Скачать, {n} МБ", &[("n", mb)]);
                    if ui::primary(ui, &name, None, 32.0).clicked() {
                        self.again(&ctx, Act::Fetch);
                    }
                }
                State::Fetching(ratio, text) => {
                    ui.add(
                        egui::ProgressBar::new(ratio.unwrap_or(0.0))
                            .desired_width(120.0)
                            .desired_height(6.0),
                    );
                    note(ui, text, p.muted);
                    if ui::ghost_text(ui, t("Отмена"), 32.0).clicked() {
                        crate::live::stop_fetch();
                    }
                }
                State::Failed(text, fetch) => {
                    note(ui, text, p.warn);
                    let act = if *fetch { Act::Fetch } else { Act::Read };
                    if self.shot.is_some() && ui::tone(ui, t("Повторить"), None, 32.0).clicked()
                    {
                        self.again(&ctx, act);
                    }
                }
            }
            if !self.error.is_empty() {
                note(ui, &self.error, p.warn);
            }
        });
    }

    fn languages(&mut self, ui: &mut egui::Ui) {
        let from = self.way.map_or("", |w| w.0.code);
        let shown = match self.way {
            Some((from, to)) => format!("{} → {}", from.name, to.name),
            None => snapling_translate::lang_name(self.target).to_string(),
        };
        let mut picked = None;
        egui::ComboBox::from_id_salt("photo-target")
            .selected_text(shown)
            .width(170.0)
            .show_ui(ui, |ui| {
                for row in crate::live::langs(from) {
                    let name = match row.mb {
                        0 => row.lang.name.to_string(),
                        mb => tf("{a}, {n} МБ", &[("a", &row.lang.name), ("n", &mb)]),
                    };
                    let on = row.lang.code == self.target;
                    if ui.selectable_label(on, name).clicked() {
                        picked = Some(row.lang.code);
                    }
                }
            });
        if let Some(code) = picked {
            (self.target, self.force) = (code, true);
            self.way = None;
            self.again(&ui.ctx().clone(), Act::Read);
        }
    }

    fn lay(&mut self, ctx: &egui::Context) {
        let Some(shot) = self.shot.as_ref().filter(|_| self.laid.is_none()) else {
            return;
        };
        let elements = self.blocks.iter().filter(|b| !b.same);
        let doc = annotate::Doc {
            elements: elements.map(|b| b.patch.clone()).collect(),
            ..Default::default()
        };
        let Some(base) = annotate::pixmap_from_bgra(&shot.0, shot.1, shot.2) else {
            return;
        };
        let (mut px, w, h) = annotate::export(&base, &doc);
        for c in px.as_chunks_mut::<4>().0 {
            c.swap(0, 2);
        }
        let image = crate::editor::texture_image(ctx, &px, w as usize, h as usize);
        self.laid = Some(ctx.load_texture("photo-laid", image, egui::TextureOptions::LINEAR));
    }

    /// Over the picture shown in `rect`; `r`: the response of the area around it.
    pub fn over(&mut self, ui: &mut egui::Ui, rect: Rect, r: &egui::Response) {
        let Some((w, h)) = self.shot.as_ref().map(|s| (s.1 as f32, s.2 as f32)) else {
            return;
        };
        if self.all {
            // Laying takes a while on a big picture: once, when there is all of it.
            if !matches!(self.state, State::Going) {
                self.lay(ui.ctx());
            }
            if let Some(tex) = &self.laid {
                let uv = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
                ui.painter().image(tex.id(), rect, uv, Color32::WHITE);
            }
            return;
        }
        let k = vec2(rect.width() / w, rect.height() / h);
        let place = |at: [u32; 4]| {
            let [x, y, w, h] = at.map(|v| v as f32);
            let min = rect.min + vec2(x * k.x, y * k.y);
            Rect::from_min_size(min, vec2(w * k.x, h * k.y)).expand(3.0)
        };
        let under = ui.ctx().pointer_hover_pos().filter(|_| r.hovered());
        let hot = under.and_then(|p| {
            self.blocks
                .iter()
                .position(|b| !b.same && place(b.at).contains(p))
        });
        if hot.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if r.clicked() {
            self.pinned = hot.filter(|h| self.pinned != Some(*h));
            self.copied = false;
        }
        let shown = self.pinned.or(hot);
        for (i, b) in self.blocks.iter().enumerate().filter(|(_, b)| !b.same) {
            let (on, at) = (shown == Some(i), place(b.at));
            let fill = ui::ACCENT.gamma_multiply(if on { 0.22 } else { 0.07 });
            ui.painter().rect_filled(at, 4.0, fill);
            if on {
                let line = Stroke::new(1.5, ui::ACCENT);
                ui.painter()
                    .rect_stroke(at, 4.0, line, egui::StrokeKind::Outside);
            }
        }
        if let Some(i) = shown {
            self.bubble(ui, i, place(self.blocks[i].at));
        }
    }

    /// The translation above its text, or under it when there is no room above.
    fn bubble(&mut self, ui: &mut egui::Ui, i: usize, at: Rect) {
        let p = ui::pal(ui.ctx());
        let screen = ui.ctx().content_rect().shrink(8.0);
        let text = self.blocks[i].text.clone();
        let pinned = self.pinned == Some(i);
        let width = (screen.width() - 28.0).min(440.0);
        let tall = {
            let g = ui.painter().layout(
                text.clone(),
                egui::FontId::proportional(ui::TEXT_M),
                p.text,
                width,
            );
            g.size().y + 24.0 + if pinned { 40.0 } else { 0.0 }
        };
        let above = at.top() - screen.top() >= tall + 6.0;
        let (pivot, y) = if above || at.top() - screen.top() > screen.bottom() - at.bottom() {
            (egui::Align2::LEFT_BOTTOM, at.top() - 6.0)
        } else {
            (egui::Align2::LEFT_TOP, at.bottom() + 6.0)
        };
        let (mut copy, mut close) = (false, false);
        egui::Area::new(ui.id().with(("photo-bubble", i, pinned)))
            .order(egui::Order::Foreground)
            .pivot(pivot)
            .fixed_pos(pos2(at.left(), y))
            .constrain_to(screen)
            .interactable(pinned)
            .show(ui.ctx(), |ui| {
                egui::Frame::new()
                    .fill(p.card)
                    .stroke(Stroke::new(1.0, p.line))
                    .corner_radius(10)
                    .inner_margin(egui::Margin::symmetric(14, 12))
                    .show(ui, |ui| {
                        ui.set_max_width(width);
                        let label = RichText::new(&text).size(ui::TEXT_M).color(p.text);
                        ui.add(egui::Label::new(label).wrap().selectable(pinned));
                        if pinned {
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                let name = if self.copied {
                                    t("Скопировано")
                                } else {
                                    t("Копировать")
                                };
                                copy = ui::primary(ui, name, None, 32.0).clicked();
                                close = ui::ghost_text(ui, t("Закрыть"), 32.0).clicked();
                            });
                        }
                    });
            });
        if copy {
            self.copy(&text);
        }
        if close {
            self.pinned = None;
        }
    }
}

/// Hands a shot over to a window of its own.
pub fn spawn(bgra: &[u8], w: u32, h: u32) -> Result<(), String> {
    let base = if cfg!(windows) {
        "LOCALAPPDATA"
    } else {
        "CACHE"
    };
    let dir = crate::app_dir(base).join("edit");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let path = dir.join(format!("{nanos}.raw"));
    let started = annotate::write_raw(&path, bgra, w, h, "")
        .and_then(|()| std::env::current_exe())
        .and_then(|exe| {
            std::process::Command::new(exe)
                .arg("--translate-photo")
                .arg(&path)
                .spawn()
        });
    match started {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::remove_file(&path);
            Err(e.to_string())
        }
    }
}

struct Window {
    photo: Photo,
    picture: Option<egui::TextureHandle>,
    raised: bool,
}

pub fn run(file: &Path) {
    let warn = crate::text_hooks().warn;
    let raw = file.extension().is_some_and(|e| e == "raw");
    let read = if raw {
        annotate::read_raw(file).map(|r| (r.bgra, r.width, r.height))
    } else {
        snapling_core::storage::load_bgra(file)
    };
    crate::remove_handoff(file);
    let shot = match read {
        Ok(shot) => shot,
        Err(e) => return warn(&e),
    };
    // The picture at its own size when it fits, with room for the bar and a bubble.
    let size = [
        (shot.1 as f32 + 24.0).clamp(640.0, 1200.0),
        (shot.2 as f32 + 150.0).clamp(360.0, 800.0),
    ];
    let opts = eframe::NativeOptions {
        viewport: ui::viewport(t("Перевод на снимке"), size, [560.0, 320.0]).with_active(true),
        centered: true,
        ..Default::default()
    };
    let started = eframe::run_native(
        "Snapling photo translation",
        opts,
        Box::new(move |cc| {
            ui::init(cc);
            let mut rgba = shot.0.clone();
            for c in rgba.as_chunks_mut::<4>().0 {
                *c = [c[2], c[1], c[0], 255];
            }
            let ctx = &cc.egui_ctx;
            let (w, h) = (shot.1 as usize, shot.2 as usize);
            let image = crate::editor::texture_image(ctx, &rgba, w, h);
            let picture = ctx.load_texture("photo", image, egui::TextureOptions::LINEAR);
            Ok(Box::new(Window {
                photo: Photo::new(ctx, move || Ok(shot)),
                picture: Some(picture),
                raised: false,
            }))
        }),
    );
    if let Err(e) = started {
        warn(&e.to_string());
    }
}

impl eframe::App for Window {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if !self.raised {
            ui::focus_result(&ctx, frame);
            self.raised = true;
        }
        ui::preview(&ctx);
        if self.photo.poll()
            && let Some(shot) = &self.photo.shot
        {
            let hooks = (crate::settings_hooks().gallery)();
            let size = (shot.1, shot.2);
            let entry = Entry::new((hooks.now)(), "", size, "", "ocr", &self.photo.texts());
            if let Err(e) = history::append(&hooks.file, &entry) {
                tracing::warn!("history: {e}");
            }
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) && !self.photo.unpin() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ui::title_bar(ui, t("Перевод на снимке"));
        let p = ui::pal(&ctx);
        egui::Panel::top("photo-bar")
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(p.bg)
                    .inner_margin(egui::Margin::symmetric(12, 8)),
            )
            .show(ui, |ui| self.photo.bar(ui));
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.well).inner_margin(12))
            .show(ui, |ui| {
                let area = ui.available_rect_before_wrap();
                let r = ui.allocate_rect(area, Sense::click());
                if let Some(tex) = &self.picture {
                    let [w, h] = tex.size().map(|v| v as f32);
                    let scale = ctx.pixels_per_point();
                    let k = (area.width() / w).min(area.height() / h).min(1.0 / scale);
                    let rect = Rect::from_center_size(area.center(), vec2(w, h) * k);
                    let uv = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
                    ui.painter().image(tex.id(), rect, uv, Color32::WHITE);
                    self.photo.over(ui, rect, &r);
                }
            });
    }
}
