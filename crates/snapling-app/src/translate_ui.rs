//! OCR + translation window, its own process (`snapling --translate <text file>`) like the
//! editor: the model (~250 MB in memory) lives only while the window is open.

use crate::ui;
use eframe::egui::{self, Key, KeyboardShortcut, Modifiers};
use egui_phosphor::regular as icon;
use snapling_core::config::{Config, Online};
use snapling_core::i18n::{t, tf};
use snapling_core::table;
use snapling_translate::Progress;
use snapling_translate::{Direction, LANGS, Lang, Model, detect, lang_name, route, target_for};
use snapling_translate::{one_line, segments};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

pub struct Hooks {
    pub spelling: fn(&str) -> Result<Vec<snapling_core::spelling::Suggestion>, String>,
    pub copy_text: fn(&str) -> Result<(), String>,
    pub warn: fn(&str),
    pub models: PathBuf,
    /// `[translate] online`.
    pub online: Online,
    /// `[translate] target`.
    pub target: String,
    /// Name on the chip.
    pub engine: &'static str,
    pub get_key: fn(Online) -> Option<String>,
    pub set_key: fn(Online, &str) -> Result<(), String>,
    /// Proxies for online requests in order of priority, from Credential Manager: they may hold a password.
    pub get_proxy: fn() -> Vec<String>,
}

type Reply = (u64, Result<String, String>);
enum Job {
    /// id, from, to, text, service and key (`None` = offline).
    Text(u64, Lang, Lang, String, Option<(Online, String)>),
    Fetch(u64, Vec<&'static Direction>, Arc<Progress>),
}

/// `text_only`: the result of recognition, translated only when asked.
pub fn run(file: &Path, hooks: Hooks, text_only: bool) {
    let text = match std::fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) => {
            return (hooks.warn)(&tf(
                "Не удалось открыть текст.\n{0}: {e}",
                &[("e", &e), ("0", &file.display())],
            ));
        }
    };
    crate::remove_handoff(file);
    let cells = file.with_extension("tsv");
    let table = std::fs::read_to_string(&cells).map_or(Vec::new(), |t| table::cells_of(&t));
    crate::remove_handoff(&cells);
    let options = eframe::NativeOptions {
        viewport: ui::viewport_saved(
            if text_only { "text" } else { "translate" },
            t("Snapling — текст и перевод"),
            [400.0, 600.0],
            [360.0, 480.0],
        )
        .with_active(true)
        .with_always_on_top(),
        ..Default::default()
    };
    let warn = hooks.warn;
    let res = eframe::run_native(
        "Snapling translate",
        options,
        Box::new(move |cc| {
            ui::init(cc);
            let mut window = Window::new(text, hooks, text_only, cc.egui_ctx.clone());
            window.as_table = table::is_mostly(&table) && !table.is_empty();
            window.table = table;
            Ok(Box::new(window))
        }),
    );
    if let Err(e) = res {
        warn(&tf("Окно перевода не запустилось.\n{e}", &[("e", &e)]));
    }
}

/// Where to get the API key of the service.
pub fn key_hint(service: Online) -> &'static str {
    match service {
        Online::Yandex => t(
            "Создайте сервисный аккаунт в Yandex Cloud с ролью ai.translate.user и \
             API-ключ для него. Перевод платный.",
        ),
        Online::Google => t(
            "Включите Cloud Translation API в Google Cloud и создайте API-ключ в разделе \
             Credentials. Перевод платный.",
        ),
        _ => t("Ключ есть в аккаунте DeepL → API Keys. Бесплатный ключ оканчивается на «:fx»."),
    }
}

/// Loads each direction's model once and translates requests in order; a key = online.
fn worker(
    models: PathBuf,
    proxy: fn() -> Vec<String>,
    rx: Receiver<Job>,
    tx: Sender<Reply>,
    ctx: egui::Context,
) {
    let mut loaded: Vec<(String, Model)> = Vec::new();
    for job in rx {
        let (id, res) = match job {
            Job::Fetch(id, dirs, progress) => {
                let via = proxy();
                let got = dirs
                    .iter()
                    .try_for_each(|d| snapling_translate::download(&models, d, &via, &progress));
                (id, got.map(|()| String::new()))
            }
            Job::Text(id, from, to, text, Some((service, key))) => {
                let got = snapling_translate::online(service, &key, &text, from, to, &proxy());
                (id, got)
            }
            Job::Text(id, from, to, mut text, None) => {
                let got = (|| {
                    for d in route(from, to) {
                        let name = d.model();
                        if !loaded.iter().any(|(n, _)| *n == name) {
                            if loaded.len() == 2 {
                                loaded.remove(0);
                            }
                            loaded.push((name.clone(), Model::load(&models, d)?));
                        }
                        let (_, m) = loaded
                            .iter_mut()
                            .find(|(n, _)| *n == name)
                            .expect("just loaded");
                        text = m.translate(&text, &|| false)?;
                    }
                    Ok(text)
                })();
                (id, got)
            }
        };
        if tx.send((id, res)).is_err() {
            return;
        }
        ctx.request_repaint();
    }
}

struct Window {
    recognized_original: String,
    spell_source: String,
    spelling: Vec<snapling_core::spelling::Suggestion>,
    spell_rx: Option<Receiver<SpellingReply>>,
    raised: bool,
    opened: std::time::Instant,
    pinned: bool,
    settled: bool,
    spell_status: String,
    show_spelling: bool,
    original: String,
    translation: String,
    from: Lang,
    to: Lang,
    text_only: bool,
    /// The text as cells, empty when it is no table, and whether they are shown.
    table: Vec<Vec<String>>,
    as_table: bool,
    /// Models this pair lacks: the pane asks to download them.
    need: Vec<&'static Direction>,
    /// Id of the model download, apart from `pending`: translating does not lose it.
    fetch_id: Option<u64>,
    /// The source language was chosen by hand.
    from_picked: bool,
    /// The missing model was fetched once without asking; a second miss shows the button.
    auto_fetched: bool,
    fetched: Arc<Progress>,
    hooks: Hooks,
    tx: Sender<Job>,
    rx: Receiver<Reply>,
    /// Id of the newest request; older replies are dropped.
    pending: Option<u64>,
    next_id: u64,
    copied_once: bool,
    status: String,
    /// Where the shown translation came from; `Off` = this device.
    via: Online,
    pending_via: Online,
    /// Replies past the worker, which a model download keeps busy.
    reply: Sender<Reply>,
    /// The way picked in the window; `Off` = on this device.
    mode: Online,
    /// Key being typed (`Some` = the key row is open).
    key_input: Option<String>,
    /// Send confirmation shown; agreed once per window.
    confirm: bool,
    consented: bool,
}

type SpellingReply = (
    String,
    Result<Vec<snapling_core::spelling::Suggestion>, String>,
);

impl Window {
    fn text_changed(&mut self) {
        self.spelling.clear();
        self.spell_status.clear();
        self.status.clear();
        self.pending = None;
        self.translation.clear();
        self.show_spelling = false;
        if !self.from_picked {
            self.from = detect(&self.original);
            self.to = target_for(self.from, &self.hooks.target);
        }
    }

    fn check_spelling(&mut self, ctx: &egui::Context) {
        let (tx, rx) = channel();
        let text = self.original.clone();
        let check = self.hooks.spelling;
        let ctx = ctx.clone();
        self.spell_rx = Some(rx);
        self.spell_status = t("Проверяю по локальному словарю…").into();
        std::thread::spawn(move || {
            let result = check(&text);
            let _ = tx.send((text, result));
            ctx.request_repaint();
        });
    }

    fn poll_spelling(&mut self) {
        let Some(rx) = &self.spell_rx else {
            return;
        };
        match rx.try_recv() {
            Ok((source, result)) => {
                self.spell_rx = None;
                if source != self.original {
                    return;
                }
                self.spell_source = source;
                match result {
                    Ok(suggestions) => {
                        self.spelling = suggestions;
                        self.show_spelling = !self.spelling.is_empty();
                        self.spell_status = if self.spelling.is_empty() {
                            t("Словарь не предложил исправлений. Это не гарантирует точность OCR.")
                                .into()
                        } else {
                            t("Есть варианты исправления. Текст изменится только после выбора.")
                                .into()
                        };
                    }
                    Err(e) => self.spell_status = e,
                }
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.spell_rx = None;
                self.spell_status = t("Проверка слов завершилась с ошибкой").into();
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }

    fn spelling_modal(&mut self, ctx: &egui::Context) {
        if !self.show_spelling {
            return;
        }
        let mut replace = None;
        let mut close = false;
        let resp = egui::Modal::new(egui::Id::new("spelling")).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 64.0).clamp(220.0, 420.0));
            ui::heading(ui, t("Проверка слов OCR"), ui::TEXT_L);
            ui.label(t("Словарь может ошибаться в именах и терминах. Выбери подходящий вариант или оставь слово как есть. Проверяются первые 256 слов."));
            egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                for (i, proposal) in self.spelling.iter().enumerate() {
                    ui.push_id(i, |ui| {
                        ui.label(egui::RichText::new(&proposal.word).strong());
                        ui.horizontal_wrapped(|ui| {
                            for candidate in &proposal.replacements {
                                if ui::tone(ui, candidate, None, ui::BTN_S).clicked() {
                                    replace = Some((i, candidate.clone()));
                                }
                            }
                        });
                        ui.separator();
                    });
                }
            });
            close = ui::primary(ui, t("Готово"), None, ui::BTN_S).clicked();
        });
        if let Some((i, replacement)) = replace {
            let proposal = self.spelling[i].clone();
            if self.original == self.spell_source
                && snapling_core::spelling::apply(&mut self.original, &proposal, &replacement)
            {
                let delta = replacement.len() as isize - proposal.word.len() as isize;
                self.spelling.remove(i);
                for p in &mut self.spelling {
                    if p.start >= proposal.end {
                        p.start = p.start.saturating_add_signed(delta);
                        p.end = p.end.saturating_add_signed(delta);
                    }
                }
                self.spell_source = self.original.clone();
                self.pending = None;
                self.status.clear();
                self.translation.clear();
                self.spell_status =
                    t("Исправление применено. Можно перевести текст заново.").into();
            }
        }
        if close || resp.should_close() || self.spelling.is_empty() {
            self.show_spelling = false;
        }
    }

    fn new(original: String, hooks: Hooks, text_only: bool, ctx: egui::Context) -> Self {
        let (tx, wrx) = channel();
        let (wtx, rx) = channel();
        let (models, proxy) = (hooks.models.clone(), hooks.get_proxy);
        let reply = wtx.clone();
        std::thread::spawn(move || worker(models, proxy, wrx, wtx, ctx));
        let from = detect(&original);
        let mode = hooks.online;
        let mut w = Self {
            recognized_original: original.clone(),
            spell_source: String::new(),
            spelling: Vec::new(),
            spell_rx: None,
            raised: false,
            opened: std::time::Instant::now(),
            pinned: false,
            settled: false,
            spell_status: String::new(),
            show_spelling: false,
            from,
            to: target_for(from, &hooks.target),
            need: Vec::new(),
            fetch_id: None,
            from_picked: false,
            auto_fetched: false,
            fetched: Arc::default(),
            original,
            translation: String::new(),
            text_only,
            table: Vec::new(),
            as_table: false,
            hooks,
            tx,
            rx,
            pending: None,
            next_id: 0,
            copied_once: false,
            status: String::new(),
            via: Online::Off,
            pending_via: Online::Off,
            reply,
            mode,
            key_input: None,
            confirm: false,
            consented: false,
        };
        if !text_only {
            // An online service gets the text only on a press.
            if mode == Online::Off {
                w.request(None);
            } else {
                w.status = tf("Ctrl+Enter — перевести в {0}", &[("0", &mode.name())]);
            }
        }
        w
    }

    fn request(&mut self, key: Option<(Online, String)>) {
        if self.original.trim().is_empty() {
            return;
        }
        self.need.clear();
        if key.is_none() {
            let way = route(self.from, self.to);
            if way.is_empty() {
                self.pending = None;
                self.status = t("Для этой пары нет офлайн-модели, выбери онлайн-сервис").into();
                return;
            }
            self.need = way
                .into_iter()
                .filter(|d| !d.installed(&self.hooks.models))
                .collect();
            if !self.need.is_empty() {
                self.pending = None;
                self.status.clear();
                // The user asked for a translation: the model comes without a second question.
                if !std::mem::replace(&mut self.auto_fetched, true) {
                    self.fetch();
                }
                return;
            }
        }
        self.next_id += 1;
        self.pending = Some(self.next_id);
        self.pending_via = key.as_ref().map_or(Online::Off, |k| k.0);
        self.status = match &key {
            Some((service, _)) => tf("Отправляю в {0}…", &[("0", &service.name())]),
            None => t("Перевожу офлайн…").into(),
        };
        // The offline model glues wrapped lines itself; a service gets them glued.
        let text = if key.is_some() {
            segments(&self.original).join("\n")
        } else {
            self.original.clone()
        };
        let job = Job::Text(self.next_id, self.from, self.to, text, key);
        let _ = self.tx.send(job);
    }

    /// This one text through MyMemory while the model is on the way; the setting stays.
    fn via_mymemory(&mut self, ctx: &egui::Context) {
        self.need.clear();
        self.translation.clear();
        self.next_id += 1;
        let id = self.next_id;
        self.pending = Some(id);
        self.pending_via = Online::Mymemory;
        self.status = tf("Отправляю в {0}…", &[("0", &Online::Mymemory.name())]);
        let text = segments(&self.original).join("\n");
        let (from, to, proxy) = (self.from, self.to, self.hooks.get_proxy);
        let (tx, ctx) = (self.reply.clone(), ctx.clone());
        std::thread::spawn(move || {
            let got = snapling_translate::online(Online::Mymemory, "", &text, from, to, &proxy());
            let _ = tx.send((id, got));
            ctx.request_repaint();
        });
    }

    fn fetch(&mut self) {
        self.next_id += 1;
        self.fetch_id = Some(self.next_id);
        self.status = t("Скачиваю модель…").into();
        self.fetched = Arc::default();
        self.fetched
            .plan(self.need.len() * snapling_translate::FILES.len());
        let job = Job::Fetch(self.next_id, self.need.clone(), self.fetched.clone());
        let _ = self.tx.send(job);
    }

    /// Service button: key first, then a one-time confirmation, then the send.
    fn send_online(&mut self) {
        let service = self.hooks.online;
        let key = if service.needs_key() {
            (self.hooks.get_key)(service)
        } else {
            Some(String::new())
        };
        match key {
            None => self.key_input = Some(String::new()),
            Some(_) if !self.consented => self.confirm = true,
            Some(key) => self.request(Some((service, key))),
        }
    }

    /// Again the same way after the languages changed.
    fn redo(&mut self) {
        if self.mode == Online::Off {
            self.request(None);
        } else {
            self.send_online();
        }
    }

    /// Picks how to translate, for the next windows too.
    fn set_mode(&mut self, mode: Online) {
        self.mode = mode;
        self.hooks.online = mode;
        self.consented = false;
        let path = ui::config_path();
        if let Err(e) = Config::update(&path, "translate", "online", mode.key()) {
            return self.status = e;
        }
        self.redo();
    }

    fn mode_combo(&mut self, ui: &mut egui::Ui) {
        let name = |m: Online| match m {
            Online::Off => t("На устройстве"),
            _ => m.name(),
        };
        let mut picked = None;
        egui::ComboBox::from_id_salt("mode")
            .selected_text(name(self.mode))
            .width(150.0)
            .show_ui(ui, |ui| {
                for m in Online::ALL {
                    if ui.selectable_label(self.mode == m, name(m)).clicked() {
                        picked = Some(m);
                    }
                }
            });
        if let Some(m) = picked.filter(|m| *m != self.mode) {
            self.set_mode(m);
        }
    }

    fn copy(&mut self) {
        self.status = match (self.hooks.copy_text)(&self.translation) {
            Ok(()) => t("Перевод скопирован в буфер").into(),
            Err(e) => tf("Не удалось скопировать: {e}", &[("e", &e)]),
        };
    }

    fn key_row(&mut self, ctx: &egui::Context) {
        let Some(key) = &mut self.key_input else {
            return;
        };
        let service = self.hooks.online;
        let mut save = false;
        let resp = egui::Modal::new(egui::Id::new("online-key")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui::heading(
                ui,
                &tf("Ключ {0} API", &[("0", &service.name())]),
                ui::TEXT_L,
            );
            ui.label(key_hint(service));
            ui.label(
                egui::RichText::new(t(
                    "Хранится в диспетчере учётных данных Windows, не в файлах.",
                ))
                .small()
                .color(ui::pal(ctx).muted),
            );
            let r = ui.add(egui::TextEdit::singleline(key).password(true));
            // Asking on every frame would hide the Enter that leaves the field.
            if !r.has_focus() && !r.lost_focus() {
                r.request_focus();
            }
            ui.horizontal(|ui| {
                save = ui::primary(ui, t("Сохранить"), None, ui::BTN_S).clicked()
                    || (r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)));
                if ui::tone(ui, t("Отмена"), None, ui::BTN_S).clicked() {
                    ui.close();
                }
            });
        });
        if save && !key.trim().is_empty() {
            let key = key.trim().to_string();
            self.key_input = None;
            match (self.hooks.set_key)(service, &key) {
                Ok(()) => self.send_online(),
                Err(e) => self.status = e,
            }
        } else if resp.should_close() {
            self.key_input = None;
        }
    }

    fn confirm_modal(&mut self, ctx: &egui::Context) {
        if !self.confirm {
            return;
        }
        let chars = self.original.chars().count();
        let name = self.hooks.online.name();
        let mut send = false;
        let resp = egui::Modal::new(egui::Id::new("online-confirm")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui::heading(ui, &tf("Отправить в {0}?", &[("0", &name)]), ui::TEXT_L);
            ui.label(tf(
                "Текст ({chars} символов) уйдёт на сервер {0} для перевода. Офлайн-перевод ничего \
                 не отправляет.",
                &[("chars", &chars), ("0", &name)],
            ));
            if self.hooks.online == Online::Mymemory {
                ui.label(t(
                    "Это бесплатный общий сервис. Не отправляй ему пароли и личное.",
                ));
            }
            ui.horizontal(|ui| {
                send = ui::primary(ui, t("Отправить"), None, ui::BTN_S).clicked();
                if ui::tone(ui, t("Отмена"), None, ui::BTN_S).clicked() {
                    ui.close();
                }
            });
        });
        if send {
            self.confirm = false;
            self.consented = true;
            self.send_online();
        } else if resp.should_close() {
            self.confirm = false;
        }
    }

    fn poll(&mut self) {
        while let Ok((id, res)) = self.rx.try_recv() {
            if Some(id) == self.fetch_id {
                self.fetch_id = None;
                match res {
                    // Unless MyMemory has translated this text or still may.
                    Ok(_)
                        if self.mode == Online::Off
                            && self.pending.is_none()
                            && (!self.need.is_empty() || self.translation.is_empty()) =>
                    {
                        self.request(None)
                    }
                    Ok(_) => {
                        self.need.clear();
                        if self.pending.is_none() {
                            self.status.clear();
                        }
                    }
                    Err(e) => self.status = tf("Не удалось скачать модель: {e}", &[("e", &e)]),
                }
                continue;
            }
            if Some(id) != self.pending {
                continue;
            }
            self.pending = None;
            match res {
                Ok(t) => {
                    self.translation = t;
                    self.via = self.pending_via;
                    self.status.clear();
                    // A debug preview must not touch the real clipboard.
                    if !self.copied_once && std::env::var_os("SNAP_PREVIEW").is_none() {
                        self.copied_once = true;
                        self.copy();
                    }
                }
                // MyMemory failed after the download had finished: the model can do it.
                Err(_)
                    if self.mode == Online::Off
                        && self.pending_via == Online::Mymemory
                        && self.fetch_id.is_none()
                        && route(self.from, self.to)
                            .iter()
                            .all(|d| d.installed(&self.hooks.models)) =>
                {
                    self.request(None)
                }
                Err(e) => self.status = tf("Ошибка перевода: {e}", &[("e", &e)]),
            }
        }
    }
}

impl Window {
    fn swap(&mut self) {
        std::mem::swap(&mut self.from, &mut self.to);
        self.from_picked = true;
        self.redo();
    }

    fn lang_combo(ui: &mut egui::Ui, id: &str, lang: &mut Lang, width: f32) -> bool {
        let mut changed = false;
        egui::ComboBox::from_id_salt(id)
            .selected_text(lang_name(lang))
            .width(width)
            .show_ui(ui, |ui| {
                for (code, _) in LANGS {
                    if ui
                        .selectable_label(*lang == code, lang_name(code))
                        .clicked()
                    {
                        *lang = code;
                        changed = true;
                    }
                }
            });
        changed
    }

    /// Lines joined with spaces: OCR keeps the layout's line breaks.
    fn one_line(&mut self) {
        self.original = one_line(&self.original);
        self.text_changed();
    }

    fn copy_table(&mut self) {
        self.status = match (self.hooks.copy_text)(&table::tsv(&self.table)) {
            Ok(()) => t("Таблица скопирована, вставляйте в Excel").into(),
            Err(e) => tf("Не удалось скопировать: {e}", &[("e", &e)]),
        };
    }

    /// The cells read-only, with lines between them; scrolls both ways.
    fn table_view(&self, ui: &mut egui::Ui, high: f32) {
        let p = ui::pal(ui.ctx());
        let columns = self.table.first().map_or(0, Vec::len);
        egui::Frame::new()
            .fill(p.well)
            .stroke(egui::Stroke::new(1.0, p.line))
            .corner_radius(10)
            .inner_margin(egui::Margin::symmetric(0, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::both()
                    .auto_shrink(false)
                    .max_height(high)
                    .show(ui, |ui| {
                        egui::Grid::new("cells")
                            .num_columns(columns)
                            .striped(true)
                            .spacing([18.0, 10.0])
                            .show(ui, |ui| {
                                for (i, row) in self.table.iter().enumerate() {
                                    for (j, cell) in row.iter().enumerate() {
                                        let color = if i == 0 { p.muted } else { p.soft };
                                        ui.horizontal(|ui| {
                                            if j == 0 {
                                                ui.add_space(12.0);
                                            }
                                            let text = egui::RichText::new(cell);
                                            ui.label(text.size(ui::TEXT_S).color(color));
                                        });
                                    }
                                    ui.end_row();
                                }
                            });
                    });
            });
    }

    fn copy_original(&mut self) {
        self.status = match (self.hooks.copy_text)(&self.original) {
            Ok(()) => t("Текст скопирован в буфер").into(),
            Err(e) => tf("Не удалось скопировать: {e}", &[("e", &e)]),
        };
    }
}

impl eframe::App for Window {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.poll();
        let ctx = ui.ctx().clone();
        if !self.raised {
            ui::focus_result(&ctx, frame);
            self.raised = true;
        }
        if !self.settled && self.opened.elapsed() >= std::time::Duration::from_millis(500) {
            self.settled = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(if self.pinned {
                egui::WindowLevel::AlwaysOnTop
            } else {
                egui::WindowLevel::Normal
            }));
        } else if !self.settled {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        self.poll_spelling();
        let modal = self.show_spelling || self.key_input.is_some() || self.confirm;
        self.spelling_modal(&ctx);
        ui::preview(&ctx);
        ui::remember_window(&ctx, if self.text_only { "text" } else { "translate" });
        let (run, copy, close) = ctx.input_mut(|i| {
            (
                !modal
                    && i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Enter)),
                !modal
                    && i.consume_shortcut(&KeyboardShortcut::new(
                        Modifiers::COMMAND | Modifiers::SHIFT,
                        Key::C,
                    )),
                !modal && i.consume_key(Modifiers::NONE, Key::Escape),
            )
        });
        if close {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ui::frame_edges(&ctx);
        let p = ui::pal(&ctx);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.main).inner_margin(16))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 14.0;
                let width = ui.available_width();
                let top = egui::Rect::from_min_size(ui.max_rect().min, egui::vec2(width, 32.0));
                ui::drag_area(ui, top);
                ui.horizontal(|ui| {
                    ui::heading(ui, t("Текст"), ui::TEXT_M);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui::ghost_icon(ui, icon::X, 32.0, t("Закрыть")).clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        if ui.selectable_label(self.pinned, t("Поверх окон")).clicked() {
                            self.pinned = !self.pinned;
                            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                                if self.pinned {
                                    egui::WindowLevel::AlwaysOnTop
                                } else {
                                    egui::WindowLevel::Normal
                                },
                            ));
                        }
                        egui::Frame::new()
                            .fill(p.ghost)
                            .corner_radius(10)
                            .inner_margin(egui::Margin::symmetric(9, 3))
                            .show(ui, |ui| {
                                let t = egui::RichText::new(self.hooks.engine).size(ui::TEXT_XS);
                                ui.label(t.color(p.muted));
                            });
                    });
                });
                let gap = ui.spacing().item_spacing.y;
                if self.text_only && !self.table.is_empty() {
                    ui.horizontal(|ui| {
                        let items = [t("Текст"), t("Таблица")];
                        let now = usize::from(self.as_table);
                        if let Some(i) = ui::segmented(ui, &items, now, 32.0) {
                            self.as_table = i == 1;
                            self.status.clear();
                        }
                        let (r, c) = (self.table.len(), self.table[0].len());
                        let size = tf("строк {r}, колонок {c}", &[("r", &r), ("c", &c)]);
                        ui.label(egui::RichText::new(size).size(ui::TEXT_XS).color(p.muted));
                    });
                }
                if self.text_only && self.as_table {
                    let high = (ui.available_height() - 40.0 - 40.0 - gap * 2.0).max(60.0);
                    self.table_view(ui, high);
                    if ui::primary(ui, t("Копировать таблицу"), Some(width), 40.0).clicked()
                    {
                        self.copy_table();
                    }
                    let status = egui::RichText::new(&self.status);
                    ui.label(status.size(ui::TEXT_XS).color(p.muted));
                    return;
                }
                let high = if self.text_only {
                    (ui.available_height() - 40.0 - 38.0 - 72.0 - gap * 4.0).max(60.0)
                } else {
                    104.0
                };
                let edited = ui
                    .add_sized(
                        [width, high],
                        egui::TextEdit::multiline(&mut self.original)
                            .margin(egui::Margin::symmetric(14, 12)),
                    )
                    .changed();
                if edited {
                    self.text_changed();
                }
                ui.horizontal_wrapped(|ui| {
                    let free = self.spell_rx.is_none();
                    if ui
                        .add_enabled_ui(free, |ui| {
                            ui::tone(ui, t("Проверить слова"), None, ui::BTN_S)
                        })
                        .inner
                        .clicked()
                    {
                        self.check_spelling(&ctx);
                    }
                    let edited = self.original != self.recognized_original;
                    if ui
                        .add_enabled_ui(edited, |ui| {
                            ui::tone(ui, t("Вернуть OCR"), None, ui::BTN_S)
                        })
                        .inner
                        .clicked()
                    {
                        self.original = self.recognized_original.clone();
                        self.text_changed();
                    }
                    if !self.text_only
                        && ui::tone(ui, t("Перевести заново"), None, ui::BTN_S).clicked()
                    {
                        self.redo();
                    }
                });
                ui.label(
                    egui::RichText::new(&self.spell_status)
                        .size(ui::TEXT_XS)
                        .color(p.muted),
                );
                ui.horizontal(|ui| {
                    let line = 118.0;
                    if ui::primary(ui, t("Копировать текст"), Some(width - line - 8.0), 40.0)
                        .clicked()
                    {
                        self.copy_original();
                    }
                    if ui::tone(ui, t("В одну строку"), Some(line), 40.0).clicked() {
                        self.one_line();
                    }
                });
                if self.text_only {
                    let mut go = false;
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            go = ui::tone(ui, t("Перевести"), None, 38.0).clicked();
                            ui.with_layout(
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    let t = egui::RichText::new(&self.status)
                                        .size(ui::TEXT_XS)
                                        .color(p.muted);
                                    ui.add(egui::Label::new(t).truncate());
                                },
                            );
                        });
                    });
                    if go {
                        self.text_only = false;
                        self.redo();
                    }
                    return;
                }
                ui.horizontal(|ui| {
                    ui.spacing_mut().interact_size.y = ui::BTN_S;
                    ui::heading(ui, t("Перевод"), ui::TEXT_M);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        self.mode_combo(ui);
                    });
                });
                let row = egui::vec2(width, ui::BTN_L);
                let center = egui::Layout::left_to_right(egui::Align::Center);
                ui.allocate_ui_with_layout(row, center, |ui| {
                    // The lists as high as the button between them, or they sit lower.
                    ui.spacing_mut().interact_size.y = ui::BTN_L;
                    let w = (width - ui::BTN_L - ui.spacing().item_spacing.x * 2.0) / 2.0;
                    let a = Self::lang_combo(ui, "from", &mut self.from, w);
                    let b = ui::ghost_icon(ui, icon::ARROWS_LEFT_RIGHT, 36.0, t("Поменять языки"));
                    let c = Self::lang_combo(ui, "to", &mut self.to, w);
                    self.from_picked |= a;
                    if c {
                        self.hooks.target = self.to.to_string();
                        let path = ui::config_path();
                        let _ = Config::update(&path, "translate", "target", self.to);
                    }
                    if b.clicked() {
                        self.swap();
                    } else if a || c {
                        self.redo();
                    }
                });
                let foot = 38.0 + ui.spacing().item_spacing.y;
                let h = ui.available_height() - foot;
                egui::Frame::new()
                    .fill(p.tone)
                    .stroke(egui::Stroke::new(1.0, ui::ACCENT.gamma_multiply(0.45)))
                    .corner_radius(12)
                    .inner_margin(egui::Margin::symmetric(14, 12))
                    .show(ui, |ui| {
                        ui.set_width(width - 28.0);
                        ui.set_height(h - 24.0);
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            let fetching = self.fetch_id.is_some();
                            if !self.need.is_empty() && fetching {
                                let mb: u32 = self.need.iter().map(|d| d.mb).sum();
                                ui.add_space(ui.available_height() / 3.0);
                                ui.vertical_centered(|ui| {
                                    ui.label(tf(
                                        "Скачиваю модель перевода, ~{0} МБ. Это один раз, \
                                         дальше всё работает без интернета.",
                                        &[("0", &mb)],
                                    ));
                                });
                                ui.add_space(8.0);
                                ui::centered_download(ui, &self.fetched, 320.0);
                                ui.add_space(8.0);
                                ui.horizontal_wrapped(|ui| {
                                    if ui::tone(ui, t("Отмена"), None, ui::BTN_S).clicked() {
                                        self.fetched.cancel();
                                        self.fetch_id = None;
                                        self.status = t("Загрузка отменена").into();
                                    }
                                    if ui::tone(ui, t("Через MyMemory"), None, ui::BTN_S).clicked()
                                    {
                                        self.via_mymemory(&ctx);
                                    }
                                });
                                let note = t("Текст уйдёт на сервер MyMemory");
                                ui.label(
                                    egui::RichText::new(note).size(ui::TEXT_XS).color(p.muted),
                                );
                                return;
                            }
                            if !self.need.is_empty() {
                                let mb: u32 = self.need.iter().map(|d| d.mb).sum();
                                ui.label(tf(
                                    "Для этого перевода нужна модель, ~{0} МБ. После скачивания \
                                     всё работает без интернета. Или выбери онлайн-сервис выше.",
                                    &[("0", &mb)],
                                ));
                                let (label, free) = if fetching {
                                    (t("Скачиваю…"), false)
                                } else {
                                    (t("Скачать"), true)
                                };
                                let r = ui
                                    .add_enabled_ui(free, |ui| ui::primary(ui, label, None, 36.0));
                                if r.inner.clicked() {
                                    self.fetch();
                                }
                                if fetching {
                                    ui.add_space(8.0);
                                    ui::download_bar(ui, &self.fetched);
                                }
                                return;
                            }
                            let mut view = self.translation.as_str();
                            ui.add(
                                egui::TextEdit::multiline(&mut view)
                                    .frame(egui::Frame::NONE)
                                    .desired_width(f32::INFINITY),
                            );
                        });
                    });
                ui.horizontal(|ui| {
                    let via = if !self.status.is_empty() {
                        self.status.clone()
                    } else if self.via != Online::Off {
                        tf("{0} · онлайн", &[("0", &self.via.name())])
                    } else {
                        t("OPUS-MT · без интернета").into()
                    };
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_enabled_ui(!self.translation.is_empty(), |ui| {
                            if ui::tone(ui, t("Копировать перевод"), None, 38.0)
                                .on_hover_text("Ctrl+Shift+C")
                                .clicked()
                            {
                                self.copy();
                            }
                        });
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let t = egui::RichText::new(via).size(ui::TEXT_XS).color(p.muted);
                            ui.add(egui::Label::new(t).truncate());
                        });
                    });
                });
            });
        if run && !self.text_only {
            self.redo();
        }
        self.key_row(&ctx);
        self.confirm_modal(&ctx);
        if copy && !self.translation.is_empty() {
            self.copy();
        }
    }
}
