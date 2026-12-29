//! Gallery page of the app window: a grid of shots, a panel for the selected one and a view
//! over the whole page.

use crate::photo_ui::Photo;
use crate::ui;
use eframe::egui::{
    self, ColorImage, Frame, Key, Margin, Rect, RichText, Sense, TextEdit, TextureHandle,
    TextureOptions, UiBuilder, pos2, vec2,
};
use egui_phosphor::regular as icon;
use snapling_core::history::{self, Entry};
use snapling_core::i18n::{t, tf};
use snapling_core::storage;
use std::collections::{HashMap, HashSet};
use std::f32::consts::FRAC_PI_2;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

type Cancel = Arc<Mutex<HashSet<String>>>;

fn thumbs_dir() -> PathBuf {
    let env = if cfg!(windows) {
        "LOCALAPPDATA"
    } else {
        "CACHE"
    };
    crate::app_dir(env).join("thumbs")
}

#[derive(Clone)]
pub struct Hooks {
    pub file: PathBuf,
    /// Current local time as `history::time_string`.
    pub now: fn() -> String,
    pub copy_image: fn(&Path) -> Result<(), String>,
    pub copy_text: fn(&str) -> Result<(), String>,
    /// A recording goes to the clipboard as a file.
    pub copy_file: fn(&Path) -> Result<(), String>,
    /// Drags a file out of the window; blocks until the button is released.
    pub drag_file: Option<DragFile>,
    /// Opens the saved shot in the editor process.
    pub edit: fn(&Path, &str) -> Result<(), String>,
    /// Shows the file in its folder.
    pub reveal: fn(&Path),
    /// Pins the shot over all windows, in a process of its own.
    pub pin: fn(&Path) -> Result<(), String>,
    /// Text of a saved shot, by the engine from the settings. Blocks.
    pub recognize: fn(&Path) -> Result<String, String>,
    /// Uploads the shot: the link, or nothing when the user said no. Blocks. `None` for a
    /// system without it.
    pub link: Option<LinkFile>,
    /// Whether a place to upload to is chosen in the settings.
    pub link_on: fn() -> bool,
    /// A smaller copy of a video, or a GIF of it. Blocks.
    pub export: Option<ExportFile>,
    /// Size of the smaller copy, from the settings.
    pub share_mb: fn() -> u32,
    /// Sends files to the recycle bin.
    pub trash: fn(&[String]) -> Result<(), String>,
    /// Shots folder from the config, opened by the header button.
    pub open_folder: fn(),
}

/// Takes in what a job made; the line to say.
fn settle(hooks: &Hooks, done: Done) -> Result<String, String> {
    match done {
        Done::Text(..) => Ok(String::new()),
        Done::Said(res) => res,
        Done::Link(res) => res.and_then(|url| match url {
            Some(url) => (hooks.copy_text)(&url).map(|()| t("Ссылка скопирована").to_string()),
            None => Ok(String::new()),
        }),
        Done::Made(from, res) => res.and_then(|path| {
            let size = (from.width, from.height);
            let name = path.to_string_lossy();
            let new = Entry::new((hooks.now)(), &name, size, &from.app, "record", "");
            history::append(&hooks.file, &new)?;
            (hooks.copy_file)(&path)?;
            Ok(t("Готово, файл в буфере и в галерее").to_string())
        }),
    }
}

/// A GIF playing in the big view: a thread decodes, two frames ahead at most.
struct Playing {
    path: String,
    rx: Receiver<(egui::ColorImage, Duration)>,
    tex: Option<TextureHandle>,
    due: Instant,
}

impl Playing {
    fn start(path: &str) -> Self {
        let (tx, rx) = std::sync::mpsc::sync_channel(2);
        let file = PathBuf::from(path);
        std::thread::spawn(move || {
            let _ = storage::play_gif(&file, |w, h, px, wait| {
                let size = [w as usize, h as usize];
                let img = egui::ColorImage::from_rgba_unmultiplied(size, &px);
                tx.send((img, wait)).is_ok()
            });
        });
        Self {
            path: path.to_string(),
            rx,
            tex: None,
            due: Instant::now(),
        }
    }

    /// The frame for now; `None` until the first one is ready.
    fn frame(&mut self, ctx: &egui::Context) -> Option<TextureHandle> {
        let now = Instant::now();
        if now >= self.due {
            match self.rx.try_recv() {
                Ok((img, wait)) => {
                    // A long pause does not make it run after the lost time.
                    self.due = self.due.max(now - Duration::from_millis(100)) + wait;
                    match &mut self.tex {
                        Some(t) => t.set(img, TextureOptions::LINEAR),
                        None => {
                            self.tex = Some(ctx.load_texture("gif", img, TextureOptions::LINEAR))
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(10));
                    return self.tex.clone();
                }
                Err(_) => return self.tex.clone(),
            }
        }
        ctx.request_repaint_after(self.due.saturating_duration_since(now));
        self.tex.clone()
    }
}

/// A job that was running when the window closed.
static LEFT: Mutex<Option<(Hooks, Receiver<Done>)>> = Mutex::new(None);

impl Drop for History {
    fn drop(&mut self) {
        if let (Some(job), Ok(mut left)) = (self.job.take(), LEFT.lock()) {
            *left = Some((self.hooks.clone(), job));
        }
    }
}

/// After the window is gone: a copy, a GIF or an upload begun in it is brought to its end.
pub fn finish() {
    let left = LEFT.lock().ok().and_then(|mut l| l.take());
    if let Some((hooks, job)) = left
        && let Ok(done) = job.recv()
        && let Err(e) = settle(&hooks, done)
    {
        tracing::error!("gallery job: {e}");
    }
}

fn blur_left() -> String {
    t("Размытие ещё не в файле. Сохрани видео в студии").into()
}

type Deed = (fn(usize) -> Act, &'static str, String);

/// What a background job of the gallery ends with.
enum Done {
    Text(Entry, Result<String, String>),
    /// The line to say; empty says nothing.
    Said(Result<String, String>),
    Link(Result<Option<String>, String>),
    Made(Entry, Result<PathBuf, String>),
}

const TILE_H: f32 = 52.0;
const TILE_GAP: f32 = 7.0;

/// Button with a glyph over its name.
fn tile(ui: &mut egui::Ui, glyph: &str, label: &str, width: f32) -> egui::Response {
    let p = ui::pal(ui.ctx());
    let (rect, r) = ui.allocate_exact_size(vec2(width, TILE_H), Sense::click());
    let on = ui.is_enabled();
    let fill = if on && r.hovered() { p.ghost } else { p.tone };
    ui.painter().rect_filled(rect, 10.0, fill);
    let color = if on {
        p.tone_text
    } else {
        p.tone_text.gamma_multiply(0.5)
    };
    ui.painter().text(
        pos2(rect.center().x, rect.top() + 18.0),
        egui::Align2::CENTER_CENTER,
        glyph,
        ui::icon_font(ui::TEXT_M),
        color,
    );
    let fit = |px| {
        ui.painter()
            .layout_no_wrap(label.into(), ui::semi(px), color)
    };
    let mut name = fit(ui::TEXT_XS);
    if name.size().x > width - 6.0 {
        name = fit(ui::TEXT_XS * (width - 6.0) / name.size().x);
    }
    let at = pos2(rect.center().x, rect.top() + 38.0) - name.size() / 2.0;
    ui.painter().galley(at, name, color);
    ui::focus_ring(ui, &r, rect, 10.0);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, on, label));
    r
}

/// Line of a menu.
fn row(ui: &mut egui::Ui, glyph: &str, name: &str) -> bool {
    let r = ui::menu_row(ui, glyph, name);
    if r.clicked() {
        ui.close();
    }
    r.clicked()
}

const CARD_H: f32 = 178.0;
const THUMB_H: f32 = 132.0;
const CARD_W: f32 = 210.0;
const GAP: f32 = 12.0;
const HEAD_H: f32 = 28.0;
/// Width of the film strip on the sides of a video picture.
const FILM: f32 = 12.0;
const PANEL_W: f32 = 312.0;
const THUMB_SIDE: u32 = 480;
/// Previews kept in the GPU, about 200 MB; the ones on screen come back on the next frame.
const MAX_PICTURES: usize = 400;

pub type LinkFile = fn(&Path) -> Result<Option<String>, String>;
pub type ExportFile = fn(&Path, bool) -> Result<PathBuf, String>;
/// `true`: some window took the file.
pub type DragFile = fn(&Path) -> Result<bool, String>;
type Picture = (String, Option<ColorImage>, Option<f64>);

fn is_mp4(path: &str) -> bool {
    path.to_lowercase().ends_with(".mp4")
}

fn clock(secs: f64) -> String {
    let s = secs.round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Photo,
    Video,
    Gif,
}

fn kind_of(e: &Entry) -> Kind {
    if e.kind != "record" {
        Kind::Photo
    } else if e.path.to_lowercase().ends_with(".gif") {
        Kind::Gif
    } else {
        Kind::Video
    }
}

fn kind_icon(kind: Kind) -> &'static str {
    match kind {
        Kind::Photo => icon::IMAGE,
        Kind::Video => icon::VIDEO_CAMERA,
        Kind::Gif => icon::REPEAT,
    }
}

/// «Сегодня», «Вчера» or «20 декабря»; the year is added when it is not this one.
fn day_label(time: &str, now: &str) -> String {
    match history::days_ago(time, now) {
        Some(0) => return t("Сегодня").into(),
        Some(1) => return t("Вчера").into(),
        _ => {}
    }
    let months = [
        t("{d} января"),
        t("{d} февраля"),
        t("{d} марта"),
        t("{d} апреля"),
        t("{d} мая"),
        t("{d} июня"),
        t("{d} июля"),
        t("{d} августа"),
        t("{d} сентября"),
        t("{d} октября"),
        t("{d} ноября"),
        t("{d} декабря"),
    ];
    let part = |r: Range<usize>| time.get(r).and_then(|x| x.parse::<usize>().ok());
    let (Some(m), Some(d)) = (part(5..7), part(8..10)) else {
        return time.to_string();
    };
    let Some(month) = m.checked_sub(1).and_then(|m| months.get(m)) else {
        return time.to_string();
    };
    let day = month.replace("{d}", &d.to_string());
    match (time.get(0..4), now.get(0..4)) {
        (Some(y), Some(this)) if y != this => format!("{day} {y}"),
        _ => day,
    }
}

/// A day header or a row of cards in the grid; `cells` index the visible list.
struct Line {
    y: f32,
    head: bool,
    cells: Range<usize>,
}

impl Line {
    fn height(&self) -> f32 {
        if self.head { HEAD_H } else { CARD_H + GAP }
    }
}

/// Grid rows of the visible list by the day of each cell, and their total height.
fn lines(days: &[&str], columns: usize) -> (Vec<Line>, f32) {
    let (mut out, mut y, mut at) = (Vec::new(), 0.0, 0);
    let mut push = |head, cells| {
        let line = Line { y, head, cells };
        y += line.height();
        out.push(line);
    };
    for day in days.chunk_by(|a, b| a == b) {
        let end = at + day.len();
        push(true, at..end);
        for start in (at..end).step_by(columns.max(1)) {
            push(false, start..(start + columns.max(1)).min(end));
        }
        at = end;
    }
    let total = out.last().map_or(0.0, |l| l.y + l.height());
    (out, total)
}

fn line_of(lines: &[Line], cell: usize) -> Option<usize> {
    lines
        .iter()
        .position(|l| !l.head && l.cells.contains(&cell))
}

/// The cell one row up or down in the same column, or the nearest one of a shorter row.
fn vertical(lines: &[Line], cell: usize, down: bool) -> usize {
    let Some(at) = line_of(lines, cell) else {
        return cell;
    };
    let column = cell - lines[at].cells.start;
    let next = if down {
        lines[at + 1..].iter().find(|l| !l.head)
    } else {
        lines[..at].iter().rev().find(|l| !l.head)
    };
    next.map_or(cell, |l| (l.cells.start + column).min(l.cells.end - 1))
}

fn file_size(path: &str) -> Option<String> {
    let bytes = std::fs::metadata(path).ok()?.len();
    Some(if bytes >= 1 << 20 {
        tf("{n} МБ", &[("n", &(bytes >> 20))])
    } else {
        tf("{n} КБ", &[("n", &bytes.div_ceil(1024))])
    })
}

/// Dark strips with holes on both sides of a video picture.
fn film(painter: &egui::Painter, shot: Rect) {
    let left = egui::CornerRadius {
        nw: 9,
        sw: 9,
        ne: 0,
        se: 0,
    };
    let right = egui::CornerRadius {
        nw: 0,
        sw: 0,
        ne: 9,
        se: 9,
    };
    for (x, corners) in [(shot.left(), left), (shot.right() - FILM, right)] {
        let strip = Rect::from_min_size(pos2(x, shot.top()), vec2(FILM, shot.height()));
        painter.rect_filled(strip, corners, egui::Color32::from_gray(10));
        let mut y = strip.top() + 8.0;
        while y + 7.0 < strip.bottom() {
            let hole = Rect::from_min_size(pos2(x + 3.5, y), vec2(5.0, 7.0));
            painter.rect_filled(hole, 1.5, egui::Color32::from_gray(75));
            y += 15.0;
        }
    }
}

/// Icon and text on a small plate over a picture.
fn badge(
    painter: &egui::Painter,
    at: egui::Align2,
    pos: egui::Pos2,
    glyph: &str,
    text: &str,
    fill: egui::Color32,
    color: egui::Color32,
) {
    let g = painter.layout_no_wrap(glyph.into(), ui::icon_font(ui::TEXT_XS), color);
    let label = painter.layout_no_wrap(text.into(), ui::mono(ui::TEXT_XS), color);
    let size = vec2(
        g.size().x + label.size().x + 16.0,
        label.size().y.max(g.size().y) + 6.0,
    );
    let r = at.anchor_size(pos, size);
    painter.rect_filled(r, 6.0, fill);
    let x = r.left() + 6.0;
    let glyph_w = g.size().x;
    painter.galley(pos2(x, r.center().y - g.size().y / 2.0), g, color);
    painter.galley(
        pos2(x + glyph_w + 4.0, r.center().y - label.size().y / 2.0),
        label,
        color,
    );
}

/// A round button of one tag, filled with the accent when it is the filter.
fn chip(ui: &mut egui::Ui, label: &str, on: bool) -> egui::Response {
    let p = ui::pal(ui.ctx());
    let (fill, line) = if on {
        (ui::ACCENT.gamma_multiply(0.18), ui::ACCENT)
    } else {
        (egui::Color32::TRANSPARENT, p.line)
    };
    ui.add(
        egui::Button::new(RichText::new(label).size(ui::TEXT_XS).color(p.soft))
            .fill(fill)
            .stroke(egui::Stroke::new(1.0, line))
            .corner_radius(14)
            .min_size(vec2(0.0, 28.0)),
    )
}

/// The star on a shot: full when it is a favourite. `true`: pressed.
fn star(ui: &mut egui::Ui, rect: Rect, on: bool, id: impl egui::AsIdSalt) -> bool {
    let tip = if on {
        t("Убрать из избранного")
    } else {
        t("В избранное")
    };
    let r = ui.interact(rect, ui.id().with(id), Sense::click());
    r.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, on, t("Избранное"))
    });
    let shade = if r.hovered() { 230 } else { 180 };
    let paint = ui.painter();
    paint.rect_filled(rect, 8.0, egui::Color32::from_black_alpha(shade));
    let c = rect.center() + vec2(0.0, 0.5);
    let point = |i: usize| {
        let turn = std::f32::consts::PI * (i as f32 / 5.0 - 0.5);
        c + egui::Vec2::angled(turn) * if i.is_multiple_of(2) { 8.0 } else { 3.6 }
    };
    let points: Vec<_> = (0..10).map(point).collect();
    if on {
        // The painter fills only convex shapes: five kites from the middle.
        for i in (0..10).step_by(2) {
            let kite = vec![c, points[(i + 9) % 10], points[i], points[i + 1]];
            let edge = egui::Stroke::new(0.6, ui::ACCENT);
            paint.add(egui::Shape::convex_polygon(kite, ui::ACCENT, edge));
        }
    } else {
        let line = egui::Stroke::new(1.3, egui::Color32::WHITE);
        paint.add(egui::Shape::closed_line(points, line));
    }
    r.on_hover_text(tip).clicked()
}

/// First frame of a recording as a cached preview, and its length in seconds.
type VideoThumb = ((Vec<u8>, u32, u32), Option<f64>);

#[cfg(windows)]
fn video_thumb(dir: &Path, path: &Path, side: u32) -> Result<VideoThumb, String> {
    let file = storage::thumb_cache_file(dir, path);
    let sec = file.as_ref().map(|f| f.with_extension("sec"));
    if let Some(hit) = file.as_deref().and_then(storage::thumb_read) {
        let secs = sec
            .and_then(|s| std::fs::read_to_string(s).ok())
            .and_then(|s| s.trim().parse().ok());
        return Ok((hit, secs));
    }
    let (w, h, px, secs) = snapling_win::export::first_frame(path, side)?;
    if let Some(f) = file {
        storage::thumb_save(&f, &px, w, h);
        if let (Some(s), Some(secs)) = (sec, secs) {
            let _ = std::fs::write(s, secs.to_string());
        }
    }
    Ok(((px, w, h), secs))
}

#[cfg(not(windows))]
fn video_thumb(_: &Path, _: &Path, _: u32) -> Result<VideoThumb, String> {
    Err(String::new())
}

/// Decodes pictures one by one, the latest request first; requests in `cancel` are dropped.
/// `side` limits the longer side of a preview; `None` keeps the shot as it is, for the big view.
fn pictures(
    rx: Receiver<String>,
    tx: Sender<Picture>,
    side: Option<u32>,
    ctx: egui::Context,
    cancel: Cancel,
) {
    let dir = thumbs_dir();
    if side.is_some() {
        storage::thumbs_sweep(&dir);
    }
    let mut stack: Vec<String> = Vec::new();
    loop {
        if stack.is_empty() {
            match rx.recv() {
                Ok(p) => stack.push(p),
                Err(_) => return,
            }
        }
        stack.extend(rx.try_iter());
        let Some(path) = stack.pop() else { continue };
        if cancel.lock().is_ok_and(|mut c| c.remove(&path)) {
            continue;
        }
        let path_ref = Path::new(&path);
        let mut secs = None;
        let px = match side {
            Some(side) if is_mp4(&path) => video_thumb(&dir, path_ref, side).map(|(px, s)| {
                secs = s;
                px
            }),
            Some(side) => storage::thumbnail_cached(&dir, path_ref, side),
            None => storage::load_bgra(path_ref).map(|(mut px, w, h)| {
                for p in px.as_chunks_mut::<4>().0 {
                    p.swap(0, 2);
                }
                (px, w, h)
            }),
        };
        let img = px
            .ok()
            .map(|(px, w, h)| ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &px));
        if tx.send((path, img, secs)).is_err() {
            return;
        }
        ctx.request_repaint();
    }
}

/// Fits `size` into `area`, centered, keeping the shape.
fn fit(area: Rect, size: [usize; 2]) -> Rect {
    let [w, h] = size.map(|v| v as f32);
    let k = (area.width() / w).min(area.height() / h);
    Rect::from_center_size(area.center(), vec2(w, h) * k)
}

fn studio_of(cache: &mut HashMap<String, bool>, path: &str) -> bool {
    if !is_mp4(path) {
        return false;
    }
    *cache.entry(path.to_string()).or_insert_with(|| {
        Path::new(path).exists() && snapling_core::studio::sidecar(Path::new(path)).exists()
    })
}

/// A header button that the page cannot serve by itself.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Wish {
    Settings,
    About,
    /// «Ссылка» with no place to upload to.
    Upload,
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

pub struct History {
    hooks: Hooks,
    /// Opens a file in the system's own program.
    open: fn(&Path),
    /// Last look at the history file, its time then, and whether the window had focus.
    checked: Instant,
    stamp: Option<SystemTime>,
    focused: bool,
    /// File time behind each preview.
    mtimes: HashMap<String, Option<SystemTime>>,
    /// Newest first.
    entries: Vec<Entry>,
    query: String,
    period: usize,
    /// 0 is everything, then `Kind` in order.
    kind: usize,
    studio_only: bool,
    fav_only: bool,
    /// Only shots with this tag.
    tag: Option<String>,
    /// The tag being typed in the panel.
    new_tag: String,
    now: String,
    status: String,
    /// The status last drawn and since when: a finished one goes by itself.
    said: (String, Instant),
    tex: HashMap<String, Option<TextureHandle>>,
    /// Files that gave no picture: they get a mark, not a skeleton.
    broken: HashSet<String>,
    secs: HashMap<String, f64>,
    studio: HashMap<String, bool>,
    /// Sizes of the files shown in the panel.
    sizes: HashMap<String, Option<String>>,
    cuttable: HashMap<String, bool>,
    ask: Sender<String>,
    got: Receiver<Picture>,
    cancel: Cancel,
    pending: HashSet<String>,
    seen: HashSet<String>,
    /// Index into `entries`.
    selected: Option<usize>,
    /// The big view is open.
    big: bool,
    full: Option<(String, Option<TextureHandle>)>,
    ask_full: Sender<String>,
    got_full: Receiver<Picture>,
    playing: Option<Playing>,
    /// Scroll offset and height of the grid, for keeping the selection in view.
    scroll: (f32, f32),
    scroll_to: Option<f32>,
    /// Scroll to the selected one, once the number of columns is known.
    show_selected: bool,
    columns: usize,
    wish: Option<Wish>,
    /// A file being dragged out: handed over after the frame is drawn.
    drag: Option<String>,
    /// The job running in the background: one at a time.
    job: Option<Receiver<Done>>,
    share_mb: u32,
    /// The shot being translated in the big view, by its file.
    photo: Option<(String, Photo)>,
    ctx: egui::Context,
    /// The entry the tag is being typed for.
    tag_for: Option<Entry>,
}

enum Act {
    Select(usize),
    Big(usize),
    Copy(usize),
    Edit(usize),
    Reveal(usize),
    Pin(usize),
    Cut(usize),
    Read(usize),
    Remove(usize),
    /// Out of the gallery and the file to the recycle bin.
    Trash(usize),
    Translate(usize),
    Link(usize),
    Qr(usize),
    Path(usize),
    Shrink(usize),
    Gif(usize),
    Fav(usize),
    Tag(usize, String),
    Untag(usize, String),
}

impl Act {
    /// Goes on in the background, so not two at once.
    fn is_slow(&self) -> bool {
        matches!(
            self,
            Self::Read(_) | Self::Link(_) | Self::Qr(_) | Self::Shrink(_) | Self::Gif(_)
        )
    }
}

impl History {
    pub fn new(hooks: Hooks, open: fn(&Path), ctx: egui::Context) -> Self {
        let (ask, wrx) = channel();
        let (wtx, got) = channel();
        let (worker, kept) = (ctx.clone(), ctx.clone());
        let cancel = Cancel::default();
        let worker_cancel = cancel.clone();
        std::thread::spawn(move || pictures(wrx, wtx, Some(THUMB_SIDE), worker, worker_cancel));
        let (ask_full, wrx) = channel();
        let (wtx, got_full) = channel();
        std::thread::spawn(move || pictures(wrx, wtx, None, ctx, Cancel::default()));
        let stamp = modified(&hooks.file);
        let share_mb = (hooks.share_mb)();
        let mut entries = history::load(&hooks.file);
        entries.reverse();
        Self {
            open,
            checked: Instant::now(),
            stamp,
            focused: true,
            mtimes: HashMap::new(),
            now: (hooks.now)(),
            hooks,
            entries,
            query: String::new(),
            period: 0,
            kind: 0,
            studio_only: false,
            fav_only: false,
            tag: None,
            new_tag: String::new(),
            status: String::new(),
            said: (String::new(), Instant::now()),
            tex: HashMap::new(),
            broken: HashSet::new(),
            secs: HashMap::new(),
            studio: HashMap::new(),
            sizes: HashMap::new(),
            cuttable: HashMap::new(),
            ask,
            got,
            cancel,
            pending: HashSet::new(),
            seen: HashSet::new(),
            selected: None,
            // `SNAP_BIG=1` opens the big view in debug builds, for `ui::preview`.
            big: cfg!(debug_assertions) && std::env::var_os("SNAP_BIG").is_some(),
            full: None,
            ask_full,
            got_full,
            playing: None,
            scroll: (0.0, 0.0),
            scroll_to: None,
            show_selected: false,
            columns: 1,
            wish: None,
            drag: None,
            job: None,
            share_mb,
            photo: None,
            ctx: kept,
            tag_for: None,
        }
    }

    /// Rereads on focus and when the file changes, looked at once a second while drawn.
    fn refresh(&mut self, ctx: &egui::Context) {
        let focused = ctx.input(|i| i.viewport().focused != Some(false));
        let was = std::mem::replace(&mut self.focused, focused);
        let gained = focused && !was;
        ctx.request_repaint_after(Duration::from_secs(1));
        if !gained && self.checked.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.checked = Instant::now();
        self.now = (self.hooks.now)();
        let stamp = modified(&self.hooks.file);
        if gained || stamp != self.stamp {
            self.stamp = stamp;
            self.reload();
        }
    }

    /// The selection and the top row of the grid stay on their entries.
    fn reload(&mut self) {
        let visible = self.visible();
        let top = (self.scroll.0 > 0.0)
            .then(|| {
                let (lines, _) = self.layout(&visible);
                lines
                    .iter()
                    .find(|l| !l.head && l.y + l.height() > self.scroll.0)
                    .map(|l| (l.y, self.entries[visible[l.cells.start].0].clone()))
            })
            .flatten();
        let selected = self.selected.and_then(|i| self.entries.get(i).cloned());
        self.entries = history::load(&self.hooks.file);
        self.entries.reverse();
        self.studio.retain(|_, studio| *studio);
        self.sizes.clear();
        self.cuttable.clear();
        self.selected = selected.and_then(|s| self.entries.iter().position(|e| e.same(&s)));
        self.big &= self.selected.is_some();
        if let Some((old, top)) = top {
            let visible = self.visible();
            let (lines, _) = self.layout(&visible);
            let new = visible
                .iter()
                .position(|v| self.entries[v.0].same(&top))
                .and_then(|cell| line_of(&lines, cell))
                .map(|l| lines[l].y);
            if let Some(new) = new.filter(|&new| new != old) {
                self.scroll_to = Some(self.scroll.0 + new - old);
            }
        }
        let changed: Vec<String> = self
            .mtimes
            .iter()
            .filter(|(p, m)| modified(Path::new(p)) != **m)
            .map(|(p, _)| p.clone())
            .collect();
        for p in &changed {
            self.mtimes.remove(p);
            self.tex.remove(p);
            self.pending.remove(p);
            self.broken.remove(p);
            self.secs.remove(p);
            if self.full.as_ref().is_some_and(|f| f.0 == *p) {
                self.full = None;
            }
        }
    }

    /// Selects the entry of `path`, whatever the filters were; a picture or a GIF opens big. A
    /// file the history does not know opens in its own program.
    pub fn open_file(&mut self, path: &str) {
        self.reload();
        let Some(i) = self.entries.iter().position(|e| e.path == path) else {
            return (self.open)(Path::new(path));
        };
        self.query.clear();
        (self.period, self.kind, self.tag) = (0, 0, None);
        (self.studio_only, self.fav_only) = (false, false);
        self.selected = Some(i);
        self.big = Self::is_picture(&self.entries[i]);
        self.show_selected = true;
    }

    /// Entries passing every filter.
    fn visible(&mut self) -> Vec<(usize, String)> {
        let mut list = self.found();
        self.narrow(&mut list);
        list
    }

    /// The kind, favourite, tag and studio filters, over what `found` gave.
    fn narrow(&mut self, list: &mut Vec<(usize, String)>) {
        let entries = &self.entries;
        if self.kind > 0 {
            list.retain(|v| kind_of(&entries[v.0]) as usize + 1 == self.kind);
        }
        if self.fav_only {
            list.retain(|v| entries[v.0].fav);
        }
        if let Some(tag) = &self.tag {
            list.retain(|v| entries[v.0].tags.contains(tag));
        }
        if self.studio_only {
            let cache = &mut self.studio;
            list.retain(|v| studio_of(cache, &entries[v.0].path));
        }
    }

    fn layout(&self, visible: &[(usize, String)]) -> (Vec<Line>, f32) {
        let days: Vec<&str> = visible
            .iter()
            .map(|v| self.entries[v.0].time.get(..10).unwrap_or(""))
            .collect();
        lines(&days, self.columns)
    }

    /// Entries passing the search and the period, with the text line that matched.
    fn found(&self) -> Vec<(usize, String)> {
        let max_days = [None, Some(0), Some(6)][self.period];
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                max_days
                    .is_none_or(|m| history::days_ago(&e.time, &self.now).is_some_and(|d| d <= m))
            })
            .filter_map(|(i, e)| history::matches(e, &self.query).map(|m| (i, m)))
            .collect()
    }

    fn thumb(&mut self, path: &str) -> Option<TextureHandle> {
        if path.is_empty() {
            return None;
        }
        self.seen.insert(path.to_string());
        if !self.tex.contains_key(path) {
            if let Ok(mut c) = self.cancel.lock() {
                c.remove(path);
            }
            self.pending.insert(path.to_string());
            self.mtimes
                .insert(path.to_string(), modified(Path::new(path)));
            self.tex.insert(path.to_string(), None);
            let _ = self.ask.send(path.to_string());
        }
        self.tex.get(path)?.clone()
    }

    /// The big picture of the selected shot; only one is kept in memory.
    fn full_picture(&mut self, path: &str) -> Option<TextureHandle> {
        if self.full.as_ref().is_none_or(|f| f.0 != path) {
            self.full = Some((path.to_string(), None));
            let _ = self.ask_full.send(path.to_string());
        }
        self.full.as_ref()?.1.clone()
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let stale: Vec<String> = self.pending.difference(&self.seen).cloned().collect();
        if !stale.is_empty() {
            for p in &stale {
                self.pending.remove(p);
                self.tex.remove(p);
            }
            if let Ok(mut c) = self.cancel.lock() {
                c.extend(stale);
            }
        }
        while let Ok((path, img, secs)) = self.got.try_recv() {
            self.pending.remove(&path);
            if let Some(s) = secs {
                self.secs.insert(path.clone(), s);
            }
            if self.tex.len() >= MAX_PICTURES {
                let seen = &self.seen;
                self.tex.retain(|k, v| v.is_none() || seen.contains(k));
            }
            if img.is_none() {
                self.broken.insert(path.clone());
            }
            let tex = img.map(|i| ctx.load_texture(&path, i, TextureOptions::LINEAR));
            self.tex.insert(path, tex);
        }
        self.seen.clear();
        while let Ok((path, img, _)) = self.got_full.try_recv() {
            if let Some(f) = self.full.as_mut().filter(|f| f.0 == path) {
                if img.is_none() {
                    self.broken.insert(path.clone());
                }
                f.1 = img.map(|i| ctx.load_texture("full", i, TextureOptions::LINEAR));
            }
        }
        if let Some(done) = self.job.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.job = None;
            let said = match done {
                Done::Text(entry, res) => res.map(|text| {
                    if text.trim().is_empty() {
                        t("Текста на снимке нет").into()
                    } else {
                        self.keep_text(&entry, text)
                    }
                }),
                done => settle(&self.hooks, done),
            };
            self.status = said.unwrap_or_else(|e| tf("Не получилось: {e}", &[("e", &e)]));
        }
    }

    fn start(&mut self, say: &str, work: impl FnOnce() -> Done + Send + 'static) -> String {
        if self.job.is_some() {
            return t("Подожди, ещё не закончено прошлое").into();
        }
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(work());
        });
        self.job = Some(rx);
        say.to_string()
    }

    fn keep_text(&mut self, entry: &Entry, text: String) -> String {
        let saved = history::change(&self.hooks.file, entry, |e| e.text.clone_from(&text));
        if let Some(e) = self.entries.iter_mut().find(|e| e.same(entry)) {
            e.text.clone_from(&text);
        }
        match saved.and_then(|()| (self.hooks.copy_text)(&text)) {
            Ok(()) => t("Текст скопирован в буфер").into(),
            Err(e) => tf("Не получилось: {e}", &[("e", &e)]),
        }
    }

    fn apply(&mut self, act: Act) {
        // The same words said again stay for their full time.
        self.said.0.clear();
        let res = match act {
            Act::Select(i) => {
                self.selected = Some(i);
                return;
            }
            Act::Big(i) => {
                self.selected = Some(i);
                let e = &self.entries[i];
                self.big = Self::is_picture(e);
                if !e.path.is_empty() && !self.big {
                    let path = Path::new(&e.path);
                    self.status = if path.exists() {
                        (self.open)(path);
                        String::new()
                    } else {
                        t("Файл не найден").into()
                    };
                }
                return;
            }
            Act::Copy(i) if Self::unblurred(&self.entries[i].path) => Ok(blur_left()),
            Act::Copy(i) => {
                let e = &self.entries[i];
                let r = if e.path.is_empty() {
                    (self.hooks.copy_text)(&e.text)
                } else if Self::is_recording(e) {
                    (self.hooks.copy_file)(Path::new(&e.path))
                } else {
                    (self.hooks.copy_image)(Path::new(&e.path))
                };
                r.map(|()| t("Скопировано в буфер").to_string())
            }
            Act::Edit(i) => {
                let e = &self.entries[i];
                (self.hooks.edit)(Path::new(&e.path), &e.app).map(|()| String::new())
            }
            Act::Reveal(i) => {
                (self.hooks.reveal)(Path::new(&self.entries[i].path));
                Ok(String::new())
            }
            Act::Pin(i) => {
                (self.hooks.pin)(Path::new(&self.entries[i].path)).map(|()| String::new())
            }
            Act::Cut(i) => std::env::current_exe()
                .and_then(|exe| {
                    std::process::Command::new(exe)
                        .arg("--cut")
                        .arg(&self.entries[i].path)
                        .spawn()
                })
                .map(|_| String::new())
                .map_err(|e| e.to_string()),
            Act::Read(i) => {
                let (entry, run) = (self.entries[i].clone(), self.hooks.recognize);
                Ok(self.start(t("Распознаю…"), move || {
                    let res = run(Path::new(&entry.path));
                    Done::Text(entry, res)
                }))
            }
            Act::Translate(i) => {
                let path = self.entries[i].path.clone();
                if self.photo.take().is_none_or(|p| p.0 != path) {
                    let file = PathBuf::from(&path);
                    let photo = Photo::new(&self.ctx, move || storage::load_bgra(&file));
                    self.photo = Some((path, photo));
                    (self.big, self.selected) = (true, Some(i));
                }
                return;
            }
            Act::Link(i) => {
                if !(self.hooks.link_on)() {
                    self.wish = Some(Wish::Upload);
                    return;
                }
                let path = self.entries[i].path.clone();
                match self.hooks.link {
                    Some(run) => Ok(self.start(t("Загружаю…"), move || {
                        Done::Link(run(Path::new(&path)))
                    })),
                    None => return,
                }
            }
            Act::Qr(i) => {
                let path = self.entries[i].path.clone();
                Ok(self.start(t("Ищу QR-код…"), move || {
                    let found = storage::load_bgra(Path::new(&path))
                        .and_then(|(px, w, h)| crate::qr_ui::spawn(&px, w, h));
                    Done::Said(found.map(|()| String::new()))
                }))
            }
            Act::Shrink(i) | Act::Gif(i) => {
                let gif = matches!(act, Act::Gif(_));
                let entry = self.entries[i].clone();
                match self.hooks.export {
                    Some(run) => {
                        let say = if gif {
                            t("Делаю GIF…").to_string()
                        } else {
                            tf("Сжимаю до {n} МБ…", &[("n", &self.share_mb)])
                        };
                        Ok(self.start(&say, move || {
                            let res = run(Path::new(&entry.path), gif);
                            Done::Made(entry, res)
                        }))
                    }
                    None => return,
                }
            }
            Act::Path(i) => (self.hooks.copy_text)(&self.entries[i].path)
                .map(|()| t("Путь скопирован").to_string()),
            Act::Trash(i) => {
                let file = PathBuf::from(&self.entries[i].path);
                let mut all = vec![file.clone(), snapling_core::project::path_for(&file)];
                all.extend(snapling_core::studio::side_files(&file));
                let all: Vec<String> = all
                    .iter()
                    .filter(|p| p.is_file())
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect();
                let gone = if all.is_empty() {
                    Ok(())
                } else {
                    (self.hooks.trash)(&all)
                };
                gone.and_then(|()| self.forget(i))
                    .map(|()| t("Файл в корзине").to_string())
            }
            Act::Remove(i) => self
                .forget(i)
                .map(|()| t("Убрано из галереи, файл на месте").to_string()),
            Act::Fav(i) => {
                let on = !self.entries[i].fav;
                self.write(i, |e| e.fav = on)
            }
            Act::Tag(i, tag) => self.write(i, |e| {
                e.tag(&tag);
            }),
            Act::Untag(i, tag) => {
                let res = self.write(i, |e| e.tags.retain(|x| *x != tag));
                // The last one gone: the filter would hide everything.
                if !self.entries.iter().any(|e| e.tags.contains(&tag)) {
                    self.tag = self.tag.take().filter(|x| *x != tag);
                }
                res
            }
        };
        self.status = res.unwrap_or_else(|e| tf("Не получилось: {e}", &[("e", &e)]));
    }

    /// The file still shows what was covered in the studio.
    fn unblurred(path: &str) -> bool {
        is_mp4(path) && !snapling_core::track::load(Path::new(path)).is_ok_and(|a| a.is_empty())
    }

    fn forget(&mut self, i: usize) -> Result<(), String> {
        // The neighbour among what is shown takes the place of the removed one.
        let shown: Vec<usize> = self
            .visible()
            .into_iter()
            .map(|v| v.0)
            .filter(|&v| !self.big || Self::is_picture(&self.entries[v]))
            .collect();
        let at = shown.iter().position(|&v| v == i);
        let near = at.and_then(|a| shown.get(a + 1).or_else(|| shown.get(a.checked_sub(1)?)));
        let next = if self.selected == Some(i) {
            near.copied()
        } else {
            self.selected
        };
        history::remove(&self.hooks.file, &self.entries[i])?;
        let path = Path::new(&self.entries[i].path);
        if let Some(f) = storage::thumb_cache_file(&thumbs_dir(), path) {
            let _ = std::fs::remove_file(f.with_extension("sec"));
            let _ = std::fs::remove_file(f);
        }
        self.entries.remove(i);
        self.selected = next.map(|s| if i < s { s - 1 } else { s });
        self.big &= self.selected.is_some();
        Ok(())
    }

    /// Changes an entry in the file and here.
    fn write(&mut self, i: usize, work: impl Fn(&mut Entry)) -> Result<String, String> {
        history::change(&self.hooks.file, &self.entries[i], &work)?;
        work(&mut self.entries[i]);
        Ok(String::new())
    }

    /// Every tag with the number of its shots, the most used first.
    fn tags(&self) -> Vec<(String, usize)> {
        let mut out: HashMap<&str, usize> = HashMap::new();
        for tag in self.entries.iter().flat_map(|e| &e.tags) {
            *out.entry(tag).or_default() += 1;
        }
        let mut out: Vec<_> = out.into_iter().map(|(t, n)| (t.to_string(), n)).collect();
        out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        out
    }

    fn is_recording(e: &Entry) -> bool {
        e.kind == "record"
    }

    /// Has a picture for the big view.
    fn is_picture(e: &Entry) -> bool {
        !e.path.is_empty() && kind_of(e) != Kind::Video
    }

    fn title(e: &Entry) -> String {
        if !e.app.is_empty() {
            return e.app.clone();
        }
        match e.kind.as_str() {
            "screen" => t("Весь экран"),
            "window" => t("Окно"),
            "ocr" => t("Текст"),
            "record" => t("Запись"),
            "long" => t("Длинный снимок"),
            _ => t("Область"),
        }
        .to_string()
    }

    fn meta(&self, e: &Entry) -> String {
        let mut parts = vec![history::when(&e.time, &self.now)];
        if !e.path.is_empty() {
            parts.push(format!("{}×{}", e.width, e.height));
            let ext = Path::new(&e.path)
                .extension()
                .map_or(String::new(), |x| x.to_string_lossy().to_uppercase());
            parts.push(ext);
        }
        parts.join(" · ")
    }

    /// Arrows, Enter, F, Delete and Ctrl+C over the visible shots.
    fn keys(&mut self, ctx: &egui::Context, visible: &[(usize, String)]) -> Option<Act> {
        if ctx.egui_wants_keyboard_input() || visible.is_empty() {
            return None;
        }
        // The big view walks over pictures only, like its ‹ › buttons.
        let shown: Vec<usize> = visible
            .iter()
            .map(|v| v.0)
            .filter(|&i| !self.big || Self::is_picture(&self.entries[i]))
            .collect();
        let at = shown
            .iter()
            .position(|&i| Some(i) == self.selected)
            .unwrap_or(0);
        let index = *shown.get(at)?;
        if ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy))) {
            return Some(Act::Copy(index));
        }
        let delete = ctx.input(|i| {
            i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::Key {
                        key: Key::Delete,
                        pressed: true,
                        repeat: false,
                        ..
                    }
                )
            })
        });
        if delete && self.selected == Some(index) {
            return Some(Act::Remove(index));
        }
        let step = |k: Key| ctx.input(|i| i.key_pressed(k));
        if step(Key::F) && ctx.input(|i| i.modifiers.is_none()) {
            return Some(Act::Fav(index));
        }
        let (lines, _) = self.layout(visible);
        let to = if step(Key::ArrowRight) {
            at + 1
        } else if step(Key::ArrowLeft) {
            at.saturating_sub(1)
        } else if step(Key::ArrowDown) {
            if self.big {
                at + 1
            } else {
                vertical(&lines, at, true)
            }
        } else if step(Key::ArrowUp) {
            if self.big {
                at.saturating_sub(1)
            } else {
                vertical(&lines, at, false)
            }
        } else if step(Key::Enter) {
            return Some(Act::Big(index));
        } else {
            return None;
        };
        let to = shown[to.min(shown.len() - 1)];
        let cell = visible.iter().position(|v| v.0 == to).unwrap_or(0);
        if let Some(l) = line_of(&lines, cell) {
            let bottom = lines[l].y + lines[l].height();
            // The first row of a day brings its header along.
            let top = if l > 0 && lines[l - 1].head {
                lines[l - 1].y
            } else {
                lines[l].y
            };
            let (offset, height) = self.scroll;
            if top < offset {
                self.scroll_to = Some(top);
            } else if bottom > offset + height {
                self.scroll_to = Some(bottom - height);
            }
        }
        Some(Act::Select(to))
    }

    /// A skeleton while the picture loads; a recording or a lost file shows what it is.
    fn placeholder(&self, ui: &egui::Ui, rect: Rect, e: &Entry) {
        let p = ui::pal(ui.ctx());
        let known = !Self::is_recording(e)
            || e.path.ends_with(".gif")
            || (cfg!(windows) && is_mp4(&e.path));
        if known && !self.broken.contains(&e.path) {
            return ui::skeleton(ui, rect, 9.0);
        }
        let glyph = if Self::is_recording(e) {
            icon::VIDEO_CAMERA
        } else {
            icon::IMAGE_BROKEN
        };
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            glyph,
            ui::icon_font(ui::TEXT_XL),
            p.muted,
        );
    }

    fn is_studio(&mut self, e: &Entry) -> bool {
        studio_of(&mut self.studio, &e.path)
    }

    fn can_cut(&mut self, e: &Entry) -> bool {
        if !cfg!(windows) || !is_mp4(&e.path) {
            return false;
        }
        *self
            .cuttable
            .entry(e.path.clone())
            .or_insert_with(|| Path::new(&e.path).exists())
    }

    /// Film strips, play button, length and studio tag of a video; the loop mark of a GIF.
    /// `hot`: the play button is orange, for the selected one.
    fn marks(&mut self, ui: &egui::Ui, shot: Rect, e: &Entry, hot: bool) {
        let kind = kind_of(e);
        if kind == Kind::Photo {
            return;
        }
        let shade = egui::Color32::from_black_alpha(180);
        let white = egui::Color32::WHITE;
        if kind == Kind::Gif {
            let at = shot.right_bottom() - vec2(6.0, 6.0);
            let corner = egui::Align2::RIGHT_BOTTOM;
            return badge(ui.painter(), corner, at, icon::REPEAT, "GIF", shade, white);
        }
        film(ui.painter(), shot);
        if self.tex.get(&e.path).is_some_and(Option::is_some) {
            let fill = if hot {
                ui::ACCENT
            } else {
                egui::Color32::from_white_alpha(230)
            };
            ui.painter().circle_filled(shot.center(), 20.0, fill);
            ui.painter().text(
                shot.center(),
                egui::Align2::CENTER_CENTER,
                icon::PLAY,
                ui::icon_font(ui::TEXT_L),
                egui::Color32::from_gray(20),
            );
        }
        if let Some(s) = self.secs.get(&e.path) {
            badge(
                ui.painter(),
                egui::Align2::RIGHT_BOTTOM,
                shot.right_bottom() - vec2(FILM + 6.0, 6.0),
                icon::VIDEO_CAMERA,
                &clock(*s),
                shade,
                white,
            );
        }
        if self.is_studio(e) {
            badge(
                ui.painter(),
                egui::Align2::LEFT_TOP,
                shot.left_top() + vec2(FILM + 6.0, 6.0),
                icon::SPARKLE,
                t("Студия"),
                ui::ACCENT,
                egui::Color32::from_gray(20),
            );
        }
    }

    fn card(&mut self, ui: &mut egui::Ui, rect: Rect, index: usize) -> Option<Act> {
        let ctx = ui.ctx().clone();
        let p = ui::pal(&ctx);
        let e = self.entries[index].clone();
        let r = ui.interact(
            rect,
            ui.id().with(("card", &e.time, &e.path, &e.kind)),
            Sense::click_and_drag(),
        );
        if r.drag_started_by(egui::PointerButton::Primary) && !e.path.is_empty() {
            self.drag = Some(e.path.clone());
        }
        ui.painter().rect_filled(rect, 12.0, p.card);
        let shot =
            Rect::from_min_size(rect.min + vec2(4.0, 4.0), vec2(rect.width() - 8.0, THUMB_H));
        ui.painter().rect_filled(shot, 9.0, p.well);
        match self.thumb(&e.path) {
            Some(t) => {
                let [w, h] = t.size().map(|v| v as f32);
                // Cover, not stretch: crop the longer side.
                let k = (shot.width() / w).max(shot.height() / h);
                let (u, v) = (shot.width() / w / k, shot.height() / h / k);
                let uv = Rect::from_center_size(pos2(0.5, 0.5), vec2(u, v));
                egui::Image::new((t.id(), shot.size()))
                    .uv(uv)
                    .corner_radius(9)
                    .paint_at(ui, shot);
            }
            None if e.path.is_empty() => {
                let mut area = ui.new_child(UiBuilder::new().max_rect(shot.shrink(10.0)));
                area.set_clip_rect(shot.shrink(10.0).intersect(ui.clip_rect()));
                area.label(RichText::new(&e.text).size(ui::TEXT_XS).color(p.muted));
            }
            None => self.placeholder(ui, shot, &e),
        }
        self.marks(ui, shot, &e, self.selected == Some(index));
        let hot = r.contains_pointer() || self.selected == Some(index);
        let mut fav = false;
        if e.fav || hot {
            let inset = if kind_of(&e) == Kind::Video {
                FILM
            } else {
                0.0
            };
            let at = Rect::from_min_size(
                pos2(shot.right() - 34.0 - inset, shot.top() + 6.0),
                vec2(28.0, 28.0),
            );
            fav = star(ui, at, e.fav, ("fav", index));
        }
        let text = Rect::from_min_max(
            pos2(rect.left() + 10.0, shot.bottom() + 4.0),
            pos2(rect.right() - 10.0, rect.bottom() - 4.0),
        );
        let mut area = ui.new_child(
            UiBuilder::new()
                .max_rect(text)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        area.set_clip_rect(text.intersect(ui.clip_rect()));
        let kind = kind_of(&e);
        let mark = if kind == Kind::Video {
            ui::ACCENT
        } else {
            p.muted
        };
        area.label(
            RichText::new(kind_icon(kind))
                .font(ui::icon_font(ui::TEXT_S))
                .color(mark),
        );
        let when = e.time.get(11..16).unwrap_or("");
        let width = area
            .painter()
            .layout_no_wrap(when.into(), ui::mono(ui::TEXT_XS), p.muted)
            .size()
            .x;
        area.scope(|ui| {
            ui.set_max_width((ui.available_width() - width - 8.0).max(0.0));
            ui::short(
                ui,
                RichText::new(Self::title(&e))
                    .size(ui::TEXT_S)
                    .color(p.soft),
            );
        });
        area.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(when)
                    .font(ui::mono(ui::TEXT_XS))
                    .color(p.muted),
            );
        });
        ui::outline(ui, rect, 12.0);
        if self.selected == Some(index) {
            ui::crop_corners(ui.painter(), rect);
        }
        if let Some(act) = self.context_menu(&r, index) {
            Some(act)
        } else if fav {
            Some(Act::Fav(index))
        } else if r.double_clicked() {
            Some(Act::Big(index))
        } else {
            r.clicked().then_some(Act::Select(index))
        }
    }

    /// Everything that can be done with an entry besides copying: the panel, the big view and
    /// the right click all show this list.
    fn deeds(&mut self, index: usize) -> Vec<Deed> {
        let e = self.entries[index].clone();
        if e.path.is_empty() {
            return Vec::new();
        }
        let kind = kind_of(&e);
        let mut v: Vec<Deed> = Vec::new();
        if kind == Kind::Photo {
            v.push((Act::Edit, icon::PENCIL_SIMPLE, t("Изменить").into()));
            v.push((Act::Read, icon::TEXT_T, t("Текст").into()));
            v.push((Act::Translate, icon::TRANSLATE, t("Перевести").into()));
            v.push((Act::Pin, icon::PUSH_PIN, t("Закрепить").into()));
            if self.hooks.link.is_some() {
                v.push((Act::Link, icon::LINK_SIMPLE, t("Ссылка").into()));
            }
            v.push((Act::Qr, icon::QR_CODE, t("QR-код").into()));
        } else {
            v.push((Act::Big, icon::PLAY, t("Смотреть").into()));
        }
        if kind == Kind::Video && self.can_cut(&e) {
            if !self.is_studio(&e) {
                v.push((Act::Cut, icon::SCISSORS, t("Обрезать").into()));
            }
            if self.hooks.export.is_some() {
                let small = tf("До {n} МБ", &[("n", &self.share_mb)]);
                v.push((Act::Shrink, icon::ARROWS_IN_SIMPLE, small));
                v.push((Act::Gif, icon::GIF, "GIF".into()));
            }
        }
        v.push((Act::Reveal, icon::FOLDER_OPEN, t("В папке").into()));
        v.push((Act::Path, icon::CLIPBOARD_TEXT, t("Путь").into()));
        v
    }

    /// «Убрать…»: from the gallery alone or with the file.
    fn remove_menu(&self, r: &egui::Response, index: usize, act: &mut Option<Act>) {
        egui::Popup::menu(r).show(|ui| {
            ui.set_min_width(230.0);
            Self::remove_rows(ui, index, act);
        });
    }

    fn remove_rows(ui: &mut egui::Ui, index: usize, act: &mut Option<Act>) {
        if row(ui, icon::EYE_SLASH, t("Только из галереи")) {
            *act = Some(Act::Remove(index));
        }
        if row(ui, icon::TRASH, t("Вместе с файлом в корзину")) {
            *act = Some(Act::Trash(index));
        }
    }

    fn context_menu(&mut self, r: &egui::Response, index: usize) -> Option<Act> {
        let mut act = None;
        r.context_menu(|ui| {
            ui.set_min_width(230.0);
            if row(ui, icon::COPY, t("Копировать")) {
                act = Some(Act::Copy(index));
            }
            for (make, glyph, label) in self.deeds(index) {
                if row(ui, glyph, &label) {
                    act = Some(make(index));
                }
            }
            ui.separator();
            if self.entries[index].path.is_empty() {
                if row(ui, icon::TRASH, t("Убрать")) {
                    act = Some(Act::Remove(index));
                }
            } else {
                Self::remove_rows(ui, index, &mut act);
            }
        });
        act
    }

    fn actions(&mut self, ui: &mut egui::Ui, index: usize, act: &mut Option<Act>) {
        let w = ui.available_width();
        let e = self.entries[index].clone();
        let studio = kind_of(&e) == Kind::Video && self.can_cut(&e) && self.is_studio(&e);
        ui.spacing_mut().item_spacing = vec2(TILE_GAP, TILE_GAP);
        if studio {
            ui.horizontal(|ui| {
                let half = (w - TILE_GAP) / 2.0;
                if ui::primary(ui, t("Открыть в студии"), Some(half), 40.0).clicked()
                {
                    *act = Some(Act::Cut(index));
                }
                if ui::tone(ui, t("Копировать"), Some(half), 40.0).clicked() {
                    *act = Some(Act::Copy(index));
                }
            });
        } else if ui::primary(ui, t("Копировать"), Some(w), 40.0).clicked() {
            *act = Some(Act::Copy(index));
        }
        if e.path.is_empty() {
            if ui::tone(ui, t("Убрать"), Some(w), 38.0).clicked() {
                *act = Some(Act::Remove(index));
            }
            return;
        }
        let deeds = self.deeds(index);
        let total = deeds.len() + 1;
        let mut left = deeds.into_iter();
        for line in 0..total.div_ceil(3) {
            let n = (total - line * 3).min(3);
            let width = (w - TILE_GAP * (n - 1) as f32) / n as f32;
            ui.horizontal(|ui| {
                for _ in 0..n {
                    let Some((make, glyph, label)) = left.next() else {
                        let r = tile(ui, icon::TRASH, t("Убрать…"), width);
                        self.remove_menu(&r, index, act);
                        continue;
                    };
                    let made = make(index);
                    let free = self.job.is_none() || !made.is_slow();
                    let r = ui.add_enabled_ui(free, |ui| tile(ui, glyph, &label, width));
                    if r.inner.clicked() {
                        *act = Some(made);
                    }
                }
            });
        }
    }

    fn panel(&mut self, ui: &mut egui::Ui, index: usize, hit: &str, act: &mut Option<Act>) {
        let p = ui::pal(ui.ctx());
        let e = self.entries[index].clone();
        ui.spacing_mut().item_spacing.y = 10.0;
        // The rest of the panel takes about this much; a low window gets a smaller picture.
        let high = (ui.available_height() - 424.0).clamp(80.0, 176.0);
        let (area, r) = ui.allocate_exact_size(vec2(ui.available_width(), high), Sense::click());
        ui.painter().rect_filled(area, 10.0, p.well);
        match self.thumb(&e.path) {
            Some(t) => {
                egui::Image::new((t.id(), area.size()))
                    .corner_radius(8)
                    .paint_at(ui, fit(area, t.size()));
            }
            None if e.path.is_empty() => {}
            None => self.placeholder(ui, area, &e),
        }
        self.marks(ui, area, &e, true);
        if !e.path.is_empty() && r.on_hover_text(t("Открыть большим")).clicked() {
            *act = Some(Act::Big(index));
        }
        ui.spacing_mut().item_spacing.y = 2.0;
        let kind = kind_of(&e);
        let name = match kind {
            _ if e.path.is_empty() => t("Текст").to_string(),
            Kind::Photo => t("Фото").to_string(),
            Kind::Gif => "GIF".to_string(),
            Kind::Video => match self.secs.get(&e.path) {
                Some(s) => format!("{}, {}", t("Видео"), clock(*s)),
                None => t("Видео").to_string(),
            },
        };
        ui.horizontal(|ui| {
            let mark = if kind == Kind::Video {
                ui::ACCENT
            } else {
                p.muted
            };
            ui.label(
                RichText::new(kind_icon(kind))
                    .font(ui::icon_font(ui::TEXT_M))
                    .color(mark),
            );
            ui.label(RichText::new(name).font(ui::semi(ui::TEXT_M)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (at, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
                if star(ui, at, e.fav, "fav-panel") {
                    *act = Some(Act::Fav(index));
                }
            });
        });
        let mut data = vec![Self::title(&e), self.meta(&e)];
        let size = self.sizes.entry(e.path.clone());
        data.extend(size.or_insert_with(|| file_size(&e.path)).clone());
        ui::wrapped(
            ui,
            RichText::new(data.join(" · "))
                .font(ui::mono(ui::TEXT_XS))
                .color(p.muted),
        );
        ui.spacing_mut().item_spacing.y = 10.0;
        if !hit.is_empty() {
            let line = format!("«{hit}»");
            ui::short(ui, RichText::new(line).size(ui::TEXT_XS).color(p.warn));
        }
        if !self.tag_for.as_ref().is_some_and(|x| x.same(&e)) {
            self.new_tag.clear();
            self.tag_for = Some(e.clone());
        }
        self.tag_row(ui, index, &e, act);
        let foot = if e.path.is_empty() {
            40.0 + 38.0 + 20.0
        } else {
            let rows = (self.deeds(index).len() + 1).div_ceil(3) as f32;
            50.0 + (TILE_H + TILE_GAP) * rows
        };
        let left = ui.available_height() - foot;
        if !e.text.is_empty() && left > 40.0 {
            Frame::new()
                .fill(p.well)
                .corner_radius(10)
                .inner_margin(10)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::ScrollArea::vertical()
                        .max_height(left - 20.0)
                        .show(ui, |ui| {
                            ui.label(RichText::new(&e.text).size(ui::TEXT_XS).color(p.soft));
                        });
                });
        }
        ui.add_space((ui.available_height() - foot).max(0.0));
        self.actions(ui, index, act);
    }

    /// Tags of the shot, each with a cross, and a line for a new one.
    fn tag_row(&mut self, ui: &mut egui::Ui, index: usize, e: &Entry, act: &mut Option<Act>) {
        let p = ui::pal(ui.ctx());
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            if !e.tags.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    for tag in &e.tags {
                        let gone = chip(ui, &format!("{tag}  ×"), false);
                        if gone.on_hover_text(t("Убрать тег")).clicked() {
                            *act = Some(Act::Untag(index, tag.clone()));
                        }
                    }
                });
            }
            let edit = TextEdit::singleline(&mut self.new_tag)
                .hint_text(t("Новый тег, Enter"))
                .margin(Margin::symmetric(10, 7))
                .background_color(p.well)
                .desired_width(f32::INFINITY);
            let r = ui.add(edit);
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                let tag = std::mem::take(&mut self.new_tag);
                if !tag.trim().is_empty() {
                    *act = Some(Act::Tag(index, tag));
                }
                r.request_focus();
            }
        });
    }

    fn big_view(
        &mut self,
        ui: &mut egui::Ui,
        index: usize,
        near: [Option<usize>; 2],
        act: &mut Option<Act>,
    ) {
        let ctx = ui.ctx().clone();
        let p = ui::pal(&ctx);
        let e = self.entries[index].clone();
        let mut tex = self.full_picture(&e.path);
        let gif = kind_of(&e) == Kind::Gif;
        if gif {
            if self.playing.as_ref().is_none_or(|g| g.path != e.path) {
                self.playing = Some(Playing::start(&e.path));
            }
            let now = self.playing.as_mut().and_then(|g| g.frame(&ctx));
            tex = now.or(tex);
        }
        egui::Panel::top("big-head")
            .show_separator_line(false)
            .frame(Frame::new().fill(p.well).inner_margin(12))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui::ghost_icon(ui, icon::ARROW_LEFT, 38.0, t("Назад")).clicked() {
                        self.big = false;
                    }
                    for (other, glyph, tip) in [
                        (near[0], icon::CARET_LEFT, t("Предыдущий снимок")),
                        (near[1], icon::CARET_RIGHT, t("Следующий снимок")),
                    ] {
                        let free = other.is_some();
                        let r = ui.add_enabled_ui(free, |ui| ui::ghost_icon(ui, glyph, 38.0, tip));
                        if let (true, Some(i)) = (r.inner.clicked(), other) {
                            *act = Some(Act::Big(i));
                        }
                    }
                    let title = RichText::new(Self::title(&e)).font(ui::semi(ui::TEXT_S));
                    let meta = RichText::new(self.meta(&e))
                        .font(ui::mono(ui::TEXT_XS))
                        .color(p.muted);
                    // What is left by the buttons on the right.
                    let icons = self.deeds(index).len() as f32;
                    let room = (ui.available_width() - 48.0 * icons - 240.0).max(60.0);
                    ui.allocate_ui(vec2(room, 38.0), |ui| {
                        ui.horizontal_centered(|ui| {
                            ui.add(egui::Label::new(title).truncate());
                            if ui.available_width() > 60.0 {
                                ui.add(egui::Label::new(meta).truncate());
                            }
                        });
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if !gif && ui::tone(ui, t("Редактор"), None, 38.0).clicked() {
                            *act = Some(Act::Edit(index));
                        }
                        if ui::primary(ui, t("Копировать"), None, 38.0).clicked() {
                            *act = Some(Act::Copy(index));
                        }
                        let more = ui::ghost_icon(ui, icon::TRASH, 38.0, t("Убрать…"));
                        self.remove_menu(&more, index, act);
                        for (make, glyph, label) in self.deeds(index).into_iter().skip(1).rev() {
                            let made = make(index);
                            let free = self.job.is_none() || !made.is_slow();
                            let r = ui
                                .add_enabled_ui(free, |ui| ui::ghost_icon(ui, glyph, 38.0, &label));
                            if r.inner.clicked() {
                                *act = Some(made);
                            }
                        }
                    });
                });
            });
        if let Some((_, photo)) = &mut self.photo {
            photo.poll();
            egui::Panel::top("big-photo")
                .show_separator_line(false)
                .frame(
                    Frame::new()
                        .fill(p.well)
                        .inner_margin(Margin::symmetric(12, 4)),
                )
                .show(ui, |ui| photo.bar(ui));
        }
        if !self.status.is_empty() {
            // Over the picture, so it does not jump.
            egui::Area::new("big-said".into())
                .anchor(egui::Align2::CENTER_BOTTOM, vec2(0.0, -20.0))
                .interactable(false)
                .show(&ctx, |ui| {
                    Frame::new()
                        .fill(p.main)
                        .corner_radius(9)
                        .inner_margin(Margin::symmetric(14, 8))
                        .show(ui, |ui| {
                            ui.label(RichText::new(&self.status).size(ui::TEXT_S))
                        });
                });
        }
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.well).inner_margin(12))
            .show(ui, |ui| {
                let area = ui.available_rect_before_wrap();
                let r = ui.allocate_rect(area, Sense::click());
                match tex {
                    Some(t) => {
                        let at = fit(area, t.size());
                        egui::Image::new((t.id(), area.size()))
                            .corner_radius(6)
                            .paint_at(ui, at);
                        if let Some((_, photo)) = &mut self.photo {
                            photo.over(ui, at, &r);
                        }
                    }
                    None => self.placeholder(ui, area, &e),
                }
                if r.double_clicked() && self.photo.is_none() {
                    self.big = false;
                }
            });
    }
}

impl History {
    /// The big view is open: Esc belongs to it.
    pub fn is_big(&self) -> bool {
        self.big
    }

    /// What the header buttons asked for since the last call.
    pub fn wish(&mut self) -> Option<Wish> {
        self.wish.take()
    }

    /// Settings and About, on the side the panel comes from.
    fn panel_icons(&mut self, ui: &mut egui::Ui) {
        if ui::live_icon(ui, icon::GEAR_SIX, t("Настройки"), FRAC_PI_2, 0.0).clicked() {
            self.wish = Some(Wish::Settings);
        }
        if ui::live_icon(ui, icon::INFO, t("О программе"), 0.0, 2.0).clicked() {
            self.wish = Some(Wish::About);
        }
    }

    /// Kind with counts, studio only, and the period at the right edge; wraps when narrow.
    fn filters(&mut self, ui: &mut egui::Ui, counts: [usize; 4]) {
        ui.horizontal_wrapped(|ui| {
            let items = [t("Всё"), t("Фото"), t("Видео"), "GIF"];
            let items: Vec<String> = items
                .iter()
                .zip(counts)
                .map(|(name, n)| format!("{name} {n}"))
                .collect();
            let items: Vec<&str> = items.iter().map(String::as_str).collect();
            if let Some(i) = ui::segmented(ui, &items, self.kind, 32.0) {
                self.kind = i;
            }
            // Off it is only an outline, so as not to look pressed beside the chosen kind.
            let quiet = ui::pal(ui.ctx()).line;
            let look = |on: bool| {
                if on {
                    (ui::ACCENT.gamma_multiply(0.18), ui::ACCENT)
                } else {
                    (egui::Color32::TRANSPARENT, quiet)
                }
            };
            let outlined = |label: String, on: bool| {
                let (fill, line) = look(on);
                egui::Button::new(label)
                    .selected(on)
                    .fill(fill)
                    .stroke(egui::Stroke::new(1.0, line))
                    .corner_radius(10)
                    .min_size(vec2(0.0, 38.0))
            };
            let loved = self.entries.iter().filter(|e| e.fav).count();
            let label = format!("{} {loved}", t("Избранное"));
            if ui.add(outlined(label, self.fav_only)).clicked() {
                self.fav_only = !self.fav_only;
            }
            let label = t("Только студия").to_string();
            if ui.add(outlined(label, self.studio_only)).clicked() {
                self.studio_only = !self.studio_only;
            }
            let periods = [t("За всё время"), t("Сегодня"), t("Неделя")];
            let font = ui::semi(ui::TEXT_S);
            let need: f32 = periods
                .iter()
                .map(|s| {
                    let g = ui.painter().layout_no_wrap(
                        s.to_string(),
                        font.clone(),
                        egui::Color32::WHITE,
                    );
                    g.size().x + 28.0
                })
                .sum::<f32>()
                + 6.0;
            if ui.available_width() < need {
                ui.end_row();
            } else {
                ui.add_space(ui.available_width() - need);
            }
            if let Some(i) = ui::segmented(ui, &periods, self.period, 32.0) {
                self.period = i;
            }
        });
        let tags = self.tags();
        if tags.is_empty() {
            return;
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            egui::ScrollArea::horizontal().show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for (tag, n) in tags {
                    let on = self.tag.as_ref() == Some(&tag);
                    if chip(ui, &format!("{tag} {n}"), on).clicked() {
                        self.tag = (!on).then_some(tag);
                    }
                }
            });
        });
    }

    /// Draws the page into the free space of `ui`. `active`: nothing covers it, keys are its own.
    /// `panel_left`: the settings panel comes from the left, its icons go there.
    pub fn show(&mut self, ui: &mut egui::Ui, active: bool, panel_left: bool) {
        let ctx = ui.ctx().clone();
        self.refresh(&ctx);
        self.poll(&ctx);
        if self.said.0 != self.status {
            self.said = (self.status.clone(), Instant::now());
        } else if self.job.is_none() && self.said.1.elapsed() > Duration::from_secs(6) {
            self.status.clear();
        }
        if active
            && self.big
            && ctx.input(|i| i.key_pressed(Key::Escape))
            && !self.photo.as_mut().is_some_and(|p| p.1.unpin())
        {
            self.big = false;
        }
        // Another shot or the grid: the translation is not wanted any more.
        let shown = self.selected.filter(|_| self.big);
        let shown = shown.and_then(|i| self.entries.get(i)).map(|e| &e.path);
        if self.photo.as_ref().is_some_and(|p| Some(&p.0) != shown) {
            self.photo = None;
        }
        if self
            .playing
            .as_ref()
            .is_some_and(|g| Some(&g.path) != shown)
        {
            self.playing = None;
        }
        let p = ui::pal(&ctx);
        let mut visible = self.found();
        let mut counts = [visible.len(), 0, 0, 0];
        for v in &visible {
            counts[kind_of(&self.entries[v.0]) as usize + 1] += 1;
        }
        self.narrow(&mut visible);
        if !visible.iter().any(|v| Some(v.0) == self.selected) {
            self.big &= self.selected.is_none();
            self.selected = visible.first().map(|v| v.0);
        }
        let mut act = if active {
            self.keys(&ctx, &visible)
        } else {
            None
        };
        if self.big
            && let Some(i) = self.selected
        {
            let shots: Vec<usize> = visible
                .iter()
                .map(|v| v.0)
                .filter(|i| Self::is_picture(&self.entries[*i]))
                .collect();
            let at = shots.iter().position(|s| *s == i).unwrap_or(0);
            let near = [
                at.checked_sub(1).and_then(|a| shots.get(a)).copied(),
                shots.get(at + 1).copied(),
            ];
            self.big_view(ui, i, near, &mut act);
            if let Some(a) = act {
                self.apply(a);
            }
            return;
        }
        egui::Panel::top("head")
            .show_separator_line(false)
            .frame(Frame::new().fill(p.bg).inner_margin(Margin {
                left: 20,
                right: 12,
                top: 14,
                bottom: 12,
            }))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if panel_left {
                        self.panel_icons(ui);
                        ui.add_space(6.0);
                    }
                    ui::heading(ui, t("Галерея"), ui::TEXT_XL);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if !panel_left {
                            self.panel_icons(ui);
                        }
                        if ui::ghost_text(ui, t("Открыть папку"), 36.0).clicked() {
                            (self.hooks.open_folder)();
                        }
                        Frame::new()
                            .fill(p.card)
                            .stroke(egui::Stroke::new(1.0, p.line))
                            .corner_radius(10)
                            .inner_margin(Margin::symmetric(12, 0))
                            .show(ui, |ui| {
                                ui.set_height(ui::BTN_L);
                                ui.set_width(ui.available_width().min(280.0));
                                ui.horizontal_centered(|ui| {
                                    ui.label(
                                        RichText::new(icon::MAGNIFYING_GLASS)
                                            .font(ui::icon_font(ui::TEXT_M))
                                            .color(p.muted),
                                    );
                                    let clear = !self.query.is_empty();
                                    let room = if clear {
                                        ui::BTN_S + ui.spacing().item_spacing.x
                                    } else {
                                        0.0
                                    };
                                    ui.add(
                                        TextEdit::singleline(&mut self.query)
                                            .frame(Frame::NONE)
                                            .hint_text(t("Поиск по тексту на снимках"))
                                            .desired_width((ui.available_width() - room).max(40.0)),
                                    );
                                    if clear
                                        && ui::ghost_icon(ui, icon::X, ui::BTN_S, t("Очистить"))
                                            .clicked()
                                    {
                                        self.query.clear();
                                    }
                                });
                            });
                    });
                });
            });
        egui::Panel::bottom("foot")
            .show_separator_line(false)
            .frame(Frame::new().fill(p.bg).inner_margin(Margin {
                left: 20,
                right: 20,
                top: 6,
                bottom: 10,
            }))
            .show(ui, |ui| {
                let text = if self.status.is_empty() {
                    t(
                        "Стрелки выбирают снимок, Enter открывает большим. Галерея хранится только \
                     на этом компьютере.",
                    )
                } else {
                    &self.status
                };
                ui.label(RichText::new(text).size(ui::TEXT_XS).color(p.muted));
            });
        if let Some(i) = self.selected {
            let hit = visible
                .iter()
                .find(|v| v.0 == i)
                .map_or(String::new(), |v| v.1.clone());
            egui::Panel::right("info")
                .exact_size(PANEL_W + 12.0)
                .show_separator_line(false)
                .frame(Frame::new().fill(p.bg).inner_margin(Margin {
                    left: 0,
                    right: 12,
                    top: 0,
                    bottom: 0,
                }))
                .show(ui, |ui| {
                    Frame::new()
                        .fill(p.main)
                        .stroke(egui::Stroke::new(1.0, p.line))
                        .corner_radius(12)
                        .inner_margin(12)
                        .show(ui, |ui| {
                            ui.set_min_height(ui.available_height());
                            ui.set_width(ui.available_width());
                            self.panel(ui, i, &hit, &mut act);
                        });
                });
        }
        // Beside the panel, not over it: its buttons need the height.
        egui::Panel::top("filters")
            .show_separator_line(false)
            .frame(Frame::new().fill(p.bg).inner_margin(Margin {
                left: 20,
                right: 12,
                top: 0,
                bottom: 12,
            }))
            .show(ui, |ui| self.filters(ui, counts));
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg).inner_margin(Margin {
                left: 20,
                right: 12,
                top: 0,
                bottom: 0,
            }))
            .show(ui, |ui| {
                if visible.is_empty() {
                    ui.vertical_centered(|ui| {
                        ui.add_space((ui.available_height() / 2.0 - 40.0).max(0.0));
                        let none = self.entries.is_empty();
                        let text = if none {
                            t("Здесь появятся сохранённые снимки")
                        } else {
                            t("Ничего не найдено")
                        };
                        ui.label(RichText::new(text).color(p.muted));
                        if !none && ui::ghost_text(ui, t("Сбросить фильтры"), 36.0).clicked()
                        {
                            self.query.clear();
                            self.period = 0;
                            self.kind = 0;
                            self.studio_only = false;
                            self.fav_only = false;
                            self.tag = None;
                        }
                    });
                    return;
                }
                let columns = (((ui.available_width() + GAP) / (CARD_W + GAP)) as usize).max(1);
                self.columns = columns;
                let width = (ui.available_width() - GAP * (columns - 1) as f32) / columns as f32;
                let (lines, total) = self.layout(&visible);
                if std::mem::take(&mut self.show_selected) {
                    let cell = visible.iter().position(|v| Some(v.0) == self.selected);
                    let row = cell.and_then(|c| line_of(&lines, c));
                    self.scroll_to = row.map(|l| (lines[l].y - HEAD_H).max(0.0));
                }
                let mut area = egui::ScrollArea::vertical().auto_shrink(false);
                if let Some(y) = self.scroll_to.take() {
                    area = area.vertical_scroll_offset(y);
                }
                ui.spacing_mut().item_spacing.y = 0.0;
                let out = area.show_viewport(ui, |ui, view| {
                    let (all, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), total), Sense::hover());
                    let first = lines.partition_point(|l| l.y + l.height() <= view.min.y);
                    for line in lines[first..].iter().take_while(|l| l.y < view.max.y) {
                        let top = all.min + vec2(0.0, line.y);
                        if line.head {
                            let time = &self.entries[visible[line.cells.start].0].time;
                            ui.painter().text(
                                top + vec2(0.0, HEAD_H / 2.0 - 3.0),
                                egui::Align2::LEFT_CENTER,
                                day_label(time, &self.now),
                                ui::semi(ui::TEXT_S),
                                p.muted,
                            );
                            continue;
                        }
                        for (c, cell) in line.cells.clone().enumerate() {
                            let min = top + vec2((width + GAP) * c as f32, 0.0);
                            let rect = Rect::from_min_size(min, vec2(width, CARD_H));
                            if let Some(a) = self.card(ui, rect, visible[cell].0) {
                                act = Some(a);
                            }
                        }
                    }
                });
                self.scroll = (out.state.offset.y, out.inner_rect.height());
            });
        if let Some(a) = act {
            self.apply(a);
        }
        if self.drag.as_ref().is_some_and(|p| Self::unblurred(p)) {
            self.drag = None;
            self.status = blur_left();
        }
        if let (Some(path), Some(drag)) = (self.drag.take(), self.hooks.drag_file)
            && let Err(e) = drag(Path::new(&path))
        {
            self.status = tf("Не получилось: {e}", &[("e", &e)]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_by_record_and_extension() {
        let of = |path: &str, kind: &str| {
            kind_of(&Entry::new(String::new(), path, (1, 1), "", kind, ""))
        };
        assert_eq!(of("a.MP4", "record"), Kind::Video);
        assert_eq!(of("a.GIF", "record"), Kind::Gif);
        assert_eq!(of("a.png", "region"), Kind::Photo);
    }

    #[test]
    fn day_headers() {
        let now = "2026-12-25T10:00:00";
        assert_eq!(day_label("2026-12-25T01:00:00", now), "Сегодня");
        assert_eq!(day_label("2026-12-24T23:00:00", now), "Вчера");
        assert_eq!(day_label("2026-12-20T12:00:00", now), "20 декабря");
        assert_eq!(day_label("2025-01-02T12:00:00", now), "2 января 2025");
        assert_eq!(day_label("broken", now), "broken");
    }

    #[test]
    fn rows_break_by_day_and_arrows_skip_headers() {
        let (lines, total) = lines(&["b", "b", "b", "a", "a"], 2);
        let cells: Vec<_> = lines.iter().map(|l| (l.head, l.cells.clone())).collect();
        assert_eq!(
            cells,
            [
                (true, 0..3),
                (false, 0..2),
                (false, 2..3),
                (true, 3..5),
                (false, 3..5),
            ]
        );
        assert_eq!(total, 2.0 * HEAD_H + 3.0 * (CARD_H + GAP));
        assert_eq!(vertical(&lines, 1, true), 2);
        assert_eq!(vertical(&lines, 2, true), 3);
        assert_eq!(vertical(&lines, 4, false), 2);
        assert_eq!(vertical(&lines, 4, true), 4);
    }
}
