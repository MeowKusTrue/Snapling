//! Sound of the studio: loudness of the tracks for the timeline, the «Звук» tab and the window
//! with the music.
use crate::studio_panel::{hint, rail_in, section, switch};
use crate::studio_timeline::clock;
use crate::studio_ui::{StudioUi, ease};
use crate::ui::{self, ACCENT};
use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, Frame, Id, Layout, Painter, Rect, RichText, Sense,
    Stroke, pos2, vec2,
};
use egui_phosphor::regular as icon;
use snapling_core::i18n::{t, tf};
use snapling_core::mix::{DB, Level, Music};
use snapling_translate::Progress;
use snapling_translate::music::{self, Mood, TUNES, Tune};
use snapling_win::mix::{peaks, readable, tracks};
use snapling_win::play::Player;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::Duration;

pub const SYSTEM: Color32 = Color32::from_rgb(0x7D, 0xA2, 0xE6);
pub const MIC: Color32 = Color32::from_rgb(0x5C, 0xC4, 0xA0);
/// Loudness values in a second.
const RATE: u32 = 20;

enum Msg {
    Tracks(usize),
    Voice(usize, Vec<f32>),
    Music(PathBuf, Option<Vec<f32>>),
}

/// What is known of the sound files of a video.
pub struct Sounds {
    /// Tracks with a level of their own: none, the whole sound, or the computer and the mic.
    pub lanes: usize,
    voices: [Vec<f32>; 2],
    /// The music last asked for; `None` inside while it is read, empty when it cannot be.
    music: Option<(PathBuf, Option<Vec<f32>>)>,
    /// Asks the window to open the music.
    pub want: bool,
    pub note: String,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    ctx: egui::Context,
}

impl Sounds {
    pub fn new(src: &Path, ctx: &egui::Context) -> Self {
        let (tx, rx) = channel();
        let (out, src, again) = (tx.clone(), src.to_path_buf(), ctx.clone());
        std::thread::spawn(move || {
            let found = tracks(&src);
            let split = found == 3;
            let lanes = if split { 2 } else { found.min(1) };
            let _ = out.send(Msg::Tracks(lanes));
            again.request_repaint();
            for i in 0..lanes {
                let found = peaks(&src, i + usize::from(split), RATE).unwrap_or_default();
                let _ = out.send(Msg::Voice(i, found));
                again.request_repaint();
            }
        });
        Self {
            lanes: 0,
            voices: [Vec::new(), Vec::new()],
            music: None,
            want: false,
            note: String::new(),
            tx,
            rx,
            ctx: ctx.clone(),
        }
    }

    /// Takes what was read and starts reading other music.
    pub fn poll(&mut self, music: Option<&Music>) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Tracks(n) => self.lanes = n,
                Msg::Voice(i, v) => self.voices[i] = v,
                Msg::Music(path, v) => {
                    if let Some(m) = self.music.as_mut().filter(|m| m.0 == path) {
                        m.1 = Some(v.unwrap_or_default());
                    }
                }
            }
        }
        let Some(m) = music else {
            return;
        };
        if self.music.as_ref().is_none_or(|(p, _)| *p != m.path) {
            self.music = Some((m.path.clone(), None));
            let (tx, path, ctx) = (self.tx.clone(), m.path.clone(), self.ctx.clone());
            std::thread::spawn(move || {
                let found = peaks(&path, 0, RATE).ok();
                let _ = tx.send(Msg::Music(path, found));
                ctx.request_repaint();
            });
        }
    }

    /// The music cannot be read: moved, deleted or not a sound.
    pub fn lost(&self) -> bool {
        matches!(&self.music, Some((_, Some(v))) if v.is_empty())
    }

    /// Seconds of the music file, once known.
    pub fn music_len(&self) -> Option<f64> {
        let v = self.music.as_ref()?.1.as_ref()?;
        (!v.is_empty()).then(|| v.len() as f64 / f64::from(RATE))
    }

    /// The loudest of track `i` between two seconds.
    pub fn voice(&self, i: usize, a: f64, b: f64) -> f32 {
        loudest(&self.voices[i], a, b)
    }

    pub fn tune(&self, a: f64, b: f64) -> f32 {
        let v = self.music.as_ref().and_then(|m| m.1.as_ref());
        v.map_or(0.0, |v| loudest(v, a, b))
    }
}

fn loudest(v: &[f32], a: f64, b: f64) -> f32 {
    let at = |s: f64| ((s.max(0.0) * f64::from(RATE)) as usize).min(v.len());
    let (a, b) = (at(a), at(b));
    let part = &v[a..(b.max(a + 1)).min(v.len()).max(a)];
    part.iter().fold(0.0, |m, x| m.max(*x))
}

/// Bars of a waveform over `row`; `at` gives the loudness and the colour between two x.
pub fn wave(paint: &Painter, row: Rect, at: impl Fn(f32, f32) -> (f32, Color32)) {
    let seen = row.intersect(paint.clip_rect());
    if !seen.is_positive() {
        return;
    }
    // On whole steps, so that the bars do not swim while the block moves.
    let mut x = row.left() + ((seen.left() - row.left()) / 3.0).floor() * 3.0;
    while x < seen.right() {
        let (v, color) = at(x, x + 3.0);
        let h = (v.min(1.0).sqrt() * (row.height() - 8.0)).max(1.5);
        let bar = Rect::from_center_size(pos2(x + 1.5, row.center().y), vec2(2.0, h));
        paint.rect_filled(bar, 1.0, color);
        x += 3.0;
    }
}

fn decibels(l: &Level) -> String {
    if l.db <= DB.0 {
        t("тихо").into()
    } else if l.db.abs() < 0.5 {
        tf("{n} дБ", &[("n", &0)])
    } else {
        tf(
            "{n} дБ",
            &[("n", &format!("{:+.0}", l.db).replace('-', "−"))],
        )
    }
}

/// A card with the name, the level and what else `more` has.
fn card(
    ui: &mut egui::Ui,
    (glyph, color, name): (&str, Color32, &str),
    l: &mut Level,
    more: impl FnOnce(&mut egui::Ui, &mut Level),
) {
    let p = ui::pal(ui.ctx());
    Frame::new()
        .fill(p.card)
        .corner_radius(10)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.set_width(ui.available_width());
            row_of(ui, 28.0, |ui| {
                let mark = RichText::new(glyph).font(ui::icon_font(16.0)).color(color);
                ui.label(mark);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (glyph, tip) = if l.mute {
                        (icon::SPEAKER_X, t("Включить звук"))
                    } else {
                        (icon::SPEAKER_HIGH, t("Выключить звук"))
                    };
                    if ui::ghost_icon(ui, glyph, 28.0, tip).clicked() {
                        l.mute = !l.mute;
                    }
                    let text = if l.mute {
                        t("выкл.").into()
                    } else {
                        decibels(l)
                    };
                    let font = ui::mono(ui::TEXT_XS);
                    ui.label(RichText::new(text).font(font).color(p.soft));
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui::short(ui, RichText::new(name));
                    });
                });
            });
            let was = l.db;
            let shade = if l.mute { p.muted } else { color };
            let wide = ui.available_width();
            let r = rail_in(ui, shade, &mut l.db, DB.0..=DB.1, 1.0, wide);
            r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Slider, true, name));
            if l.db != was {
                l.mute = false;
            }
            more(ui, l);
        });
    ui.add_space(8.0);
}

/// A row as tall as its tallest part, so that all of it is centred.
fn row_of(ui: &mut egui::Ui, h: f32, add: impl FnOnce(&mut egui::Ui)) {
    let size = vec2(ui.available_width(), h);
    ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
        ui.set_min_height(h);
        add(ui);
    });
}

fn channels(ui: &mut egui::Ui, l: &mut Level) {
    let p = ui::pal(ui.ctx());
    row_of(ui, 38.0, |ui| {
        ui.label(RichText::new(t("Каналы")).color(p.soft));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let names = [t("Стерео"), t("Моно")];
            if let Some(i) = ui::segmented(ui, &names, usize::from(l.mono), 24.0) {
                l.mono = i == 1;
            }
        });
    });
}

/// The «Звук» tab.
pub fn tab(ui: &mut egui::Ui, s: &mut StudioUi) {
    let p = ui::pal(ui.ctx());
    section(ui, t("Дорожки записи"), "", |ui| {
        let mix = &mut s.mix;
        match s.sounds.lanes {
            0 => hint(ui, t("В записи нет звука")),
            1 => {
                let name = (icon::SPEAKER_HIGH, SYSTEM, t("Звук записи"));
                card(ui, name, &mut mix.system, channels);
                hint(
                    ui,
                    t(
                        "Звук записан одной дорожкой. Новые записи для студии пишут компьютер и микрофон отдельно.",
                    ),
                );
            }
            _ => {
                let name = (icon::MONITOR, SYSTEM, t("Компьютер"));
                card(ui, name, &mut mix.system, channels);
                let name = (icon::MICROPHONE, MIC, t("Микрофон"));
                card(ui, name, &mut mix.mic, channels);
            }
        }
    });
    ui.add_space(16.0);
    let mut drop = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new(t("Музыка")).font(ui::semi(ui::TEXT_S)));
        if s.mix.music.is_some() {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                drop = ui::ghost_icon(ui, icon::TRASH, 28.0, t("Убрать музыку")).clicked();
                let text = RichText::new(t("Заменить")).size(ui::TEXT_XS).color(ACCENT);
                let r = ui.add(egui::Label::new(text).sense(Sense::click()));
                s.sounds.want |= r.on_hover_cursor(CursorIcon::PointingHand).clicked();
            });
        }
    });
    ui.add_space(4.0);
    if drop {
        s.mix.music = None;
    }
    if let Some(m) = &mut s.mix.music {
        let (duck, fade, looped) = (&mut m.duck, &mut m.fade, &mut m.looped);
        let name = (icon::MUSIC_NOTES, ACCENT, m.name.as_str());
        card(ui, name, &mut m.level, |ui, _| {
            switch(ui, t("Тише, когда говорят"), duck);
            switch(ui, t("Плавные края"), fade);
            switch(ui, t("Повторять до конца"), looped);
        });
        if s.sounds.lost() {
            let text = t("Файл музыки не читается: он удалён, перемещён или повреждён.");
            ui::wrapped(ui, RichText::new(text).size(ui::TEXT_XS).color(p.warn));
        } else {
            hint(
                ui,
                t("Блок на ленте можно двигать и тянуть за края. Правка видео музыку не рвёт."),
            );
        }
    } else {
        let wide = Some(ui.available_width());
        s.sounds.want |= ui::tone(ui, t("Добавить музыку"), wide, ui::BTN_S).clicked();
        ui.add_space(4.0);
        hint(ui, t("Можно перетащить звуковой файл в окно"));
    }
    if !s.sounds.note.is_empty() {
        ui.add_space(4.0);
        let text = RichText::new(&s.sounds.note).size(ui::TEXT_XS);
        ui::wrapped(ui, text.color(p.warn));
    }
    ui.add_space(16.0);
}

/// Puts music under the whole video, or in the place of the music there.
fn take(s: &mut StudioUi, path: PathBuf, name: String, db: f32) {
    let mut new = Music::new(path, name, s.duration);
    new.level.db = db;
    if let Some(old) = &s.mix.music {
        (new.at, new.end) = (old.at, old.end);
        (new.duck, new.fade, new.looped) = (old.duck, old.fade, old.looped);
    }
    s.mix.music = Some(new);
    // Read again: the file may be another one under the same name.
    s.sounds.music = None;
    s.sounds.note.clear();
}

/// A file of the user; `false` when it has no sound.
pub fn take_file(s: &mut StudioUi, file: &Path) -> bool {
    if !readable(file) {
        s.sounds.note = t("В этом файле нет звука, который умеет читать Windows.").into();
        return false;
    }
    let name = file.file_stem().map(|n| n.to_string_lossy().to_string());
    take(s, file.to_path_buf(), name.unwrap_or_default(), -14.0);
    true
}

type Fetch = (Arc<Progress>, Receiver<Result<(), String>>);

/// The window with the music.
pub struct Shelf {
    pub open: bool,
    dir: PathBuf,
    proxies: fn() -> Vec<String>,
    have: Vec<bool>,
    mood: Option<Mood>,
    job: Option<Fetch>,
    note: String,
    player: Option<(usize, Player)>,
}

impl Shelf {
    pub fn new() -> Self {
        let hooks = crate::app_win::text_hooks();
        Self {
            open: cfg!(debug_assertions) && std::env::var_os("SNAP_SHELF").is_some(),
            dir: hooks.models.with_file_name("music"),
            proxies: hooks.get_proxy,
            have: Vec::new(),
            mood: None,
            job: None,
            note: String::new(),
            player: None,
        }
    }

    pub fn show_up(&mut self) {
        (self.open, self.have) = (true, Vec::new());
    }

    fn close(&mut self) {
        self.open = false;
        self.player = None;
    }

    fn look(&mut self) {
        self.have = TUNES
            .iter()
            .map(|t| self.dir.join(t.file).is_file())
            .collect();
    }

    fn fetch(&mut self, ctx: &egui::Context) {
        let (tx, rx) = channel();
        let progress = Arc::new(Progress::default());
        let (dir, proxies) = (self.dir.clone(), (self.proxies)());
        let (shared, ctx) = (progress.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(music::download(&dir, &proxies, &shared));
            ctx.request_repaint();
        });
        self.note.clear();
        self.job = Some((progress, rx));
    }

    fn poll(&mut self) {
        let Some((progress, rx)) = &self.job else {
            return;
        };
        let done = match rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(done) => done,
            Err(_) => Err(t("Внутренняя ошибка, попробуйте ещё раз").into()),
        };
        if let Err(e) = done
            && !progress.is_cancelled()
        {
            self.note = e;
        }
        self.job = None;
        self.look();
    }

    fn play(&mut self, i: usize) {
        if self.player.take().is_some_and(|p| p.0 == i) {
            return;
        }
        let Some(p) = Player::open(&self.dir.join(TUNES[i].file), None) else {
            self.note = t("Файл мелодии повреждён.").into();
            return;
        };
        p.set_volume(0.6);
        p.play(0.0, 1.0, &[(0.0, TUNES[i].seconds)]);
        self.player = Some((i, p));
    }

    pub fn show(&mut self, ctx: &egui::Context, s: &mut StudioUi) {
        self.poll();
        if !self.open {
            return;
        }
        if self.have.is_empty() {
            self.look();
        }
        let p = ui::pal(ctx);
        let frame = Frame::new()
            .fill(p.main)
            .stroke(Stroke::new(1.0, p.line))
            .corner_radius(14)
            .inner_margin(20);
        let any = self.have.contains(&true);
        let room = ctx.content_rect();
        let wide = if any { 540.0f32 } else { 360.0 }.min(room.width() - 80.0);
        let mut close = false;
        let resp = egui::Modal::new(Id::new("music"))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(wide);
                ui.horizontal(|ui| {
                    let title = t("Музыка для видео");
                    ui.label(RichText::new(title).font(ui::semi(ui::TEXT_M)));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        close = ui::ghost_icon(ui, icon::X, 28.0, t("Закрыть")).clicked();
                    });
                });
                ui.add_space(8.0);
                if any {
                    close |= self.list(ui, s, (room.height() - 300.0).clamp(120.0, 380.0));
                } else {
                    close |= self.empty(ui, s);
                }
            });
        if close || resp.should_close() {
            self.close();
        }
    }

    fn own(&mut self, ui: &mut egui::Ui, s: &mut StudioUi, text: &str) -> bool {
        if !ui::tone(ui, text, None, ui::BTN_S).clicked() {
            return false;
        }
        self.player = None;
        let Some(file) = snapling_win::pick_sound() else {
            return false;
        };
        let ok = take_file(s, Path::new(&file));
        if !ok {
            self.note = std::mem::take(&mut s.sounds.note);
        }
        ok
    }

    /// The download, its progress and what went wrong.
    fn loading(&mut self, ui: &mut egui::Ui) {
        let p = ui::pal(ui.ctx());
        if let Some((progress, _)) = &self.job {
            ui.scope(|ui| ui::download_bar(ui, progress));
            ui.ctx().request_repaint_after(Duration::from_millis(200));
            if ui::tone(ui, t("Отмена"), None, ui::BTN_S).clicked() {
                progress.cancel();
            }
        }
        if !self.note.is_empty() {
            let text = RichText::new(&self.note).size(ui::TEXT_XS).color(p.warn);
            ui::wrapped(ui, text);
        }
    }

    fn empty(&mut self, ui: &mut egui::Ui, s: &mut StudioUi) -> bool {
        let p = ui::pal(ui.ctx());
        ui.spacing_mut().item_spacing.y = 8.0;
        ui.label(RichText::new(t("Библиотека не скачана")).font(ui::semi(ui::TEXT_S)));
        let mb = (music::bytes() as f64 / 1e6).round() as u64;
        let text = tf(
            "Мелодий: {n}, всего {mb} МБ с сайта archive.org. Скачиваются один раз и по вашему нажатию, дальше работают без интернета.",
            &[("n", &TUNES.len()), ("mb", &mb)],
        );
        ui::wrapped(ui, RichText::new(text).color(p.muted));
        ui.add_space(4.0);
        if self.job.is_none() && ui::primary(ui, t("Скачать библиотеку"), None, ui::BTN_S).clicked()
        {
            self.fetch(&ui.ctx().clone());
        }
        self.loading(ui);
        self.own(ui, s, t("Выбрать свой файл"))
    }

    fn list(&mut self, ui: &mut egui::Ui, s: &mut StudioUi, tall: f32) -> bool {
        let p = ui::pal(ui.ctx());
        let mut names = vec![t("Вся")];
        names.extend(Mood::ALL.iter().map(|m| t(m.title())));
        let now = self
            .mood
            .and_then(|m| Mood::ALL.iter().position(|x| *x == m));
        let wide = Some(ui.available_width());
        if let Some(i) = ui::segmented_w(ui, &names, now.map_or(0, |i| i + 1), 28.0, wide) {
            self.mood = i.checked_sub(1).map(|i| Mood::ALL[i]);
        }
        ui.add_space(8.0);
        let (mut play, mut chosen) = (None, None);
        egui::ScrollArea::vertical()
            .id_salt(("tunes", now))
            .max_height(tall)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for (i, tune) in TUNES.iter().enumerate() {
                    if !self.have[i] || self.mood.is_some_and(|m| m != tune.mood) {
                        continue;
                    }
                    let heard = self.player.as_ref().filter(|p| p.0 == i);
                    let at = heard.and_then(|p| p.1.position());
                    let (a, b) = row(ui, tune, at);
                    if a {
                        play = Some(i);
                    }
                    if b {
                        chosen = Some(tune);
                    }
                }
            });
        if self
            .player
            .as_ref()
            .is_some_and(|p| p.1.position().is_none())
        {
            self.player = None;
        }
        if self.player.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        }
        if let Some(i) = play {
            self.note.clear();
            self.play(i);
        }
        ui.add_space(8.0);
        ui.add(egui::Separator::default().spacing(1.0));
        ui.add_space(8.0);
        if self.job.is_some() || !self.note.is_empty() {
            self.loading(ui);
            ui.add_space(4.0);
        }
        let missing = self.have.contains(&false) && self.job.is_none();
        let mut done = false;
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                done = self.own(ui, s, t("Свой файл"));
                if missing && ui::tone(ui, t("Докачать"), None, ui::BTN_S).clicked() {
                    self.fetch(&ui.ctx().clone());
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let text =
                        t("Лицензия CC0: можно использовать где угодно, автора указывать не нужно");
                    ui::wrapped(ui, RichText::new(text).size(ui::TEXT_XS).color(p.muted));
                });
            });
        });
        if let Some(tune) = chosen {
            let path = self.dir.join(tune.file);
            take(s, path, tune.title.into(), tune.db);
            done = true;
        }
        done
    }
}

/// A tune: whether its play button and «Взять» were pressed. `at`: the second heard now.
fn row(ui: &mut egui::Ui, tune: &Tune, at: Option<f64>) -> (bool, bool) {
    let p = ui::pal(ui.ctx());
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return (false, false);
    }
    let over = ease(ui.ctx(), r.id.with("over"), r.contains_pointer());
    let fill = if at.is_some() {
        ACCENT.gamma_multiply(0.16)
    } else {
        p.text.gamma_multiply(0.05 * over)
    };
    ui.painter().rect_filled(rect, 10.0, fill);
    let spot = Rect::from_center_size(pos2(rect.left() + 26.0, rect.center().y), vec2(34.0, 34.0));
    let b = ui.interact(spot, r.id.with("play"), Sense::click());
    let (back, ink, glyph, name) = if at.is_some() {
        (
            ACCENT,
            Color32::from_rgb(0x0E, 0x0E, 0x10),
            icon::PAUSE,
            t("Пауза"),
        )
    } else {
        (p.tone, p.text, icon::PLAY, t("Играть"))
    };
    let paint = ui.painter();
    paint.rect_filled(spot, 8.0, back);
    let font = ui::icon_font(16.0);
    paint.text(spot.center(), Align2::CENTER_CENTER, glyph, font, ink);
    ui::focus_ring(ui, &b, spot, 8.0);
    b.widget_info(|| {
        let name = format!("{name}: {}", tune.title);
        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, name)
    });
    let line = |min: f32, max: f32| {
        Rect::from_min_max(
            pos2(rect.left() + min, rect.top()),
            pos2(rect.right() - max, rect.bottom()),
        )
    };
    let mut text =
        ui.new_child(egui::UiBuilder::new().max_rect(line(54.0, 308.0).shrink2(vec2(0.0, 8.0))));
    text.spacing_mut().item_spacing.y = 2.0;
    ui::short(&mut text, RichText::new(tune.title));
    let about = format!("{} · {}", t(tune.mood.title()), tune.author);
    ui::short(
        &mut text,
        RichText::new(about).size(ui::TEXT_XS).color(p.muted),
    );
    let place = Rect::from_min_max(
        pos2(rect.right() - 296.0, rect.top() + 12.0),
        pos2(rect.right() - 140.0, rect.bottom() - 12.0),
    );
    let digits = tune.wave.as_bytes();
    let heard = at.map(|s| place.left() + (s / tune.seconds) as f32 * place.width());
    wave(ui.painter(), place, |a, _| {
        let k = (a - place.left()) / place.width();
        let i = ((k * digits.len() as f32) as usize).min(digits.len() - 1);
        let v = f32::from(digits[i] - b'0') / 9.0;
        let on = heard.is_some_and(|h| a <= h);
        (
            v * v,
            if on {
                ACCENT
            } else {
                p.muted.gamma_multiply(0.7)
            },
        )
    });
    let time = clock(tune.seconds);
    ui.painter().text(
        pos2(rect.right() - 88.0, rect.center().y),
        Align2::RIGHT_CENTER,
        time.split('.').next().unwrap_or_default(),
        ui::mono(ui::TEXT_XS),
        p.muted,
    );
    let end = line(rect.width() - 80.0, 8.0);
    let side = Layout::right_to_left(Align::Center);
    let mut right = ui.new_child(egui::UiBuilder::new().max_rect(end).layout(side));
    let got = ui::tone(&mut right, t("Взять"), None, 30.0).clicked();
    (b.clicked(), got)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loudest_stays_inside() {
        let v = [0.1, 0.9, 0.2];
        assert_eq!(loudest(&v, 0.0, 0.01), 0.1);
        assert_eq!(loudest(&v, 0.0, 9.0), 0.9);
        assert_eq!(loudest(&v, 5.0, 9.0), 0.0);
        assert_eq!(loudest(&[], 0.0, 1.0), 0.0);
    }
}
