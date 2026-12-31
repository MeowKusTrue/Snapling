//! Annotation editor window (egui), `assets/design/Editor.dc.html`. Runs as its own process
//! (`snapling --edit <file>`): winit allows one event loop per process, and closing the editor
//! returns its memory. Drawing is previewed with egui shapes and committed through `annotate`
//! (tiny-skia), so what is saved is what the core renders on every OS.

use crate::looks_ui;
use crate::ui::{self, ACCENT};
use eframe::egui::{
    self, Align2, Color32, ColorImage, Frame, Key, KeyboardShortcut, Margin, Modifiers, Pos2, Rect,
    RichText, Sense, Shape, Stroke, StrokeKind, TextureHandle, TextureOptions, Vec2, epaint, vec2,
};
use egui_phosphor::regular as icon;
use snapling_core::annotate::Pixmap;
use snapling_core::annotate::{
    self, BlurStyle, DrawStyle, Element, History, ImageOp, Kind, Look, Pt,
};
use snapling_core::config::{Config, DrawCfg};
use snapling_core::i18n::{n, t, tf};
use snapling_core::{beautify, project, storage};
use std::path::{Path, PathBuf};

type SaveAs = fn(&[u8], u32, u32, &str) -> Result<Option<PathBuf>, String>;

pub(crate) type Lines = Result<Vec<(String, [u32; 4])>, String>;

/// Platform side: clipboard, the configured save folder, OCR.
pub struct Hooks {
    pub copy: fn(&[u8], u32, u32) -> Result<(), String>,
    /// bgra, width, height, source app → saved path.
    pub save: fn(&[u8], u32, u32, &str) -> Result<PathBuf, String>,
    /// Same, after the native dialog; `None` = cancelled.
    pub save_as: SaveAs,
    /// OCR, then the translation window.
    pub text: fn(&[u8], u32, u32),
    /// PaddleOCR lines with boxes `[x, y, w, h]`; blocks.
    pub lines: fn(&[u8], u32, u32) -> Lines,
    /// Offline translation of each line into the language from the settings; blocks.
    pub translate: fn(&[String]) -> Result<Vec<String>, String>,
    pub models: PathBuf,
    pub warn: fn(&str),
}

/// Patches clear of what was hidden after the picture was read: they still say it.
fn uncovered(mut patches: Vec<Element>, before: &[Element], now: &[Element]) -> Vec<Element> {
    patches.retain(|p| !annotate::under_cover(p, now.iter().filter(|e| !before.contains(e))));
    patches
}

/// Whether a selection holds a QR code; a quick look at a smaller copy.
pub(crate) fn lookup_qr(bgra: &[u8], w: u32, h: u32) -> bool {
    let long = w.max(h);
    let found = if long > 2560 {
        let (nw, nh) = (
            (w as u64 * 2560 / long as u64).max(1) as u32,
            (h as u64 * 2560 / long as u64).max(1) as u32,
        );
        let mut small = Vec::with_capacity(nw as usize * nh as usize * 4);
        for y in 0..nh {
            for x in 0..nw {
                let at = ((y as u64 * h as u64 / nh as u64) * w as u64
                    + x as u64 * w as u64 / nw as u64) as usize
                    * 4;
                small.extend_from_slice(&bgra[at..at + 4]);
            }
        }
        snapling_core::qr::decode_quick(&small, nw, nh)
    } else {
        snapling_core::qr::decode_quick(bgra, w, h)
    };
    found.is_ok_and(|found| !found.is_empty())
}

/// Where it was written, and what went wrong with its project.
type Saved = Result<(PathBuf, Option<String>), String>;

/// Paragraphs of a picture and where their translations go.
pub(crate) struct Placing<'a> {
    bgra: &'a [u8],
    w: u32,
    h: u32,
    found: Vec<(String, [u32; 4])>,
    groups: Vec<Vec<usize>>,
    pub texts: Vec<String>,
    placed: Vec<[f32; 4]>,
}

impl<'a> Placing<'a> {
    pub fn new(bgra: &'a [u8], w: u32, h: u32, lines: Vec<(String, [u32; 4])>) -> Self {
        let found: Vec<(String, [u32; 4])> = lines
            .into_iter()
            .filter(|(s, _)| s.chars().any(char::is_alphabetic))
            .collect();
        // Whole paragraphs go to the translator, not the lines they were wrapped into.
        let groups = snapling_translate::paragraphs(&found);
        let texts = groups
            .iter()
            .map(|g| {
                let mut text = found[g[0]].0.trim().to_string();
                for &i in &g[1..] {
                    snapling_translate::join_wrapped(&mut text, found[i].0.trim());
                }
                text
            })
            .collect();
        Self {
            bgra,
            w,
            h,
            found,
            groups,
            texts,
            placed: Vec::new(),
        }
    }

    /// Where paragraph `i` is.
    pub fn area(&self, i: usize) -> [u32; 4] {
        let [mut x0, mut y0, mut x1, mut y1] = [u32::MAX, u32::MAX, 0, 0];
        for &i in &self.groups[i] {
            let [x, y, w, h] = self.found[i].1;
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + w), y1.max(y + h));
        }
        [x0, y0, x1 - x0, y1 - y0]
    }

    /// Lays `text` over paragraph `i`; one that stays as it was takes no room from the next.
    pub fn put(&mut self, i: usize, text: &str) -> Element {
        let (bgra, w, h, group) = (self.bgra, self.w, self.h, &self.groups[i]);
        let same = text.trim() == self.texts[i];
        let [x0, y0, wide, tall] = self.area(i);
        let (x1, y1) = (x0 + wide, y0 + tall);
        let (bg, ink) = annotate::patch_colors(bgra, w, h, [x0, y0, x1 - x0, y1 - y0]);
        let pad = 2;
        let (x, y) = (x0.saturating_sub(pad), y0.saturating_sub(pad));
        let size = [x1 + pad - x, y1 + pad - y];
        let free = annotate::free_space(bgra, w, h, [x, y, size[0], size[1]], bg);
        let size = size.map(|v| v as f32);
        let mut room = free.map(|v| v as f32);
        let (x, y) = (x as f32, y as f32);
        // Patches already grown into the same empty space.
        for &[px, py, pw, ph] in &self.placed {
            if py < y + size[1] && y < py + ph && px >= x + size[0] {
                room[0] = room[0].min(px - x).max(size[0]);
            }
            if px < x + size[0] && x < px + pw && py >= y + size[1] {
                room[1] = room[1].min(py - y).max(size[1]);
            }
        }
        let (text, width, height) = annotate::patch_layout(text.trim(), size, room, group.len());
        if !same {
            self.placed.push([x, y, width, height]);
        }
        Element {
            clear: 0,
            kind: Kind::Patch(
                Pt { x, y },
                Pt {
                    x: x + width,
                    y: y + height,
                },
                text,
                ink,
            ),
            color: bg,
            size: 5.0,
        }
    }
}

/// OCR, translation and colors for «Перевести на картинке».
pub(crate) fn place_lines(
    bgra: &[u8],
    w: u32,
    h: u32,
    lines: fn(&[u8], u32, u32) -> Lines,
    translate: fn(&[String]) -> Result<Vec<String>, String>,
) -> Result<Vec<Element>, String> {
    let mut placing = Placing::new(bgra, w, h, lines(bgra, w, h)?);
    if placing.texts.is_empty() {
        return Ok(Vec::new());
    }
    let done = translate(&placing.texts)?;
    if done.len() != placing.texts.len() {
        return Err(format!(
            "translation returned {} lines for {}",
            done.len(),
            placing.texts.len()
        ));
    }
    let mut placed = Vec::new();
    for (i, text) in done.iter().enumerate() {
        let patch = placing.put(i, text);
        if text.trim() != placing.texts[i] {
            placed.push(patch);
        }
    }
    Ok(placed)
}

/// The picture as a texture image, shrunk to the GPU's side limit.
pub(crate) fn texture_image(ctx: &egui::Context, rgba: &[u8], w: usize, h: usize) -> ColorImage {
    let max = ctx.input(|i| i.max_texture_side);
    if w <= max && h <= max {
        return ColorImage::from_rgba_unmultiplied([w, h], rgba);
    }
    let k = max as f32 / w.max(h) as f32;
    let (nw, nh) = (
        ((w as f32 * k) as usize).max(1),
        ((h as f32 * k) as usize).max(1),
    );
    let mut small = Vec::with_capacity(nw * nh * 4);
    for y in 0..nh {
        for x in 0..nw {
            let at = (y * h / nh * w + x * w / nw) * 4;
            small.extend_from_slice(&rgba[at..at + 4]);
        }
    }
    ColorImage::from_rgba_unmultiplied([nw, nh], &small)
}

const COLORS: [[u8; 3]; 8] = [
    [255, 59, 48],
    [255, 138, 31],
    [255, 204, 0],
    [52, 199, 89],
    [10, 132, 255],
    [175, 82, 222],
    [17, 17, 17],
    [255, 255, 255],
];
const ZOOM_STEP: f32 = 1.25;
const ZOOM_RANGE: (f32, f32) = (0.1, 8.0);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Select,
    Arrow,
    Line,
    Rect,
    Ellipse,
    Pen,
    Marker,
    Text,
    Step,
    Pixelate,
    Redact,
    Spotlight,
    Crop,
}

/// Tools with a look of their own, and its place in `DrawStyle::looks`.
const LOOKS: [(Tool, usize); 10] = [
    (Tool::Arrow, 0),
    (Tool::Line, 1),
    (Tool::Rect, 2),
    (Tool::Ellipse, 3),
    (Tool::Pen, 4),
    (Tool::Marker, 5),
    (Tool::Text, 6),
    (Tool::Step, 7),
    (Tool::Pixelate, 8),
    (Tool::Redact, 9),
];

const TOOLS: [(Tool, &str, &str, Key); 13] = [
    (Tool::Select, icon::CURSOR, n("Выбор"), Key::V),
    (Tool::Arrow, icon::ARROW_UP_RIGHT, n("Стрелка"), Key::A),
    (Tool::Line, icon::LINE_SEGMENT, n("Линия"), Key::L),
    (Tool::Rect, icon::SQUARE, n("Прямоугольник"), Key::R),
    (Tool::Ellipse, icon::CIRCLE, n("Эллипс"), Key::O),
    (Tool::Pen, icon::PENCIL_SIMPLE, n("Перо"), Key::P),
    (Tool::Marker, icon::HIGHLIGHTER, n("Маркер"), Key::M),
    (Tool::Text, icon::TEXT_T, n("Текст"), Key::T),
    (Tool::Step, icon::NUMBER_CIRCLE_ONE, n("Нумерация"), Key::N),
    (Tool::Pixelate, icon::CHECKERBOARD, n("Размытие"), Key::B),
    (Tool::Redact, icon::EYE_SLASH, n("Скрыть данные"), Key::H),
    (Tool::Spotlight, icon::FLASHLIGHT, n("Прожектор"), Key::S),
    (Tool::Crop, icon::CROP, n("Обрезка"), Key::C),
];
/// Pick `TOOLS[1..]` in the order the selection overlay numbers them.
const DIGITS: [Key; 9] = [
    Key::Num1,
    Key::Num2,
    Key::Num3,
    Key::Num4,
    Key::Num5,
    Key::Num6,
    Key::Num7,
    Key::Num8,
    Key::Num9,
];
const BLUR_SHAPES: [&str; 3] = ["brush", "rect", "oval"];

/// Set for an editor whose shot auto save did not write.
pub const UNSAVED_ENV: &str = "SNAPLING_UNSAVED";

/// `file`: a hand-off `.raw` (deleted once read) or a `.snapling.json` project.
pub fn run(file: &Path, hooks: Hooks) {
    let opened = if project::is_project(file) {
        project::load(file)
    } else {
        let raw = annotate::read_raw(file);
        crate::remove_handoff(file);
        crate::remove_handoff(&annotate::doc_path(file));
        raw.and_then(|raw| {
            let base = annotate::pixmap_from_bgra(&raw.bgra, raw.width, raw.height)
                .ok_or_else(|| t("неверный размер").to_string())?;
            Ok(project::Project {
                base,
                app: raw.app,
                doc: annotate::Doc {
                    elements: raw.elements,
                    ..Default::default()
                },
                image: PathBuf::new(),
            })
        })
    };
    let opened = match opened {
        Ok(p) => p,
        Err(e) => return (hooks.warn)(&tf("Не удалось открыть снимок.\n{e}", &[("e", &e)])),
    };
    let (w, h) = (opened.base.width() as f32, opened.base.height() as f32);
    let area = ui::work_area_at_cursor();
    let scale = area.map_or(1.0, |a| a.4);
    let big = w / scale > 1040.0 || h / scale > 700.0;
    let mut size = [
        (w / scale + 380.0).clamp(1000.0, 1440.0),
        (h / scale + 180.0).clamp(700.0, 900.0),
    ];
    if let Some((_, _, aw, ah, _)) = area {
        size = [size[0].min(aw * 0.9), size[1].min(ah * 0.9)];
    }
    let mut viewport =
        ui::viewport(t("Snapling — редактор"), size, [760.0, 500.0]).with_maximized(big);
    if let Some((ax, ay, aw, ah, _)) = area {
        viewport = viewport.with_position([ax + (aw - size[0]) / 2.0, ay + (ah - size[1]) / 2.0]);
    }
    viewport.drag_and_drop = Some(false);
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let warn = hooks.warn;
    let res = eframe::run_native(
        "Snapling editor",
        options,
        Box::new(move |cc| {
            ui::init(cc);
            Ok(Box::new(Editor::new(opened, hooks, cc.egui_ctx.clone())))
        }),
    );
    if let Err(e) = res {
        warn(&tf("Редактор не запустился.\n{e}", &[("e", &e)]));
    }
}

struct Editor {
    base: Pixmap,
    app: String,
    /// The image an opened project belongs to: a save writes over it. Empty for a new shot.
    image: PathBuf,
    save_cfg: snapling_core::config::Save,
    hooks: Hooks,
    history: History,
    tex: Option<TextureHandle>,
    /// «Оформить» open: the canvas shows the styled result and the side panel its settings.
    styling: bool,
    /// Styled result shown while styling, and the doc it was made from.
    styled: Option<(TextureHandle, annotate::Doc, [usize; 2])>,
    dirty: bool,
    composed_at: std::time::Instant,
    tool: Tool,
    color: [u8; 3],
    /// Last colour taken from the picker or the eyedropper.
    custom: Option<[u8; 3]>,
    /// The picker already took an undo point for the picked element.
    mixing: bool,
    /// The next click on the picture takes its colour.
    eyedrop: bool,
    size: f32,
    /// See `Element::clear`.
    clear: u8,
    style: DrawStyle,
    /// Number for the next badge, when it is not simply the one after the last.
    next: Option<u32>,
    /// `[draw]` as last written, so only changes go to the file.
    draw_cfg: DrawCfg,
    /// The style in it.
    stored: DrawStyle,
    /// The style of the last frame and when it last changed.
    seen: (DrawStyle, std::time::Instant),
    blur: BlurStyle,
    /// What «Размытие» draws, an index into `BLUR_SHAPES`.
    blur_shape: usize,
    drag: Option<Element>,
    /// Text being typed: image position and content.
    /// Text being typed: position, content, the dragged frame (width, height) if any.
    typing: Option<(Pt, String, Option<Vec2>)>,
    /// Index the label being re-typed came from; it goes back there.
    retyping: Option<usize>,
    /// The text box had the focus last frame: egui drops it on Esc before anything is drawn.
    box_focus: bool,
    /// Esc of this frame is for the text box.
    box_esc: bool,
    /// The label being typed as last painted.
    live: Option<(Element, egui::TextureHandle)>,
    /// The picked label's frame is being dragged wider or narrower.
    resizing: bool,
    /// Element under the «Выбор» tool.
    picked: Option<usize>,
    /// Grip of the picked element being dragged, and its shape when the drag began.
    stretching: Option<(usize, Kind)>,
    /// Picked element is being dragged, image position of the last step.
    moving: Option<Pt>,
    /// Display points per image pixel; `None` = fit the window.
    zoom: Option<f32>,
    pan: Vec2,
    /// Right panel shows «Картинка» instead of «Инструмент».
    picture_tab: bool,
    straighten: f32,
    /// Width and height typed into «Размер», and the picture size they started from.
    resize: [(u32, u32); 2],
    keep_aspect: bool,
    /// Unspent part of a wheel notch.
    wheel: f32,
    /// Picked element and time of the last wheel resize: one undo step per gesture.
    wheel_at: Option<(usize, f64)>,
    status: String,
    /// Set together with `status` when it reports a failure: it stays longer.
    failed: bool,
    /// The status on screen: its text, since when, the doc then, whether a failure.
    seen_status: (String, std::time::Instant, annotate::Doc, bool),
    /// A save running on its thread; the second value is what went wrong with the project.
    saving: Option<std::thread::JoinHandle<Saved>>,
    /// «Скрыть личное»: OCR running on its thread.
    hiding: Option<std::thread::JoinHandle<Result<Vec<[f32; 4]>, String>>>,
    /// «Перевести на картинке»: OCR and translation running on their thread.
    placing: Option<std::thread::JoinHandle<Result<Vec<Element>, String>>>,
    /// What was drawn when the translation started: read already covered.
    placing_over: Vec<Element>,
    /// The doc as last saved or copied; `None` after a failed save.
    saved: Option<annotate::Doc>,
    /// The unsaved changes menu is open, its top right corner here.
    confirm_close: Option<Pos2>,
    /// Bottom right of «Копировать и закрыть», and where the next such menu goes.
    copy_at: Pos2,
    ask_at: Option<Pos2>,
    /// Asks for the reading model before «Перевести на картинке» (`true`) or «Спрятать личное».
    ask_reader: Option<bool>,
    close_after_save: bool,
    leaving: bool,
    raised: bool,
    ctx: egui::Context,
}

impl Editor {
    fn new(opened: project::Project, hooks: Hooks, ctx: egui::Context) -> Self {
        let cfg = Config::load_or_create(&ui::config_path()).unwrap_or_default();
        // The font list is slow to build the first time: not on the frame that opens the panel.
        std::thread::spawn(snapling_core::fonts::families);
        // Ctrl with plus, minus and 0 zooms the picture, not the interface.
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        let auto_saved = cfg.save.auto_save && std::env::var_os(UNSAVED_ENV).is_none();
        let saved =
            (auto_saved || !opened.image.as_os_str().is_empty()).then(|| opened.doc.clone());
        let first = cfg.draw.style().looks[LOOKS[0].1];
        Self {
            base: opened.base,
            app: opened.app,
            image: opened.image,
            save_cfg: cfg.save.clone(),
            hooks,
            saved,
            confirm_close: None,
            copy_at: Pos2::ZERO,
            ask_at: None,
            ask_reader: None,
            close_after_save: false,
            leaving: false,
            raised: false,
            history: History::new(opened.doc),
            tex: None,
            styling: cfg!(debug_assertions) && std::env::var_os("SNAP_STYLE").is_some(),
            styled: None,
            dirty: true,
            composed_at: std::time::Instant::now(),
            tool: Tool::Arrow,
            color: first.color,
            custom: None,
            mixing: false,
            eyedrop: false,
            size: first.size,
            clear: first.clear,
            style: cfg.draw.style(),
            next: None,
            blur: BlurStyle {
                gauss: cfg.blur.gauss,
                strength: cfg.blur.strength.min(2),
            },
            stored: cfg.draw.style(),
            seen: (cfg.draw.style(), std::time::Instant::now()),
            draw_cfg: cfg.draw,
            blur_shape: ui::state_get_str("blur-shape")
                .and_then(|v| BLUR_SHAPES.iter().position(|s| *s == v))
                .unwrap_or(0),
            drag: None,
            typing: None,
            retyping: None,
            box_focus: false,
            box_esc: false,
            live: None,
            resizing: false,
            picked: None,
            stretching: None,
            moving: None,
            zoom: None,
            pan: Vec2::ZERO,
            picture_tab: false,
            straighten: 0.0,
            resize: [(0, 0); 2],
            keep_aspect: true,
            wheel: 0.0,
            wheel_at: None,
            status: String::new(),
            failed: false,
            seen_status: (
                String::new(),
                std::time::Instant::now(),
                Default::default(),
                false,
            ),
            saving: None,
            hiding: None,
            placing: None,
            placing_over: Vec::new(),
            ctx,
        }
    }

    fn el(&self, kind: Kind) -> Element {
        Element {
            clear: self.clear,
            kind,
            color: self.color,
            size: self.size,
        }
    }

    fn commit_text(&mut self) {
        if let Some((at, text, frame)) = self.typing.take() {
            let font = self.style.font;
            let text = text.trim_end().to_string();
            let el = self.el(Kind::Text(
                at,
                text,
                font,
                frame.map(|f| (f.x, f.y)),
                self.style.text,
            ));
            match self.retyping.take() {
                // Its removal is the undo step: one undo brings back the old text.
                Some(i) if !el_empty(&el) => {
                    let els = &mut self.history.doc.elements;
                    els.insert(i.min(els.len()), el);
                }
                Some(_) => {}
                None => self.history.push(el),
            }
            self.dirty = true;
        }
    }

    /// Takes the label at `i` back into the text box; false if it is not text.
    fn retype(&mut self, i: usize) -> bool {
        self.commit_text();
        let Some(el) = self.history.doc.elements.get(i).cloned() else {
            return false;
        };
        let Kind::Text(at, text, _, frame, _) = el.kind.clone() else {
            return false;
        };
        self.history.change(|d| {
            d.elements.remove(i);
        });
        self.learn(&el);
        self.typing = Some((at, text, frame.map(|(w, h)| vec2(w, h))));
        self.retyping = Some(i);
        self.picked = None;
        self.dirty = true;
        true
    }

    /// Drops the text box; a re-typed label comes back as it was.
    fn cancel_text(&mut self) {
        self.typing = None;
        if self.retyping.take().is_some() {
            self.dirty |= self.history.cancel();
        }
    }

    fn undo(&mut self) {
        if let Some((_, text, _)) = &self.typing {
            if self.retyping.is_some() || text.trim().is_empty() {
                return self.cancel_text();
            }
            // A new label goes away as a step, so «redo» brings it back.
            self.commit_text();
        }
        self.picked = None;
        self.wheel_at = None;
        let base = self.history.doc.base.clone();
        self.dirty |= self.history.undo();
        if base != self.history.doc.base {
            self.image_changed();
        }
    }

    fn redo(&mut self) {
        self.picked = None;
        let base = self.history.doc.base.clone();
        self.dirty |= self.history.redo();
        if base != self.history.doc.base {
            self.image_changed();
        }
    }

    fn size_px(&self) -> (u32, u32) {
        let pm = self.history.doc.image(&self.base);
        (pm.width(), pm.height())
    }

    /// Drops whatever was made from the previous picture.
    fn image_changed(&mut self) {
        self.dirty = true;
        self.picked = None;
        self.eyedrop = false;
        self.drag = None;
        self.moving = None;
        self.resizing = false;
        self.stretching = None;
        self.wheel_at = None;
        self.zoom = None;
        self.pan = Vec2::ZERO;
        if self.hiding.take().is_some() | self.placing.take().is_some() {
            self.status.clear();
        }
    }

    fn image_op(&mut self, op: ImageOp) {
        self.commit_text();
        if let Some(next) = annotate::image_op(&self.base, &self.history.doc, op) {
            self.history.change(|d| *d = next);
            self.image_changed();
        } else if !matches!(op, ImageOp::Resize(w, h) if (w, h) == self.size_px()) {
            self.failed = true;
            self.status = t("Не получилось: картинка слишком большая").into();
        }
    }

    /// The picture for recognition: without drawings, but what is hidden stays hidden.
    fn bare(&self) -> (Vec<u8>, u32, u32) {
        let hidden = |e: &&Element| annotate::hides(&e.kind);
        let doc = annotate::Doc {
            base: self.history.doc.base.clone(),
            elements: self
                .history
                .doc
                .elements
                .iter()
                .filter(hidden)
                .cloned()
                .collect(),
            ..Default::default()
        };
        annotate::export(&self.base, &doc)
    }

    fn export(&mut self) -> (Vec<u8>, u32, u32) {
        self.commit_text();
        annotate::export(&self.base, &self.history.doc)
    }

    fn copy(&mut self) -> bool {
        let (bgra, w, h) = self.export();
        match (self.hooks.copy)(&bgra, w, h) {
            Ok(()) => {
                // A saved project keeps new edits only through a save: a copy is not one.
                if self.image.as_os_str().is_empty() {
                    self.saved = Some(self.history.doc.clone());
                }
                self.status = tf("Скопировано в буфер · {w}×{h}", &[("w", &w), ("h", &h)]);
                true
            }
            Err(e) => {
                self.failed = true;
                self.status = tf("Не удалось скопировать: {e}", &[("e", &e)]);
                false
            }
        }
    }

    /// Encodes on its own thread: a 4K PNG takes ~0.3 s. A press during a save is ignored.
    fn save(&mut self) {
        if self.saving.is_some() {
            return;
        }
        let (bgra, w, h) = self.export();
        self.saved = Some(self.history.doc.clone());
        let (save, app, ctx) = (self.hooks.save, self.app.clone(), self.ctx.clone());
        let (image, quality) = (self.image.clone(), self.save_cfg.jpeg_quality);
        let keep = self.keep_project();
        self.saving = Some(std::thread::spawn(move || {
            let done = if image.as_os_str().is_empty() {
                save(&bgra, w, h, &app)
            } else {
                let format = project::format_of(&image);
                storage::write_bgra(&bgra, w, h, &image, format, quality).map(|()| image)
            };
            ctx.request_repaint();
            done.map(|p| {
                let note = keep(&p).err();
                (p, note)
            })
        }));
        self.status = t("Сохраняю…").into();
    }

    fn poll_save(&mut self) {
        if self.saving.as_ref().is_some_and(|h| h.is_finished()) {
            self.status = self.save_result();
            if std::mem::take(&mut self.close_after_save) && self.saved.is_some() {
                if self.unsaved() {
                    self.save();
                    self.close_after_save = true;
                } else {
                    self.leaving = true;
                    self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    /// The text reader is downloaded only after a yes.
    fn read_picture(&mut self, place: bool) {
        if !snapling_translate::paddle::installed(&self.hooks.models) {
            self.ask_reader = Some(place);
        } else if place {
            self.translate_in_place();
        } else {
            self.hide_private();
        }
    }

    fn reader_modal(&mut self, ctx: &egui::Context) {
        let Some(place) = self.ask_reader else {
            return;
        };
        let mut fetch = false;
        let resp = egui::Modal::new(egui::Id::new("reader-model")).show(ctx, |ui| {
            ui.set_width(320.0);
            ui.heading(t("Нужна модель чтения текста"));
            let mb = snapling_translate::paddle::DOWNLOAD_MB;
            ui.label(tf("{n} МБ, скачивается один раз", &[("n", &mb)]));
            ui.horizontal(|ui| {
                fetch = ui.button(t("Скачать")).clicked();
                if ui.button(t("Отмена")).clicked() {
                    ui.close();
                }
            });
        });
        if fetch {
            self.ask_reader = None;
            if place {
                self.translate_in_place();
            } else {
                self.hide_private();
            }
            self.status = t("Скачиваю модель и читаю текст…").into();
        } else if resp.should_close() {
            self.ask_reader = None;
        }
    }

    fn hide_private(&mut self) {
        if self.hiding.is_some() {
            return;
        }
        let (bgra, w, h) = self.bare();
        let (lines, ctx) = (self.hooks.lines, self.ctx.clone());
        self.hiding = Some(std::thread::spawn(move || {
            let found = lines(&bgra, w, h).map(|l| snapling_core::private::find(&l));
            ctx.request_repaint();
            found
        }));
        self.status = t("Ищу личное…").into();
    }

    fn translate_in_place(&mut self) {
        let (bgra, w, h) = self.bare();
        self.placing_over = self.history.doc.elements.clone();
        let (lines, translate, ctx) = (self.hooks.lines, self.hooks.translate, self.ctx.clone());
        self.placing = Some(std::thread::spawn(move || {
            let found = place_lines(&bgra, w, h, lines, translate);
            ctx.request_repaint();
            found
        }));
        self.status = t("Распознаю и перевожу…").into();
    }

    fn poll_place(&mut self, ctx: &egui::Context) {
        // Not under a label being typed: it goes back to its place in the list.
        if self.typing.is_some() || !self.placing.as_ref().is_some_and(|h| h.is_finished()) {
            if self.placing.is_some() {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            return;
        }
        let found = self.placing.take().map(std::thread::JoinHandle::join);
        self.status = match found {
            Some(Ok(Ok(placed))) => {
                let patches = uncovered(placed, &self.placing_over, &self.history.doc.elements);
                let count = patches.len();
                if count == 0 {
                    t("Нечего переводить").into()
                } else {
                    self.history.change(|d| {
                        d.elements.retain(|e| !matches!(e.kind, Kind::Patch(..)));
                        // First in the list: everything drawn stays above, and is picked first.
                        d.elements.splice(0..0, patches);
                    });
                    self.picked = None;
                    self.dirty = true;
                    tf("Переведено строк: {n}", &[("n", &count)])
                }
            }
            Some(Ok(Err(e))) => {
                self.failed = true;
                e
            }
            _ => {
                self.failed = true;
                t("Не удалось перевести").into()
            }
        };
    }

    fn poll_hide(&mut self, ctx: &egui::Context) {
        if self.typing.is_some() || !self.hiding.as_ref().is_some_and(|h| h.is_finished()) {
            if self.hiding.is_some() {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            return;
        }
        let found = self.hiding.take().map(std::thread::JoinHandle::join);
        self.status = match found {
            Some(Ok(Ok(mut boxes))) if !boxes.is_empty() => {
                let count = boxes.len();
                let patches: Vec<[f32; 4]> = self
                    .history
                    .doc
                    .elements
                    .iter()
                    .filter_map(|e| match e.kind {
                        Kind::Patch(a, b, ..) => Some([a.x, a.y, b.x - a.x, b.y - a.y]),
                        _ => None,
                    })
                    .collect();
                snapling_core::private::cover(&mut boxes, &patches);
                self.history.change(|d| {
                    for [x, y, w, h] in boxes {
                        let kind = Kind::Redact(Pt { x, y }, Pt { x: x + w, y: y + h });
                        d.elements.push(Element {
                            clear: 0,
                            kind,
                            color: [0, 0, 0],
                            size: 5.0,
                        });
                    }
                });
                self.picked = None;
                self.dirty = true;
                tf("Скрыто: {n}", &[("n", &count)])
            }
            Some(Ok(Ok(_))) => t("Личное не найдено").into(),
            Some(Ok(Err(e))) => {
                self.failed = true;
                tf("Не удалось распознать: {e}", &[("e", &e)])
            }
            _ => {
                self.failed = true;
                t("Не удалось распознать").into()
            }
        };
    }

    fn unsaved(&self) -> bool {
        self.typing.is_some() || self.saved.as_ref() != Some(&self.history.doc)
    }

    /// Unsaved changes: a small menu grown from the button that asked to close.
    fn close_modal(&mut self, ctx: &egui::Context) {
        let closing = ctx.input(|i| i.viewport().close_requested()) && !self.leaving;
        if closing && !self.unsaved() && self.saving.is_some() {
            // It may still fail: the window goes once the file is there.
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_after_save = true;
        } else if closing && self.unsaved() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            // The cross and Alt+F4: under the cross.
            let corner = Pos2::new(ctx.content_rect().right() - 8.0, 48.0);
            self.confirm_close = Some(self.ask_at.take().unwrap_or(corner));
        }
        let Some(at) = self.confirm_close else {
            return;
        };
        let (mut save, mut discard) = (false, false);
        let resp = egui::Area::new(egui::Id::new("close-confirm"))
            .fixed_pos(at)
            .pivot(Align2::RIGHT_TOP)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                Self::panel(ctx, 12, Margin::same(12)).show(ui, |ui| {
                    ui.set_width(220.0);
                    ui.label(t("Правки не сохранены"));
                    save = ui::primary(ui, t("Сохранить и закрыть"), Some(220.0), 34.0).clicked();
                    let text = t("Закрыть без сохранения");
                    discard = ui::ghost_text_w(ui, text, 220.0, 34.0).clicked();
                });
            });
        if save {
            self.confirm_close = None;
            self.close_after_save = true;
            self.save();
        } else if discard {
            self.confirm_close = None;
            self.leaving = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if resp.response.clicked_elsewhere()
            || ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            self.confirm_close = None;
        }
    }

    /// Waits for the running save: what it says for the status line.
    fn save_result(&mut self) -> String {
        let done = self.saving.take().map(std::thread::JoinHandle::join);
        if matches!(done, Some(Ok(Err(_)) | Err(_))) {
            self.saved = None;
            self.failed = true;
        }
        match done {
            Some(Ok(Ok((p, note)))) => {
                let mut said = tf("Сохранено: {0}", &[("0", &p.display())]);
                if let Some(note) = note {
                    // Closing now would hide it.
                    self.close_after_save = false;
                    self.failed = true;
                    said = format!("{said}. {note}");
                }
                if self.image.as_os_str().is_empty() {
                    self.image = p;
                }
                said
            }
            Some(Ok(Err(e))) => tf("Не удалось сохранить: {e}", &[("e", &e)]),
            Some(Err(_)) => tf("Не удалось сохранить: {e}", &[("e", &"panic")]),
            None => String::new(),
        }
    }

    fn save_as(&mut self) {
        let (bgra, w, h) = self.export();
        self.status = match (self.hooks.save_as)(&bgra, w, h, &self.app) {
            Ok(Some(p)) => {
                self.saved = Some(self.history.doc.clone());
                let note = self.keep_project()(&p).err();
                self.image = p.clone();
                let said = tf("Сохранено: {0}", &[("0", &p.display())]);
                self.failed = note.is_some();
                note.map_or(said.clone(), |note| format!("{said}. {note}"))
            }
            Ok(None) => String::new(),
            Err(e) => {
                self.failed = true;
                tf("Не удалось сохранить: {e}", &[("e", &e)])
            }
        };
    }

    /// Writes the project next to a saved image, or takes the old one away.
    fn keep_project(&self) -> impl Fn(&Path) -> Result<(), String> + Send + 'static {
        let on = self.save_cfg.project;
        let (base, app, doc) = (
            self.base.clone(),
            self.app.clone(),
            self.history.doc.clone(),
        );
        move |image: &Path| {
            project::keep(image, &base, &app, &doc, on)
                .inspect_err(|e| tracing::warn!("project: {e}"))
        }
    }

    fn delete_picked(&mut self) {
        if let Some(i) = self.picked.take() {
            self.history.change(|d| {
                d.elements.remove(i);
            });
            self.dirty = true;
        }
    }

    /// What draws like `e` does from now on.
    fn learn(&mut self, e: &Element) {
        self.style.learn(e);
        (self.color, self.size, self.clear) = (e.color, e.size, e.clear);
    }

    /// Place of the look in use among those of all tools.
    fn look_slot(&self) -> Option<usize> {
        let picked = self.picked.and_then(|i| self.history.doc.elements.get(i));
        match picked {
            Some(e) => annotate::tool_of(&e.kind),
            None if self.typing.is_some() => Some(LOOKS[6].1),
            None => LOOKS.iter().find(|l| l.0 == self.tool).map(|l| l.1),
        }
    }

    fn look(&self) -> Look {
        Look {
            color: self.color,
            size: self.size,
            clear: self.clear,
        }
    }

    fn store_style(&mut self) {
        if self.style == self.stored {
            return;
        }
        self.stored = self.style;
        match self.draw_cfg.store(&ui::config_path(), self.style) {
            // Not what the file holds: the overlay may have changed the rest of it.
            Ok(()) => self.draw_cfg = self.style.into(),
            Err(e) => (self.status, self.failed) = (e, true),
        }
    }

    fn step_number(&self) -> u32 {
        self.next.unwrap_or(self.history.next_step())
    }

    fn set_tool(&mut self, tool: Tool) {
        self.commit_text();
        self.styling = false;
        self.picture_tab = false;
        // A crop being dragged must not become a blur.
        self.drag = None;
        self.tool = tool;
        self.picked = None;
        self.eyedrop = false;
        if let Some(i) = self.look_slot() {
            let look = self.style.looks[i];
            (self.color, self.size, self.clear) = (look.color, look.size, look.clear);
        }
    }

    fn set_color(&mut self, c: [u8; 3]) {
        self.color = c;
        if let Some(i) = self.picked {
            self.history.change(|d| d.elements[i].color = c);
            self.dirty = true;
        }
    }

    fn duplicate_picked(&mut self) {
        if let Some(i) = self.picked {
            let mut at = i;
            self.history
                .change(|d| at = annotate::duplicate(d, i, 12.0));
            self.picked = Some(at);
            self.dirty = true;
        }
    }

    fn restack_picked(&mut self, up: bool) {
        if let Some(i) = self.picked {
            let mut at = i;
            self.history.change(|d| at = annotate::restack(d, i, up));
            self.picked = Some(at);
            self.dirty = true;
        }
    }

    /// The element shown in the inspector, if «Выбор» holds one.
    fn picked_mut(&mut self) -> Option<&mut Element> {
        self.history.doc.elements.get_mut(self.picked?)
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let cmd = |k| KeyboardShortcut::new(Modifiers::COMMAND, k);
        let cmd_shift = |k| KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, k);
        // A focused button or slider keeps the arrows only.
        let typing = ctx.text_edit_focused() || self.typing.is_some();
        let held = ctx.memory(|m| m.focused().is_some());
        // An open menu or question takes Esc for itself.
        let asked = self.confirm_close.is_some()
            || self.ask_reader.is_some()
            || egui::Popup::is_any_open(ctx);
        let esc = |i: &mut egui::InputState| i.consume_key(Modifiers::NONE, Key::Escape);
        if self.typing.is_some() && self.eyedrop && !asked && ctx.input_mut(esc) {
            self.eyedrop = false;
        }
        self.box_esc = std::mem::take(&mut self.box_focus) && !asked;
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F11)) && !typing {
            let max = ctx.input(|i| i.viewport().maximized == Some(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
        }
        let (undo, redo, copy, save) = ctx.input_mut(|i| {
            (
                !typing && i.consume_shortcut(&cmd(Key::Z)),
                !typing
                    && (i.consume_shortcut(&cmd(Key::Y)) || i.consume_shortcut(&cmd_shift(Key::Z))),
                // The window layer turns Ctrl+C into `Copy`: no key event arrives.
                !typing && i.events.contains(&egui::Event::Copy),
                i.consume_shortcut(&cmd(Key::S)),
            )
        });
        // Shift first: a shortcut without it matches with it too.
        let (left, right) = ctx.input_mut(|i| {
            (
                !typing && i.consume_shortcut(&cmd_shift(Key::R)),
                !typing && i.consume_shortcut(&cmd(Key::R)),
            )
        });
        if left {
            self.image_op(ImageOp::RotateLeft);
        }
        if right {
            self.image_op(ImageOp::RotateRight);
        }
        if undo {
            self.undo();
        }
        if redo {
            self.redo();
        }
        if copy && self.copy() {
            self.ask_at = Some(self.copy_at);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if save {
            self.save();
        }
        if !typing {
            for (key, (tool, ..)) in DIGITS.into_iter().zip(TOOLS.into_iter().skip(1)) {
                if ctx.input(|i| i.key_pressed(key) && i.modifiers.is_none()) {
                    self.set_tool(tool);
                }
            }
            for (tool, _, _, key) in TOOLS {
                if ctx.input(|i| i.key_pressed(key) && i.modifiers.is_none()) {
                    self.set_tool(tool);
                }
            }
            let del = ctx.input(|i| i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace));
            if del {
                self.delete_picked();
            }
            if ctx.input_mut(|i| i.consume_shortcut(&cmd(Key::D))) {
                self.duplicate_picked();
            }
            if !asked && ctx.input_mut(esc) {
                let dropped = std::mem::take(&mut self.eyedrop)
                    || self.drag.take().is_some()
                    || self.picked.take().is_some();
                if !dropped {
                    self.styling = false;
                }
            }
            if let Some(i) = self.picked.filter(|_| !held) {
                for (key, x, y) in [
                    (Key::ArrowLeft, -1.0, 0.0),
                    (Key::ArrowRight, 1.0, 0.0),
                    (Key::ArrowUp, 0.0, -1.0),
                    (Key::ArrowDown, 0.0, 1.0),
                ] {
                    let step = ctx.input_mut(|i| {
                        if i.consume_key(Modifiers::SHIFT, key) {
                            10.0
                        } else if i.consume_key(Modifiers::NONE, key) {
                            1.0
                        } else {
                            0.0
                        }
                    });
                    if step != 0.0 {
                        self.history.change(|d| {
                            annotate::translate(&mut d.elements[i].kind, x * step, y * step)
                        });
                        self.dirty = true;
                    }
                }
            }
        }
    }

    /// Floating panel of the design: glass tint, hairline, soft shadow.
    fn panel(ctx: &egui::Context, radius: u8, margin: Margin) -> Frame {
        let p = ui::pal(ctx);
        Frame::new()
            .fill(p.main.gamma_multiply(0.94))
            .stroke(Stroke::new(1.0, p.line))
            .corner_radius(radius)
            .inner_margin(margin)
            .shadow(epaint::Shadow {
                offset: [0, 12],
                blur: 32,
                spread: 0,
                color: Color32::from_black_alpha(90),
            })
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let ctx = &ctx;
        let p = ui::pal(ctx);
        let compact = ctx.content_rect().width() < 1320.0;
        let (mut copy, mut save_as, mut text, mut original) = (false, false, false, false);
        let mut save = false;
        let mut hide = false;
        let mut place = false;
        let mut style = false;
        let (mut undo, mut redo) = (false, false);
        let idle = self.hiding.is_none();
        let mut copy_at = self.copy_at;
        egui::Panel::top("top")
            .exact_size(52.0)
            .show_separator_line(false)
            .frame(Frame::new().fill(p.bg).inner_margin(Margin {
                left: 16,
                right: 8,
                top: 0,
                bottom: 0,
            }))
            .show(ui, |ui| {
                let rect = ui.max_rect();
                ui::drag_area(ui, rect);
                ui.painter().hline(
                    rect.x_range(),
                    rect.bottom() - 0.5,
                    Stroke::new(1.0, p.line),
                );
                let row = egui::Layout::left_to_right(egui::Align::Center);
                ui.allocate_ui_with_layout(vec2(rect.width(), 52.0), row, |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    ui::draw_logo(ui, 16.0);
                    ui.add_space(10.0);
                    undo = ui::rail_button(
                        ui,
                        icon::ARROW_COUNTER_CLOCKWISE,
                        false,
                        self.history.can_undo(),
                        t("Отменить (Ctrl+Z)"),
                    )
                    .clicked();
                    redo = ui::rail_button(
                        ui,
                        icon::ARROW_CLOCKWISE,
                        false,
                        self.history.can_redo(),
                        t("Повторить (Ctrl+Y)"),
                    )
                    .clicked();
                    let right = egui::Layout::right_to_left(egui::Align::Center);
                    ui.with_layout(right, |ui| {
                        ui::window_buttons(ui, 36.0);
                        ui.add_space(6.0);
                        let tip = t("Копировать и закрыть");
                        let button = ui::primary(ui, tip, None, 36.0);
                        copy_at = button.rect.right_bottom() + vec2(0.0, 4.0);
                        copy = button.clicked();
                        ui.add_space(4.0);
                        let busy = !idle || self.placing.is_some();
                        let more = ui::ghost_icon(ui, icon::DOTS_THREE, 36.0, t("Ещё"));
                        egui::Popup::menu(&more).show(|ui| {
                            ui.set_min_width(220.0);
                            let item = |ui: &mut egui::Ui, glyph: &str, name: &str, on: bool| {
                                ui.add_enabled_ui(on, |ui| ui::menu_row(ui, glyph, name))
                                    .inner
                                    .clicked()
                            };
                            text = item(ui, icon::TEXT_AA, t("Текст и перевод"), true);
                            hide = item(ui, icon::EYE_SLASH, t("Скрыть личное"), !busy);
                            original = item(ui, icon::IMAGE, t("Сохранить оригинал…"), true);
                        });
                        let tip = t("Сохранить как…");
                        save_as |= if compact {
                            ui::ghost_icon(ui, icon::FLOPPY_DISK_BACK, 36.0, tip).clicked()
                        } else {
                            ui::ghost_text(ui, tip, 36.0).clicked()
                        };
                        save = if compact {
                            let tip = t("Сохранить (Ctrl+S)");
                            ui::ghost_icon(ui, icon::FLOPPY_DISK, 36.0, tip).clicked()
                        } else {
                            ui::ghost_text(ui, t("Сохранить"), 36.0)
                                .on_hover_text("Ctrl+S")
                                .clicked()
                        };
                        let tip = t("Оформить");
                        style = if self.styling {
                            ui::rail_button(ui, icon::SPARKLE, true, true, tip).clicked()
                        } else if compact {
                            ui::ghost_icon(ui, icon::SPARKLE, 36.0, tip).clicked()
                        } else {
                            ui::ghost_text(ui, tip, 36.0).clicked()
                        };
                        place = ui
                            .add_enabled_ui(!busy, |ui| {
                                if compact {
                                    let tip = t("Перевести на картинке");
                                    ui::ghost_icon(ui, icon::TRANSLATE, 36.0, tip).clicked()
                                } else {
                                    ui::ghost_text(ui, t("Перевести"), 36.0).clicked()
                                }
                            })
                            .inner;
                    });
                });
            });
        if undo {
            self.undo();
        }
        if redo {
            self.redo();
        }
        self.copy_at = copy_at;
        if copy && self.copy() {
            self.ask_at = Some(copy_at);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if save {
            self.save();
        }
        if save_as {
            self.save_as();
        }
        if original {
            let (bgra, w, h) = annotate::export(&self.base, &annotate::Doc::default());
            self.status = match (self.hooks.save_as)(&bgra, w, h, &self.app) {
                Ok(Some(p)) => tf("Сохранено: {0}", &[("0", &p.display())]),
                Ok(None) => String::new(),
                Err(e) => {
                    self.failed = true;
                    tf("Не удалось сохранить: {e}", &[("e", &e)])
                }
            };
        }
        if hide {
            self.commit_text();
            self.read_picture(false);
        }
        if place {
            self.commit_text();
            self.read_picture(true);
        }
        if style {
            self.commit_text();
            self.styling = !self.styling;
        }
        if text {
            self.commit_text();
            let mut doc = self.history.doc.clone();
            doc.elements.retain(|e| !matches!(e.kind, Kind::Patch(..)));
            let (bgra, w, h) = annotate::export(&self.base, &doc);
            (self.hooks.text)(&bgra, w, h);
            self.status = t("Распознаю текст…").into();
        }
    }

    fn rail(&mut self, ui: &mut egui::Ui) {
        let p = ui::pal(ui.ctx());
        let mut pick = None;
        egui::Panel::left("tools")
            .exact_size(52.0)
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(p.bg)
                    .inner_margin(Margin::symmetric(8, 4)),
            )
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for (at, (tool, glyph, tip, _)) in TOOLS.into_iter().enumerate() {
                            let mut keys = key_name(tool).to_string();
                            if (1..=DIGITS.len()).contains(&at) {
                                keys = format!("{keys}, {at}");
                            }
                            let name = format!("{} ({keys})", t(tip));
                            if ui::rail_button(ui, glyph, self.tool == tool, true, &name).clicked()
                            {
                                pick = Some(tool);
                            }
                        }
                    });
            });
        if let Some(tool) = pick {
            self.set_tool(tool);
        }
    }

    fn inspector_title(&self) -> &'static str {
        if self.typing.is_some() {
            return t("Текст");
        }
        if let Some(e) = self.picked.and_then(|i| self.history.doc.elements.get(i)) {
            return match e.kind {
                Kind::Arrow(..) | Kind::Curve(..) => t("Стрелка"),
                Kind::Line(..) => t("Линия"),
                Kind::Rect(..) => t("Прямоугольник"),
                Kind::Ellipse(..) => t("Эллипс"),
                Kind::Pen(..) => t("Перо"),
                Kind::Marker(..) => t("Маркер"),
                Kind::Text(..) => t("Текст"),
                Kind::Step(..) => t("Нумерация"),
                Kind::Pixelate(..) | Kind::Blur(..) | Kind::BlurArea(..) => t("Размытие"),
                Kind::Redact(..) => t("Скрыть данные"),
                Kind::Patch(..) => t("Перевод на месте"),
                Kind::Spotlight(..) => t("Прожектор"),
            };
        }
        TOOLS
            .iter()
            .find(|x| x.0 == self.tool)
            .map_or("", |x| t(x.2))
    }

    fn inspector(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let p = ui::pal(&ctx);
        let picked = self.picked.and_then(|i| self.history.doc.elements.get(i));
        let arrow = picked.map_or(self.tool == Tool::Arrow, |e| {
            matches!(e.kind, Kind::Arrow(..) | Kind::Curve(..))
        });
        let step = picked.map_or(self.tool == Tool::Step, |e| {
            matches!(e.kind, Kind::Step(..))
        });
        // A label being typed (also one taken back by «Выбор») keeps its panel.
        let typing = self.typing.is_some();
        let text = picked.map_or(typing || self.tool == Tool::Text, |e| {
            matches!(e.kind, Kind::Text(..))
        });
        let blur = picked.map_or(self.tool == Tool::Pixelate, |e| {
            matches!(e.kind, Kind::Blur(..) | Kind::BlurArea(..))
        });
        let area = picked.map_or(self.tool == Tool::Pixelate && self.blur_shape != 0, |e| {
            matches!(e.kind, Kind::BlurArea(..))
        });
        let spot = picked.map_or(self.tool == Tool::Spotlight, |e| {
            matches!(e.kind, Kind::Spotlight(..))
        });
        let selected = picked.is_some();
        let custom = self.custom;
        let eyedrop = self.eyedrop;
        let bare = !typing && picked.is_none() && matches!(self.tool, Tool::Select | Tool::Crop);
        let color = picked.map_or(self.color, |e| e.color);
        let mut size = picked.map_or(self.size, |e| e.size);
        let mut style = self.style;
        if let Some(e) = picked {
            style.learn(e);
        }
        let style_was = style;
        let mut look = Look {
            color,
            size,
            clear: picked.map_or(self.clear, |e| e.clear),
        };
        let mut clear_step = None;
        let number_was = match picked.map(|e| &e.kind) {
            Some(Kind::Step(_, n, ..)) => *n,
            _ => self.step_number(),
        };
        let mut number = number_was;
        let blur_now = match picked.map(|e| &e.kind) {
            Some(Kind::Blur(_, b) | Kind::BlurArea(.., b)) => *b,
            _ => self.blur,
        };
        let drawing_new = picked.is_none();
        let mut new_color = None;
        let mut mixed = None;
        let mut mixer_open = false;
        let mut toggle_eyedrop = false;
        let mut duplicate = false;
        let mut restack = None;
        let mut size_step = None;
        let mut new_blur = None;
        let mut new_shape = None;
        let shape_now = self.blur_shape;
        let title = self.inspector_title();
        let current = self.size_px();
        if self.resize[1] != current {
            self.resize = [current; 2];
        }
        let (mut deg, mut sized, mut aspect) = (self.straighten, self.resize[0], self.keep_aspect);
        let mut op = None;
        let hints = [
            (
                t(TOOLS.iter().find(|x| x.0 == self.tool).map_or("", |x| x.2)),
                key_name(self.tool).to_string(),
            ),
            (t("Отменить действие"), "Ctrl Z".to_string()),
            (t("Копировать и закрыть"), "Ctrl C".to_string()),
        ];
        egui::Panel::right("inspector")
            .exact_size(248.0)
            .frame(Frame::new().fill(p.bg).inner_margin(Margin::symmetric(16, 20)))
            .show(ui, |ui| {
                    if ui.available_height() > 560.0 {
                    egui::Panel::bottom("hints")
                        .show_separator_line(false)
                        .frame(Frame::NONE)
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 8.0;
                            for (name, key) in &hints {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(*name).size(ui::TEXT_XS).color(p.muted));
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        ui::keycap(ui, key);
                                    });
                                });
                            }
                        });
                    }
                    let tabs = [t("Инструмент"), t("Картинка")];
                    let now = usize::from(self.picture_tab);
                    if let Some(i) = ui::segmented_w(ui, &tabs, now, 30.0, Some(216.0)) {
                        self.picture_tab = i == 1;
                    }
                    ui.add_space(8.0);
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    ui.set_width(216.0);
                    ui.spacing_mut().item_spacing.y = 8.0;
                    if self.picture_tab {
                        op = picture_ui(ui, current, &mut deg, &mut sized, &mut aspect);
                        return;
                    }
                    ui.label(RichText::new(title).font(ui::semi(ui::TEXT_M)));
                    if selected {
                        ui.horizontal(|ui| {
                            let tip = t("Дублировать (Ctrl+D)");
                            duplicate = ui::ghost_icon(ui, icon::COPY, 36.0, tip).clicked();
                            let tip = t("Слой выше");
                            if ui::ghost_icon(ui, icon::ARROW_LINE_UP, 36.0, tip).clicked() {
                                restack = Some(true);
                            }
                            let tip = t("Слой ниже");
                            if ui::ghost_icon(ui, icon::ARROW_LINE_DOWN, 36.0, tip).clicked() {
                                restack = Some(false);
                            }
                        });
                    }
                    if spot {
                        let hint = t("Всё вне рамок затемняется.");
                        ui.label(RichText::new(hint).size(ui::TEXT_XS).color(p.muted));
                        return;
                    }
                    if self.tool == Tool::Redact || picked.is_some_and(|e| matches!(e.kind, Kind::Redact(..))) {
                        ui.label(t("Сплошная заливка удаляет пиксели под рамкой из сохранённого изображения. При сохранении проекта всё под заливкой закрепляется в картинке: скрытый оригинал в проект не попадёт."));
                    }
                    if bare {
                        let hint = if self.tool == Tool::Crop {
                            t("Обведи рамкой. Клик — сбросить обрезку.")
                        } else {
                            t("Кликни по фигуре: двигай, меняй цвет и толщину, Delete — удалить.")
                        };
                        ui.label(RichText::new(hint).size(ui::TEXT_XS).color(p.muted));
                        return;
                    }
                    if !blur {
                        ui.add_space(16.0);
                        ui.label(RichText::new(t("Цвет")).size(ui::TEXT_XS).color(p.muted));
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 40.0 / 7.0;
                            for &c in &COLORS {
                                if swatch(ui, c, c == color).clicked() {
                                    new_color = Some(c);
                                }
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 40.0 / 7.0;
                            if let Some(c) = custom
                                && swatch(ui, c, c == color).clicked()
                            {
                                new_color = Some(c);
                            }
                            let plus = ui::ghost_icon(ui, icon::PLUS, 22.0, t("Свой цвет"));
                            let shown = egui::Popup::menu(&plus)
                                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                                .show(|ui| {
                                    let mut c = rgb(color);
                                    let alpha = egui::color_picker::Alpha::Opaque;
                                    if egui::color_picker::color_picker_color32(ui, &mut c, alpha) {
                                        mixed = Some([c.r(), c.g(), c.b()]);
                                    }
                                });
                            mixer_open = shown.is_some();
                            let tip = t("Пипетка");
                            toggle_eyedrop =
                                ui::rail_button(ui, icon::EYEDROPPER, eyedrop, true, tip).clicked();
                        });
                        if eyedrop {
                            let hint = t("Кликни по картинке, чтобы взять цвет. Esc — отмена.");
                            ui.label(RichText::new(hint).size(ui::TEXT_XS).color(p.muted));
                        }
                    } else {
                        ui.add_space(16.0);
                        if drawing_new {
                            ui.label(RichText::new(t("Форма")).size(ui::TEXT_XS).color(p.muted));
                            let items = [t("Кисть"), t("Прямоугольник"), t("Овал")];
                            new_shape = ui::segmented_w(ui, &items, shape_now, 30.0, Some(216.0));
                        }
                        ui.label(RichText::new(t("Вид")).size(ui::TEXT_XS).color(p.muted));
                        let items = [t("Кубики"), t("Гаусс")];
                        let now = usize::from(blur_now.gauss);
                        if let Some(i) = ui::segmented_w(ui, &items, now, 30.0, Some(216.0)) {
                            new_blur = Some(BlurStyle {
                                gauss: i == 1,
                                ..blur_now
                            });
                        }
                        ui.label(RichText::new(t("Сила")).size(ui::TEXT_XS).color(p.muted));
                        let items = [t("Слабая"), t("Средняя"), t("Сильная")];
                        let now = usize::from(blur_now.strength);
                        if let Some(i) = ui::segmented_w(ui, &items, now, 30.0, Some(216.0)) {
                            new_blur = Some(BlurStyle {
                                strength: i as u8,
                                ..blur_now
                            });
                        }
                    }
                    if !area {
                        ui.add_space(16.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(if text || step { t("Размер") } else { t("Толщина") }).size(ui::TEXT_XS).color(p.muted));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let v = format!("{} px", size.round());
                                ui.label(RichText::new(v).font(ui::mono(ui::TEXT_XS)).color(p.muted));
                            });
                        });
                        ui.spacing_mut().slider_width = 216.0;
                        let r = ui.add(egui::Slider::new(&mut size, 1.0..=16.0).show_value(false));
                        if r.drag_started() || r.clicked() {
                            size_step = Some((size, true));
                        } else if r.changed() {
                            size_step = Some((size, false));
                        }
                    }
                    let hidden = picked.map_or(self.tool == Tool::Redact, |e| {
                        annotate::hides(&e.kind) || matches!(e.kind, Kind::Patch(..))
                    });
                    if !blur && !hidden {
                        ui.add_space(8.0);
                        clear_step = looks_ui::opacity(ui, &mut look);
                    }
                    if arrow {
                        ui.add_space(8.0);
                        looks_ui::arrow(ui, &mut style, drawing_new);
                    }
                    if step {
                        ui.add_space(8.0);
                        looks_ui::step(ui, &mut style, color, &mut number);
                    }
                    if text {
                        ui.add_space(8.0);
                        looks_ui::text(ui, &mut style, color);
                    }
                    });
                });
        (self.straighten, self.resize[0], self.keep_aspect) = (deg, sized, aspect);
        if let Some(op) = op {
            self.straighten = 0.0;
            self.image_op(op);
        }
        if let Some(c) = new_color {
            self.set_color(c);
        }
        if let Some(c) = mixed {
            (self.color, self.custom) = (c, Some(c));
            if self.picked.is_some() && !self.mixing {
                self.history.snapshot();
                self.mixing = true;
            }
            if let Some(e) = self.picked_mut() {
                e.color = c;
                self.dirty = true;
            }
        }
        self.mixing &= mixer_open;
        self.eyedrop ^= toggle_eyedrop;
        if duplicate {
            self.duplicate_picked();
        }
        if let Some(up) = restack {
            self.restack_picked(up);
        }
        if let Some((v, first)) = size_step {
            self.size = v;
            if self.picked.is_some() && first {
                self.history.snapshot();
            }
            if let Some(e) = self.picked_mut() {
                e.size = v;
                self.dirty = true;
            }
        }
        if let Some(first) = clear_step {
            self.clear = look.clear;
            if self.picked.is_some() && first {
                self.history.snapshot();
            }
            if let Some(e) = self.picked_mut() {
                e.clear = look.clear;
                self.dirty = true;
            }
        }
        if number != number_was {
            match self.picked {
                None => self.next = Some(number),
                Some(i) => {
                    self.history.change(|d| {
                        if let Kind::Step(_, n, ..) = &mut d.elements[i].kind {
                            *n = number;
                        }
                    });
                    self.dirty = true;
                }
            }
        }
        if style != style_was {
            self.style = style;
            if let Some(i) = self.picked {
                self.history.change(|d| style.dress(&mut d.elements[i]));
                self.dirty = true;
            }
        }
        if let Some(i) = self.look_slot() {
            self.style.looks[i] = self.look();
        }
        // Not at every step of a slider or turn of the wheel.
        if self.style != self.seen.0 || ctx.input(|i| i.pointer.any_down()) {
            self.seen = (self.style, std::time::Instant::now());
        }
        if self.style != self.stored {
            let pause = std::time::Duration::from_millis(500);
            match pause.checked_sub(self.seen.1.elapsed()) {
                Some(left) if !left.is_zero() => ctx.request_repaint_after(left),
                _ => self.store_style(),
            }
        }
        if let Some(i) = new_shape {
            self.blur_shape = i;
            ui::state_set_str("blur-shape", BLUR_SHAPES[i]);
        }
        if let Some(b) = new_blur {
            self.blur = b;
            let path = ui::config_path();
            let saved = Config::update(&path, "blur", "gauss", b.gauss)
                .and_then(|()| Config::update(&path, "blur", "strength", i64::from(b.strength)));
            if let Err(e) = saved {
                (self.status, self.failed) = (e, true);
            }
            if let Some(i) = self.picked {
                self.history.change(|d| {
                    if let Kind::Blur(_, old) | Kind::BlurArea(.., old) = &mut d.elements[i].kind {
                        *old = b;
                    }
                });
                self.dirty = true;
            }
        }
    }

    fn zoom_pill(&mut self, ctx: &egui::Context, k: f32) {
        let p = ui::pal(ctx);
        let percent = (k * ctx.pixels_per_point() * 100.0).round();
        let (mut out, mut fit, mut into, mut actual) = (false, false, false, false);
        let (w, h) = self.size_px();
        egui::Area::new(egui::Id::new("zoom"))
            .anchor(Align2::LEFT_BOTTOM, vec2(60.0, -8.0))
            .order(egui::Order::Middle)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    out = ui::ghost_icon(ui, icon::MINUS, 28.0, t("Уменьшить")).clicked();
                    let label = RichText::new(format!("{w} × {h} · {percent}%"))
                        .font(ui::mono(ui::TEXT_XS))
                        .color(p.muted);
                    let b = egui::Button::new(label)
                        .frame(false)
                        .min_size(vec2(0.0, 28.0));
                    fit = ui.add(b).on_hover_text(t("Вписать в окно")).clicked();
                    into = ui::ghost_icon(ui, icon::PLUS, 28.0, t("Увеличить")).clicked();
                    let tip = t("Вписать в окно");
                    fit |= ui::ghost_icon(ui, icon::CORNERS_OUT, 28.0, tip).clicked();
                    let label = RichText::new("100%")
                        .font(ui::mono(ui::TEXT_XS))
                        .color(p.muted);
                    let b = egui::Button::new(label)
                        .frame(false)
                        .min_size(vec2(0.0, 28.0));
                    actual = ui.add(b).on_hover_text(t("Масштаб 100%")).clicked();
                });
            });
        let key = |k| {
            let shortcut = KeyboardShortcut::new(Modifiers::COMMAND, k);
            ctx.input_mut(|i| i.consume_shortcut(&shortcut))
        };
        let (plus, minus, zero) = (
            key(Key::Plus) | key(Key::Equals),
            key(Key::Minus),
            key(Key::Num0),
        );
        if plus || minus || zero {
            ctx.request_repaint();
        }
        (into, out, fit) = (into | plus, out | minus, fit | zero);
        if out || into {
            let step = if into { ZOOM_STEP } else { 1.0 / ZOOM_STEP };
            self.zoom = Some((k * step).clamp(ZOOM_RANGE.0, ZOOM_RANGE.1));
        }
        if actual {
            self.zoom = Some(1.0 / ctx.pixels_per_point());
            self.pan = Vec2::ZERO;
        }
        if fit {
            self.zoom = None;
            self.pan = Vec2::ZERO;
        }
    }

    /// A success goes after a few seconds or with the next change, a failure stays longer.
    fn age_status(&mut self, ctx: &egui::Context) {
        if self.status != self.seen_status.0 || self.failed {
            let failed = std::mem::take(&mut self.failed);
            let doc = self.history.doc.clone();
            self.seen_status = (self.status.clone(), std::time::Instant::now(), doc, failed);
        }
        let working = self.saving.is_some() || self.hiding.is_some() || self.placing.is_some();
        if self.status.is_empty() || working {
            return;
        }
        let (_, since, doc, failed) = &self.seen_status;
        let life = std::time::Duration::from_secs(if *failed { 10 } else { 4 });
        let left = life.saturating_sub(since.elapsed());
        if left.is_zero() || !failed && *doc != self.history.doc {
            self.status.clear();
        } else {
            ctx.request_repaint_after(left);
        }
    }

    fn status_pill(&self, ctx: &egui::Context) {
        if self.status.is_empty() {
            return;
        }
        let p = ui::pal(ctx);
        egui::Area::new(egui::Id::new("status"))
            .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -28.0))
            .order(egui::Order::Middle)
            .interactable(false)
            .show(ctx, |ui| {
                Self::panel(ctx, 12, Margin::symmetric(14, 8)).show(ui, |ui| {
                    // A long path is cut, not run past the window.
                    ui.set_max_width(ctx.content_rect().width() - 80.0);
                    let t = RichText::new(&self.status).size(ui::TEXT_S).color(p.soft);
                    ui.add(egui::Label::new(t).truncate());
                });
            });
    }

    /// «Оформление» is on: the export differs from the bare canvas, so say it and offer off.
    fn style_mark(&mut self, ctx: &egui::Context) {
        if self.history.doc.style.is_none() {
            return;
        }
        let p = ui::pal(ctx);
        let mut off = false;
        egui::Area::new(egui::Id::new("styled-mark"))
            .anchor(Align2::RIGHT_BOTTOM, vec2(-256.0, -8.0))
            .order(egui::Order::Middle)
            .show(ctx, |ui| {
                Self::panel(ctx, 12, Margin::symmetric(10, 4)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(t("Оформлено")).size(ui::TEXT_S).color(p.soft));
                        let tip = t("Убрать оформление");
                        off = ui::ghost_icon(ui, icon::X, 24.0, tip).clicked();
                    });
                });
            });
        if off {
            self.commit_text();
            self.history.change(|d| d.style = None);
            ctx.request_repaint();
        }
    }

    /// Fit-to-window scale, never above one image pixel per physical pixel.
    fn fit(&self, view: Rect, ppp: f32) -> f32 {
        let (w, h) = self.size_px();
        let (iw, ih) = (w as f32, h as f32);
        (view.width() / iw).min(view.height() / ih).min(1.0 / ppp)
    }

    /// The exported picture as it will be copied or saved, fitted into the view.
    fn styled_view(&mut self, ui: &mut egui::Ui) {
        let doc = &self.history.doc;
        if self.styled.as_ref().is_none_or(|s| s.1 != *doc) {
            let (bgra, w, h) = annotate::export(&self.base, doc);
            let mut rgba = bgra;
            for p in rgba.as_chunks_mut::<4>().0 {
                p.swap(0, 2);
            }
            let size = [w as usize, h as usize];
            let img = texture_image(ui.ctx(), &rgba, size[0], size[1]);
            let tex = match self.styled.take() {
                Some((mut t, ..)) => {
                    t.set(img, TextureOptions::LINEAR);
                    t
                }
                None => ui.ctx().load_texture("styled", img, TextureOptions::LINEAR),
            };
            self.styled = Some((tex, doc.clone(), size));
        }
        let Some((tex, _, [w, h])) = &self.styled else {
            return;
        };
        let all = ui.max_rect().shrink(32.0);
        let ppp = ui.ctx().pixels_per_point();
        let k = (all.width() / *w as f32)
            .min(all.height() / *h as f32)
            .min(1.0 / ppp);
        let rect = Rect::from_center_size(all.center(), vec2(*w as f32 * k, *h as f32 * k));
        egui::Image::new((tex.id(), rect.size())).paint_at(ui, rect);
        let p = ui::pal(ui.ctx());
        ui.painter().text(
            Pos2::new(all.center().x, all.bottom() + 12.0),
            egui::Align2::CENTER_CENTER,
            format!("{w} × {h}"),
            ui::mono(ui::TEXT_XS),
            p.muted,
        );
    }

    fn style_panel(&mut self, ui: &mut egui::Ui) {
        let p = ui::pal(ui.ctx());
        // Opening the panel changes nothing: the style appears with the first choice.
        let current = self.history.doc.style;
        let mut st = current.unwrap_or_default();
        let before = st;
        let mut chosen = false;
        let mut dragging = false;
        let mut started = false;
        let mut done = false;
        let mut remove = false;
        egui::Panel::right("style")
            .exact_size(248.0)
            .frame(
                Frame::new()
                    .fill(p.bg)
                    .inner_margin(Margin::symmetric(16, 20)),
            )
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.set_width(216.0);
                    ui.spacing_mut().item_spacing.y = 8.0;
                    ui.spacing_mut().slider_width = 216.0;
                    let label = |ui: &mut egui::Ui, s: &str| {
                        ui.add_space(10.0);
                        ui.label(RichText::new(s).size(ui::TEXT_XS).color(p.muted));
                    };
                    ui.label(RichText::new(t("Оформление")).font(ui::semi(ui::TEXT_M)));
                    label(ui, t("Готовые"));
                    let names = [t("Для Twitter"), t("Для презентации"), t("Минимал")];
                    for (name, (_, look)) in names.into_iter().zip(beautify::presets()) {
                        if preset_row(ui, name, current == Some(look)).clicked() {
                            (st, chosen) = (look, true);
                        }
                    }
                    label(ui, t("Фон"));
                    let kind = match st.back {
                        beautify::Back::Gradient(..) => 0,
                        beautify::Back::Solid(_) => 1,
                        beautify::Back::Blur => 2,
                    };
                    let items = [t("Градиент"), t("Цвет"), t("Размытие")];
                    if let Some(i) = ui::segmented_w(ui, &items, kind, 30.0, Some(216.0)) {
                        chosen = true;
                        st.back = match i {
                            0 => beautify::Back::Gradient(
                                beautify::GRADIENTS[0].0,
                                beautify::GRADIENTS[0].1,
                            ),
                            1 => beautify::Back::Solid(beautify::SOLIDS[0]),
                            _ => beautify::Back::Blur,
                        };
                    }
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        match st.back {
                            beautify::Back::Gradient(a, b) => {
                                for (ga, gb) in beautify::GRADIENTS {
                                    if gradient_swatch(ui, ga, gb, (a, b) == (ga, gb)).clicked() {
                                        st.back = beautify::Back::Gradient(ga, gb);
                                        chosen = true;
                                    }
                                }
                            }
                            beautify::Back::Solid(c) => {
                                for s in beautify::SOLIDS {
                                    if swatch(ui, s, s == c).clicked() {
                                        st.back = beautify::Back::Solid(s);
                                        chosen = true;
                                    }
                                }
                            }
                            beautify::Back::Blur => {}
                        }
                    });
                    let mut slider = |ui: &mut egui::Ui, name: &str, v: &mut u32, max: u32| {
                        label(ui, &format!("{name} · {v}"));
                        let r = ui.add(egui::Slider::new(v, 0..=max).show_value(false));
                        started |= r.drag_started();
                        dragging |= r.dragged();
                        chosen |= r.drag_started() || r.changed();
                    };
                    slider(ui, t("Отступ, %"), &mut st.pad, 20);
                    slider(ui, t("Скругление"), &mut st.radius, 40);
                    slider(ui, t("Тень"), &mut st.shadow, 100);
                    label(ui, t("Рамка окна"));
                    let now = match st.chrome {
                        beautify::Chrome::None => 0,
                        beautify::Chrome::Mac => 1,
                        beautify::Chrome::Windows => 2,
                    };
                    let items = [t("Нет"), "macOS", "Windows"];
                    if let Some(i) = ui::segmented_w(ui, &items, now, 30.0, Some(216.0)) {
                        chosen = true;
                        st.chrome = [
                            beautify::Chrome::None,
                            beautify::Chrome::Mac,
                            beautify::Chrome::Windows,
                        ][i];
                    }
                    label(ui, t("Формат"));
                    let now = match st.ratio {
                        beautify::Ratio::Auto => 0,
                        beautify::Ratio::Wide => 1,
                        beautify::Ratio::Square => 2,
                    };
                    let items = [t("Как есть"), "16:9", "1:1"];
                    if let Some(i) = ui::segmented_w(ui, &items, now, 30.0, Some(216.0)) {
                        chosen = true;
                        st.ratio = [
                            beautify::Ratio::Auto,
                            beautify::Ratio::Wide,
                            beautify::Ratio::Square,
                        ][i];
                    }
                    ui.add_space(20.0);
                    done = ui::primary(ui, t("Готово"), Some(216.0), 34.0).clicked();
                    remove = ui::ghost_text_w(ui, t("Убрать оформление"), 216.0, 34.0).clicked();
                });
            });
        if started {
            self.history.snapshot();
        }
        if remove {
            self.history.change(|d| d.style = None);
            self.styling = false;
        } else if st != before || current.is_none() && chosen {
            if dragging || started {
                self.history.doc.style = Some(st);
            } else {
                self.history.change(|d| d.style = Some(st));
            }
        }
        if done {
            self.styling = false;
        }
    }

    fn canvas(&mut self, ui: &mut egui::Ui) -> f32 {
        let turned = self.picture_tab && self.straighten != 0.0;
        if turned {
            self.commit_text();
        }
        let (w, h) = self.size_px();
        let (iw, ih) = (w as f32, h as f32);
        let dragging = self.moving.is_some() || self.resizing || self.stretching.is_some();
        let wait = std::time::Duration::from_millis(33).saturating_sub(self.composed_at.elapsed());
        if self.dirty && dragging && !wait.is_zero() && self.tex.is_some() {
            ui.ctx().request_repaint_after(wait);
        } else if self.dirty || self.tex.is_none() {
            self.composed_at = std::time::Instant::now();
            let pm = annotate::compose(&self.base, &self.history.doc);
            let img = texture_image(
                ui.ctx(),
                pm.data(),
                pm.width() as usize,
                pm.height() as usize,
            );
            match &mut self.tex {
                Some(t) => t.set(img, TextureOptions::LINEAR),
                None => self.tex = Some(ui.ctx().load_texture("shot", img, TextureOptions::LINEAR)),
            }
            self.dirty = false;
        }
        let all = ui.max_rect();
        let view = Rect::from_min_max(
            Pos2::new(all.left() + 32.0, all.top() + 32.0),
            Pos2::new(all.right() - 32.0, all.bottom() - 48.0),
        );
        let ppp = ui.ctx().pixels_per_point();
        let mut k = self.zoom.unwrap_or_else(|| self.fit(view, ppp));

        let back = ui.interact(all, ui.id().with("pan"), Sense::drag());
        let (scroll, notches, pinch, hover, space, now) = ui.input(|i| {
            let notches: f32 = i
                .events
                .iter()
                .map(|e| match e {
                    egui::Event::MouseWheel {
                        unit,
                        delta,
                        modifiers,
                        ..
                    } if !modifiers.command => match unit {
                        egui::MouseWheelUnit::Point => delta.y / 40.0,
                        _ => delta.y,
                    },
                    _ => 0.0,
                })
                .sum();
            (
                i.smooth_scroll_delta.y,
                notches,
                i.zoom_delta(),
                i.pointer.hover_pos(),
                i.key_down(Key::Space),
                i.time,
            )
        });
        // For text and numbering the wheel sizes instead; Ctrl+wheel still zooms.
        if pinch == 1.0 && self.wheel_sizes() {
            if hover.is_some_and(|h| all.contains(h)) {
                self.wheel_resize(notches, now);
            }
        } else if let Some(at) = hover.filter(|h| all.contains(*h)) {
            let factor = pinch * (scroll * 0.002).exp();
            if factor != 1.0 {
                let next = (k * factor).clamp(ZOOM_RANGE.0, ZOOM_RANGE.1);
                let center = view.center() + self.pan;
                self.pan += (at - center) * (1.0 - next / k);
                self.zoom = Some(next);
                k = next;
            }
        }
        let panning = space || ui.input(|i| i.pointer.middle_down());
        if back.dragged() || (panning && ui.input(|i| i.pointer.any_down())) {
            self.pan += ui.input(|i| i.pointer.delta());
        }

        let rect = Rect::from_center_size(view.center() + self.pan, vec2(iw * k, ih * k));
        let shadow = epaint::Shadow {
            offset: [0, 12],
            blur: 32,
            spread: 0,
            color: Color32::from_black_alpha(115),
        };
        if turned {
            self.straighten_view(ui, all, rect);
            return k;
        }
        ui.painter().add(shadow.as_shape(rect, 6));
        let resp = ui.interact(rect, ui.id().with("shot"), Sense::click_and_drag());
        let to_img = |p: Pos2| Pt {
            x: ((p.x - rect.min.x) / k).clamp(0.0, iw),
            y: ((p.y - rect.min.y) / k).clamp(0.0, ih),
        };
        let to_scr = |p: Pt| Pos2::new(rect.min.x + p.x * k, rect.min.y + p.y * k);
        let shift = ui.input(|i| i.modifiers.shift);

        if let Some(t) = &self.tex {
            egui::Image::new((t.id(), rect.size()))
                .corner_radius(6)
                .paint_at(ui, rect);
        }
        let handle = self.text_handle();
        let near_handle = |p: Pt| {
            handle.is_some_and(|h| (h.x - p.x).abs() < 10.0 / k && (h.y - p.y).abs() < 10.0 / k)
        };
        let grips = self
            .picked
            .filter(|_| self.tool == Tool::Select)
            .and_then(|i| self.history.doc.elements.get(i))
            .map_or_else(Vec::new, |e| annotate::handles(&e.kind));
        let grip_at = |p: Pt| {
            grips
                .iter()
                .position(|h| (h.x - p.x).abs() <= 7.0 / k && (h.y - p.y).abs() <= 7.0 / k)
        };
        let hover_img = resp.hover_pos().map(to_img);
        if resp.hovered()
            && !panning
            && let Some(i) = hover_img.and_then(grip_at)
        {
            ui.ctx().set_cursor_icon(match (grips.len(), i) {
                (2, _) => egui::CursorIcon::Grab,
                (_, 0 | 4) => egui::CursorIcon::ResizeNwSe,
                (_, 2 | 6) => egui::CursorIcon::ResizeNeSw,
                (_, 1 | 5) => egui::CursorIcon::ResizeVertical,
                _ => egui::CursorIcon::ResizeHorizontal,
            });
        } else if resp.hovered()
            && !panning
            && self.tool == Tool::Select
            && hover_img.is_some_and(near_handle)
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeNwSe);
        } else if resp.hovered() && !panning {
            ui.ctx().set_cursor_icon(match self.tool {
                _ if self.eyedrop => egui::CursorIcon::Crosshair,
                Tool::Text => egui::CursorIcon::Text,
                Tool::Select => egui::CursorIcon::Default,
                _ => egui::CursorIcon::Crosshair,
            });
        }

        let took = self.eyedrop
            && (resp.clicked() || resp.drag_stopped_by(egui::PointerButton::Primary))
            && !panning;
        if took
            && let Some(at) = resp
                .interact_pointer_pos()
                .filter(|p| rect.contains(*p))
                .map(to_img)
        {
            let pm = self.history.doc.image(&self.base);
            let x = (at.x as u32).min(pm.width() - 1);
            let y = (at.y as u32).min(pm.height() - 1);
            if let Some(c) = pm.pixel(x, y) {
                let c = c.demultiply();
                let c = [c.red(), c.green(), c.blue()];
                self.custom = Some(c);
                self.set_color(c);
            }
            self.eyedrop = false;
        }
        if resp.drag_started_by(egui::PointerButton::Primary) && !panning && !self.eyedrop && !took
        {
            self.commit_text();
            if let Some(start) = ui.input(|i| i.pointer.press_origin()).map(to_img) {
                if self.tool == Tool::Select && near_handle(start) {
                    self.history.snapshot();
                    self.resizing = true;
                } else if let Some(i) = grip_at(start)
                    && let Some(at) = self.picked
                {
                    let from = self.history.doc.elements[at].kind.clone();
                    self.history.snapshot();
                    self.stretching = Some((i, from));
                } else if self.tool == Tool::Select {
                    self.picked = annotate::pick(&self.history.doc, start);
                    if let Some(e) = self.picked_mut().cloned() {
                        self.learn(&e);
                        self.history.snapshot();
                        self.moving = Some(start);
                    }
                }
                let kind = match self.tool {
                    Tool::Arrow => Some(self.style.new_arrow(start)),
                    Tool::Line => Some(Kind::Line(start, start)),
                    Tool::Rect => Some(Kind::Rect(start, start)),
                    Tool::Ellipse => Some(Kind::Ellipse(start, start)),
                    Tool::Pen => Some(Kind::Pen(vec![start])),
                    Tool::Marker => Some(Kind::Marker(vec![start])),
                    Tool::Pixelate => Some(match self.blur_shape {
                        0 => Kind::Blur(vec![start], self.blur),
                        shape => Kind::BlurArea(start, start, shape == 2, self.blur),
                    }),
                    Tool::Crop => Some(Kind::Pixelate(start, start)),
                    Tool::Redact => Some(Kind::Redact(start, start)),
                    Tool::Spotlight => Some(Kind::Spotlight(start, start)),
                    // A frame for text: its width wraps the lines.
                    Tool::Text => Some(Kind::Rect(start, start)),
                    Tool::Step => {
                        let (n, style) = (self.step_number(), self.style);
                        Some(Kind::Step(start, n, style.step, style.count, None))
                    }
                    Tool::Select => None,
                };
                self.drag = kind.map(|k| self.el(k));
            }
        }
        if self.resizing
            && let Some(p) = resp.interact_pointer_pos().map(to_img)
            && let Some(Element {
                kind: Kind::Text(at, _, _, frame, _),
                ..
            }) = self.picked_mut()
        {
            *frame = Some(((p.x - at.x).max(8.0), (p.y - at.y).max(0.0)));
            self.dirty = true;
        }
        if let (Some(last), Some(at)) = (self.moving, resp.interact_pointer_pos().map(to_img)) {
            if let Some(e) = self.picked_mut() {
                annotate::translate(&mut e.kind, at.x - last.x, at.y - last.y);
            }
            self.moving = Some(at);
            self.dirty = true;
        }
        if let Some((i, from)) = &self.stretching
            && let Some(p) = resp.interact_pointer_pos().map(to_img)
            && let Some(at) = self.picked
            && let Some(e) = self.history.doc.elements.get_mut(at)
        {
            e.kind = from.clone();
            annotate::drag_handle(&mut e.kind, *i, p, shift);
            self.dirty = true;
        }
        if let (Some(el), Some(p)) = (&mut self.drag, resp.interact_pointer_pos()) {
            let p = to_img(p);
            annotate::drag_to(&mut el.kind, p, shift, 1.5 / k);
        }
        if resp.drag_stopped() {
            self.moving = None;
            self.resizing = false;
            self.stretching = None;
            if let Some(el) = self.drag.take() {
                match (self.tool, el.kind) {
                    (Tool::Crop, Kind::Pixelate(a, b)) => {
                        if (a.x - b.x).abs() >= 3.0 && (a.y - b.y).abs() >= 3.0 {
                            self.history.change(|d| d.crop = Some((a, b)));
                        }
                    }
                    (Tool::Text, Kind::Rect(a, b)) => {
                        self.commit_text();
                        let at = Pt {
                            x: a.x.min(b.x),
                            y: a.y.min(b.y),
                        };
                        let (w, h) = ((a.x - b.x).abs(), (a.y - b.y).abs());
                        let size = vec2(w, h);
                        self.typing = Some((at, String::new(), (w >= 8.0).then_some(size)));
                    }
                    (tool, kind) => {
                        if tool == Tool::Step {
                            self.next = None;
                        }
                        self.history.push(Element { kind, ..el });
                    }
                }
                self.dirty = true;
            }
        }
        if resp.clicked()
            && !took
            && !self.eyedrop
            && let Some(p) = resp.interact_pointer_pos().map(to_img)
        {
            // Before any pick: committing a re-typed label shifts indices.
            self.commit_text();
            match self.tool {
                Tool::Select if resp.double_clicked() => {
                    if let Some(i) = annotate::pick(&self.history.doc, p) {
                        self.retype(i);
                    }
                }
                Tool::Select => {
                    self.picked = annotate::pick(&self.history.doc, p);
                    if let Some(e) = self.picked_mut().cloned() {
                        self.learn(&e);
                    }
                }
                Tool::Step => {
                    let (n, style) = (self.step_number(), self.style);
                    self.next = None;
                    let el = self.el(Kind::Step(p, n, style.step, style.count, None));
                    self.history.push(el);
                    self.dirty = true;
                }
                Tool::Text => {
                    let hit = annotate::pick(&self.history.doc, p);
                    if !hit.is_some_and(|i| self.retype(i)) {
                        self.typing = Some((p, String::new(), None));
                    }
                }
                Tool::Crop => self.history.change(|d| d.crop = None),
                _ => {}
            }
            if self.tool == Tool::Crop {
                self.dirty = true;
            }
        }

        let painter = ui.painter_at(all);
        if let Some((a, b)) = self.history.doc.crop {
            dim_outside(&painter, rect, Rect::from_two_pos(to_scr(a), to_scr(b)));
        }
        if let Some(el) = &self.drag {
            preview(&painter, el, self.tool, k, to_scr, rect);
        }
        if let Some(e) = self.picked.and_then(|i| self.history.doc.elements.get(i)) {
            let (a, b) = annotate::bounds(e);
            let r = Rect::from_two_pos(to_scr(a), to_scr(b)).expand(3.0);
            let s = Stroke::new(1.5, ACCENT);
            painter.rect_stroke(r, 4.0, s, StrokeKind::Outside);
            for h in annotate::handles(&e.kind)
                .into_iter()
                .chain(self.text_handle())
            {
                let h = Rect::from_center_size(to_scr(h), vec2(9.0, 9.0));
                painter.rect(h, 3.0, Color32::WHITE, s, StrokeKind::Outside);
            }
        }
        self.text_box(ui, k, to_scr);
        k
    }

    /// What «Применить» will make, shown by turning the texture: no pixels are touched.
    fn straighten_view(&self, ui: &egui::Ui, all: Rect, rect: Rect) {
        let Some(tex) = &self.tex else {
            return;
        };
        let (w, h) = self.size_px();
        let size = vec2(w as f32, h as f32);
        let full = Rect::from_min_size(Pos2::ZERO, size);
        let crop = self
            .history
            .doc
            .crop
            .map(|(a, b)| {
                Rect::from_two_pos(Pos2::new(a.x, a.y), Pos2::new(b.x, b.y)).intersect(full)
            })
            .filter(|c| c.width() >= 1.0 && c.height() >= 1.0)
            .unwrap_or(full);
        let uv = Rect::from_min_max(
            (crop.min.to_vec2() / size).to_pos2(),
            (crop.max.to_vec2() / size).to_pos2(),
        );
        let turn = egui::emath::Rot2::from_angle(self.straighten.to_radians());
        let (sin, cos) = self.straighten.to_radians().sin_cos();
        let outer = vec2(
            crop.width() * cos.abs() + crop.height() * sin.abs(),
            crop.width() * sin.abs() + crop.height() * cos.abs(),
        );
        let s = (rect.width() / outer.x).min(rect.height() / outer.y);
        let frame = Rect::from_center_size(rect.center(), outer * s);
        let painter = ui.painter_at(all);
        painter.rect_filled(frame, 0.0, Color32::WHITE);
        let mut mesh = egui::Mesh::with_texture(tex.id());
        let inner = Rect::from_center_size(frame.center(), crop.size() * s);
        mesh.add_rect_with_uv(inner, uv, Color32::WHITE);
        mesh.rotate(turn, frame.center());
        painter.add(mesh);
        let line = Stroke::new(1.0, Color32::from_rgba_unmultiplied(128, 128, 128, 110));
        for i in 1..12 {
            let f = i as f32 / 12.0;
            painter.vline(frame.left() + frame.width() * f, frame.y_range(), line);
            painter.hline(frame.x_range(), frame.top() + frame.height() * f, line);
        }
    }

    /// Lower right corner of the picked label: dragging it sizes the frame.
    fn text_handle(&self) -> Option<Pt> {
        let e = self.history.doc.elements.get(self.picked?)?;
        annotate::text_rect(e).map(|r| r.1)
    }

    /// Text is being typed, the tool is «Текст» or «Нумерация», or «Выбор» holds one of them.
    fn wheel_sizes(&self) -> bool {
        let picked = self.picked.and_then(|i| self.history.doc.elements.get(i));
        self.typing.is_some()
            || matches!(self.tool, Tool::Text | Tool::Step)
            || picked.is_some_and(|e| matches!(e.kind, Kind::Text(..) | Kind::Step(..)))
    }

    fn wheel_resize(&mut self, notches: f32, now: f64) {
        self.wheel += notches;
        let whole = self.wheel.trunc();
        if whole == 0.0 {
            return;
        }
        self.wheel -= whole;
        self.size = (self.size + whole * 0.5).clamp(1.0, 16.0);
        let (size, picked) = (self.size, self.picked);
        let Some(i) = picked.filter(|&i| self.history.doc.elements[i].size != size) else {
            return;
        };
        if !self
            .wheel_at
            .is_some_and(|(at, then)| at == i && now - then < 0.5)
        {
            self.history.snapshot();
        }
        self.wheel_at = Some((i, now));
        self.history.doc.elements[i].size = size;
        self.dirty = true;
    }

    fn text_box(&mut self, ui: &mut egui::Ui, k: f32, to_scr: impl Fn(Pt) -> Pos2) {
        let Some((at, text, frame)) = &self.typing else {
            return;
        };
        // The label as the export will paint it; the box above has see-through letters.
        let live = self.el(Kind::Text(
            *at,
            text.clone(),
            self.style.font,
            frame.map(|f| (f.x, f.y)),
            self.style.text,
        ));
        let color = rgb(self.color);
        let family = self.style.font;
        let face = ui::shot_family(ui.ctx(), family);
        // The rasterizer sizes a font by its line, egui by its em: match the lines.
        let line = annotate::text_size_family(family, "", 100.0).1;
        let row = ui
            .ctx()
            .fonts_mut(|f| f.row_height(&egui::FontId::new(100.0, face.clone())));
        let px = annotate::text_px(self.size) * k * line / row;
        let halign = match self.style.text.align {
            annotate::Align::Left => egui::Align::LEFT,
            annotate::Align::Center => egui::Align::Center,
            annotate::Align::Right => egui::Align::RIGHT,
        };
        self.paint_live(ui.ctx(), live);
        let picture = self.live.as_ref();
        let (box_focus, box_esc) = (&mut self.box_focus, self.box_esc);
        let Some((at, text, frame)) = &mut self.typing else {
            return;
        };
        let id = egui::Id::new("typing-text");
        let mut done = false;
        let mut cancel = false;
        egui::Area::new(egui::Id::new("typing"))
            .fixed_pos(to_scr(*at))
            .order(egui::Order::Foreground)
            .show(ui.ctx(), |ui| {
                // Lines break only at Enter: the box grows with the text instead of wrapping.
                let font = egui::FontId::new(px, face);
                let wrap = frame.map_or(f32::INFINITY, |f| f.x * k);
                let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, _: f32| {
                    let mut job = egui::text::LayoutJob::simple(
                        buf.as_str().to_owned(),
                        font.clone(),
                        Color32::TRANSPARENT,
                        wrap,
                    );
                    job.halign = halign;
                    ui.fonts_mut(|f| f.layout_job(job))
                };
                let edit = egui::TextEdit::multiline(text)
                    .id(id)
                    .font(font.clone())
                    .text_color(color)
                    .frame(egui::Frame::NONE)
                    .margin(Margin::ZERO)
                    .desired_rows(1)
                    .desired_width(frame.map_or(px, |f| f.x * k))
                    .min_size(frame.map_or(Vec2::ZERO, |f| f * k))
                    .horizontal_align(halign)
                    .layouter(&mut layouter)
                    .hint_text(t("Текст"));
                // Enter finishes, Shift+Enter breaks the line: taken before the box sees it.
                // Not the Enter typed into a field of the panel.
                done = ui.memory(|m| m.has_focus(id))
                    && ui.input_mut(|i| {
                        !i.modifiers.shift && i.consume_key(Modifiers::NONE, Key::Enter)
                    });
                if let Some((el, tex)) = picture {
                    live_label(ui.painter(), el, tex, &to_scr);
                }
                // Text sits where it will be drawn; the thin outline is the frame as dragged.
                let r = ui.add(edit);
                ui.painter().rect_stroke(
                    r.rect,
                    0.0,
                    Stroke::new(1.0, ACCENT),
                    StrokeKind::Outside,
                );
                // A click in the panel takes the focus away: take it back, but never from
                // a field being typed into.
                if ui.memory(|m| m.focused().is_none()) {
                    r.request_focus();
                }
                *box_focus = ui.memory(|m| m.has_focus(id));
                cancel = box_esc && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
            });
        if cancel {
            self.cancel_text();
        } else if done {
            self.commit_text();
        }
        if self.typing.is_none() {
            self.live = None;
        }
    }

    /// Paints the label being typed again only when it changed.
    fn paint_live(&mut self, ctx: &egui::Context, el: Element) {
        if self.live.as_ref().is_some_and(|l| l.0 == el) {
            return;
        }
        let (a, b) = annotate::bounds(&el);
        let (w, h) = ((b.x - a.x).ceil() + 2.0, (b.y - a.y).ceil() + 2.0);
        let Some(mut pm) = Pixmap::new(w.min(8192.0) as u32, h.min(8192.0) as u32) else {
            self.live = None;
            return;
        };
        let mut moved = el.clone();
        annotate::translate(&mut moved.kind, 1.0 - a.x, 1.0 - a.y);
        annotate::draw(&mut pm.as_mut(), &moved);
        let size = [pm.width() as usize, pm.height() as usize];
        let picture = ColorImage::from_rgba_premultiplied(size, pm.data());
        let tex = ctx.load_texture("live label", picture, TextureOptions::LINEAR);
        self.live = Some((el, tex));
    }
}

/// A label as the export paints it, laid over the canvas.
fn live_label(
    painter: &egui::Painter,
    el: &Element,
    tex: &egui::TextureHandle,
    to_scr: &impl Fn(Pt) -> Pos2,
) {
    let (a, _) = annotate::bounds(el);
    let min = Pos2::new(a.x - 1.0, a.y - 1.0);
    let max = min + tex.size_vec2();
    let corner = |p: Pos2| to_scr(Pt { x: p.x, y: p.y });
    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    let rect = Rect::from_two_pos(corner(min), corner(max));
    painter.image(tex.id(), rect, uv, Color32::WHITE);
}

fn key_name(tool: Tool) -> char {
    match tool {
        Tool::Select => 'V',
        Tool::Arrow => 'A',
        Tool::Line => 'L',
        Tool::Rect => 'R',
        Tool::Ellipse => 'O',
        Tool::Pen => 'P',
        Tool::Marker => 'M',
        Tool::Text => 'T',
        Tool::Step => 'N',
        Tool::Pixelate => 'B',
        Tool::Crop => 'C',
        Tool::Redact => 'H',
        Tool::Spotlight => 'S',
    }
}

/// «Картинка»: the operation asked for, if any.
fn picture_ui(
    ui: &mut egui::Ui,
    (w, h): (u32, u32),
    deg: &mut f32,
    size: &mut (u32, u32),
    aspect: &mut bool,
) -> Option<ImageOp> {
    let p = ui::pal(ui.ctx());
    let label = |ui: &mut egui::Ui, s: &str| {
        ui.add_space(10.0);
        ui.label(RichText::new(s).size(ui::TEXT_XS).color(p.muted));
    };
    let mut op = None;
    ui.label(RichText::new(format!("{w} × {h}")).font(ui::mono(ui::TEXT_S)));
    label(ui, t("Поворот и отражение"));
    ui.horizontal(|ui| {
        for (glyph, tip, what) in [
            (
                icon::ARROW_BEND_UP_LEFT,
                t("Повернуть на 90° влево (Ctrl+Shift+R)"),
                ImageOp::RotateLeft,
            ),
            (
                icon::ARROW_BEND_UP_RIGHT,
                t("Повернуть на 90° вправо (Ctrl+R)"),
                ImageOp::RotateRight,
            ),
            (
                icon::FLIP_HORIZONTAL,
                t("Отразить по горизонтали"),
                ImageOp::FlipH,
            ),
            (
                icon::FLIP_VERTICAL,
                t("Отразить по вертикали"),
                ImageOp::FlipV,
            ),
        ] {
            if ui::ghost_icon(ui, glyph, 36.0, tip).clicked() {
                op = Some(what);
            }
        }
    });
    label(ui, &format!("{} · {deg:.1}°", t("Выровнять горизонт")));
    ui.spacing_mut().slider_width = 216.0;
    ui.add(
        egui::Slider::new(deg, -45.0..=45.0)
            .step_by(0.1)
            .show_value(false),
    );
    ui.label(
        RichText::new(t("Пометки станут частью картинки."))
            .size(ui::TEXT_XS)
            .color(p.muted),
    );
    ui.add_enabled_ui(*deg != 0.0, |ui| {
        if ui::tone(ui, t("Применить"), Some(216.0), 30.0).clicked() {
            op = Some(ImageOp::Straighten(*deg));
        }
    });
    label(ui, t("Размер"));
    ui.horizontal(|ui| {
        fn side(v: &mut u32) -> egui::DragValue<'_> {
            egui::DragValue::new(v).range(1..=annotate::MAX_SIDE)
        }
        let wide = ui.add(side(&mut size.0)).changed();
        ui.label("×");
        let tall = ui.add(side(&mut size.1)).changed();
        let scale = |v: u32, to: u32, from: u32| {
            ((f64::from(v) * f64::from(to) / f64::from(from)).round() as u32)
                .clamp(1, annotate::MAX_SIDE)
        };
        if *aspect && wide {
            size.1 = scale(size.0, h, w);
        } else if *aspect && tall {
            size.0 = scale(size.1, w, h);
        }
    });
    ui.checkbox(aspect, t("Сохранять пропорции"));
    ui.add_enabled_ui(*size != (w, h), |ui| {
        if ui::tone(ui, t("Применить"), Some(216.0), 30.0).clicked() {
            op = Some(ImageOp::Resize(size.0, size.1));
        }
    });
    op
}

fn color_name(c: [u8; 3]) -> String {
    let name = match COLORS.iter().position(|x| *x == c) {
        Some(0) => t("Красный"),
        Some(1) => t("Оранжевый"),
        Some(2) => t("Жёлтый"),
        Some(3) => t("Зелёный"),
        Some(4) => t("Синий"),
        Some(5) => t("Фиолетовый"),
        Some(6) => t("Чёрный"),
        Some(7) => t("Белый"),
        _ => t("Цвет"),
    };
    format!("{name} #{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

/// A ready look in the «Оформление» panel: full width, the current one highlighted.
fn preset_row(ui: &mut egui::Ui, name: &str, on: bool) -> egui::Response {
    let p = ui::pal(ui.ctx());
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
    let fill = if on {
        p.tone
    } else if r.hovered() {
        p.tone.gamma_multiply(0.6)
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 8.0, fill);
    if on {
        let bar = Rect::from_center_size(
            Pos2::new(rect.left() + 1.5, rect.center().y),
            vec2(3.0, 14.0),
        );
        ui.painter().rect_filled(bar, 1.5, ACCENT);
    }
    let color = if on { p.tone_text } else { p.soft };
    ui.painter().text(
        Pos2::new(rect.left() + 12.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        name,
        egui::FontId::proportional(ui::TEXT_S),
        color,
    );
    ui::focus_ring(ui, &r, rect, 8.0);
    r.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, on, name));
    r
}

fn gradient_swatch(ui: &mut egui::Ui, a: [u8; 3], b: [u8; 3], on: bool) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
    let paint = ui.painter();
    let n = 8;
    for i in 0..n {
        let t0 = i as f32 / n as f32;
        let mix = |c: usize| (f32::from(a[c]) + (f32::from(b[c]) - f32::from(a[c])) * t0) as u8;
        let x0 = rect.left() + rect.width() * t0;
        let strip = Rect::from_min_max(
            Pos2::new(x0, rect.top()),
            Pos2::new(x0 + rect.width() / n as f32 + 0.5, rect.bottom()),
        );
        paint.rect_filled(strip, 0.0, Color32::from_rgb(mix(0), mix(1), mix(2)));
    }
    let ring = if on {
        ACCENT
    } else {
        Color32::from_white_alpha(40)
    };
    paint.rect_stroke(
        rect,
        6.0,
        Stroke::new(if on { 2.0 } else { 1.0 }, ring),
        StrokeKind::Outside,
    );
    ui::focus_ring(ui, &r, rect, 6.0);
    r.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, on, "gradient")
    });
    r
}

fn swatch(ui: &mut egui::Ui, c: [u8; 3], on: bool) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
    let name = color_name(c);
    r.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, on, &name));
    ui::focus_ring(ui, &r, rect.expand(2.0), 13.0);
    let p = ui::pal(ui.ctx());
    let center = rect.center();
    ui.painter().circle_filled(center, 11.0, rgb(c));
    ui.painter()
        .circle_stroke(center, 10.5, Stroke::new(1.0, p.text.gamma_multiply(0.25)));
    if on {
        ui.painter()
            .circle_stroke(center, 12.0, Stroke::new(2.0, p.bg));
        ui.painter()
            .circle_stroke(center, 13.75, Stroke::new(1.5, p.text));
    } else if r.hovered() {
        ui.painter()
            .circle_stroke(center, 12.0, Stroke::new(1.5, p.soft));
    }
    r.on_hover_text(name)
}

impl eframe::App for Editor {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if !self.raised {
            self.raised = true;
            ui::focus_result(ui.ctx(), frame);
        }
        ui::preview(ui.ctx());
        self.poll_save();
        self.poll_hide(ui.ctx());
        self.poll_place(ui.ctx());
        self.shortcuts(ui.ctx());
        let ctx = ui.ctx().clone();
        ui::frame_edges(&ctx);
        let fill = if ui.visuals().dark_mode {
            Color32::from_rgb(0x0C, 0x0C, 0x0E)
        } else {
            ui::pal(&ctx).well
        };
        let mut k = 1.0;
        self.top_bar(ui);
        self.rail(ui);
        if self.styling {
            self.style_panel(ui);
            egui::CentralPanel::default()
                .frame(Frame::new().fill(fill))
                .show(ui, |ui| self.styled_view(ui));
        } else {
            self.inspector(ui);
            egui::CentralPanel::default()
                .frame(Frame::new().fill(fill))
                .show(ui, |ui| k = self.canvas(ui));
            self.zoom_pill(&ctx, k);
        }
        self.age_status(&ctx);
        self.status_pill(&ctx);
        self.style_mark(&ctx);
        self.close_modal(&ctx);
        self.reader_modal(&ctx);
        ui::set_busy(self.unsaved() || self.saving.is_some());
    }

    /// A save still running would lose its file with the process.
    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.store_style();
        self.save_result();
    }
}

fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

fn dim_outside(painter: &egui::Painter, all: Rect, keep: Rect) {
    let shade = Color32::from_black_alpha(150);
    for r in [
        Rect::from_min_max(all.min, Pos2::new(all.max.x, keep.min.y)),
        Rect::from_min_max(Pos2::new(all.min.x, keep.max.y), all.max),
        Rect::from_min_max(
            Pos2::new(all.min.x, keep.min.y),
            Pos2::new(keep.min.x, keep.max.y),
        ),
        Rect::from_min_max(
            Pos2::new(keep.max.x, keep.min.y),
            Pos2::new(all.max.x, keep.max.y),
        ),
    ] {
        painter.rect_filled(r, 0.0, shade);
    }
    painter.rect_stroke(
        keep,
        0.0,
        Stroke::new(1.5, Color32::WHITE),
        StrokeKind::Outside,
    );
}

fn preview(
    painter: &egui::Painter,
    el: &Element,
    tool: Tool,
    k: f32,
    to_scr: impl Fn(Pt) -> Pos2,
    image: Rect,
) {
    let color = rgb(el.color);
    let stroke = Stroke::new(el.size * k, color);
    match &el.kind {
        Kind::Line(a, b) => {
            painter.line_segment([to_scr(*a), to_scr(*b)], stroke);
        }
        Kind::Arrow(a, b, style) => {
            let way = annotate::route(*a, *b, *style);
            looks_ui::arrow_preview(painter, &way, el, *style, k, &to_scr);
        }
        Kind::Curve(pts, style) => {
            looks_ui::arrow_preview(painter, pts, el, *style, k, &to_scr);
        }
        Kind::Step(..) => looks_ui::step_preview(painter, el, k, &to_scr),
        Kind::Rect(a, b) => {
            let r = Rect::from_two_pos(to_scr(*a), to_scr(*b));
            if tool == Tool::Text {
                painter.rect_stroke(r, 0.0, Stroke::new(1.0, ACCENT), StrokeKind::Outside);
            } else {
                painter.rect_stroke(r, 0.0, stroke, StrokeKind::Middle);
            }
        }
        Kind::Ellipse(a, b) => {
            let r = Rect::from_two_pos(to_scr(*a), to_scr(*b));
            painter.add(Shape::ellipse_stroke(r.center(), r.size() / 2.0, stroke));
        }
        Kind::Pen(pts) => {
            painter.add(Shape::line(
                pts.iter().map(|p| to_scr(*p)).collect(),
                stroke,
            ));
        }
        Kind::Blur(pts, _) => {
            let s = Stroke::new(
                annotate::blur_width(el.size) * k,
                Color32::from_white_alpha(60),
            );
            painter.add(Shape::line(pts.iter().map(|p| to_scr(*p)).collect(), s));
        }
        Kind::BlurArea(a, b, oval, _) => {
            let r = Rect::from_two_pos(to_scr(*a), to_scr(*b));
            let fill = Color32::from_white_alpha(60);
            if *oval {
                painter.add(Shape::ellipse_filled(r.center(), r.size() / 2.0, fill));
            } else {
                painter.rect_filled(r, 0.0, fill);
            }
        }
        Kind::Marker(pts) => {
            let s = Stroke::new(
                annotate::marker_width(el.size) * k,
                color.gamma_multiply(0.45),
            );
            painter.add(Shape::line(pts.iter().map(|p| to_scr(*p)).collect(), s));
        }
        Kind::Redact(a, b) => {
            painter.rect_filled(Rect::from_two_pos(to_scr(*a), to_scr(*b)), 0.0, color);
        }
        Kind::Spotlight(a, b) => {
            let r = Rect::from_two_pos(to_scr(*a), to_scr(*b));
            let s = Stroke::new(1.5, Color32::WHITE);
            painter.rect_stroke(r, 0.0, s, StrokeKind::Outside);
        }
        Kind::Pixelate(a, b) => {
            let r = Rect::from_two_pos(to_scr(*a), to_scr(*b));
            if tool == Tool::Crop {
                dim_outside(painter, image, r);
            } else {
                painter.rect_filled(r, 0.0, Color32::from_white_alpha(40));
                painter.add(Shape::dashed_line(
                    &[
                        r.left_top(),
                        r.right_top(),
                        r.right_bottom(),
                        r.left_bottom(),
                        r.left_top(),
                    ],
                    Stroke::new(1.0, Color32::WHITE),
                    6.0,
                    4.0,
                ));
            }
        }
        Kind::Text(..) | Kind::Patch(..) => {}
    }
}

fn el_empty(e: &Element) -> bool {
    matches!(&e.kind, Kind::Text(_, t, ..) if t.trim().is_empty())
}

#[cfg(all(test, windows))]
mod live {
    use super::*;

    #[test]
    fn text_hidden_while_translating_does_not_come_back() {
        let secret = || {
            vec![Element {
                clear: 0,
                kind: Kind::Patch(
                    Pt { x: 10.0, y: 10.0 },
                    Pt { x: 210.0, y: 30.0 },
                    "пароль 123".into(),
                    [0; 3],
                ),
                color: [255; 3],
                size: 5.0,
            }]
        };
        let cover = Element {
            clear: 0,
            kind: Kind::Redact(Pt { x: 10.0, y: 8.0 }, Pt { x: 60.0, y: 32.0 }),
            color: [0; 3],
            size: 5.0,
        };
        let cover = std::slice::from_ref(&cover);
        assert!(uncovered(secret(), &[], cover).is_empty());
        // Read with the cover on: the words under it are not in the translation.
        assert_eq!(uncovered(secret(), cover, cover).len(), 1);
    }

    fn models() -> std::path::PathBuf {
        std::env::var("SNAP_MODELS").expect("SNAP_MODELS").into()
    }

    /// Translates the text of a picture in place:
    /// `SNAP_MODELS=<models dir> SNAP_SRC=<png> SNAP_PREVIEW=<png> cargo test --release -p snapling-app place_lines_live -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn place_lines_live() {
        let src = std::env::var("SNAP_SRC").expect("SNAP_SRC");
        let (bgra, w, h) = snapling_core::storage::load_bgra(Path::new(&src)).unwrap();
        let t0 = std::time::Instant::now();
        let placed = place_lines(
            &bgra,
            w,
            h,
            |px, w, h| snapling_translate::paddle::recognize_boxes(&models(), px, w, h, &|| false),
            |texts| {
                println!("{texts:#?}");
                snapling_translate::translate_lines(&models(), texts, "ru", &|| false)
            },
        )
        .unwrap();
        println!("{} blocks in {:?}", placed.len(), t0.elapsed());
        let doc = annotate::Doc {
            elements: placed,
            ..annotate::Doc::default()
        };
        let base = annotate::pixmap_from_bgra(&bgra, w, h).unwrap();
        let (out, w, h) = annotate::export(&base, &doc);
        let png = snapling_core::storage::encode_png(&out, w, h).unwrap();
        std::fs::write(std::env::var("SNAP_PREVIEW").expect("SNAP_PREVIEW"), png).unwrap();
    }
}
