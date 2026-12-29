//! «Сжать»: a recording made to fit a size. Shows the size, the harm and a frame before and after
//! while nothing is made yet.
use crate::ui::{self, ACCENT};
use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, FontId, Frame, Key, Layout, Margin, Rect, RichText,
    Sense, Stroke, TextureHandle, TextureOptions, pos2, vec2,
};
use snapling_core::config::Config;
use snapling_core::i18n::{t, tf};
use snapling_win::export;
use snapling_win::shrink::{Facts, HURRY, How, Look, Probe, gif_result};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

const SIZES: [u32; 4] = [8, 10, 25, 50];
const MAX_MB: u32 = 4000;
/// The size typed is taken this long after the last key.
const TYPED: Duration = Duration::from_millis(400);
/// Width of the settings on the right.
const SIDE: f32 = 372.0;

enum Ask {
    /// The size in megabytes, or the best quality; for a GIF as an MP4 when asked.
    Choose(u32, Option<u32>, bool),
    Make(How, Option<u32>, PathBuf),
}

enum Told {
    Opened(Result<(Facts, u32, Option<u64>), String>),
    Chosen(u32, Result<Option<(How, u64)>, String>),
    Seen(u32, Result<Look, String>),
    Made(Result<(PathBuf, u64), String>),
}

fn worker(src: PathBuf, asks: Receiver<Ask>, tell: impl Fn(Told)) {
    let opened = Probe::open(&src).and_then(|mut p| {
        let least = p.least_mb()?;
        let mp4 = p.facts.gif.then(|| p.as_mp4().map(|m| m.1)).flatten();
        Ok((p, least, mp4))
    });
    let (mut probe, least, mp4) = match opened {
        Ok(p) => p,
        Err(e) => return tell(Told::Opened(Err(e))),
    };
    tell(Told::Opened(Ok((probe.facts, least, mp4))));
    let mut next = asks.recv().ok();
    while let Some(mut ask) = next.take() {
        // Only the newest choice matters.
        while matches!(ask, Ask::Choose(..)) {
            match asks.try_recv() {
                Ok(newer) => ask = newer,
                Err(_) => break,
            }
        }
        HURRY.store(false, Ordering::Relaxed);
        match ask {
            Ask::Choose(id, mb, mp4) => {
                export::CANCEL.store(false, Ordering::Relaxed);
                let how = if mp4 {
                    Ok(probe.as_mp4())
                } else {
                    probe.choose(mb)
                };
                let mut seen = how.as_ref().ok().copied().flatten();
                if let Ok(None) = how {
                    // What the least size offered instead would look like.
                    seen = probe.choose(Some(least)).ok().flatten();
                }
                tell(Told::Chosen(id, how));
                next = asks.try_recv().ok();
                if let (None, Some((how, _))) = (&next, seen) {
                    tell(Told::Seen(id, probe.look(&how)));
                }
            }
            Ask::Make(how, mb, dst) => tell(Told::Made(probe.make(how, mb, &dst, false))),
        }
        if next.is_none() {
            next = asks.recv().ok();
        }
    }
}

/// How bad it is, from good to unreadable.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Verdict {
    Same,
    Alike,
    Softer,
    Soft,
    Bad,
}

fn verdict(how: &How, alike: f32) -> Verdict {
    match alike {
        _ if *how == How::AsIs => Verdict::Same,
        0.97.. => Verdict::Alike,
        0.92.. => Verdict::Softer,
        0.80.. => Verdict::Soft,
        _ => Verdict::Bad,
    }
}

fn megabytes(bytes: u64) -> String {
    let mb = bytes as f64 / 1e6;
    if mb < 10.0 {
        format!("{:.1}", mb.max(0.1))
    } else {
        format!("{mb:.0}")
    }
}

struct Window {
    src: PathBuf,
    name: String,
    bytes: u64,
    asks: Sender<Ask>,
    told: Receiver<Told>,
    facts: Option<Facts>,
    least: u32,
    as_mp4: Option<u64>,
    /// Megabytes, or the best quality.
    goal: Option<u32>,
    mp4: bool,
    own: String,
    typed: Option<Instant>,
    /// Number of the newest question; older answers are dropped.
    id: u32,
    chosen: Option<Option<(How, u64)>>,
    alike: Option<f32>,
    before: Option<TextureHandle>,
    after: Option<TextureHandle>,
    wipe: f32,
    /// Making a copy; `true`: it goes to the clipboard.
    making: Option<bool>,
    /// The copy, its size, and whether it is on the clipboard.
    done: Option<(PathBuf, u64, bool)>,
    error: String,
    closing: bool,
}

pub fn run(file: &Path) {
    let src = file.to_path_buf();
    let Ok(meta) = std::fs::metadata(file) else {
        return snapling_win::warn_wait(t("Файл не найден."));
    };
    let title = t("Snapling — Сжатие");
    let opts = eframe::NativeOptions {
        viewport: ui::viewport_saved("shrink", title, [1040.0, 640.0], [800.0, 600.0])
            .with_active(true),
        ..Default::default()
    };
    let started = eframe::run_native(
        "Snapling Shrink",
        opts,
        Box::new(move |cc| {
            ui::init(cc);
            Ok(Box::new(Window::new(&cc.egui_ctx, src, meta.len())))
        }),
    );
    if let Err(e) = started {
        snapling_win::warn_wait(&e.to_string());
    }
}

impl Window {
    fn new(ctx: &egui::Context, src: PathBuf, bytes: u64) -> Self {
        let (asks, asked) = channel();
        let (tell, told) = channel();
        let (file, ctx) = (src.clone(), ctx.clone());
        std::thread::spawn(move || {
            worker(file, asked, |x| {
                let _ = tell.send(x);
                ctx.request_repaint();
            });
        });
        let cfg = Config::load_or_create(&ui::config_path()).unwrap_or_default();
        let goal = cfg.record.share_mb.clamp(1, MAX_MB);
        let name = src.file_name().unwrap_or_default();
        Self {
            name: name.to_string_lossy().into_owned(),
            src,
            bytes,
            asks,
            told,
            facts: None,
            least: 1,
            as_mp4: None,
            goal: Some(goal),
            mp4: false,
            own: goal.to_string(),
            typed: None,
            id: 0,
            chosen: None,
            alike: None,
            before: None,
            after: None,
            wipe: 0.5,
            making: None,
            done: None,
            error: String::new(),
            closing: false,
        }
    }

    fn choose(&mut self, goal: Option<u32>, mp4: bool) {
        (self.goal, self.mp4) = (goal, mp4);
        self.own = goal.map(|mb| mb.to_string()).unwrap_or_default();
        self.ask();
    }

    fn ask(&mut self) {
        self.id += 1;
        (self.chosen, self.alike, self.typed) = (None, None, None);
        self.done = None;
        self.error.clear();
        HURRY.store(true, Ordering::Relaxed);
        let _ = self.asks.send(Ask::Choose(self.id, self.goal, self.mp4));
    }

    fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(told) = self.told.try_recv() {
            match told {
                Told::Opened(Ok((facts, least, as_mp4))) => {
                    (self.facts, self.least, self.as_mp4) = (Some(facts), least, as_mp4);
                    self.ask();
                }
                Told::Opened(Err(e)) => {
                    self.error = tf("Не удалось открыть файл: {e}", &[("e", &e)]);
                }
                Told::Chosen(id, how) if id == self.id => match how {
                    Ok(how) => self.chosen = Some(how),
                    Err(e) => self.error = tf("Не получилось: {e}", &[("e", &e)]),
                },
                Told::Seen(id, look) if id == self.id => match look {
                    Ok(look) => {
                        self.alike = Some(look.alike);
                        let load = |name: &str, p: &snapling_win::shrink::Pic| {
                            let size = [p.width as usize, p.height as usize];
                            let img = egui::ColorImage::from_rgba_unmultiplied(size, &p.rgba);
                            ctx.load_texture(name, img, TextureOptions::LINEAR)
                        };
                        self.before = Some(load("before", &look.before));
                        self.after = Some(load("after", &look.after));
                    }
                    Err(e) if e == export::CANCELLED => {}
                    Err(e) => self.error = tf("Не получилось: {e}", &[("e", &e)]),
                },
                Told::Chosen(..) | Told::Seen(..) => {}
                Told::Made(res) => self.made(res),
            }
        }
        if let Some(left) = self.typed.map(|at| TYPED.saturating_sub(at.elapsed())) {
            if left.is_zero() {
                self.take_own();
            } else {
                ctx.request_repaint_after(left);
            }
        }
        if self.making.is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    fn take_own(&mut self) {
        self.typed = None;
        self.mp4 = false;
        if let Some(mb) = self.typed_mb() {
            self.goal = Some(mb);
            self.ask();
        } else {
            self.goal = self.goal.or(Some(1));
        }
    }

    fn typed_mb(&self) -> Option<u32> {
        let mb = self.own.trim().parse().ok()?;
        (1..=MAX_MB).contains(&mb).then_some(mb)
    }

    fn made(&mut self, res: Result<(PathBuf, u64), String>) {
        let copy = self.making.take().unwrap_or(false);
        match res {
            Ok((path, bytes)) => {
                crate::app_win::remember_export(&self.src, &path);
                let _ = std::fs::copy(
                    snapling_core::studio::marks_path(&self.src),
                    snapling_core::studio::marks_path(&path),
                );
                self.finished(path, bytes, copy);
            }
            Err(e) if e == export::CANCELLED => {}
            Err(e) if e == export::TOO_LONG => {
                self.error = t("Не вышло уложиться в этот размер. Возьми размер побольше.").into();
            }
            Err(e) => self.error = tf("Не получилось: {e}", &[("e", &e)]),
        }
    }

    fn finished(&mut self, path: PathBuf, bytes: u64, copy: bool) {
        let mut copied = false;
        if copy {
            match snapling_win::copy_file(&path) {
                Ok(()) => copied = true,
                Err(e) => self.error = tf("Файл готов, но не скопирован: {e}", &[("e", &e)]),
            }
        }
        self.done = Some((path, bytes, copied));
    }

    fn make(&mut self, copy: bool) {
        let Some(Some((how, _))) = self.chosen else {
            return;
        };
        self.error.clear();
        if let Some(mb) = self.goal.filter(|_| !self.mp4) {
            // Next time, and «Клип в буфер» in the game, begin with it.
            let _ = Config::update(&ui::config_path(), "record", "share_mb", i64::from(mb));
        }
        if how == How::AsIs {
            return self.finished(self.src.clone(), self.bytes, copy);
        }
        export::CANCEL.store(false, Ordering::Relaxed);
        export::PROGRESS.store(0, Ordering::Relaxed);
        self.done = None;
        self.making = Some(copy);
        // The limit holds only for the size asked for.
        let mb = self.goal.filter(|_| !self.mp4);
        let ext = match how {
            How::Gif(_) => "gif",
            _ => "mp4",
        };
        let dst = crate::app_win::copy_name(&self.src, ext, mb);
        HURRY.store(true, Ordering::Relaxed);
        let _ = self.asks.send(Ask::Make(how, mb, dst));
    }

    /// The frame before and after with the line between them.
    fn picture(&mut self, ui: &mut egui::Ui) {
        let p = ui::pal(ui.ctx());
        let room = ui.max_rect().shrink(16.0);
        let hint_h = 44.0;
        let stage = room.with_max_y(room.bottom() - hint_h);
        let size = match (&self.before, self.facts) {
            (Some(b), _) => b.size_vec2(),
            (_, Some(f)) => vec2(f.width as f32, f.height as f32),
            _ => vec2(16.0, 9.0),
        };
        // A picture smaller than the window is not blown up: its losses would look worse.
        let k = (stage.width() / size.x).min(stage.height() / size.y);
        let k = if self.before.is_some() {
            k.min(2.0 / ui.ctx().pixels_per_point())
        } else {
            k
        };
        let pic = Rect::from_center_size(stage.center(), size * k);
        let (Some(before), Some(after)) = (&self.before, &self.after) else {
            ui.painter().rect_filled(pic, 10.0, p.card);
            if self.error.is_empty() {
                ui.put(
                    Rect::from_center_size(pic.center() - vec2(0.0, 20.0), vec2(28.0, 28.0)),
                    egui::Spinner::new().size(24.0).color(p.muted),
                );
                ui.painter().text(
                    pic.center() + vec2(0.0, 18.0),
                    Align2::CENTER_CENTER,
                    t("Пробую сжать несколько кусков записи"),
                    FontId::proportional(ui::TEXT_S),
                    p.soft,
                );
            }
            return;
        };
        let r = ui.interact(pic, ui.id().with("wipe"), Sense::click_and_drag());
        if let Some(at) = r.interact_pointer_pos() {
            self.wipe = ((at.x - pic.left()) / pic.width()).clamp(0.0, 1.0);
        }
        if r.has_focus() {
            let step = ui.input(|i| {
                f32::from(i.key_pressed(Key::ArrowRight)) - f32::from(i.key_pressed(Key::ArrowLeft))
            });
            self.wipe = (self.wipe + step * 0.05).clamp(0.0, 1.0);
        }
        let r = r.on_hover_cursor(CursorIcon::ResizeHorizontal);
        r.widget_info(|| {
            let name = t("Граница между «было» и «станет»");
            egui::WidgetInfo::slider(true, f64::from(self.wipe * 100.0), name)
        });
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        let x = pic.left() + pic.width() * self.wipe;
        let paint = ui.painter();
        paint.image(before.id(), pic, uv, Color32::WHITE);
        // A picture still being made is dimmed, not taken away.
        let fresh = self.alike.is_some();
        let tint = if fresh { 255 } else { 90 };
        paint.with_clip_rect(pic.with_min_x(x)).image(
            after.id(),
            pic,
            uv,
            Color32::from_white_alpha(tint),
        );
        paint.vline(
            x,
            pic.y_range(),
            Stroke::new(4.0, Color32::from_black_alpha(90)),
        );
        paint.vline(x, pic.y_range(), Stroke::new(2.0, Color32::WHITE));
        let knob = pos2(x, pic.center().y);
        paint.circle(
            knob,
            12.0,
            Color32::WHITE,
            Stroke::new(1.0, Color32::from_black_alpha(90)),
        );
        for (dx, side) in [(-1.0, -4.5), (1.0, 4.5)] {
            let tip = knob + vec2(side + dx * 2.0, 0.0);
            let back = knob + vec2(side - dx * 1.5, 0.0);
            let ink = Stroke::new(1.5, Color32::from_gray(60));
            paint.line_segment([tip, back + vec2(0.0, -4.0)], ink);
            paint.line_segment([tip, back + vec2(0.0, 4.0)], ink);
        }
        let tag = |text: &str, right: bool| {
            let font = FontId::proportional(ui::TEXT_XS);
            let g = paint.layout_no_wrap(text.into(), font, Color32::WHITE);
            let size = g.size() + vec2(16.0, 6.0);
            let y = pic.bottom() - 10.0 - size.y;
            let left = if right {
                pic.right() - 10.0 - size.x
            } else {
                pic.left() + 10.0
            };
            let rect = Rect::from_min_size(pos2(left, y), size);
            let shown = if right {
                x < rect.left()
            } else {
                x > rect.right()
            };
            if shown {
                paint.rect_filled(rect, 6.0, Color32::from_black_alpha(165));
                paint.galley(rect.min + vec2(8.0, 3.0), g, Color32::WHITE);
            }
        };
        tag(t("Было"), false);
        tag(t("Станет"), true);
        ui::focus_ring(ui, &r, pic, 4.0);
        let hint = room.with_min_y(room.bottom() - hint_h + 10.0);
        ui.scope_builder(egui::UiBuilder::new().max_rect(hint), |ui| {
            let text = t("Это самое сложное место записи. В остальных местах картинка не хуже.");
            ui::wrapped(ui, RichText::new(text).size(ui::TEXT_XS).color(p.muted));
        });
    }

    fn sizes(&mut self, ui: &mut egui::Ui) {
        let p = ui::pal(ui.ctx());
        ui.label(
            RichText::new(t("Уложиться в размер"))
                .size(ui::TEXT_S)
                .color(p.soft),
        );
        ui.add_space(6.0);
        let mut names: Vec<String> = SIZES.iter().map(|n| tf("{n} МБ", &[("n", n)])).collect();
        names.push(t("Лучшее").into());
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let now = match self.goal {
            _ if self.mp4 => usize::MAX,
            None => SIZES.len(),
            Some(mb) => SIZES.iter().position(|s| *s == mb).unwrap_or(usize::MAX),
        };
        let width = Some(ui.available_width());
        if let Some(i) = ui::segmented_w(ui, &names, now, 34.0, width) {
            self.choose(SIZES.get(i).copied(), false);
        }
        ui.add_space(8.0);
        let size = vec2(ui.available_width(), 34.0);
        ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
            let label = ui.label(
                RichText::new(t("Свой размер, МБ"))
                    .size(ui::TEXT_S)
                    .color(p.soft),
            );
            let edit = egui::TextEdit::singleline(&mut self.own)
                .font(ui::mono(ui::TEXT_S))
                .char_limit(4)
                .margin(Margin::symmetric(10, 7))
                .desired_width(56.0);
            let r = ui.add(edit).labelled_by(label.id);
            if r.changed() {
                self.own.retain(|c| c.is_ascii_digit());
                self.typed = Some(Instant::now());
                // What was chosen before is not what is typed now.
                self.id += 1;
                (self.chosen, self.alike, self.done) = (None, None, None);
            }
            if r.lost_focus() && self.typed.is_some() {
                self.take_own();
            }
        });
    }

    /// The size to come and what it costs.
    fn result(&mut self, ui: &mut egui::Ui) {
        let p = ui::pal(ui.ctx());
        let big = |text: String| RichText::new(text).font(ui::semi(28.0));
        let was = megabytes(self.bytes);
        let Some(facts) = self.facts else {
            if self.error.is_empty() {
                ui.label(big(tf("{n} МБ", &[("n", &was)])).color(p.muted));
                ui.label(RichText::new(t("Считаю, что получится…")).color(p.soft));
            }
            return;
        };
        let (how, bytes) = match self.chosen {
            None if !self.error.is_empty() => return,
            None if self.typed.is_none() && self.goal.is_some() && self.typed_mb().is_none() => {
                let text = tf("Введи размер от 1 до {n} МБ", &[("n", &MAX_MB)]);
                ui.label(RichText::new(text).color(p.warn));
                return;
            }
            None => {
                ui.label(big("…".into()).color(p.muted));
                ui.label(RichText::new(t("Считаю, что получится…")).color(p.soft));
                return;
            }
            Some(None) => {
                let mb = self.goal.unwrap_or(0);
                ui.label(big(tf("В {n} МБ не поместится", &[("n", &mb)])));
                ui.label(RichText::new(t("Картинка превратилась бы в кашу.")).color(p.soft));
                ui.add_space(10.0);
                let text = tf("Наименьший размер: {n} МБ", &[("n", &self.least)]);
                self.note(
                    ui,
                    &text,
                    &tf("Взять {n} МБ", &[("n", &self.least)]),
                    |s| {
                        s.choose(Some(s.least), false);
                    },
                );
                return;
            }
            Some(Some(x)) => x,
        };
        let same = how == How::AsIs;
        ui.horizontal(|ui| {
            let size = tf("{n} МБ", &[("n", &megabytes(bytes))]);
            ui.label(big(if same { size } else { format!("≈ {size}") }));
            let small = match (same, self.goal) {
                (true, Some(_)) => t("уже помещается").to_string(),
                (true, None) => t("уже сжато хорошо").to_string(),
                _ => tf("вместо {n} МБ", &[("n", &was)]),
            };
            ui.label(RichText::new(small).size(ui::TEXT_S).color(p.soft));
        });
        let (text, color) = match self.alike.map(|a| verdict(&how, a)) {
            _ if same => (t("Файл останется как есть."), p.ok),
            None => (t("Смотрю, как это выглядит…"), p.soft),
            Some(Verdict::Same | Verdict::Alike) if fewer_frames(&facts, &how) => {
                (t("Картинка почти та же, движение менее плавное."), p.ok)
            }
            Some(Verdict::Same | Verdict::Alike) => (t("Разницу не заметить."), p.ok),
            Some(Verdict::Softer) => (t("Чуть мягче, мелкий текст читается."), p.ok),
            Some(Verdict::Soft) => (t("Заметно мягче."), p.warn),
            Some(Verdict::Bad) => (t("Сильно хуже, мелкий текст может не читаться."), p.warn),
        };
        ui::wrapped(
            ui,
            RichText::new(text).font(ui::semi(ui::TEXT_S)).color(color),
        );
        if same {
            return;
        }
        ui.add_space(8.0);
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
        ui.painter().rect_filled(bar, 3.0, p.line);
        let part = (bytes as f32 / self.bytes.max(1) as f32).clamp(0.02, 1.0);
        let fill = bar.with_max_x(bar.left() + bar.width() * part);
        ui.painter().rect_filled(fill, 3.0, ACCENT);
        ui.add_space(10.0);
        for (name, was, now) in changes(&facts, &how) {
            line(ui, name, &was, &now);
        }
        if let (false, true, Some(mp4)) = (self.mp4, facts.gif, self.as_mp4)
            && mp4 < bytes
        {
            ui.add_space(8.0);
            let n = megabytes(mp4);
            let text = tf(
                "В MP4 запись займёт ≈ {n} МБ без видимых потерь.",
                &[("n", &n)],
            );
            self.note(ui, &text, t("Сделать MP4"), |s| s.choose(None, true));
        }
    }

    fn note(&mut self, ui: &mut egui::Ui, text: &str, button: &str, act: impl FnOnce(&mut Self)) {
        let p = ui::pal(ui.ctx());
        let clicked = Frame::new()
            .fill(p.warn_bg)
            .corner_radius(10)
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui::wrapped(ui, RichText::new(text).size(ui::TEXT_S).color(p.warn));
                ui.add_space(6.0);
                ui::tone(ui, button, None, ui::BTN_S).clicked()
            })
            .inner;
        if clicked {
            act(self);
        }
    }

    fn footer(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let p = ui::pal(ctx);
        if !self.error.is_empty() {
            ui::wrapped(
                ui,
                RichText::new(&self.error).size(ui::TEXT_S).color(p.warn),
            );
            ui.add_space(8.0);
        }
        let half = (ui.available_width() - 8.0) / 2.0;
        if self.making.is_some() {
            let pct = export::PROGRESS.load(Ordering::Relaxed);
            ui.horizontal(|ui| {
                ui.label(RichText::new(t("Сжимаю…")).size(ui::TEXT_S));
                let text = RichText::new(format!("{pct} %")).font(ui::mono(ui::TEXT_S));
                ui.label(text.color(p.soft));
            });
            ui.add_space(6.0);
            ui.add(
                egui::ProgressBar::new(f32::from(pct) / 100.0)
                    .desired_height(6.0)
                    .fill(ACCENT),
            );
            ui.add_space(8.0);
            if ui::tone(ui, t("Отмена"), Some(half), 40.0).clicked() {
                export::CANCEL.store(true, Ordering::Relaxed);
            }
            return;
        }
        if let Some((path, bytes, copied)) = self.done.clone() {
            let size = tf("{n} МБ", &[("n", &megabytes(bytes))]);
            let text = match copied {
                true => tf("Готово: {n}, файл в буфере", &[("n", &size)]),
                false => tf("Готово: {n}, копия рядом с записью", &[("n", &size)]),
            };
            ui::wrapped(
                ui,
                RichText::new(text).font(ui::semi(ui::TEXT_S)).color(p.ok),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if copied {
                    if ui::primary(ui, t("Закрыть"), Some(half), 40.0).clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                } else if ui::primary(ui, t("Скопировать"), Some(half), 40.0).clicked() {
                    self.error.clear();
                    self.finished(path.clone(), bytes, true);
                }
                if ui::tone(ui, t("Показать в папке"), Some(half), 40.0).clicked() {
                    crate::app_win::select_in_explorer(&path);
                }
            });
            return;
        }
        let (ready, same) = match self.chosen {
            Some(Some((how, _))) => (true, how == How::AsIs),
            _ => (false, false),
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let is_mp4 = self.facts.is_some_and(|f| !f.gif);
            if self.chosen == Some(None) && is_mp4 {
                if ui::primary(ui, t("Обрезать запись"), Some(half), 40.0).clicked() {
                    match crate::app_win::spawn_window("--cut", &self.src) {
                        Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                        Err(e) => self.error = tf("Не получилось: {e}", &[("e", &e)]),
                    }
                }
                return;
            }
            ui.add_enabled_ui(ready, |ui| {
                if same {
                    if ui::primary(ui, t("Скопировать файл"), Some(half), 40.0).clicked()
                    {
                        self.make(true);
                    }
                    return;
                }
                if ui::primary(ui, t("Сжать и скопировать"), Some(half), 40.0).clicked()
                {
                    self.make(true);
                }
                if ui::tone(ui, t("Только сохранить"), Some(half), 40.0).clicked() {
                    self.make(false);
                }
            });
        });
        ui.add_space(6.0);
        let text = t("Оригинал не изменится.");
        ui.label(RichText::new(text).size(ui::TEXT_XS).color(p.muted));
    }
}

fn fewer_frames(f: &Facts, how: &How) -> bool {
    match how {
        How::AsIs => false,
        How::Mp4(p) => p.fps < f.fps,
        How::Gif(i) => gif_result(f, *i).2 < f.fps,
    }
}

/// What the copy loses: its name, how it was and how it will be.
fn changes(f: &Facts, how: &How) -> Vec<(&'static str, String, String)> {
    let size = |w: u32, h: u32| format!("{w}×{h}");
    let rate = |n: u32| tf("{n} в секунду", &[("n", &n)]);
    let (w, h) = (f.width, f.height);
    match how {
        How::AsIs => Vec::new(),
        How::Mp4(p) => {
            // An odd line cut off is no news.
            let now = if (w & !1, h & !1) == (p.width, p.height) {
                size(w, h)
            } else {
                size(p.width, p.height)
            };
            let mut v = vec![
                (t("Картинка"), size(w, h), now),
                (t("Кадры"), rate(f.fps), rate(p.fps)),
            ];
            if f.sound {
                let kbps = |n: u32| tf("{n} кбит/с", &[("n", &n)]);
                v.push((t("Звук"), kbps(192), kbps(p.audio_kbps)));
            }
            v
        }
        How::Gif(i) => {
            let (nw, nh, fps, colors) = gif_result(f, *i);
            vec![
                (t("Картинка"), size(w, h), size(nw, nh)),
                (t("Кадры"), rate(f.fps), rate(fps)),
                (t("Цвета"), "256".into(), colors.to_string()),
            ]
        }
    }
}

fn line(ui: &mut egui::Ui, name: &str, was: &str, now: &str) {
    let p = ui::pal(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
    let paint = ui.painter();
    paint.hline(rect.x_range(), rect.top(), Stroke::new(1.0, p.line));
    let mid = rect.center().y;
    let font = FontId::proportional(ui::TEXT_S);
    let put = |x: f32, text: String, font: FontId, color: Color32| {
        let at = pos2(x, mid);
        paint
            .text(at, Align2::LEFT_CENTER, text, font, color)
            .right()
    };
    put(rect.left(), name.into(), font.clone(), p.soft);
    let x = rect.left() + 92.0;
    if was == now {
        let text = tf("{n}, без изменений", &[("n", &now)]);
        put(x, text, font, p.text);
    } else {
        let x = put(x, format!("{was} → "), font, p.muted);
        put(x, now.into(), ui::semi(ui::TEXT_S), p.warn);
    }
}

impl eframe::App for Window {
    #[cfg(debug_assertions)]
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        ui::scripted_mouse(ctx, raw);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        ui::preview(&ctx);
        ui::remember_window(&ctx, "shrink");
        self.poll(&ctx);
        ui::set_busy(self.making.is_some());
        let asked = ctx.input(|i| i.viewport().close_requested());
        let esc = ctx.input(|i| i.key_pressed(Key::Escape)) && !ctx.text_edit_focused();
        if (asked || esc) && self.making.is_some() {
            // The half-made file is deleted first.
            export::CANCEL.store(true, Ordering::Relaxed);
            if asked {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.closing = true;
            }
        } else if esc || (self.closing && self.making.is_none()) {
            self.closing = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let p = ui::pal(&ctx);
        ui::title_bar(ui, t("Сжать"));
        egui::Panel::right("shrink-side")
            .exact_size(SIDE)
            .resizable(false)
            .frame(Frame::new().fill(p.bg).inner_margin(Margin::same(16)))
            .show(ui, |ui| {
                let foot = egui::Panel::bottom("shrink-foot")
                    .show_separator_line(false)
                    .frame(Frame::new().inner_margin(Margin {
                        top: 12,
                        ..Margin::ZERO
                    }));
                foot.show(ui, |ui| self.footer(ui, &ctx));
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        let idle = self.making.is_none() && self.facts.is_some();
                        ui.add_enabled_ui(idle, |ui| {
                            self.sizes(ui);
                            ui.add_space(18.0);
                            self.result(ui);
                        });
                    });
            });
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.well))
            .show(ui, |ui| {
                let top = ui.max_rect().shrink2(vec2(16.0, 0.0));
                let head = Rect::from_min_size(top.min, vec2(top.width(), 40.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(head), |ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let size = tf("{n} МБ", &[("n", &megabytes(self.bytes))]);
                        ui.label(
                            RichText::new(size)
                                .font(ui::mono(ui::TEXT_XS))
                                .color(p.soft),
                        );
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui::short(ui, RichText::new(&self.name).size(ui::TEXT_S));
                        });
                    });
                });
                let rest = ui.max_rect().with_min_y(head.bottom() - 12.0);
                ui.scope_builder(egui::UiBuilder::new().max_rect(rest), |ui| self.picture(ui));
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_worse_the_picture_the_worse_the_verdict() {
        let how = How::Gif(3);
        let all = [0.99, 0.95, 0.85, 0.5].map(|a| verdict(&how, a));
        use Verdict::*;
        assert_eq!(all, [Alike, Softer, Soft, Bad]);
        assert_eq!(verdict(&How::AsIs, 0.1), Same);
    }
}
