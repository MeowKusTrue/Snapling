//! Subtitles from speech: the model download, recognition off the UI thread and the list of lines
//! that are edited in place.
use crate::studio_panel::section;
use crate::studio_timeline::{Pick, clock};
use crate::studio_ui::{StudioUi, ease};
use crate::ui::{self, ACCENT};
use eframe::egui::{self, Align2, Id, Key, Modifiers, RichText, Sense, TextEdit, pos2, vec2};
use egui_phosphor::regular as icon;
use snapling_core::captions;
use snapling_core::i18n::{t, tf};
use snapling_core::look::Word;
use snapling_translate::Progress;
use snapling_translate::speech::{self, SpeechModel};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Duration;

const ROW: f32 = 32.0;

enum Job {
    Fetch(Arc<Progress>, Receiver<Result<(), String>>),
    Listen {
        part: Arc<AtomicU32>,
        stop: Arc<AtomicBool>,
        rx: Receiver<Result<Vec<Word>, String>>,
    },
}

pub struct Speech {
    src: PathBuf,
    models: PathBuf,
    proxies: fn() -> Vec<String>,
    model: SpeechModel,
    have: bool,
    job: Option<Job>,
    note: String,
    /// The first word of the line being edited and its text.
    typing: Option<(usize, String)>,
    /// The line scrolled to last.
    shown: Option<usize>,
}

fn listen(
    src: &Path,
    models: &Path,
    model: SpeechModel,
    report: impl Fn(f32) -> bool,
) -> Result<Vec<Word>, String> {
    let mono = snapling_win::play::speech_pcm(src, |f| report(f * 0.2))?;
    speech::Speech::load(models, model)?.words(&mono, |f| report(0.2 + f * 0.8))
}

impl Speech {
    pub fn new(src: &Path) -> Self {
        let hooks = crate::app_win::text_hooks();
        let model = SpeechModel::ALL
            .into_iter()
            .find(|m| m.installed(&hooks.models))
            .unwrap_or(SpeechModel::Russian);
        Self {
            src: src.to_path_buf(),
            have: model.installed(&hooks.models),
            models: hooks.models,
            proxies: hooks.get_proxy,
            model,
            job: None,
            note: String::new(),
            typing: None,
            shown: None,
        }
    }

    pub fn idle(&self) -> bool {
        self.job.is_none()
    }

    pub fn typing(&self) -> bool {
        self.typing.is_some()
    }

    /// The words were replaced: the open line is not theirs any more.
    pub fn forget(&mut self) {
        self.typing = None;
    }

    /// Puts the text being typed into its line.
    pub fn flush(&mut self, s: &mut StudioUi) {
        if let Some((w, typed)) = self.typing.take()
            && let Some(range) = captions::groups(&s.words, captions::per(&s.look.caps))
                .into_iter()
                .find(|g| g.start == w)
        {
            captions::set_text(&mut s.words, range, &typed);
        }
    }

    pub fn ready(&self) -> bool {
        self.have
    }

    pub fn start(&mut self, ctx: &egui::Context) {
        if self.job.is_some() || !self.have {
            return;
        }
        let (tx, rx) = channel();
        let part = Arc::new(AtomicU32::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (src, models, model) = (self.src.clone(), self.models.clone(), self.model);
        let (done, halt, ctx) = (part.clone(), stop.clone(), ctx.clone());
        std::thread::spawn(move || {
            let report = |f: f32| {
                done.store((f * 1000.0) as u32, Ordering::Relaxed);
                ctx.request_repaint();
                !halt.load(Ordering::Relaxed)
            };
            let _ = tx.send(listen(&src, &models, model, report));
            ctx.request_repaint();
        });
        self.note.clear();
        self.job = Some(Job::Listen { part, stop, rx });
    }

    fn fetch(&mut self, ctx: &egui::Context) {
        let (tx, rx) = channel();
        let progress = Arc::new(Progress::default());
        let (models, model, proxies) = (self.models.clone(), self.model, (self.proxies)());
        let (shared, ctx) = (progress.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(model.download(&models, &proxies, &shared));
            ctx.request_repaint();
        });
        self.note.clear();
        self.job = Some(Job::Fetch(progress, rx));
    }

    pub fn cancel(&mut self) {
        match self.job.take() {
            Some(Job::Fetch(progress, _)) => progress.cancel(),
            Some(Job::Listen { stop, .. }) => stop.store(true, Ordering::Relaxed),
            None => {}
        }
    }

    /// `true` when `s` got new words.
    pub fn poll(&mut self, ctx: &egui::Context, s: &mut StudioUi) -> bool {
        let broken = || t("Внутренняя ошибка, попробуйте ещё раз").to_string();
        match &self.job {
            None => {}
            Some(Job::Fetch(_, rx)) => match rx.try_recv() {
                Err(TryRecvError::Empty) => {}
                done => {
                    self.job = None;
                    self.have = self.model.installed(&self.models);
                    match done {
                        Ok(Ok(())) => self.start(ctx),
                        Ok(Err(e)) => self.note = e,
                        Err(_) => self.note = broken(),
                    }
                }
            },
            Some(Job::Listen { rx, .. }) => match rx.try_recv() {
                Err(TryRecvError::Empty) => {}
                done => {
                    self.job = None;
                    match done {
                        Ok(Ok(words)) if words.is_empty() => {
                            self.note = t("Речь не найдена").into();
                        }
                        Ok(Ok(words)) => {
                            s.words = words;
                            s.look.caps.on = true;
                            self.typing = None;
                            return true;
                        }
                        Ok(Err(e)) => self.note = e,
                        Err(_) => self.note = broken(),
                    }
                }
            },
        }
        false
    }

    /// Recognition and the list; the answer is where a click asked to go. `srt` writes the file.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        s: &mut StudioUi,
        pick: &mut Pick,
        pos: f64,
        srt: &mut bool,
    ) -> Option<f64> {
        let ctx = ui.ctx().clone();
        let p = ui::pal(&ctx);
        section(ui, t("Распознавание"), "", |ui| {
            self.source(ui, s)
        });
        if s.words.is_empty() {
            return None;
        }
        let mut seek = None;
        section(ui, t("Текст"), t("правится"), |ui| {
            seek = self.list(ui, s, pick, pos);
            ui.horizontal(|ui| {
                *srt = ui::tone(ui, t("Скачать .srt"), None, ui::BTN_S).clicked();
                if ui::tone(ui, t("Очистить"), None, ui::BTN_S).clicked() {
                    s.words.clear();
                    self.typing = None;
                }
            });
            let hint = t("Времена в .srt совпадают с сохранённым видео");
            ui::wrapped(ui, RichText::new(hint).size(ui::TEXT_XS).color(p.muted));
        });
        seek
    }

    fn source(&mut self, ui: &mut egui::Ui, s: &StudioUi) {
        let ctx = ui.ctx().clone();
        let p = ui::pal(&ctx);
        let quiet = |s: &str| RichText::new(s).size(ui::TEXT_XS).color(p.muted);
        let mut cancel = false;
        match &self.job {
            Some(Job::Fetch(progress, _)) => {
                ui.scope(|ui| ui::download_bar(ui, progress));
                cancel = ui::tone(ui, t("Отмена"), None, ui::BTN_S).clicked();
            }
            Some(Job::Listen { part, .. }) => {
                let done = part.load(Ordering::Relaxed) as f32 / 1000.0;
                let bar = egui::ProgressBar::new(done).desired_height(6.0);
                ui.add(bar.fill(ACCENT));
                let n = (done * 100.0) as u32;
                ui.label(quiet(&tf("Слушаю речь: {n} %", &[("n", &n)])));
                cancel = ui::tone(ui, t("Отмена"), None, ui::BTN_S).clicked();
                ctx.request_repaint_after(Duration::from_millis(200));
            }
            None => {
                for m in SpeechModel::ALL {
                    if ui.radio(self.model == m, m.title()).clicked() {
                        self.model = m;
                        self.have = m.installed(&self.models);
                        self.note.clear();
                    }
                }
                if self.have {
                    let again = if s.words.is_empty() {
                        t("Распознать речь")
                    } else {
                        t("Распознать заново")
                    };
                    if ui::tone(ui, again, None, ui::BTN_S).clicked() {
                        self.start(&ctx);
                    }
                } else {
                    let mb = self.model.bytes() / 1_000_000;
                    let text = tf(
                        "Нужна модель, {n} МБ. Скачивается один раз. Звук остаётся на компьютере.",
                        &[("n", &mb)],
                    );
                    ui::wrapped(ui, quiet(&text));
                    ui::wrapped(ui, quiet(self.model.license()));
                    let text = tf("Скачать, {n} МБ", &[("n", &mb)]);
                    if ui::primary(ui, &text, None, ui::BTN_S).clicked() {
                        self.fetch(&ctx);
                    }
                }
            }
        }
        if cancel {
            self.cancel();
        }
        if !self.note.is_empty() {
            let text = RichText::new(&self.note).size(ui::TEXT_XS).color(p.warn);
            ui::wrapped(ui, text);
        }
    }

    fn list(
        &mut self,
        ui: &mut egui::Ui,
        s: &mut StudioUi,
        pick: &mut Pick,
        pos: f64,
    ) -> Option<f64> {
        let ctx = ui.ctx().clone();
        let p = ui::pal(&ctx);
        let list = captions::groups(&s.words, captions::per(&s.look.caps));
        let mut seek = None;
        let mut done = None;
        let mut seen = false;
        let mut back = None;
        if self
            .typing
            .as_ref()
            .is_some_and(|w| !list.iter().any(|g| g.start == w.0))
        {
            self.typing = None;
        }
        ui.spacing_mut().item_spacing.y = 6.0;
        for (n, g) in list.iter().enumerate() {
            let size = vec2(ui.available_width(), ROW);
            let (rect, r) = ui.allocate_exact_size(size, Sense::click());
            let picked = matches!(*pick, Pick::Line(w) if g.contains(&w));
            if picked && self.shown != Some(g.start) {
                self.shown = Some(g.start);
                ui.scroll_to_rect(rect, None);
            }
            if !ui.is_rect_visible(rect) {
                continue;
            }
            let (from, to) = captions::span(&s.words, &list, n);
            let now = (from..to).contains(&pos);
            let on = ease(&ctx, Id::new(("words-line", n)), picked || now);
            let quiet = p.text.gamma_multiply(if r.hovered() { 0.09 } else { 0.05 });
            let fill = quiet.lerp_to_gamma(ACCENT.gamma_multiply(0.16), on);
            ui.painter().rect_filled(rect, 8.0, fill);
            let left = pos2(rect.left() + 10.0, rect.center().y);
            let stamp = clock(from);
            let wide = ui
                .painter()
                .text(left, Align2::LEFT_CENTER, stamp, ui::mono(11.0), p.muted)
                .right();
            let mut room = rect.shrink2(vec2(8.0, 4.0));
            room.min.x = wide + 10.0;
            if s.pinned(g) {
                let side = vec2(24.0, ROW);
                let pin = egui::Rect::from_min_size(pos2(rect.right() - side.x, rect.top()), side);
                room.max.x = pin.left();
                let tip = t("Вернуть на общее место");
                let r = ui.interact(pin, r.id.with("pin"), Sense::click());
                let font = ui::icon_font(14.0);
                let mid = pin.center();
                ui.painter()
                    .text(mid, Align2::CENTER_CENTER, icon::PUSH_PIN, font, ACCENT);
                ui::focus_ring(ui, &r, pin, 8.0);
                r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, tip));
                if r.on_hover_text(tip).clicked() {
                    back = Some(g.clone());
                }
            }
            let text = || {
                let said: Vec<&str> = s.words[g.clone()].iter().map(|w| w.text.as_str()).collect();
                said.join(" ")
            };
            let id = Id::new("words-edit");
            if let Some((w, typed)) = &mut self.typing
                && *w == g.start
            {
                seen = true;
                let edit = TextEdit::singleline(typed)
                    .id(id)
                    .frame(egui::Frame::NONE)
                    .margin(egui::Margin::ZERO)
                    .vertical_align(egui::Align::Center)
                    .desired_width(room.width());
                let r = ui.place(room, edit);
                let esc = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
                if esc || r.lost_focus() {
                    done = Some((!esc).then(|| (g.clone(), typed.clone())));
                }
                continue;
            }
            let font = egui::FontId::proportional(ui::TEXT_S);
            let mut job = egui::text::LayoutJob {
                break_on_newline: false,
                ..Default::default()
            };
            for (i, w) in s.words[g.clone()].iter().enumerate() {
                let color = p.text.gamma_multiply(if s.gone(w) { 0.35 } else { 1.0 });
                let gap = if i == 0 { "" } else { " " };
                let format = egui::TextFormat::simple(font.clone(), color);
                job.append(&format!("{gap}{}", w.text), 0.0, format);
            }
            job.wrap = egui::text::TextWrapping::truncate_at_width(room.width());
            let galley = ui.painter().layout_job(job);
            let at = pos2(room.left(), rect.center().y - galley.size().y / 2.0);
            ui.painter().galley(at, galley, p.text);
            r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, text()));
            ui::focus_ring(ui, &r, rect, 8.0);
            if r.clicked() {
                seen = true;
                if let Some((w, typed)) = self.typing.replace((g.start, text()))
                    && let Some(open) = list.iter().find(|g| g.start == w)
                {
                    done = Some(Some((open.clone(), typed)));
                }
                ctx.memory_mut(|m| m.request_focus(id));
                *pick = Pick::Line(g.start);
                self.shown = Some(g.start);
                seek = Some(from);
            }
        }
        if let Some(line) = back {
            s.unpin(line);
        }
        if let Some(change) = done {
            let mut keep = false;
            if let Some((range, typed)) = change {
                let (before, line) = (s.words.len(), range.start);
                captions::set_text(&mut s.words, range, &typed);
                // Another line was clicked; it stays open while the lines are the same.
                keep = s.words.len() == before && self.typing.as_ref().is_some_and(|w| w.0 != line);
            }
            if !keep {
                self.typing = None;
            }
        } else if !seen {
            self.flush(s);
        }
        seek
    }
}

impl Drop for Speech {
    fn drop(&mut self) {
        self.cancel();
    }
}
