//! Everything the selection overlay does, with no window: input goes in, a frame and an outcome
//! come out. Interaction follows EiSen's overlay (MIT, © 2026 Tran Trong Thuc). The windows that
//! feed it are `snapling-win/overlay.rs` and `snapling-overlay`.

use snapling_core::annotate::{
    self, Align, ArrowStyle, BlurStyle, Count, Dash, DrawStyle, Element, Head, History, Kind,
    MAX_CLEAR, Pt, Route, SIZE_RANGE, StepStyle, TextLook, TextStyle,
};
use snapling_core::color::ColorFormat;
use snapling_core::i18n::t;
use snapling_core::selection::{
    Corner, Hit, HoverChain, MIN_SELECTION_PX, Point, Rect, Selection, Side,
};
use std::time::{Duration, Instant};

use crate::live::{self, Act, Found, Lang, LangRow, LangsFn, State, View};
use crate::{
    Button, COLORS, Control, Draw, Hover, Layout, Loupe, SIZES, Scene, Slide, TOOLS, Target, Tool,
    dim_into,
};

const DIM_SELECT: u32 = 108;
const DIM_PAINT: u32 = 56;

/// What the user did with the selection.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    Copy,
    Save,
    Edit,
    Text,
    Translate,
    Pin,
    Record,
    Scroll,
    /// The place goes on being translated, the overlay is not needed.
    Follow,
    Qr,
    /// `I`: the image is the one pixel under the cursor.
    Color,
    /// `C` / `Shift+C` with no selection: the pixel under the cursor, copied in this format.
    ColorAs(ColorFormat),
}

/// A captured picture, BGRA; `x`, `y` are its place on the desktop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shot {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct Options {
    /// DPI scale of the monitor; mockup sizes are at 1.0. 0: ask the window.
    pub scale: f32,
    /// Selecting ends the overlay with this outcome (OCR hotkeys).
    pub auto: Option<Outcome>,
    /// Selecting copies at once, skipping the action toolbar.
    pub instant: bool,
    pub loupe: bool,
    pub color_format: ColorFormat,
    pub blur: BlurStyle,
    pub style: DrawStyle,
    /// Plays the stretch sound at this level, `snapling_core::sound::SELECT_LEVELS` of them.
    pub on_stretch: Option<fn(usize)>,
    /// Windows under the overlay, topmost first, with their app names.
    pub targets: Vec<(Rect, String)>,
    /// Monitors and their DPI scales; empty: the shot is one monitor of `scale`.
    pub monitors: Vec<(Rect, f32)>,
    /// Cursor at open.
    pub mouse: Point,
    /// Where the tool rail was left, on the desktop; `None`: its usual place.
    pub rail_at: Option<Point>,
    /// The selection shows its text translated in place (T).
    pub translate: bool,
    /// Language code of that translation.
    pub target: &'static str,
    pub langs: Option<LangsFn>,
    /// Puts the translated text on the clipboard.
    pub copy_text: Option<fn(&str) -> bool>,
    /// Ends the download the panel shows.
    pub stop_fetch: Option<fn()>,
    /// A place of the screen can be watched after the overlay closes.
    pub follow: bool,
}

/// What the panels change and the next overlay should remember.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Prefs {
    pub blur: BlurStyle,
    pub style: DrawStyle,
    pub color_format: ColorFormat,
    /// Desktop position of the rail.
    pub rail_at: Option<Point>,
    pub translate: bool,
    pub target: &'static str,
}

/// The window is asked to read the finished selection: QR codes, and its text when translating.
#[derive(Clone, Debug)]
pub struct Lookup {
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    pub translate: bool,
    /// Language code to translate into.
    pub target: &'static str,
    /// Also what is already in that language.
    pub force: bool,
    pub act: Act,
}

/// The window asks for the elements of the hovered target.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Ask {
    /// Index in `Options::targets`.
    pub window: usize,
    /// The cursor came to this target just now: its app name is wanted too.
    pub entered: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Escape,
    Enter,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Char(char),
}

/// Modifier state with a key or a mouse event.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    Stay,
    /// Closed without a result.
    Cancel,
    Done(Outcome),
}

struct Pen {
    tool: Option<Tool>,
    lasso_mode: bool,
    /// Hue and lightness of the open sliders.
    own: Option<(f32, f32)>,
    /// First row of the open font list.
    fonts: Option<usize>,
    /// Number for the next badge, when it is not simply the one after the last.
    next: Option<u32>,
    blur: BlurStyle,
    style: DrawStyle,
    history: History,
    live: Option<Element>,
    typing: Option<(Pt, String)>,
    /// The text element open in `typing`, while it is an old one.
    editing: Option<usize>,
    /// The next click takes the color under it. Never on by itself: a click means a window.
    picker: bool,
    color_format: ColorFormat,
}

/// A drawing under the mouse button.
struct Haul {
    index: usize,
    /// The grip it is held by; `None`: the whole of it.
    grip: Option<usize>,
    from: Point,
    was: Element,
    moved: bool,
}

/// One change of a picked drawing made in many small steps.
#[derive(Default)]
struct Tweak {
    /// It has its undo point.
    kept: bool,
    /// When the wheel last turned.
    at: Option<Instant>,
}

/// Turns of the wheel this close together are one step of undo.
const WHEEL_PAUSE: Duration = Duration::from_millis(700);

/// A grain of the stretch sound per this much growth, no closer than the gap: each one cuts off
/// the one before. `sound::SELECT_LEVELS` caps the level.
const STRETCH_STEP: i32 = 30;
const STRETCH_GAP: Duration = Duration::from_millis(55);
const STRETCH_PER_LEVEL: i32 = 180;
/// How long after the first closing press the second one closes over drawings.
const CONFIRM: Duration = Duration::from_secs(4);

pub struct Session {
    shot: Shot,
    /// The shot with committed shapes: what the selection shows and what is copied.
    annot: Vec<u8>,
    /// Translated lines over the selection: outside undo, drawn after the shapes.
    patches: Vec<Element>,
    dim: Vec<u8>,
    dim_level: Option<u32>,
    sel: Selection,
    mouse: Point,
    layout: Layout,
    hover_btn: Option<Control>,
    pen: Pen,
    /// Index of the picked drawing.
    mark: Option<usize>,
    haul: Option<Haul>,
    /// The slider under the mouse button.
    slide: Option<Slide>,
    tweak: Tweak,
    /// The press started a selection, so its release may finish one.
    armed: bool,
    lasso: Vec<Pt>,
    stroke: Vec<Pt>,
    /// Monitor of the rail.
    rail: Rect,
    rail_at: Option<Point>,
    /// The position the next overlay gets: the end of the last drag.
    rail_kept: Option<Point>,
    on_stretch: Option<fn(usize)>,
    /// Width plus height at the last grain of the stretch sound, and when it played.
    stretch: (i32, Option<Instant>),
    /// Press point inside the rail while it is being dragged.
    rail_grab: Option<Point>,
    /// The rail stays out next to a finished selection.
    rail_open: bool,
    chain: HoverChain,
    chain_win: Option<usize>,
    /// App name of the hovered window.
    app: String,
    ask: Option<Ask>,
    /// The next repaint takes the whole screen.
    repaint_all: bool,
    translate: bool,
    /// Selection and mode last sent to be read, and the number of that request.
    /// What was read last: where, for a translation or not, and under which covers.
    looked: Option<(Rect, bool, Vec<Element>)>,
    lookup_seq: u64,
    /// How the translation of the selection goes; `None`: it is off.
    live: Option<State>,
    from: Option<Lang>,
    /// Where it goes when that is not `target`.
    to: Option<Lang>,
    target: &'static str,
    /// Paragraphs as read, in order, with their places: the text to copy.
    said: Vec<(Element, String)>,
    /// The selection to translate though it is in the wanted language.
    force: Option<Rect>,
    /// For the next read: whether to download.
    act: Act,
    menu: Option<Vec<LangRow>>,
    /// The last press was for a panel, not for the picture.
    ui_press: bool,
    copied: bool,
    /// The original is shown while a key or a button is held.
    peek: bool,
    /// The selection holds a QR code.
    qr: bool,
    /// When closing was asked for while there were drawings.
    confirm: Option<Instant>,
    /// Another window has the keyboard while drawings keep the overlay open.
    away: bool,
    opts: Options,
}

fn pen_point(p: Point) -> Pt {
    Pt {
        x: p.x as f32,
        y: p.y as f32,
    }
}

fn clip(r: Rect, to: Rect) -> Rect {
    let l = r.left.max(to.left);
    let t = r.top.max(to.top);
    Rect {
        left: l,
        top: t,
        width: (r.right().min(to.right()) - l).max(0),
        height: (r.bottom().min(to.bottom()) - t).max(0),
    }
}

/// Copies `area` between two frames `width` pixels wide.
fn copy_area(dst: &mut [u8], src: &[u8], width: u32, area: Rect) {
    let row = width as usize * 4;
    let (l, e) = (area.left as usize * 4, area.right() as usize * 4);
    for y in area.top as usize..area.bottom() as usize {
        let at = y * row;
        dst[at + l..at + e].copy_from_slice(&src[at + l..at + e]);
    }
}

impl Session {
    pub fn new(shot: Shot, opts: Options) -> Self {
        let len = shot.bgra.len();
        let rail_at = opts.rail_at.map(|p| Point {
            x: p.x - shot.x,
            y: p.y - shot.y,
        });
        let mouse = opts.mouse;
        let mut s = Self {
            annot: shot.bgra.clone(),
            patches: Vec::new(),
            dim: vec![0; len],
            dim_level: None,
            sel: Selection::new(shot.width as i32, shot.height as i32),
            mouse,
            layout: Layout::default(),
            hover_btn: None,
            pen: Pen {
                tool: None,
                lasso_mode: false,
                own: None,
                fonts: None,
                next: None,
                blur: opts.blur,
                style: opts.style,
                history: History::default(),
                live: None,
                typing: None,
                editing: None,
                picker: false,
                color_format: opts.color_format,
            },
            mark: None,
            haul: None,
            slide: None,
            tweak: Tweak::default(),
            armed: false,
            lasso: Vec::new(),
            stroke: Vec::new(),
            rail: Rect::default(),
            rail_at,
            rail_kept: opts.rail_at,
            on_stretch: opts.on_stretch,
            stretch: (0, None),
            rail_grab: None,
            rail_open: false,
            chain: HoverChain::default(),
            chain_win: None,
            app: String::new(),
            ask: None,
            repaint_all: false,
            translate: opts.translate,
            looked: None,
            lookup_seq: 0,
            live: None,
            from: None,
            to: None,
            ui_press: false,
            target: opts.target,
            said: Vec::new(),
            force: None,
            act: Act::Read,
            menu: None,
            copied: false,
            peek: false,
            qr: false,
            confirm: None,
            away: false,
            shot,
            opts,
        };
        s.rail = s.monitor_at(rail_at.unwrap_or(mouse)).0;
        s.update_hover(mouse);
        s
    }

    fn bounds(&self) -> Rect {
        Rect {
            left: 0,
            top: 0,
            width: self.shot.width as i32,
            height: self.shot.height as i32,
        }
    }

    /// The monitor at `p`, or the nearest, with its scale.
    fn monitor_at(&self, p: Point) -> (Rect, f32) {
        let away = |m: &&(Rect, f32)| {
            let dx = (m.0.left - p.x).max(p.x - m.0.right() + 1).max(0);
            let dy = (m.0.top - p.y).max(p.y - m.0.bottom() + 1).max(0);
            dx + dy
        };
        let near = self.opts.monitors.iter().min_by_key(away);
        near.copied().unwrap_or((self.bounds(), self.opts.scale))
    }

    fn handle_size(&self, p: Point) -> i32 {
        (8.0 * self.monitor_at(p).1).round().max(1.0) as i32
    }

    fn free(&self) -> bool {
        self.pen.tool.is_none() && !self.pen.lasso_mode
    }

    /// Window or monitor under `p`; a window also asks for its elements.
    /// Returns whether the highlighted rect changed.
    fn update_hover(&mut self, p: Point) -> bool {
        if self.sel.confirmed() || self.sel.is_dragging() || !self.free() {
            return false;
        }
        self.retarget(p)
    }

    fn retarget(&mut self, p: Point) -> bool {
        let before = self.chain.current();
        let win = self.opts.targets.iter().position(|t| t.0.contains(p));
        let same = win == self.chain_win && !self.chain.is_empty();
        if same && self.chain.deepest().is_some_and(|r| r.contains(p)) {
            return false;
        }
        if same {
            self.chain.retain_containing(p);
        } else {
            let monitors = &self.opts.monitors;
            let base = win
                .map(|i| self.opts.targets[i].0)
                .or_else(|| monitors.iter().map(|m| m.0).find(|m| m.contains(p)))
                .or_else(|| monitors.is_empty().then(|| self.bounds()));
            self.chain = HoverChain::new(base.into_iter().collect());
            self.chain_win = win;
            self.app = win.map_or_else(String::new, |i| self.opts.targets[i].1.clone());
        }
        if let Some(window) = win {
            self.ask = Some(Ask {
                window,
                entered: !same,
            });
        }
        before != self.chain.current()
    }

    /// What the window should look up after the last event.
    pub fn take_ask(&mut self) -> Option<Ask> {
        self.ask.take()
    }

    pub fn set_app(&mut self, name: String) {
        self.app = name;
    }

    /// Elements of a target, outermost first. Any chain for the hovered target is useful even if
    /// the cursor moved on (replies take 60–180 ms in Discord): its levels under the cursor stay.
    pub fn add_levels(&mut self, window: usize, rects: Vec<Rect>) -> bool {
        let Some(base) = self.chain.outermost() else {
            return false;
        };
        if Some(window) != self.chain_win || self.sel.confirmed() || self.sel.is_dragging() {
            return false;
        }
        let mut all = vec![base];
        all.extend(
            rects
                .into_iter()
                .skip(1)
                .map(|r| clip(r, base))
                .take_while(|r| r.contains(self.mouse)),
        );
        let fresh = HoverChain::new(all);
        if fresh.deepest() == self.chain.deepest() || fresh.len() < self.chain.len() {
            return false;
        }
        self.chain = fresh;
        true
    }

    /// Wheel: the font list, the size of a picked drawing or of the text being typed, else one
    /// element level out or in.
    pub fn scroll(&mut self, outward: bool) -> bool {
        if let Some(from) = self.pen.fonts.filter(|_| self.on_panel(self.mouse)) {
            let last = snapling_core::fonts::families().len() + 1;
            let last = last.saturating_sub(crate::FONT_ROWS);
            let to = if outward {
                from.saturating_sub(3)
            } else {
                (from + 3).min(last)
            };
            self.pen.fonts = Some(to);
            return to != from;
        }
        let holding = self.haul.is_some() || self.slide.is_some();
        if !holding && (self.mark.is_some() || self.pen.typing.is_some()) {
            // A cover has no size to show.
            if self.panel() == Some(Tool::Redact) {
                return false;
            }
            let Some(look) = self.look_mut() else {
                return false;
            };
            let to = look.size + if outward { 0.5 } else { -0.5 };
            look.size = to.clamp(SIZE_RANGE.0, SIZE_RANGE.1);
            self.tweak_again();
            self.restyle();
            return true;
        }
        !self.sel.confirmed() && self.free() && self.chain.step(outward)
    }

    pub fn typing(&self) -> bool {
        self.pen.typing.is_some()
    }

    /// Area of everything on top of the frame.
    pub fn scene_bounds(&self) -> Option<Rect> {
        self.lay().bounds
    }

    fn lay(&self) -> Layout {
        let sc = self.scene();
        let mut lay = crate::layout(&sc);
        if let Some(state) = &self.live {
            let rows = self.opts.langs.map_or_else(Vec::new, |langs| langs(""));
            let view = View {
                state,
                from: self.from,
                to: self
                    .to
                    .or_else(|| rows.iter().map(|r| r.lang).find(|l| l.code == self.target)),
                menu: self.menu.as_deref(),
                copied: self.copied,
                follow: self.opts.follow,
            };
            live::place(&mut lay, &view, sc.monitor, sc.scale);
        }
        let note = if self.away && self.has_marks() {
            Some(t("Рисунки на месте. Нажми сюда, чтобы продолжить"))
        } else {
            self.warning_left()
                .map(|_| t("Нажми ещё раз: пометки пропадут"))
        };
        if let Some(note) = note {
            crate::place_warning(&mut lay, note, sc.cursor_monitor, sc.scale);
        }
        if let Some(e) = self.marked() {
            let room = (8.0 * sc.scale) as i32;
            let frame = crate::inflate(crate::draw::mark_box(e, sc.scale), room);
            lay.bounds = crate::union(lay.bounds, frame);
        }
        lay
    }

    /// Bounds of what the last `render` drew.
    pub fn drawn_bounds(&self) -> Option<Rect> {
        self.layout.bounds
    }

    /// The next frame changes more than the scene: shapes can be anywhere on screen.
    pub fn repaint_all(&mut self) -> bool {
        let wide = self.slide.is_some() || self.pen.live.is_some() || self.pen.typing.is_some();
        std::mem::take(&mut self.repaint_all) || wide || self.dim_level != Some(self.dim_wanted())
    }

    /// A finished selection has its own panel: the rail waits for a tool.
    fn rail_hidden(&self) -> bool {
        self.sel.confirmed() && !self.rail_open && self.panel().is_none() && !self.pen.picker
    }

    /// Whose options are open: the picked drawing or the text being typed go before the tool.
    fn panel(&self) -> Option<Tool> {
        if self.pen.typing.is_some() {
            return Some(Tool::Text);
        }
        let picked = self.marked().and_then(|e| annotate::tool_of(&e.kind));
        picked.map(|i| TOOLS[i]).or(self.pen.tool)
    }

    fn look_mut(&mut self) -> Option<&mut annotate::Look> {
        let i = self.panel()? as usize;
        Some(&mut self.pen.style.looks[i])
    }

    /// The picked drawing takes the look the panel shows now.
    fn restyle(&mut self) {
        self.repaint_all = true;
        let Some(i) = self.mark.filter(|_| self.pen.typing.is_none()) else {
            return;
        };
        let Some(old) = self.pen.history.doc.elements.get(i) else {
            return;
        };
        let mut new = old.clone();
        self.pen.style.dress(&mut new);
        self.replace(i, new);
    }

    /// One undo step for all changes until `tweak` starts over.
    fn replace(&mut self, i: usize, new: Element) {
        if self.pen.history.doc.elements[i] == new {
            return;
        }
        self.confirm = None;
        if self.tweak.kept {
            self.pen.history.doc.elements[i] = new;
        } else {
            self.pen.history.change(|d| d.elements[i] = new);
            self.tweak.kept = true;
        }
        // Under a slider it is drawn live, and baked when that is let go.
        if self.slide.is_none() {
            self.bake();
        }
    }

    /// The open color sliders. They hold what a color cannot tell, such as the hue of a gray,
    /// but another tool or drawing brings a color of its own.
    fn own(&self) -> Option<(f32, f32)> {
        let kept = self.pen.own?;
        let color = self.pen.style.looks[self.panel()? as usize].color;
        Some(if crate::own_color(kept.0, kept.1) == color {
            kept
        } else {
            crate::hue_shade(color)
        })
    }

    /// A value changes in many steps: what remembers it can wait for the last one.
    pub fn adjusting(&self) -> bool {
        self.slide.is_some() || self.tweaking()
    }

    fn tweaking(&self) -> bool {
        self.tweak.at.is_some_and(|at| at.elapsed() < WHEEL_PAUSE)
    }

    /// Another turn of the wheel or press of an arrow key: one step of undo with those just before.
    fn tweak_again(&mut self) {
        self.tweak.kept &= self.tweaking();
        self.tweak.at = Some(Instant::now());
    }

    /// The drawing under a slider goes back among the others.
    fn end_slide(&mut self) -> bool {
        let was = self.slide.take().is_some();
        if was && self.mark.is_some() {
            self.repaint_all = true;
            self.bake();
        }
        was
    }

    fn slide_to(&mut self, which: Slide, p: Point) {
        let found = self.layout.buttons.iter();
        let Some(&(b, _)) = found.clone().find(|(_, c)| *c == Control::Slide(which)) else {
            return;
        };
        let (x0, x1) = crate::draw::slide_span(b, self.monitor_at(p).1);
        let k = ((p.x as f32 - x0) / (x1 - x0).max(1.0)).clamp(0.0, 1.0);
        let own = self.pen.own.as_mut().map(|own| {
            match which {
                Slide::Hue => own.0 = k,
                Slide::Shade => own.1 = k,
                _ => {}
            }
            *own
        });
        let Some(look) = self.look_mut() else {
            return;
        };
        match which {
            Slide::Size => {
                let size = SIZE_RANGE.0 + (SIZE_RANGE.1 - SIZE_RANGE.0) * k;
                look.size = (size * 2.0).round() / 2.0;
            }
            Slide::Clear => {
                let clear = f32::from(MAX_CLEAR) * (1.0 - k) / 5.0;
                look.clear = clear.round() as u8 * 5;
            }
            Slide::Hue | Slide::Shade => {
                if let Some((hue, shade)) = own {
                    look.color = crate::own_color(hue, shade);
                }
            }
        }
        self.restyle();
    }

    fn number(&self) -> u32 {
        match self.marked().map(|e| &e.kind) {
            Some(Kind::Step(_, n, ..)) => *n,
            _ => self.pen.next.unwrap_or(self.pen.history.next_step()),
        }
    }

    fn loupe_on(&self) -> bool {
        let aiming = !self.sel.confirmed() || self.sel.is_dragging();
        let on = self.pen.picker || (self.opts.loupe && aiming);
        on && self.free() && self.hover_btn.is_none() && self.rail_grab.is_none()
    }

    fn scene(&self) -> Scene<'_> {
        let drawing = !self.stroke.is_empty();
        let lasso = if drawing { &self.stroke } else { &self.lasso };
        let hovering = self.sel.rect().is_none() && !self.sel.is_dragging() && self.free();
        let hover = hovering
            .then(|| self.chain.current())
            .flatten()
            .map(|rect| Hover {
                rect,
                target: match self.chain_win {
                    None => Target::Screen,
                    Some(_) if self.chain.current() == self.chain.outermost() => Target::Window,
                    Some(_) => Target::Element,
                },
                app: &self.app,
            });
        let anchor = self
            .sel
            .rect()
            .or(hover.as_ref().map(|h| h.rect))
            .map_or(self.mouse, |r| Point {
                x: r.right() - 1,
                y: r.bottom() - 1,
            });
        let (monitor, scale) = self.monitor_at(anchor);
        Scene {
            scale,
            monitor,
            cursor_monitor: self.monitor_at(self.mouse).0,
            selection: self.sel.rect().filter(|_| !drawing),
            confirmed: self.sel.confirmed() && !drawing,
            dragging: self.sel.is_dragging() || drawing,
            hover,
            hover_button: self.hover_btn,
            loupe: self.loupe_on().then_some(Loupe {
                at: self.mouse,
                frame: &self.annot,
                width: self.shot.width,
                height: self.shot.height,
                format: self.pen.color_format,
            }),
            tools: Some(Draw {
                monitor: self.rail,
                rail_at: self.rail_at,
                rail_hidden: self.rail_hidden(),
                lasso_mode: self.pen.lasso_mode,
                lasso: (!lasso.is_empty()).then_some(lasso.as_slice()),
                tool: self.pen.tool,
                panel: self.panel(),
                own: self.own(),
                fonts: self.pen.fonts,
                number: self.number(),
                blur: self.pen.blur,
                style: self.pen.style,
                can_undo: self.pen.history.can_undo(),
                can_redo: self.pen.history.can_redo(),
                live: match self.slide {
                    Some(_) => self.marked(),
                    None => self.pen.live.as_ref(),
                },
                mark: self.marked(),
                caret: self
                    .pen
                    .typing
                    .as_ref()
                    .map(|(at, text)| (*at, text.as_str())),
                picker: self.pen.picker,
                color_format: self.pen.color_format,
                translate: self.translate,
                qr: self.qr,
            }),
        }
    }

    fn dim_wanted(&self) -> u32 {
        if self.sel.rect().is_none() && self.pen.tool.is_some() {
            DIM_PAINT
        } else {
            DIM_SELECT
        }
    }

    /// One whole frame into `back`, BGRA of the shot's size.
    pub fn render(&mut self, back: &mut [u8]) {
        self.render_area(back, self.bounds());
    }

    /// `dirty` and the scene into `back`: the frame is laid again under every decoration, so
    /// glass never blurs its own last frame. Returns the area that changed.
    pub fn render_area(&mut self, back: &mut [u8], dirty: Rect) -> Rect {
        let level = self.dim_wanted();
        if self.dim_level != Some(level) {
            self.dim_level = Some(level);
            dim_into(&mut self.dim, &self.annot, level);
        }
        let (w, h) = (self.shot.width, self.shot.height);
        let all = self.bounds();
        let sc = self.scene();
        let lay = self.lay();
        let area = lay
            .bounds
            .and_then(|b| crate::union(Some(dirty), b))
            .map_or(dirty, |u| clip(u, all));
        copy_area(back, &self.dim, w, area);
        let lasso = sc.tools.as_ref().and_then(|t| t.lasso);
        if let Some(r) = sc.selection.filter(|_| lasso.is_none()) {
            copy_area(back, &self.annot, w, clip(r, area));
        }
        if let Some(mut pm) = tiny_skia::PixmapMut::from_bytes(back, w, h) {
            if let (Some(pts), Some(from)) =
                (lasso, tiny_skia::PixmapRef::from_bytes(&self.annot, w, h))
            {
                crate::paint_region(&mut pm, from, pts);
            }
            crate::draw(&mut pm, &sc, &lay);
            live::draw(&mut pm, &lay, sc.hover_button, self.peek, sc.scale);
        }
        self.layout = lay;
        area
    }

    /// Re-renders `annot` = shot + committed shapes.
    fn bake(&mut self) {
        self.bake_with(!self.peek);
    }

    fn bake_with(&mut self, patches: bool) {
        self.annot.copy_from_slice(&self.shot.bgra);
        let (w, h) = (self.shot.width, self.shot.height);
        if let Some(mut pm) = tiny_skia::PixmapMut::from_bytes(&mut self.annot, w, h) {
            // Patches lie under the drawings, so what hides stays on top of them.
            if patches {
                let under: Vec<Element> = self.patches.iter().map(crate::draw::in_bgra).collect();
                annotate::draw_patches(&mut pm, &under);
            }
            // One that is held or being rewritten is drawn live.
            let held = self.haul.as_ref().map(|h| h.index).or(self.pen.editing);
            let held = held.or(self.mark.filter(|_| self.slide.is_some()));
            for (i, e) in self.pen.history.doc.elements.iter().enumerate() {
                if Some(i) != held {
                    crate::draw_element(&mut pm, e);
                }
            }
        }
        self.dim_level = None;
    }

    fn commit(&mut self, el: Element) {
        self.confirm = None;
        if matches!(el.kind, Kind::Step(..)) {
            self.pen.next = None;
        }
        self.pen.history.push(el);
        self.bake();
    }

    /// A drawing with the look its tool has now.
    fn new_mark(&self, kind: Kind) -> Element {
        let mut el = Element {
            kind,
            color: COLORS[0],
            size: SIZES[1],
            clear: 0,
        };
        self.pen.style.dress(&mut el);
        el
    }

    /// Returns whether a text box was open.
    fn commit_text(&mut self) -> bool {
        let Some((at, text)) = self.pen.typing.take() else {
            return false;
        };
        self.pen.fonts = None;
        let words = text.trim_end().to_string();
        let el = self.new_mark(Kind::Text(at, words, "", None, TextLook::default()));
        self.repaint_all = true;
        let Some(i) = self.pen.editing.take() else {
            self.commit(el);
            return true;
        };
        self.confirm = None;
        self.pen.history.change(|d| {
            if text.trim().is_empty() {
                d.elements.remove(i);
            } else {
                d.elements[i] = el;
            }
        });
        self.bake();
        true
    }

    /// Closes the text box; an old text stays as it was. Returns whether one was open.
    fn drop_text(&mut self) -> bool {
        let open = self.pen.typing.take().is_some();
        self.pen.fonts = None;
        if self.pen.editing.take().is_some() {
            self.bake();
        }
        open
    }

    /// Opens the text `i` for typing again.
    fn edit_text(&mut self, i: usize) -> bool {
        let Some(e) = self.pen.history.doc.elements.get(i) else {
            return false;
        };
        let Kind::Text(at, text, ..) = &e.kind else {
            return false;
        };
        self.pen.typing = Some((*at, text.clone()));
        self.pen.style.learn(e);
        self.pen.editing = Some(i);
        self.unmark();
        self.bake();
        true
    }

    /// The picked drawing as it is now, mid-drag too.
    fn marked(&self) -> Option<&Element> {
        let held = self.haul.as_ref().and(self.pen.live.as_ref());
        held.or_else(|| self.pen.history.doc.elements.get(self.mark?))
    }

    fn unmark(&mut self) {
        self.repaint_all |= self.mark.take().is_some();
        self.pen.fonts = None;
    }

    /// The drawing a press at `p` takes, and by which grip. A tool takes only its own kind: an
    /// arrow may start on a number, and strokes by hand cross each other. Ctrl takes any.
    fn mark_at(&self, p: Point, mods: Mods) -> Option<(usize, Option<usize>)> {
        let own = |k: &Kind| {
            mods.ctrl
                || match self.pen.tool {
                    None => true,
                    Some(Tool::Arrow) => matches!(k, Kind::Arrow(..) | Kind::Curve(..)),
                    Some(Tool::Line) => matches!(k, Kind::Line(..)),
                    Some(Tool::Rect) => matches!(k, Kind::Rect(..)),
                    Some(Tool::Ellipse) => matches!(k, Kind::Ellipse(..)),
                    Some(Tool::Redact) => matches!(k, Kind::Redact(..)),
                    Some(Tool::Step) => matches!(k, Kind::Step(..)),
                    Some(Tool::Text) => matches!(k, Kind::Text(..)),
                    Some(Tool::Pen | Tool::Marker | Tool::Blur) => false,
                }
        };
        let at = pen_point(p);
        let all = &self.pen.history.doc.elements;
        let reach = self.handle_size(p) as f32;
        if let Some((i, e)) = self.mark.and_then(|i| Some((i, all.get(i)?)))
            && own(&e.kind)
        {
            let near = |g: &Pt| (g.x - at.x).hypot(g.y - at.y) <= reach;
            if let Some(grip) = crate::draw::grips(e).iter().position(near) {
                return Some((i, Some(grip)));
            }
        }
        let hit = |e: &Element| own(&e.kind) && annotate::on_ink(e, at, reach / 2.0);
        all.iter().rposition(hit).map(|i| (i, None))
    }

    /// Lets go of a held drawing: where it is now, or back where it was. One still being made
    /// is only thrown away.
    fn put_down(&mut self, keep: bool) -> bool {
        let Some(h) = self.haul.take() else {
            let dropped = !keep && self.pen.live.take().is_some();
            self.repaint_all |= dropped;
            return dropped;
        };
        let now = self.pen.live.take();
        if let Some(el) = now.filter(|_| keep && h.moved) {
            self.confirm = None;
            self.pen.style.learn(&el);
            self.pen.history.change(|d| d.elements[h.index] = el);
        }
        self.repaint_all = true;
        self.bake();
        true
    }

    fn haul_to(&mut self, p: Point, shift: bool) {
        let (Some(h), Some(el)) = (&mut self.haul, &mut self.pen.live) else {
            return;
        };
        let (dx, dy) = ((p.x - h.from.x) as f32, (p.y - h.from.y) as f32);
        // A click is not a move.
        h.moved |= dx.hypot(dy) >= 3.0;
        if !h.moved {
            return;
        }
        el.kind = h.was.kind.clone();
        match h.grip {
            Some(i) => {
                let g = crate::draw::grips(&h.was)[i];
                let to = Pt {
                    x: g.x + dx,
                    y: g.y + dy,
                };
                if let Kind::Text(at, ..) = &h.was.kind {
                    // The letters grow with the corner.
                    let k = ((to.x - at.x) / (g.x - at.x)).max((to.y - at.y) / (g.y - at.y));
                    let px = annotate::text_px(h.was.size) * k;
                    let size = ((px - 14.0) / 2.0).round() / 2.0;
                    el.size = size.clamp(SIZE_RANGE.0, SIZE_RANGE.1);
                    return;
                }
                annotate::drag_handle(&mut el.kind, i, to, shift);
            }
            None => annotate::translate(&mut el.kind, dx, dy),
        }
    }

    fn set_mode(&mut self, lasso: bool) {
        self.unmark();
        self.pen.tool = None;
        self.pen.lasso_mode = lasso;
        self.repaint_all = true;
        if lasso || !self.lasso.is_empty() {
            self.lasso.clear();
            self.sel = Selection::new(self.shot.width as i32, self.shot.height as i32);
        }
    }

    fn close_lasso(&mut self) {
        let pts = std::mem::take(&mut self.stroke);
        let min = |f: fn(&Pt) -> f32| pts.iter().map(f).fold(f32::MAX, f32::min);
        let max = |f: fn(&Pt) -> f32| pts.iter().map(f).fold(f32::MIN, f32::max);
        let (x0, y0) = (min(|p| p.x) as i32, min(|p| p.y) as i32);
        let (x1, y1) = (max(|p| p.x) as i32 + 1, max(|p| p.y) as i32 + 1);
        if x1 - x0 < MIN_SELECTION_PX || y1 - y0 < MIN_SELECTION_PX {
            return;
        }
        self.lasso = pts;
        self.sel = Selection::new(self.shot.width as i32, self.shot.height as i32);
        self.sel.set_rect(Rect {
            left: x0,
            top: y0,
            width: x1 - x0,
            height: y1 - y0,
        });
    }

    fn pen_down(&mut self, tool: Tool, p: Point) {
        self.commit_text();
        let at = pen_point(p);
        let pen = &self.pen;
        let kind = match tool {
            Tool::Arrow => pen.style.new_arrow(at),
            Tool::Line => Kind::Line(at, at),
            Tool::Rect => Kind::Rect(at, at),
            Tool::Ellipse => Kind::Ellipse(at, at),
            Tool::Pen => Kind::Pen(vec![at]),
            Tool::Marker => Kind::Marker(vec![at]),
            Tool::Blur => Kind::Blur(vec![at], pen.blur),
            Tool::Redact => Kind::Redact(at, at),
            Tool::Step => Kind::Step(at, self.number(), pen.style.step, pen.style.count, None),
            Tool::Text => {
                self.pen.typing = Some((at, String::new()));
                return;
            }
        };
        self.pen.live = Some(self.new_mark(kind));
    }

    /// What the panels look like now, for the next overlay.
    pub fn prefs(&self) -> Prefs {
        Prefs {
            blur: self.pen.blur,
            style: self.pen.style,
            color_format: self.pen.color_format,
            rail_at: self.rail_kept,
            translate: self.translate,
            target: self.target,
        }
    }

    /// Number of the newest request; it also moves on when the selection is dropped, and a
    /// reply to an older one is not needed.
    pub fn lookup_seq(&self) -> u64 {
        self.lookup_seq
    }

    /// A new finished selection (or mode) to read; `None` while nothing changed.
    pub fn take_lookup(&mut self) -> Option<Lookup> {
        let ready = self.sel.confirmed() && !self.sel.is_dragging();
        let rect = self.sel.rect().filter(|_| ready);
        // A lasso leaves out words that the box around it holds.
        let translate = self.translate && self.lasso.is_empty();
        // Arrows and labels do not change what is read; what hides does.
        let drawn = self.pen.history.doc.elements.iter();
        let covers = || {
            drawn
                .filter(|e| annotate::hides(&e.kind))
                .cloned()
                .collect()
        };
        let key = rect.map(|r| (r, translate, covers()));
        if key == self.looked {
            return None;
        }
        self.looked = key;
        self.lookup_seq += 1;
        self.live = None;
        (self.from, self.to) = (None, None);
        self.menu = None;
        self.copied = false;
        self.said.clear();
        self.qr = false;
        self.set_patches(Vec::new());
        let r = clip(
            rect?,
            Rect {
                left: 0,
                top: 0,
                width: self.shot.width as i32,
                height: self.shot.height as i32,
            },
        );
        if r.width < 8 || r.height < 8 {
            return None;
        }
        self.live = translate.then_some(State::Reading);
        self.repaint_all = true;
        let row = self.shot.width as usize * 4;
        let mut bgra = Vec::with_capacity(r.width as usize * r.height as usize * 4);
        for y in r.top..r.bottom() {
            let at = y as usize * row + r.left as usize * 4;
            bgra.extend_from_slice(&self.shot.bgra[at..at + r.width as usize * 4]);
        }
        Some(Lookup {
            seq: self.lookup_seq,
            width: r.width as u32,
            height: r.height as u32,
            bgra,
            translate,
            target: self.target,
            force: self.force.is_some() && self.force == rect,
            act: std::mem::take(&mut self.act),
        })
    }

    /// What the reader reported for request `seq`.
    pub fn set_lookup(&mut self, seq: u64, found: Vec<Found>) -> bool {
        if seq != self.lookup_seq {
            return false;
        }
        let Some((r, translate, _)) = self.looked else {
            return false;
        };
        let mut fresh = Vec::new();
        for one in found {
            if let Found::Qr(qr) = one {
                self.qr = qr;
                continue;
            }
            if !translate {
                continue;
            }
            self.live = Some(match one {
                Found::Qr(_) => continue,
                Found::Began { from, to, blocks } => {
                    (self.from, self.to) = (Some(from), Some(to));
                    State::Going { done: 0, blocks }
                }
                Found::Block {
                    mut patch,
                    text,
                    same,
                    ..
                } => {
                    let (dx, dy) = (r.left.max(0) as f32, r.top.max(0) as f32);
                    annotate::translate(&mut patch.kind, dx, dy);
                    let drawn = &self.pen.history.doc.elements;
                    if !same && !annotate::under_cover(&patch, drawn) {
                        fresh.push(patch.clone());
                    }
                    self.said.push((patch, text));
                    self.copied = false;
                    match self.live.take() {
                        Some(State::Going { done, blocks }) => State::Going {
                            done: done + 1,
                            blocks,
                        },
                        _ => continue,
                    }
                }
                Found::Own { to } => State::Own(to),
                Found::Nothing => State::Nothing,
                Found::Missing { what, mb } => State::Missing { what, mb },
                Found::Fetching { ratio, text } => State::Fetching { ratio, text },
                Found::Failed { text, fetch } => State::Failed { text, fetch },
            });
        }
        if !fresh.is_empty() {
            self.patches.append(&mut fresh);
            self.bake();
        }
        self.repaint_all = true;
        true
    }

    /// Shows the original while `on`; `true`: the screen changed.
    pub fn peek(&mut self, on: bool) -> bool {
        if self.peek == on || (on && self.patches.is_empty()) {
            return false;
        }
        self.peek = on;
        self.bake();
        self.repaint_all = true;
        true
    }

    /// The translation as text, without what the drawings hide.
    fn copy_said(&mut self) {
        let drawn = &self.pen.history.doc.elements;
        let lines: Vec<&str> = self
            .said
            .iter()
            .filter(|(at, _)| !annotate::under_cover(at, drawn.iter().chain(&self.pen.live)))
            .map(|(_, text)| text.as_str())
            .collect();
        if let Some(copy) = self.opts.copy_text.filter(|_| !lines.is_empty()) {
            self.copied = copy(&lines.join("\n"));
        }
    }

    /// Reads the selection once more.
    fn look_again(&mut self, act: Act) {
        self.act = act;
        self.looked = None;
    }

    fn live_control(&mut self, c: Control) {
        self.repaint_all = true;
        let menu = self.menu.take();
        match c {
            Control::Lang if menu.is_none() => {
                let from = self.from.map_or("", |l| l.code);
                self.menu = self.opts.langs.map(|langs| langs(from));
            }
            Control::SetLang(i) => {
                if let Some(row) = menu.and_then(|m| m.get(i).copied()) {
                    self.target = row.lang.code;
                    self.look_again(Act::Read);
                }
            }
            Control::Original => {
                self.peek(true);
            }
            Control::CopyText => self.copy_said(),
            Control::Fetch => self.look_again(Act::Fetch),
            Control::StopFetch => {
                if let Some(stop) = self.opts.stop_fetch {
                    stop();
                }
            }
            Control::Retry => {
                let fetch = matches!(self.live, Some(State::Failed { fetch: true, .. }));
                self.look_again(if fetch { Act::Fetch } else { Act::Read });
            }
            Control::Force => {
                self.force = self.sel.rect();
                self.look_again(Act::Read);
            }
            Control::LiveOff => self.live_off(),
            _ => {}
        }
    }

    fn live_off(&mut self) {
        self.translate = false;
        self.live = None;
        self.menu = None;
        self.said.clear();
        self.set_patches(Vec::new());
    }

    fn set_patches(&mut self, patches: Vec<Element>) {
        if self.patches.is_empty() && patches.is_empty() {
            return;
        }
        self.patches = patches;
        self.bake();
        self.repaint_all = true;
    }

    fn control(&mut self, c: Control) -> Step {
        let c = match c {
            Control::Action(Button::Blur) => Control::Tool(Tool::Blur),
            Control::Action(Button::Color) => Control::Picker,
            c => c,
        };
        match c {
            Control::Action(b) => {
                return match b {
                    Button::Copy => Step::Done(Outcome::Copy),
                    Button::Save => Step::Done(Outcome::Save),
                    Button::Edit => Step::Done(Outcome::Edit),
                    Button::Text => Step::Done(Outcome::Text),
                    Button::Translate => Step::Done(Outcome::Translate),
                    Button::Place => {
                        if self.translate {
                            self.live_off();
                        } else {
                            self.translate = true;
                        }
                        Step::Stay
                    }
                    Button::Pin => Step::Done(Outcome::Pin),
                    Button::Record => Step::Done(Outcome::Record),
                    Button::Scroll => Step::Done(Outcome::Scroll),
                    Button::Qr => Step::Done(Outcome::Qr),
                    Button::Draw => {
                        self.rail_open = true;
                        Step::Stay
                    }
                    Button::Blur | Button::Color => Step::Stay,
                    Button::Cancel => Step::Cancel,
                };
            }
            Control::Follow => return Step::Done(Outcome::Follow),
            _ if c.is_live() => self.live_control(c),
            Control::Select | Control::Lasso => self.set_mode(c == Control::Lasso),
            Control::Tool(t) => {
                self.rail_open = true;
                self.unmark();
                self.pen.picker = false;
                self.pen.tool = (self.pen.tool != Some(t)).then_some(t);
            }
            Control::Color(_)
            | Control::Size(_)
            | Control::Head(_)
            | Control::Tail(_)
            | Control::Dash(_)
            | Control::Route(_)
            | Control::StepStyle(_)
            | Control::Count(_)
            | Control::Number(_)
            | Control::TextStyle(_)
            | Control::Bold
            | Control::Italic
            | Control::Align(_)
            | Control::FontAt(_) => self.style_control(c),
            Control::Own => {
                let color = self.look_mut().map(|l| l.color);
                self.pen.own = match self.pen.own {
                    None => color.map(crate::hue_shade),
                    Some(_) => None,
                };
            }
            Control::Fonts => {
                self.pen.fonts = match self.pen.fonts {
                    None => {
                        let all = snapling_core::fonts::families();
                        let now = all.iter().position(|f| *f == self.pen.style.font);
                        let last = (all.len() + 1).saturating_sub(crate::FONT_ROWS);
                        Some(now.map_or(0, |i| i.saturating_sub(2)).min(last))
                    }
                    Some(_) => None,
                };
            }
            Control::Gauss(_) | Control::Strength(_) => {
                match c {
                    Control::Gauss(g) => self.pen.blur.gauss = g,
                    Control::Strength(i) => self.pen.blur.strength = i,
                    _ => {}
                }
                self.tweak = Tweak::default();
                let blur = self.pen.blur;
                if let Some(i) = self.mark
                    && let Some(mut el) = self.pen.history.doc.elements.get(i).cloned()
                    && let Kind::Blur(_, b) | Kind::BlurArea(.., b) = &mut el.kind
                {
                    *b = blur;
                    self.replace(i, el);
                    self.repaint_all = true;
                }
            }
            Control::Picker => {
                self.commit_text();
                self.unmark();
                self.pen.tool = None;
                self.pen.picker = !self.pen.picker;
            }
            Control::ColorFormat(i) => self.pen.color_format = ColorFormat::ALL[i],
            Control::Undo | Control::Redo => {
                self.repaint_all = true;
                // With the text box open this only closes it.
                if self.drop_text() {
                    return Step::Stay;
                }
                self.unmark();
                let changed = if c == Control::Undo {
                    self.pen.history.undo()
                } else {
                    self.pen.history.redo()
                };
                if changed {
                    self.bake();
                }
            }
            _ => {}
        }
        Step::Stay
    }

    /// A choice in the options: for the picked drawing at once, and for the next ones.
    fn style_control(&mut self, c: Control) {
        self.repaint_all = true;
        self.tweak = Tweak::default();
        let style = &mut self.pen.style;
        match c {
            Control::Head(i) => style.arrow.head = Head::ENDS[i],
            Control::Tail(i) => style.arrow.tail = Head::STARTS[i],
            Control::Dash(i) => style.arrow.dash = Dash::EVERY[i],
            Control::Route(i) => match Route::EVERY.get(i) {
                Some(route) => {
                    style.free = false;
                    style.arrow.route = *route;
                    // Bent flat by hand, an arc could not be told from a straight line.
                    if *route == Route::Arc && style.arrow.bend.abs() < 30 {
                        style.arrow.bend = ArrowStyle::NEW.bend;
                    }
                }
                None => style.free = true,
            },
            Control::StepStyle(i) => style.step = StepStyle::EVERY[i],
            Control::Count(i) => style.count = Count::EVERY[i],
            Control::TextStyle(i) => style.text.style = TextStyle::EVERY[i],
            Control::Bold => style.text.bold ^= true,
            Control::Italic => style.text.italic ^= true,
            Control::Align(i) => style.text.align = Align::EVERY[i],
            Control::FontAt(i) => {
                if let Some(font) = crate::font_at(i) {
                    style.font = font;
                }
            }
            Control::Color(i) => {
                if let Some(look) = self.look_mut() {
                    look.color = COLORS[i];
                }
            }
            Control::Size(i) => {
                if let Some(look) = self.look_mut() {
                    look.size = SIZES[i];
                }
            }
            Control::Number(more) => {
                let now = self.number();
                let to = if more {
                    now.saturating_add(1)
                } else {
                    now.saturating_sub(1).max(1)
                };
                let picked = self.mark.filter(|_| self.panel() == Some(Tool::Step));
                let Some(i) = picked else {
                    self.pen.next = Some(to);
                    return;
                };
                let mut el = self.pen.history.doc.elements[i].clone();
                if let Kind::Step(_, n, ..) = &mut el.kind {
                    *n = to;
                    self.replace(i, el);
                }
                return;
            }
            _ => {}
        }
        self.restyle();
    }

    /// Something drawn would be lost by closing.
    pub fn has_marks(&self) -> bool {
        !self.pen.history.doc.elements.is_empty()
            || self.pen.live.is_some()
            || self.pen.typing.as_ref().is_some_and(|t| !t.1.is_empty())
    }

    /// How long the warning stays; the window repaints when it runs out.
    pub fn warning_left(&self) -> Option<Duration> {
        CONFIRM
            .checked_sub(self.confirm?.elapsed())
            .filter(|left| !left.is_zero())
    }

    /// `true`: the screen changed.
    pub fn set_away(&mut self, away: bool) -> bool {
        let changed = self.away != away;
        self.away = away;
        self.repaint_all |= changed;
        changed
    }

    pub fn away(&self) -> bool {
        self.away
    }

    /// Steps that lose the drawings ask twice.
    fn guard(&mut self, step: Step) -> Step {
        let loses = matches!(
            step,
            Step::Cancel
                | Step::Done(
                    Outcome::Color
                        | Outcome::ColorAs(_)
                        | Outcome::Record
                        | Outcome::Scroll
                        | Outcome::Follow
                        | Outcome::Text
                        | Outcome::Translate
                        | Outcome::Qr
                )
        );
        if !loses || !self.has_marks() || self.warning_left().is_some() {
            return step;
        }
        self.confirm = Some(Instant::now());
        self.repaint_all = true;
        Step::Stay
    }

    /// The window was asked to close.
    pub fn close(&mut self) -> Step {
        self.guard(Step::Cancel)
    }

    /// The corner or side a press at `p` pulls. Inside the selection a tool draws over the sides.
    fn grab(&self, p: Point) -> Option<Hit> {
        if !self.lasso.is_empty() {
            return None;
        }
        let hit = self.sel.hit(p, self.handle_size(p));
        let outside = || !self.sel.rect().is_some_and(|r| r.contains(p));
        match hit {
            Hit::Corner(_) => Some(hit),
            Hit::Side(_) if self.pen.tool.is_none() || outside() => Some(hit),
            _ => None,
        }
    }

    pub fn press(&mut self, p: Point, mods: Mods) -> Step {
        self.mouse = p;
        self.update_hover(p);
        self.ui_press = true;
        if let Some(c) = crate::button_at(&self.layout, p) {
            if let Control::Slide(which) = c {
                self.slide = Some(which);
                self.tweak = Tweak::default();
                self.pen.own = self.own();
                if self.mark.is_some() {
                    self.bake();
                }
                self.slide_to(which, p);
                return Step::Stay;
            }
            let step = self.control(c);
            return self.guard(step);
        }
        // A click beside the open menu only closes it.
        if self.menu.take().is_some() {
            self.repaint_all = true;
            return Step::Stay;
        }
        if let Some(g) = self.layout.grip.filter(|g| g.contains(p)) {
            self.rail_grab = Some(Point {
                x: p.x - g.left,
                y: p.y - g.top,
            });
            return Step::Stay;
        }
        let hs = self.handle_size(p);
        let grab = self.grab(p);
        let corner = matches!(grab, Some(Hit::Corner(_)));
        // A gap or the margin of a panel: nothing under it is meant.
        if !corner && self.on_panel(p) {
            return Step::Stay;
        }
        self.ui_press = false;
        if self.pen.picker && self.pen.tool.is_none() {
            if self.sel.confirmed() {
                return self.guard(Step::Done(Outcome::Color));
            }
            // A drag still selects: the color is taken when the button goes up in place.
            self.armed = true;
            self.sel.press(p, mods.shift, hs);
            return Step::Stay;
        }
        if grab.is_none() {
            let closed = self.commit_text();
            if let Some((i, grip)) = self.mark_at(p, mods) {
                self.unmark();
                self.mark = Some(i);
                self.tweak = Tweak::default();
                let was = self.pen.history.doc.elements[i].clone();
                self.pen.style.learn(&was);
                if let Kind::Blur(_, b) | Kind::BlurArea(.., b) = &was.kind {
                    self.pen.blur = *b;
                }
                self.pen.live = Some(was.clone());
                self.haul = Some(Haul {
                    index: i,
                    grip,
                    from: p,
                    was,
                    moved: false,
                });
                self.repaint_all = true;
                self.bake();
                return Step::Stay;
            }
            self.unmark();
            if closed && self.pen.tool.is_none() {
                return Step::Stay;
            }
        }
        if let Some(tool) = self.pen.tool.filter(|_| grab.is_none()) {
            self.pen_down(tool, p);
        } else if self.pen.lasso_mode && self.pen.tool.is_none() {
            self.stroke = vec![pen_point(p)];
        } else {
            self.armed = true;
            self.sel.press(p, mods.shift, hs);
        }
        Step::Stay
    }

    fn on_panel(&self, p: Point) -> bool {
        let lay = &self.layout;
        let live = lay.live.as_ref();
        let (panel, menu) = (live.map(|l| l.rect), live.and_then(|l| l.menu));
        let note = lay.warn.map(|w| w.0);
        [lay.toolbar, lay.strip, lay.options, panel, menu, note]
            .iter()
            .flatten()
            .any(|r| r.contains(p))
    }

    /// Returns whether anything on screen changed.
    pub fn moved(&mut self, p: Point, mods: Mods) -> bool {
        self.mouse = p;
        let at = pen_point(p);
        if let Some(g) = self.rail_grab {
            self.rail = self.monitor_at(p).0;
            self.rail_at = Some(Point {
                x: p.x - g.x,
                y: p.y - g.y,
            });
            return true;
        }
        if let Some(which) = self.slide {
            self.slide_to(which, p);
            return true;
        }
        if self.haul.is_some() {
            self.haul_to(p, mods.shift);
            return true;
        }
        if let Some(el) = &mut self.pen.live {
            annotate::drag_to(&mut el.kind, at, mods.shift, 1.5);
            return true;
        }
        if let Some(last) = self.stroke.last() {
            if (last.x - at.x).hypot(last.y - at.y) >= 2.0 {
                self.stroke.push(at);
            }
            return true;
        }
        if self.sel.is_dragging() {
            self.sel.drag(p, mods.shift);
            self.stretch_sound();
            return true;
        }
        let hovered = self.update_hover(p);
        let button = crate::button_at(&self.layout, p);
        let changed = button != self.hover_btn;
        self.hover_btn = button;
        hovered || changed || self.loupe_on()
    }

    fn stretch_sound(&mut self) {
        let (Some(play), Some(r)) = (self.on_stretch, self.sel.rect()) else {
            return;
        };
        let size = r.width + r.height;
        let now = Instant::now();
        let quiet = self
            .stretch
            .1
            .is_none_or(|at| now.duration_since(at) >= STRETCH_GAP);
        if quiet && (size - self.stretch.0).abs() >= STRETCH_STEP {
            self.stretch = (size, Some(now));
            play((size / STRETCH_PER_LEVEL) as usize);
        }
    }

    pub fn release(&mut self) -> Step {
        self.stretch = (0, None);
        self.peek(false);
        if self.end_slide() {
            return Step::Stay;
        }
        if self.rail_grab.take().is_some() {
            self.rail_kept = self.rail_at.map(|p| Point {
                x: p.x + self.shot.x,
                y: p.y + self.shot.y,
            });
            return Step::Stay;
        }
        if let Some(h) = &self.haul {
            // A click with the text tool opens the text again.
            let again = !h.moved && self.pen.tool == Some(Tool::Text);
            let i = h.index;
            self.put_down(true);
            if again {
                self.edit_text(i);
            }
            return Step::Stay;
        }
        let selected = if let Some(el) = self.pen.live.take() {
            self.commit(el);
            false
        } else if !self.stroke.is_empty() {
            self.close_lasso();
            self.sel.confirmed()
        } else if std::mem::take(&mut self.armed) {
            let pulled = self.sel.confirmed();
            self.sel.release();
            if self.pen.picker {
                if !self.sel.confirmed() {
                    return self.guard(Step::Done(Outcome::Color));
                }
                self.pen.picker = false;
            }
            // A click without a drag picks the highlighted window, element or screen.
            let m = self.mouse;
            if pulled {
                // A side pulled to nothing took the selection away.
                self.update_hover(m);
            } else if !self.sel.confirmed()
                && let Some(r) = self.chain.current().filter(|r| r.contains(m))
            {
                self.sel.set_rect(r);
            }
            self.sel.confirmed()
        } else {
            false
        };
        let instant = self.opts.instant.then_some(Outcome::Copy);
        match self.opts.auto.or(instant).filter(|_| selected) {
            Some(out) => self.guard(Step::Done(out)),
            None => Step::Stay,
        }
    }

    /// Right button: takes the selection back; with none left, closes.
    pub fn cancel_click(&mut self) -> Step {
        if self.put_down(false) {
            return Step::Stay;
        }
        if self.sel.rect().is_none() && self.lasso.is_empty() && self.stroke.is_empty() {
            return self.guard(Step::Cancel);
        }
        self.sel = Selection::new(self.shot.width as i32, self.shot.height as i32);
        self.lasso.clear();
        self.stroke.clear();
        self.armed = false;
        self.rail_open = false;
        self.live = None;
        self.menu = None;
        self.update_hover(self.mouse);
        Step::Stay
    }

    pub fn double_click(&mut self, p: Point, mods: Mods) -> Step {
        // A quick second click on a button or with a tool is one more press.
        if self.pen.tool.is_some()
            || self.pen.picker
            || self.menu.is_some()
            || crate::button_at(&self.layout, p).is_some()
            || self.on_panel(p)
        {
            return self.press(p, mods);
        }
        let mark = self.mark_at(p, mods);
        // A drawing under the click: only a text has something to open.
        if let Some((i, _)) = mark
            && self.edit_text(i)
        {
            return Step::Stay;
        }
        // The first click was for a panel that has moved or closed since.
        if self.ui_press {
            return Step::Stay;
        }
        if mark.is_none() && self.sel.hit(p, 0) == Hit::Inside {
            Step::Done(Outcome::Copy)
        } else {
            self.press(p, mods)
        }
    }

    /// The window's scale, once it exists, when the options left it at 0.
    pub fn set_scale(&mut self, scale: f32) {
        if self.opts.scale == 0.0 {
            self.opts.scale = scale;
        }
    }

    pub fn mouse(&self) -> Point {
        self.mouse
    }

    pub fn set_pan(&mut self, on: bool) {
        self.sel.set_pan(on);
    }

    /// Shift pressed or let go during a drag.
    pub fn shift(&mut self, down: bool) {
        let m = self.mouse;
        self.sel.drag(m, down);
    }

    fn typing_key(&mut self, key: Key, mods: Mods) {
        match key {
            Key::Enter if mods.shift => {
                if let Some((_, t)) = &mut self.pen.typing {
                    t.push('\n');
                }
            }
            Key::Enter => {
                self.commit_text();
            }
            Key::Escape => {
                self.drop_text();
            }
            Key::Backspace => {
                if let Some((_, t)) = &mut self.pen.typing {
                    t.pop();
                }
            }
            Key::Char(c) => {
                if let Some((_, t)) = &mut self.pen.typing {
                    t.push(c);
                }
            }
            _ => {}
        }
    }

    /// Text from the clipboard into the open text box.
    pub fn paste(&mut self, text: &str) {
        if let Some((_, typed)) = &mut self.pen.typing {
            typed.extend(text.chars().filter(|&c| c == '\n' || !c.is_control()));
        }
    }

    /// Copy and Save take what is on the screen at once: a drag still held ends here, and a
    /// translation still being made is not waited for.
    pub fn key(&mut self, key: Key, mods: Mods) -> Step {
        let copy = mods.ctrl && matches!(key, Key::Char('c' | 'C'));
        self.end_slide();
        if self.put_down(key != Key::Escape) && key == Key::Escape {
            return Step::Stay;
        }
        let take = copy || key == Key::Enter || mods.ctrl && matches!(key, Key::Char('s' | 'S'));
        if take && self.pen.typing.is_none() {
            if self.armed || self.pen.live.is_some() || !self.stroke.is_empty() {
                let step = self.release();
                if step != Step::Stay {
                    return step;
                }
            }
            // Ctrl+C is for the picture, the color has C alone: what a click would pick.
            let bare = self.sel.rect().is_none() && self.pen.history.doc.elements.is_empty();
            if copy && !mods.shift && !self.pen.picker && bare {
                // With a tool or the lasso the target does not follow the cursor.
                self.retarget(self.mouse);
                if let Some(r) = self.chain.current() {
                    self.sel.set_rect(r);
                }
            }
        }
        let step = self.key_step(key, mods);
        self.guard(step)
    }

    /// Copy or Save with drawings and nothing selected: the monitor of the newest drawing.
    fn take_monitor(&mut self, out: Outcome) -> Step {
        let newest = self.pen.history.doc.elements.last();
        let at = newest.map_or(self.mouse, |e| {
            let (a, b) = annotate::bounds(e);
            Point {
                x: ((a.x + b.x) / 2.0) as i32,
                y: ((a.y + b.y) / 2.0) as i32,
            }
        });
        let monitor = self.monitor_at(at).0;
        self.sel.set_rect(monitor);
        Step::Done(out)
    }

    fn key_step(&mut self, key: Key, mods: Mods) -> Step {
        if self.pen.typing.is_some() {
            self.typing_key(key, mods);
            return Step::Stay;
        }
        let confirmed = self.sel.confirmed();
        let step = if mods.shift { 10 } else { 1 };
        let drawn = self.sel.rect().is_none() && !self.pen.history.doc.elements.is_empty();
        match key {
            Key::Escape if self.menu.take().is_some() => {
                self.repaint_all = true;
                Step::Stay
            }
            Key::Char('c' | 'C')
                if confirmed && mods.shift && !mods.ctrl && !self.said.is_empty() =>
            {
                self.live_control(Control::CopyText);
                Step::Stay
            }
            Key::Escape if self.pen.fonts.take().is_some() => {
                self.repaint_all = true;
                Step::Stay
            }
            Key::Escape if self.mark.is_some() => {
                self.unmark();
                Step::Stay
            }
            Key::Delete | Key::Backspace => {
                if let Some(i) = self.mark {
                    self.unmark();
                    self.pen.history.change(|d| {
                        d.elements.remove(i);
                    });
                    self.bake();
                }
                Step::Stay
            }
            Key::Left | Key::Right | Key::Up | Key::Down if self.mark.is_some() => {
                let step = step as f32;
                let (dx, dy) = match key {
                    Key::Left => (-step, 0.0),
                    Key::Right => (step, 0.0),
                    Key::Up => (0.0, -step),
                    _ => (0.0, step),
                };
                let i = self.mark.unwrap_or_default();
                if let Some(mut el) = self.pen.history.doc.elements.get(i).cloned() {
                    annotate::translate(&mut el.kind, dx, dy);
                    self.tweak_again();
                    self.replace(i, el);
                    self.repaint_all = true;
                }
                Step::Stay
            }
            Key::Escape if self.pen.tool.take().is_some() => Step::Stay,
            Key::Escape => Step::Cancel,
            Key::Enter if confirmed => Step::Done(Outcome::Copy),
            Key::Enter if drawn => self.take_monitor(Outcome::Copy),
            Key::Char('c' | 'C') if drawn && mods.ctrl => self.take_monitor(Outcome::Copy),
            Key::Char('s' | 'S') if drawn => self.take_monitor(Outcome::Save),
            Key::Left | Key::Right | Key::Up | Key::Down if confirmed && self.lasso.is_empty() => {
                let (dx, dy) = match key {
                    Key::Left => (-step, 0),
                    Key::Right => (step, 0),
                    Key::Up => (0, -step),
                    _ => (0, step),
                };
                self.sel.nudge(dx, dy);
                Step::Stay
            }
            Key::Left | Key::Right | Key::Up | Key::Down
                if !confirmed && !self.sel.is_dragging() =>
            {
                let (dx, dy) = match key {
                    Key::Left => (-step, 0),
                    Key::Right => (step, 0),
                    Key::Up => (0, -step),
                    _ => (0, step),
                };
                let b = self.bounds();
                let p = Point {
                    x: (self.mouse.x + dx).clamp(0, b.width - 1),
                    y: (self.mouse.y + dy).clamp(0, b.height - 1),
                };
                self.moved(p, mods);
                Step::Stay
            }
            Key::Char('c' | 'C') if !confirmed && (self.opts.loupe || self.pen.picker) => {
                let format = if mods.shift {
                    ColorFormat::Rgb
                } else {
                    ColorFormat::Hex
                };
                Step::Done(Outcome::ColorAs(format))
            }
            Key::Char(c) if mods.ctrl => match c.to_ascii_lowercase() {
                'z' if !mods.shift => self.control(Control::Undo),
                'z' | 'y' => self.control(Control::Redo),
                'v' | 'l' | 'i' => Step::Stay,
                // Ctrl+S saves and Ctrl+C copies, as the plain letters do.
                c => self.letter(c, confirmed),
            },
            Key::Char(c) => self.letter(c.to_ascii_lowercase(), confirmed),
            _ => Step::Stay,
        }
    }

    fn letter(&mut self, c: char, confirmed: bool) -> Step {
        if c == 'h' {
            return self.control(Control::Tool(Tool::Redact));
        }
        if let Some(i) = c.to_digit(10).filter(|d| (1..=9).contains(d)) {
            return self.control(Control::Tool(TOOLS[i as usize - 1]));
        }
        let out = match c {
            'v' => return self.control(Control::Select),
            't' => return self.control(Control::Action(Button::Place)),
            'l' => return self.control(Control::Lasso),
            'i' => return Step::Done(Outcome::Color),
            'c' => Outcome::Copy,
            's' => Outcome::Save,
            'e' => Outcome::Edit,
            'o' => Outcome::Text,
            'r' => Outcome::Translate,
            'p' => Outcome::Pin,
            'g' => Outcome::Record,
            'd' => Outcome::Scroll,
            'q' => Outcome::Qr,
            'w' if self.opts.follow => Outcome::Follow,
            _ => return Step::Stay,
        };
        if confirmed {
            Step::Done(out)
        } else {
            Step::Stay
        }
    }

    /// Which pointer fits the spot.
    pub fn cursor(&self) -> Pointer {
        let p = self.mouse;
        if crate::button_at(&self.layout, p).is_some() {
            return Pointer::Hand;
        }
        if self.rail_grab.is_some() || self.layout.grip.is_some_and(|g| g.contains(p)) {
            return Pointer::Move;
        }
        let inside = self.lasso.is_empty() && self.sel.hit(p, self.handle_size(p)) == Hit::Inside;
        match (self.pen.tool, self.grab(p)) {
            (_, Some(Hit::Corner(Corner::Nw | Corner::Se))) => Pointer::ResizeNwSe,
            (_, Some(Hit::Corner(_))) => Pointer::ResizeNeSw,
            (_, Some(Hit::Side(Side::Left | Side::Right))) => Pointer::ResizeEw,
            (_, Some(Hit::Side(_))) => Pointer::ResizeNs,
            _ if self.haul.is_some() => Pointer::Move,
            _ if self.mark_at(p, Mods::default()).is_some() => Pointer::Move,
            (Some(Tool::Text), _) => Pointer::Text,
            (None, _) if inside && !self.pen.lasso_mode => Pointer::Move,
            _ => Pointer::Cross,
        }
    }

    /// The finished selection within the shot.
    fn picked(&self) -> Option<Rect> {
        let r = self.sel.rect().filter(|_| self.sel.confirmed())?;
        let r = clip(r, self.bounds());
        (r.width > 0 && r.height > 0).then_some(r)
    }

    /// Rows of `r` out of a frame as wide as the shot.
    fn cut(&self, frame: &[u8], r: Rect) -> Vec<u8> {
        let row = self.shot.width as usize * 4;
        let mut out = Vec::with_capacity(r.width as usize * r.height as usize * 4);
        for y in r.top..r.bottom() {
            let at = y as usize * row + r.left as usize * 4;
            out.extend_from_slice(&frame[at..at + r.width as usize * 4]);
        }
        out
    }

    /// For the editor, after `result`: the selection without the drawings, and them apart in its
    /// coordinates. `None`: the result is all there is, as with nothing drawn or a lasso.
    pub fn layers(&self) -> Option<(Vec<u8>, Vec<Element>)> {
        let r = self.picked().filter(|_| self.lasso.is_empty())?;
        let mut all: Vec<Element> = self
            .patches
            .iter()
            .chain(&self.pen.history.doc.elements)
            .cloned()
            .collect();
        for e in &mut all {
            annotate::translate(&mut e.kind, -r.left as f32, -r.top as f32);
        }
        // What lies wholly outside must not travel into the project, its text least of all.
        all.retain(|e| {
            let (a, b) = annotate::bounds(e);
            a.x < r.width as f32 && a.y < r.height as f32 && b.x > 0.0 && b.y > 0.0
        });
        if all.is_empty() {
            return None;
        }
        Some((self.cut(&self.shot.bgra, r), all))
    }

    /// The picture an outcome works on.
    pub fn result(&mut self, out: Outcome) -> Option<Shot> {
        self.put_down(true);
        self.end_slide();
        if let Some(el) = self.pen.live.take() {
            self.commit(el);
        }
        self.commit_text();
        let (w, h) = (self.shot.width as i32, self.shot.height as i32);
        if matches!(out, Outcome::Color | Outcome::ColorAs(_)) {
            let (x, y) = (self.mouse.x, self.mouse.y);
            if x < 0 || y < 0 || x >= w || y >= h {
                return None;
            }
            let at = (y as usize * w as usize + x as usize) * 4;
            return Some(Shot {
                x: x + self.shot.x,
                y: y + self.shot.y,
                width: 1,
                height: 1,
                bgra: self.annot[at..at + 4].to_vec(),
            });
        }
        let r = self.picked()?;
        let (x0, y0) = (r.left, r.top);
        let (cw, ch) = (r.width as u32, r.height as u32);
        let bare = matches!(out, Outcome::Text | Outcome::Translate) && !self.patches.is_empty();
        if bare {
            self.bake_with(false);
        }
        let mut bgra = self.cut(&self.annot, r);
        if bare {
            self.bake();
        }
        if !self.lasso.is_empty() {
            let (dx, dy) = (x0 as f32, y0 as f32);
            let pts: Vec<Pt> = self
                .lasso
                .iter()
                .map(|p| Pt {
                    x: p.x - dx,
                    y: p.y - dy,
                })
                .collect();
            annotate::cut_polygon(&mut bgra, cw, ch, &pts);
        }
        Some(Shot {
            x: x0 + self.shot.x,
            y: y0 + self.shot.y,
            width: cw,
            height: ch,
            bgra,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pointer {
    Cross,
    Hand,
    Move,
    Text,
    ResizeNwSe,
    ResizeNeSw,
    ResizeEw,
    ResizeNs,
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Mods = Mods {
        shift: false,
        ctrl: false,
    };

    fn session(opts: Options) -> Session {
        let shot = Shot {
            x: 100,
            y: 50,
            width: 400,
            height: 300,
            bgra: [10, 20, 30, 255].repeat(400 * 300),
        };
        Session::new(shot, Options { scale: 1.0, ..opts })
    }

    fn pt(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    fn drag(s: &mut Session, a: Point, b: Point) -> Step {
        s.moved(a, NONE);
        s.press(a, NONE);
        s.moved(b, NONE);
        s.release()
    }

    #[test]
    fn dim_keeps_black_near_black_and_alpha_opaque() {
        let src = [255u8, 255, 255, 0, 0, 0, 0, 0];
        let mut dst = [0u8; 8];
        dim_into(&mut dst, &src, DIM_SELECT);
        assert_eq!(dst[3], 255);
        assert!(dst[0] > 140 && dst[0] < 160, "{dst:?}");
        assert!(dst[4] < 10, "{dst:?}");
    }

    /// `cargo test --release -p snapling-scene bench_dim -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_dim() {
        let len = 4480 * 1527 * 4;
        let src = vec![90u8; len];
        let mut dst = vec![0u8; len];
        for _ in 0..3 {
            let t0 = std::time::Instant::now();
            dim_into(std::hint::black_box(&mut dst), &src, DIM_SELECT);
            std::hint::black_box(&dst);
            println!("dim 4480x1527: {} us", t0.elapsed().as_micros());
        }
    }

    #[test]
    fn a_finished_selection_is_read_and_its_translation_drawn_over_it() {
        let mut s = session(Options::default());
        assert!(s.take_lookup().is_none());
        drag(&mut s, pt(20, 30), pt(120, 80));
        let look = s.take_lookup().expect("finished selection is read");
        assert_eq!((look.width, look.height, look.translate), (100, 50, false));
        assert!(s.take_lookup().is_none(), "asked once");
        assert!(s.set_lookup(look.seq, vec![Found::Qr(true)]));
        assert!(s.qr);
        s.key(Key::Char('t'), NONE);
        assert!(s.prefs().translate);
        let look = s.take_lookup().expect("translation asks again");
        assert!(look.translate && !s.qr);
        let patch = Element {
            clear: 0,
            kind: Kind::Patch(
                Pt { x: 2.0, y: 3.0 },
                Pt { x: 40.0, y: 20.0 },
                "Привет".into(),
                [0, 0, 0],
            ),
            color: [255, 255, 255],
            size: 5.0,
        };
        let began = Found::Began {
            from: EN,
            to: RU,
            blocks: 2,
        };
        let block = |patch| Found::Block {
            at: [0; 4],
            patch,
            text: "Привет".into(),
            same: false,
        };
        assert!(s.set_lookup(look.seq, vec![began]));
        assert!(
            !s.set_lookup(look.seq + 1, vec![block(patch.clone())]),
            "stale reply"
        );
        assert!(s.set_lookup(look.seq, vec![block(patch)]));
        assert_eq!(s.live, Some(State::Going { done: 1, blocks: 2 }));
        let placed = &s.patches;
        assert!(
            matches!(placed[..], [Element { kind: Kind::Patch(Pt { x, y }, ..), .. }] if x == 22.0 && y == 33.0)
        );
        s.key(Key::Char('t'), NONE);
        assert!(s.patches.is_empty(), "off clears the lines");
    }

    const EN: Lang = Lang {
        code: "en",
        name: "Английский",
    };
    const RU: Lang = Lang {
        code: "ru",
        name: "Русский",
    };

    #[test]
    fn the_live_panel_shows_the_original_copies_text_and_asks_again() {
        use std::sync::Mutex;
        static COPIED: Mutex<String> = Mutex::new(String::new());
        let mut s = session(Options {
            translate: true,
            target: "ru",
            langs: Some(|from| {
                [EN, RU]
                    .into_iter()
                    .filter(|l| l.code != from)
                    .map(|lang| LangRow { lang, mb: 0 })
                    .collect()
            }),
            copy_text: Some(|text| {
                *COPIED.lock().unwrap() = text.into();
                true
            }),
            stop_fetch: Some(|| COPIED.lock().unwrap().push_str(" stop")),
            ..Options::default()
        });
        drag(&mut s, pt(20, 30), pt(320, 130));
        let look = s.take_lookup().expect("read");
        assert_eq!(
            (look.target, look.act, look.force),
            ("ru", Act::Read, false)
        );
        let block = |y: f32, text: &str| Found::Block {
            at: [0; 4],
            patch: Element {
                clear: 0,
                kind: Kind::Patch(
                    Pt { x: 0.0, y },
                    Pt {
                        x: 90.0,
                        y: y + 20.0,
                    },
                    text.into(),
                    [0; 3],
                ),
                color: [255; 3],
                size: 5.0,
            },
            text: text.into(),
            same: false,
        };
        let began = Found::Began {
            from: EN,
            to: RU,
            blocks: 2,
        };
        s.set_lookup(look.seq, vec![began, block(0.0, "раз"), block(40.0, "два")]);
        let mut back = vec![0; 400 * 300 * 4];
        s.render(&mut back);
        let (translated, plain) = (s.annot.clone(), s.shot.bgra.clone());
        assert_ne!(translated, plain);
        // Tab and the button: only while held.
        assert!(s.peek(true) && s.annot == plain);
        assert!(s.peek(false) && s.annot == translated);
        let at = |s: &Session, c| {
            let found = s.layout.buttons.iter().find(|b| b.1 == c);
            let r = found.expect("button").0;
            pt(r.left + 3, r.top + 3)
        };
        s.press(at(&s, Control::Original), NONE);
        assert_eq!(s.annot, plain);
        s.release();
        assert_eq!(s.annot, translated);
        // What is hidden stays out of the text.
        s.commit(Element {
            clear: 0,
            kind: Kind::Redact(Pt { x: 20.0, y: 30.0 }, Pt { x: 60.0, y: 45.0 }),
            color: [0; 3],
            size: 2.0,
        });
        let shift = Mods {
            shift: true,
            ctrl: false,
        };
        assert_eq!(s.key(Key::Char('c'), shift), Step::Stay);
        assert_eq!(*COPIED.lock().unwrap(), "два");
        // Another language reads again and is remembered.
        s.press(at(&s, Control::Lang), NONE);
        s.render(&mut back);
        assert_eq!(s.menu.as_ref().map(Vec::len), Some(1), "not into itself");
        s.press(at(&s, Control::SetLang(0)), NONE);
        assert!(s.menu.is_none() && s.take_lookup().is_some());
        // The download is asked for once, and only by the button.
        let missing = Found::Missing {
            what: "Модель".into(),
            mb: 105,
        };
        s.set_lookup(s.lookup_seq(), vec![missing]);
        s.render(&mut back);
        s.press(at(&s, Control::Fetch), NONE);
        assert_eq!(s.take_lookup().map(|l| l.act), Some(Act::Fetch));
        // Stopping it asks for nothing anew.
        s.live_control(Control::StopFetch);
        assert!(COPIED.lock().unwrap().ends_with("stop") && s.take_lookup().is_none());
        // The second click of a double one never reaches the picture.
        s.press(at(&s, Control::Lang), NONE);
        s.render(&mut back);
        let menu = s.layout.live.as_ref().and_then(|l| l.menu).expect("menu");
        let gap = pt(menu.left + 2, menu.top + 2);
        assert_eq!(
            crate::button_at(&s.layout, gap),
            None,
            "nothing under the menu"
        );
        s.press(at(&s, Control::Lang), NONE);
        s.render(&mut back);
        assert_eq!(s.double_click(pt(30, 40), NONE), Step::Stay);
        s.set_lookup(s.lookup_seq(), vec![Found::Own { to: EN }]);
        s.render(&mut back);
        s.press(at(&s, Control::Force), NONE);
        let look = s.take_lookup().expect("read");
        assert!(look.force && look.act == Act::Read);
        s.key(Key::Char('t'), NONE);
        assert!(s.live.is_none() && s.patches.is_empty());
    }

    /// `SNAP_PREVIEW=<dir> cargo test -p snapling-scene render_marks -- --ignored`
    #[test]
    #[ignore]
    fn render_marks() {
        let dir = std::path::PathBuf::from(std::env::var("SNAP_PREVIEW").expect("SNAP_PREVIEW"));
        let (w, h) = (1000u32, 720u32);
        for name in ["text", "fonts", "arrow", "step"] {
            let shot = Shot {
                x: 0,
                y: 0,
                width: w,
                height: h,
                bgra: [228, 232, 236, 255].repeat((w * h) as usize),
            };
            let mut s = Session::new(
                shot,
                Options {
                    scale: 1.0,
                    ..Options::default()
                },
            );
            let place = |k: usize| pt(380 + (k % 3) as i32 * 200, 80 + (k / 3) as i32 * 150);
            match name {
                "text" | "fonts" => {
                    s.key(Key::Char('7'), NONE);
                    for k in 0..TextStyle::EVERY.len() {
                        s.control(Control::TextStyle(k));
                        s.control(Control::Color([0, 4, 0, 4, 3, 1, 2, 5][k]));
                        if k == 5 {
                            s.control(Control::Bold);
                            s.control(Control::Italic);
                        }
                        s.press(place(k), NONE);
                        s.release();
                        s.paste("Текст сюда\nещё");
                        s.key(Key::Enter, NONE);
                    }
                    s.press(pt(390, 90), NONE);
                    s.release();
                    // The click opened it for typing; let go and pick it without the tool.
                    s.key(Key::Escape, NONE);
                    if name == "fonts" {
                        s.control(Control::Fonts);
                    } else {
                        s.control(Control::Tool(Tool::Text));
                        s.press(pt(390, 90), NONE);
                        s.release();
                        s.control(Control::Own);
                    }
                }
                "arrow" => {
                    s.key(Key::Char('1'), NONE);
                    for k in 0..12 {
                        s.control(Control::Head(k % 7));
                        s.control(Control::Tail(k % 4));
                        s.control(Control::Dash([0, 0, 0, 0, 1, 2, 0, 0, 1, 2, 0, 0][k]));
                        s.control(Control::Route([0, 0, 0, 0, 0, 0, 0, 1, 1, 2, 2, 1][k]));
                        s.control(Control::Color(k % 7));
                        let p = place(k);
                        drag(&mut s, pt(p.x - 40, p.y + 60), pt(p.x + 110, p.y));
                    }
                    s.control(Control::Tool(Tool::Arrow));
                    s.press(pt(615, 260), NONE);
                    s.release();
                }
                _ => {
                    s.key(Key::Char('8'), NONE);
                    for k in 0..12 {
                        s.control(Control::StepStyle(k));
                        s.control(Control::Count(k % 3));
                        s.control(Control::Color(k % 8));
                        let p = place(k);
                        s.press(p, NONE);
                        if k % 2 == 1 {
                            s.moved(pt(p.x + 100, p.y + 45), NONE);
                        }
                        s.release();
                    }
                }
            }
            let mut back = vec![0; (w * h * 4) as usize];
            s.render(&mut back);
            let png = snapling_core::storage::encode_png(&back, w, h).unwrap();
            std::fs::write(dir.join(format!("marks_{name}.png")), png).unwrap();
        }
    }

    /// `SNAP_PREVIEW=<dir> cargo test -p snapling-scene render_live -- --ignored`
    #[test]
    #[ignore]
    fn render_live() {
        let dir = std::path::PathBuf::from(std::env::var("SNAP_PREVIEW").expect("SNAP_PREVIEW"));
        let (w, h) = (1000u32, 620u32);
        let began = || Found::Began {
            from: EN,
            to: RU,
            blocks: 5,
        };
        let missing = || Found::Missing {
            what: "Нужна модель: Английский → Русский".into(),
            mb: 105,
        };
        let shots: [(&str, f32, Vec<Found>, Option<Control>); 7] = [
            ("reading", 1.0, vec![], None),
            ("going", 1.0, vec![began()], Some(Control::CopyText)),
            ("menu", 1.0, vec![began()], Some(Control::SetLang(3))),
            ("missing", 1.25, vec![missing()], None),
            (
                "fetching",
                1.0,
                vec![Found::Fetching {
                    ratio: Some(0.4),
                    text: "Файл 2 из 3 · 45.2 из 117.0 МБ · 3.2 МБ/с".into(),
                }],
                None,
            ),
            (
                "failed",
                1.0,
                vec![Found::Failed {
                    text: "Нет связи с сервером".into(),
                    fetch: true,
                }],
                None,
            ),
            ("own", 1.0, vec![Found::Own { to: EN }], None),
        ];
        for (name, scale, found, hover) in shots {
            let shot = Shot {
                x: 0,
                y: 0,
                width: w,
                height: h,
                bgra: [200, 205, 210, 255].repeat((w * h) as usize),
            };
            let opts = Options {
                scale,
                translate: true,
                target: "ru",
                langs: Some(|from| {
                    [
                        "Русский",
                        "Немецкий",
                        "Французский",
                        "Испанский",
                        "Китайский",
                    ]
                    .into_iter()
                    .zip(["ru", "de", "fr", "es", "zh"])
                    .filter(|l| l.1 != from)
                    .map(|(name, code)| LangRow {
                        lang: Lang { code, name },
                        mb: if code == "ru" { 0 } else { 105 },
                    })
                    .collect()
                }),
                ..Options::default()
            };
            let mut s = Session::new(shot, opts);
            drag(&mut s, pt(60, 90), pt(700, 330));
            let look = s.take_lookup().expect("read");
            s.set_lookup(look.seq, found);
            if name == "menu" {
                s.live_control(Control::Lang);
            }
            s.hover_btn = hover;
            let mut back = vec![0; (w * h * 4) as usize];
            s.render(&mut back);
            let png = snapling_core::storage::encode_png(&back, w, h).unwrap();
            std::fs::write(dir.join(format!("live_{name}.png")), png).unwrap();
        }
    }

    #[test]
    fn copy_never_waits() {
        let ctrl = Mods { ctrl: true, ..NONE };
        let copy = Step::Done(Outcome::Copy);
        let start = |translate| {
            session(Options {
                translate,
                loupe: true,
                ..Options::default()
            })
        };
        // The translation is still being made.
        let mut s = start(true);
        drag(&mut s, pt(20, 30), pt(120, 80));
        assert!(s.take_lookup().is_some());
        assert_eq!(s.key(Key::Char('c'), ctrl), copy);
        // The button of the mouse is still down: the picture, not the color under it.
        for key in [(Key::Char('c'), ctrl), (Key::Enter, NONE)] {
            let mut s = start(false);
            s.press(pt(20, 30), NONE);
            s.moved(pt(120, 80), NONE);
            assert_eq!(s.key(key.0, key.1), copy);
            let r = s.sel.rect().expect("selected");
            assert_eq!((r.left, r.top, r.width, r.height), (20, 30, 100, 50));
            assert_eq!(s.release(), Step::Stay);
        }
        // Nothing selected yet: what is lit up under the cursor.
        let mut s = start(false);
        s.moved(pt(50, 50), NONE);
        assert_eq!(s.key(Key::Char('c'), ctrl), copy);
        assert!(s.result(Outcome::Copy).is_some());
    }

    #[test]
    fn patch_letters_keep_their_color_in_bgra() {
        let patch = Element {
            clear: 0,
            kind: Kind::Patch(
                Pt { x: 0.0, y: 0.0 },
                Pt { x: 40.0, y: 20.0 },
                "Ж".into(),
                [255, 0, 0],
            ),
            color: [0, 0, 255],
            size: 5.0,
        };
        let out = crate::draw::in_bgra(&patch);
        assert_eq!(out.color, [255, 0, 0]);
        assert!(matches!(out.kind, Kind::Patch(.., [0, 0, 255])));
    }

    #[test]
    fn a_click_in_a_panel_gap_keeps_the_selection() {
        let mut s = session(Options::default());
        drag(&mut s, pt(20, 30), pt(220, 130));
        s.render(&mut vec![0; 400 * 300 * 4]);
        let bar = s.layout.toolbar.expect("toolbar");
        let kept = s.sel.rect();
        let gap = pt(bar.left + 1, bar.top + 1);
        assert_eq!(s.press(gap, NONE), Step::Stay);
        s.release();
        assert_eq!(s.sel.rect(), kept);
    }

    #[test]
    fn a_double_click_on_a_button_is_a_press_and_undo_only_closes_the_text() {
        let shot = Shot {
            x: 0,
            y: 0,
            width: 1200,
            height: 900,
            bgra: vec![0; 1200 * 900 * 4],
        };
        let opts = Options {
            scale: 1.0,
            ..Options::default()
        };
        let mut s = Session::new(shot, opts);
        drag(&mut s, pt(300, 100), pt(700, 400));
        s.key(Key::Char('h'), NONE);
        drag(&mut s, pt(340, 140), pt(400, 180));
        s.render(&mut vec![0; 1200 * 900 * 4]);
        let undo = s.layout.buttons.iter().find(|b| b.1 == Control::Undo);
        let r = undo.expect("undo button").0;
        s.pen.typing = Some((Pt { x: 50.0, y: 50.0 }, "abc".into()));
        assert_eq!(s.double_click(pt(r.left + 2, r.top + 2), NONE), Step::Stay);
        assert!(s.pen.typing.is_none() && s.pen.history.can_undo());
    }

    #[test]
    fn the_rail_waits_for_a_tool_next_to_a_finished_selection() {
        let mut s = session(Options::default());
        assert!(!s.rail_hidden());
        drag(&mut s, pt(20, 30), pt(120, 80));
        assert!(s.rail_hidden());
        assert_eq!(s.control(Control::Action(Button::Draw)), Step::Stay);
        assert!(!s.rail_hidden());
        s.cancel_click();
        drag(&mut s, pt(20, 30), pt(120, 80));
        assert!(s.rail_hidden());
        s.key(Key::Char('3'), NONE);
        assert!(!s.rail_hidden());
    }

    #[test]
    fn the_rail_moves_by_its_grip_and_keeps_the_end_of_the_drag() {
        let mut s = session(Options::default());
        let mut back = vec![0u8; 400 * 300 * 4];
        s.render(&mut back);
        let g = s.layout.grip.unwrap();
        let from = pt(g.left + 4, g.top + 4);
        s.press(from, NONE);
        assert_eq!(s.prefs().rail_at, None, "only the end of a drag is kept");
        assert!(s.moved(pt(from.x + 90, from.y + 5), NONE));
        assert_eq!(s.release(), Step::Stay);
        let kept = s.prefs().rail_at.unwrap();
        assert_eq!((kept.x, kept.y), (g.left + 190, g.top + 55), "desktop");
        assert_eq!(s.sel.rect(), None, "the drag selected nothing");
        s.render(&mut back);
        assert_eq!(s.layout.grip.unwrap().left, g.left + 90);
    }

    #[test]
    fn a_partial_frame_touches_only_its_area_and_the_scene() {
        let mut s = session(Options {
            loupe: false,
            ..Options::default()
        });
        let mut back = vec![7u8; 400 * 300 * 4];
        let dirty = Rect {
            left: 300,
            top: 10,
            width: 20,
            height: 20,
        };
        let area = s.render_area(&mut back, dirty);
        assert!(area.left <= 300 && area.right() >= 320);
        assert_ne!(back[(20 * 400 + 310) * 4], 7, "inside");
    }

    #[test]
    fn the_hover_walks_elements_and_a_click_takes_the_level_shown() {
        let win = Rect {
            left: 50,
            top: 40,
            width: 100,
            height: 80,
        };
        let inner = Rect {
            left: 60,
            top: 50,
            width: 30,
            height: 30,
        };
        let mut s = session(Options {
            targets: vec![(win, String::new())],
            ..Options::default()
        });
        s.moved(pt(70, 60), NONE);
        let ask = s.take_ask().unwrap();
        assert_eq!((ask.window, ask.entered), (0, true));
        assert!(s.add_levels(0, vec![win, inner]));
        assert_eq!(s.chain.current(), Some(inner));
        s.press(pt(70, 60), NONE);
        s.release();
        assert_eq!(s.sel.rect(), Some(inner));
    }

    #[test]
    fn each_monitor_has_its_own_scale() {
        let a = Rect {
            left: 0,
            top: 0,
            width: 200,
            height: 300,
        };
        let b = Rect { left: 200, ..a };
        let s = session(Options {
            monitors: vec![(a, 1.0), (b, 2.0)],
            ..Options::default()
        });
        assert_eq!(s.handle_size(pt(10, 10)), 8);
        assert_eq!(s.handle_size(pt(300, 10)), 16);
        assert_eq!(s.monitor_at(pt(900, 10)).0, b, "the nearest one");
    }

    #[test]
    fn a_drag_selects_and_enter_copies_that_area() {
        let mut s = session(Options::default());
        assert_eq!(drag(&mut s, pt(20, 30), pt(120, 80)), Step::Stay);
        assert_eq!(s.key(Key::Enter, NONE), Step::Done(Outcome::Copy));
        let got = s.result(Outcome::Copy).unwrap();
        assert_eq!((got.width, got.height), (100, 50));
        assert_eq!((got.x, got.y), (120, 80), "desktop coordinates");
        assert_eq!(got.bgra.len(), 100 * 50 * 4);
    }

    #[test]
    fn a_click_takes_the_window_under_it_or_the_screen() {
        let win = Rect {
            left: 50,
            top: 40,
            width: 100,
            height: 80,
        };
        let opts = Options {
            targets: vec![(win, "Firefox".into())],
            ..Options::default()
        };
        let mut s = session(opts.clone());
        drag(&mut s, pt(60, 60), pt(60, 60));
        assert_eq!(s.sel.rect(), Some(win));
        let mut s = session(opts);
        drag(&mut s, pt(300, 250), pt(300, 250));
        assert_eq!(s.sel.rect(), Some(s.bounds()));
    }

    #[test]
    fn auto_and_instant_finish_on_release() {
        let mut s = session(Options {
            auto: Some(Outcome::Text),
            ..Options::default()
        });
        let end = drag(&mut s, pt(20, 30), pt(120, 80));
        assert_eq!(end, Step::Done(Outcome::Text));
        let mut s = session(Options {
            instant: true,
            ..Options::default()
        });
        let end = drag(&mut s, pt(20, 30), pt(120, 80));
        assert_eq!(end, Step::Done(Outcome::Copy));
    }

    #[test]
    fn a_drawing_is_moved_stretched_and_deleted() {
        let mut s = session(Options::default());
        s.key(Key::Char('3'), NONE);
        drag(&mut s, pt(40, 40), pt(90, 90));
        s.key(Key::Char('v'), NONE);
        drag(&mut s, pt(5, 5), pt(300, 200));
        let sel = s.sel.rect();
        let kind = |s: &Session| s.pen.history.doc.elements[0].kind.clone();
        let at = |x: f32, y: f32| Pt { x, y };
        drag(&mut s, pt(60, 40), pt(80, 70));
        assert_eq!(kind(&s), Kind::Rect(at(60.0, 70.0), at(110.0, 120.0)));
        assert_eq!(s.sel.rect(), sel);
        // Its middle is empty: the selection moves. The frame is gone, and so are the grips.
        drag(&mut s, pt(85, 95), pt(86, 95));
        assert!(s.mark.is_none() && s.sel.rect() != sel);
        s.press(pt(80, 70), NONE);
        s.release();
        drag(&mut s, pt(110, 120), pt(140, 150));
        assert_eq!(kind(&s), Kind::Rect(at(60.0, 70.0), at(140.0, 150.0)));
        // Escape mid-drag puts it back.
        s.press(pt(100, 70), NONE);
        s.moved(pt(100, 20), NONE);
        assert_eq!(s.key(Key::Escape, NONE), Step::Stay);
        s.release();
        assert_eq!(kind(&s), Kind::Rect(at(60.0, 70.0), at(140.0, 150.0)));
        s.key(Key::Left, NONE);
        assert_eq!(kind(&s), Kind::Rect(at(59.0, 70.0), at(139.0, 150.0)));
        s.key(Key::Delete, NONE);
        assert!(s.pen.history.doc.elements.is_empty() && s.annot == s.shot.bgra);
        let ctrl = Mods {
            ctrl: true,
            shift: false,
        };
        s.key(Key::Char('z'), ctrl);
        assert_eq!(s.pen.history.doc.elements.len(), 1);
    }

    #[test]
    fn a_text_is_dragged_and_opened_again() {
        let mut s = session(Options::default());
        s.key(Key::Char('7'), NONE);
        s.press(pt(50, 50), NONE);
        s.release();
        s.paste("Hello");
        // Still open: the press takes the text itself.
        drag(&mut s, pt(60, 60), pt(100, 90));
        let text = |s: &Session| match &s.pen.history.doc.elements[0].kind {
            Kind::Text(at, t, ..) => (at.x, at.y, t.clone()),
            _ => unreachable!(),
        };
        assert_eq!(text(&s), (90.0, 80.0, "Hello".into()));
        s.press(pt(100, 90), NONE);
        s.release();
        assert!(s.typing());
        s.paste("!");
        s.key(Key::Escape, NONE);
        assert_eq!(text(&s).2, "Hello");
        s.press(pt(100, 90), NONE);
        s.release();
        s.paste("!");
        s.key(Key::Enter, NONE);
        assert_eq!(text(&s).2, "Hello!");
        assert_eq!(s.pen.history.doc.elements.len(), 1);
    }

    #[test]
    fn drawn_shapes_land_in_the_result_and_undo_removes_them() {
        let mut s = session(Options::default());
        s.key(Key::Char('3'), NONE);
        assert_eq!(s.pen.tool, Some(Tool::Rect));
        drag(&mut s, pt(40, 40), pt(90, 90));
        assert_eq!(s.pen.history.doc.elements.len(), 1);
        assert_ne!(s.annot, s.shot.bgra);
        let ctrl = Mods {
            ctrl: true,
            shift: false,
        };
        s.key(Key::Char('z'), ctrl);
        assert_eq!(s.annot, s.shot.bgra);
    }

    #[test]
    fn redaction_and_qr_keyboard_actions_reach_the_selected_image() {
        let mut s = session(Options::default());
        s.key(Key::Char('h'), NONE);
        assert_eq!(s.pen.tool, Some(Tool::Redact));
        drag(&mut s, pt(30, 30), pt(90, 90));
        assert!(matches!(
            s.pen.history.doc.elements[0].kind,
            Kind::Redact(..)
        ));
        s.control(Control::Select);
        drag(&mut s, pt(20, 20), pt(120, 120));
        // The drawings would be lost: asked once.
        assert_eq!(s.key(Key::Char('q'), NONE), Step::Stay);
        assert_eq!(s.key(Key::Char('q'), NONE), Step::Done(Outcome::Qr));
        let shot = s.result(Outcome::Qr).unwrap();
        let at = (30 * shot.width as usize + 30) * 4;
        assert_eq!(
            &shot.bgra[at..at + 4],
            &[COLORS[0][2], COLORS[0][1], COLORS[0][0], 255]
        );
    }

    #[test]
    fn panels_change_the_style_of_new_shapes() {
        let mut s = session(Options::default());
        s.control(Control::Head(2));
        s.control(Control::Tail(1));
        s.control(Control::Route(3));
        s.control(Control::StepStyle(4));
        let style = s.prefs().style;
        assert_eq!(
            (style.arrow.head, style.arrow.tail),
            (Head::Hollow, Head::Sharp)
        );
        assert!(style.free);
        assert_eq!(style.step, StepStyle::Pin);
        assert!(matches!(
            style.new_arrow(Pt::default()),
            Kind::Curve(_, a) if a == style.arrow
        ));
    }

    fn drawn(kind: Kind) -> Element {
        Element {
            clear: 0,
            kind,
            color: COLORS[0],
            size: 4.0,
        }
    }

    #[test]
    fn a_series_of_nudges_is_one_undo() {
        let mut s = session(Options::default());
        let (a, b) = (Pt { x: 600.0, y: 300.0 }, Pt { x: 700.0, y: 300.0 });
        s.commit(drawn(Kind::Line(a, b)));
        s.press(Point { x: 650, y: 300 }, NONE);
        s.release();
        for _ in 0..10 {
            s.key(Key::Right, NONE);
        }
        assert!(matches!(s.pen.history.doc.elements[0].kind, Kind::Line(p, _) if p.x == 610.0));
        s.control(Control::Undo);
        assert!(matches!(s.pen.history.doc.elements[0].kind, Kind::Line(p, _) if p.x == 600.0));
    }

    #[test]
    fn open_color_sliders_follow_the_tool() {
        let mut s = session(Options::default());
        s.control(Control::Tool(Tool::Arrow));
        s.control(Control::Color(4));
        s.control(Control::Own);
        s.control(Control::Tool(Tool::Text));
        assert_eq!(s.own(), Some(crate::hue_shade(COLORS[0])));
    }

    #[test]
    fn the_strength_of_a_picked_blur_changes_it() {
        let mut s = session(Options::default());
        let soft = BlurStyle {
            gauss: true,
            strength: 0,
        };
        let way = vec![Pt { x: 600.0, y: 300.0 }, Pt { x: 700.0, y: 300.0 }];
        s.commit(drawn(Kind::Blur(way, soft)));
        s.press(Point { x: 650, y: 300 }, NONE);
        s.release();
        assert_eq!(s.pen.blur, soft);
        s.control(Control::Strength(2));
        let e = &s.pen.history.doc.elements[0];
        assert!(matches!(e.kind, Kind::Blur(_, b) if b.gauss && b.strength == 2));
    }

    /// Center of a control as last laid out.
    fn spot(s: &mut Session, c: Control) -> Point {
        let mut back = vec![0; s.shot.bgra.len()];
        s.render(&mut back);
        let b = s.layout.buttons.iter().find(|b| b.1 == c).unwrap().0;
        Point {
            x: b.left + b.width / 2,
            y: b.top + b.height / 2,
        }
    }

    #[test]
    fn the_panel_changes_the_picked_drawing_and_one_undo_takes_it_back() {
        let mut s = session(Options::default());
        s.commit(Element {
            clear: 0,
            kind: Kind::Arrow(
                Pt { x: 600.0, y: 300.0 },
                Pt { x: 700.0, y: 300.0 },
                ArrowStyle::NEW,
            ),
            color: COLORS[4],
            size: 4.0,
        });
        s.press(Point { x: 650, y: 300 }, NONE);
        s.release();
        assert_eq!(
            s.panel(),
            Some(Tool::Arrow),
            "no tool, but its options are there"
        );
        assert_eq!(s.scene().tools.unwrap().look().color, COLORS[4]);
        let at = |s: &Session| s.pen.history.doc.elements[0].clone();
        let p = spot(&mut s, Control::Head(4));
        s.press(p, NONE);
        s.release();
        assert!(matches!(at(&s).kind, Kind::Arrow(_, _, a) if a.head == Head::Dot));
        // A whole drag of the slider is one step of undo.
        let p = spot(&mut s, Control::Slide(Slide::Size));
        s.press(p, NONE);
        for dx in 1..20 {
            s.moved(Point { x: p.x + dx, ..p }, NONE);
        }
        s.release();
        assert!(at(&s).size > 8.0, "{}", at(&s).size);
        s.control(Control::Undo);
        assert_eq!(at(&s).size, 4.0);
        s.control(Control::Undo);
        assert!(matches!(at(&s).kind, Kind::Arrow(_, _, a) if a.head == Head::Sharp));
    }

    #[test]
    fn every_tool_keeps_its_own_look() {
        let mut s = session(Options::default());
        s.control(Control::Tool(Tool::Text));
        s.control(Control::Color(3));
        s.control(Control::Tool(Tool::Arrow));
        s.control(Control::Color(5));
        let looks = s.prefs().style.looks;
        assert_eq!(looks[Tool::Text as usize].color, COLORS[3]);
        assert_eq!(looks[Tool::Arrow as usize].color, COLORS[5]);
        assert_eq!(looks[Tool::Line as usize].color, COLORS[0]);
        for (i, tool) in TOOLS.into_iter().enumerate() {
            assert_eq!(tool as usize, i, "looks go in the order of the rail");
        }
    }

    #[test]
    fn numbers_point_start_over_and_change() {
        let mut s = session(Options::default());
        s.control(Control::Tool(Tool::Step));
        let put = |s: &mut Session, y, to: Option<Point>| {
            s.press(Point { x: 600, y }, NONE);
            if let Some(to) = to {
                s.moved(to, NONE);
            }
            s.release();
        };
        put(&mut s, 100, None);
        put(&mut s, 200, Some(Point { x: 700, y: 220 }));
        s.control(Control::Number(false));
        s.control(Control::Number(false));
        put(&mut s, 300, None);
        put(&mut s, 400, None);
        let steps: Vec<_> = s.pen.history.doc.elements.iter().collect();
        let read = |e: &&Element| match e.kind {
            Kind::Step(_, n, _, _, to) => (n, to.is_some()),
            _ => unreachable!(),
        };
        let steps: Vec<_> = steps.iter().map(read).collect();
        assert_eq!(steps, [(1, false), (2, true), (1, false), (2, false)]);
        s.press(Point { x: 600, y: 100 }, NONE);
        s.release();
        s.control(Control::Number(true));
        assert!(matches!(
            s.pen.history.doc.elements[0].kind,
            Kind::Step(_, 2, ..)
        ));
    }

    #[test]
    fn own_color_comes_back_from_its_sliders() {
        for c in [[255, 59, 48], [10, 132, 255], [52, 199, 89]] {
            let (hue, shade) = crate::hue_shade(c);
            let again = crate::own_color(hue, shade);
            let off = |i: usize| i32::from(c[i]).abs_diff(i32::from(again[i]));
            assert!((0..3).all(|i| off(i) < 50), "{c:?} {again:?}");
        }
    }

    #[test]
    fn the_corner_of_a_text_grows_its_letters() {
        let mut s = session(Options::default());
        s.commit(Element {
            clear: 0,
            kind: Kind::Text(
                Pt { x: 600.0, y: 300.0 },
                "слово".into(),
                "",
                None,
                TextLook::default(),
            ),
            color: COLORS[0],
            size: 4.0,
        });
        s.press(Point { x: 610, y: 315 }, NONE);
        s.release();
        let g = crate::draw::grips(s.marked().unwrap())[0];
        let p = pen_down_point(g);
        s.press(p, NONE);
        s.moved(
            Point {
                x: p.x + 60,
                y: p.y + 30,
            },
            NONE,
        );
        s.release();
        let e = &s.pen.history.doc.elements[0];
        assert!(e.size > 6.0, "{}", e.size);
        assert!(matches!(e.kind, Kind::Text(at, ..) if at.x == 600.0));
    }

    fn pen_down_point(p: Pt) -> Point {
        Point {
            x: p.x as i32,
            y: p.y as i32,
        }
    }

    #[test]
    fn stretching_plays_grains_with_gaps_and_stays_quiet_when_moved() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static PLAYED: AtomicUsize = AtomicUsize::new(0);
        let mut s = session(Options {
            on_stretch: Some(|_| {
                PLAYED.fetch_add(1, Ordering::SeqCst);
            }),
            ..Options::default()
        });
        s.sel.set_rect(Rect {
            left: 0,
            top: 0,
            width: 100,
            height: 100,
        });
        s.stretch_sound();
        assert_eq!(PLAYED.load(Ordering::SeqCst), 1);
        s.stretch_sound();
        assert_eq!(PLAYED.load(Ordering::SeqCst), 1, "same size, no grain");
        s.sel.set_rect(Rect {
            left: 0,
            top: 0,
            width: 500,
            height: 100,
        });
        s.stretch_sound();
        assert_eq!(PLAYED.load(Ordering::SeqCst), 1, "inside the gap");
    }

    #[test]
    fn text_keys_go_to_the_caret_not_to_shortcuts() {
        let mut s = session(Options::default());
        s.key(Key::Char('7'), NONE);
        s.press(pt(50, 50), NONE);
        s.release();
        for c in "sv".chars() {
            assert_eq!(s.key(Key::Char(c), NONE), Step::Stay);
        }
        s.key(Key::Backspace, NONE);
        assert_eq!(s.pen.typing.as_ref().unwrap().1, "s");
        s.key(Key::Enter, NONE);
        assert_eq!(s.pen.history.doc.elements.len(), 1);
    }

    #[test]
    fn i_picks_the_pixel_under_the_cursor() {
        let mut s = session(Options::default());
        s.moved(pt(5, 6), NONE);
        assert_eq!(s.key(Key::Char('I'), NONE), Step::Done(Outcome::Color));
        let px = s.result(Outcome::Color).unwrap();
        assert_eq!(
            (px.x, px.y, px.bgra.as_slice()),
            (105, 56, &[10, 20, 30, 255][..])
        );
    }

    #[test]
    fn the_picker_takes_the_color_on_a_click_and_remembers_the_format() {
        let mut s = session(Options {
            color_format: ColorFormat::Rgb,
            ..Options::default()
        });
        s.control(Control::Picker);
        assert!(s.loupe_on(), "the loupe comes with the picker");
        s.moved(pt(5, 6), NONE);
        assert_eq!(s.press(pt(5, 6), NONE), Step::Stay);
        assert_eq!(s.release(), Step::Done(Outcome::Color));
        assert_eq!(s.prefs().color_format, ColorFormat::Rgb);
        s.control(Control::ColorFormat(4));
        assert_eq!(s.prefs().color_format, ColorFormat::Cmyk);
    }

    #[test]
    fn the_picker_beside_a_selection_puts_the_brush_down() {
        let mut s = session(Options::default());
        s.press(pt(5, 6), NONE);
        s.moved(pt(60, 40), NONE);
        s.release();
        s.control(Control::Tool(Tool::Arrow));
        s.control(Control::Action(Button::Color));
        assert!(s.pen.tool.is_none() && s.loupe_on());
        s.moved(pt(20, 20), NONE);
        assert_eq!(s.press(pt(20, 20), NONE), Step::Done(Outcome::Color));
    }

    /// Issue #1: with the picker on no area could be selected, whatever it was for.
    #[test]
    fn a_drag_selects_with_the_picker_on() {
        for auto in [None, Some(Outcome::Scroll)] {
            let mut s = session(Options {
                auto,
                ..Options::default()
            });
            s.control(Control::Picker);
            assert_eq!(s.press(pt(5, 6), NONE), Step::Stay);
            s.moved(pt(60, 40), NONE);
            assert_eq!(s.release(), auto.map_or(Step::Stay, Step::Done));
            assert!(s.sel.confirmed() && !s.pen.picker);
        }
    }

    #[test]
    fn the_blur_button_picks_the_blur_brush() {
        let mut s = session(Options::default());
        assert_eq!(s.control(Control::Action(Button::Blur)), Step::Stay);
        assert_eq!(s.pen.tool, Some(Tool::Blur));
    }

    #[test]
    fn the_right_button_clears_first_and_closes_second() {
        let mut s = session(Options::default());
        drag(&mut s, pt(20, 30), pt(120, 80));
        assert_eq!(s.cancel_click(), Step::Stay);
        assert_eq!(s.sel.rect(), None);
        assert_eq!(s.cancel_click(), Step::Cancel);
    }

    #[test]
    fn a_shape_being_drawn_is_thrown_away_alone() {
        for right in [false, true] {
            let mut s = session(Options::default());
            drag(&mut s, pt(20, 30), pt(220, 130));
            let kept = s.sel.rect();
            s.key(Key::Char('3'), NONE);
            s.press(pt(60, 60), NONE);
            s.moved(pt(90, 90), NONE);
            let step = if right {
                s.cancel_click()
            } else {
                s.key(Key::Escape, NONE)
            };
            assert_eq!(step, Step::Stay);
            assert_eq!(s.release(), Step::Stay);
            assert!(!s.has_marks() && s.pen.tool.is_some());
            assert_eq!(s.sel.rect(), kept);
        }
    }

    #[test]
    fn a_selection_pulled_to_nothing_keeps_the_drawings() {
        for marked in [false, true] {
            let mut s = session(Options::default());
            drag(&mut s, pt(20, 30), pt(120, 80));
            if marked {
                let (a, b) = (Pt { x: 200.0, y: 90.0 }, Pt { x: 250.0, y: 99.0 });
                s.commit(drawn(Kind::Rect(a, b)));
            }
            assert_eq!(drag(&mut s, pt(20, 55), pt(120, 55)), Step::Stay);
            assert_eq!(s.sel.rect(), None);
            let (want, area) = if marked {
                (Step::Done(Outcome::Copy), Some(s.bounds()))
            } else {
                (Step::Stay, None)
            };
            assert_eq!(s.key(Key::Enter, NONE), want);
            assert_eq!(s.sel.rect(), area);
        }
    }

    #[test]
    fn a_second_click_beside_the_selection_starts_a_drag() {
        let mut s = session(Options::default());
        drag(&mut s, pt(20, 30), pt(120, 80));
        assert_eq!(s.double_click(pt(200, 200), NONE), Step::Stay);
        s.moved(pt(300, 250), NONE);
        s.release();
        let r = s.sel.rect().expect("selected");
        assert_eq!((r.left, r.top, r.width, r.height), (200, 200, 100, 50));
    }

    #[test]
    fn a_second_click_of_the_picker_takes_the_color() {
        let mut s = session(Options::default());
        drag(&mut s, pt(20, 30), pt(120, 80));
        let (a, b) = (Pt { x: 200.0, y: 90.0 }, Pt { x: 250.0, y: 99.0 });
        s.commit(drawn(Kind::Rect(a, b)));
        s.control(Control::Picker);
        assert_eq!(s.press(pt(50, 50), NONE), Step::Stay, "asks first");
        s.release();
        let color = Step::Done(Outcome::Color);
        assert_eq!(s.double_click(pt(50, 50), NONE), color);
    }

    #[test]
    fn ctrl_c_with_a_tool_takes_the_window_under_the_cursor() {
        let win = |left| Rect {
            left,
            top: 20,
            width: 100,
            height: 100,
        };
        for mode in [Control::Tool(Tool::Rect), Control::Lasso] {
            let mut s = session(Options {
                targets: vec![(win(0), String::new()), (win(200), String::new())],
                ..Options::default()
            });
            s.moved(pt(50, 50), NONE);
            s.control(mode);
            s.moved(pt(250, 50), NONE);
            let ctrl = Mods { ctrl: true, ..NONE };
            let copy = Step::Done(Outcome::Copy);
            assert_eq!(s.key(Key::Char('c'), ctrl), copy);
            assert_eq!(s.sel.rect(), Some(win(200)));
        }
    }

    #[test]
    fn closing_over_drawings_asks_twice() {
        let mut s = session(Options::default());
        s.key(Key::Char('3'), NONE);
        drag(&mut s, pt(20, 30), pt(120, 80));
        s.key(Key::Escape, NONE);
        assert!(s.has_marks(), "losing focus keeps the overlay");
        assert_eq!(s.key(Key::Escape, NONE), Step::Stay);
        assert!(s.warning_left().is_some());
        assert_eq!(s.cancel_click(), Step::Cancel);
        s.confirm = None;
        assert_eq!(s.key(Key::Char('i'), NONE), Step::Stay);
        assert_eq!(s.key(Key::Char('s'), NONE), Step::Done(Outcome::Save));
        for key in ['g', 'd'] {
            s.confirm = None;
            assert_eq!(s.key(Key::Char(key), NONE), Step::Stay, "{key}");
        }
        assert_eq!(s.key(Key::Char('g'), NONE), Step::Done(Outcome::Record));
    }

    #[test]
    fn save_without_a_selection_takes_the_monitor_of_the_drawings() {
        let half = |left| Rect {
            left,
            top: 0,
            width: 200,
            height: 300,
        };
        let mut s = session(Options {
            monitors: vec![(half(0), 1.0), (half(200), 1.0)],
            ..Options::default()
        });
        s.commit(Element {
            clear: 0,
            kind: Kind::Rect(Pt { x: 250.0, y: 50.0 }, Pt { x: 300.0, y: 90.0 }),
            color: [0; 3],
            size: 2.0,
        });
        s.moved(pt(10, 10), NONE);
        assert_eq!(s.key(Key::Char('s'), NONE), Step::Done(Outcome::Save));
        assert_eq!(s.sel.rect(), Some(half(200)));
    }

    #[test]
    fn the_editor_gets_drawings_apart_in_crop_coordinates() {
        let mut s = session(Options::default());
        drag(&mut s, pt(20, 30), pt(220, 180));
        assert!(s.layers().is_none());
        s.commit(Element {
            clear: 0,
            kind: Kind::Rect(Pt { x: 50.0, y: 60.0 }, Pt { x: 90.0, y: 100.0 }),
            color: [255, 0, 0],
            size: 4.0,
        });
        s.commit(Element {
            clear: 0,
            kind: Kind::Text(
                Pt { x: 300.0, y: 250.0 },
                "secret".into(),
                "",
                None,
                TextLook::default(),
            ),
            color: [255, 0, 0],
            size: 4.0,
        });
        let (bgra, elements) = s.layers().expect("layers");
        assert_eq!(elements.len(), 1, "the text outside stays behind");
        assert_eq!(bgra, [10, 20, 30, 255].repeat(200 * 150));
        assert_eq!(
            elements[0].kind,
            Kind::Rect(Pt { x: 30.0, y: 30.0 }, Pt { x: 70.0, y: 70.0 })
        );
    }

    #[test]
    fn a_frame_keeps_the_selection_bright_and_the_rest_dim() {
        let mut s = session(Options::default());
        drag(&mut s, pt(20, 30), pt(220, 180));
        let mut back = vec![0u8; 400 * 300 * 4];
        s.render(&mut back);
        let at = |x: usize, y: usize| back[(y * 400 + x) * 4];
        assert_eq!(at(100, 100), 10, "inside");
        assert_ne!(at(380, 280), 10, "outside");
    }

    #[test]
    fn a_lasso_cuts_the_result() {
        let mut s = session(Options::default());
        s.key(Key::Char('l'), NONE);
        s.moved(pt(50, 50), NONE);
        s.press(pt(50, 50), NONE);
        for (x, y) in [(150, 50), (150, 150), (50, 150)] {
            s.moved(pt(x, y), NONE);
        }
        s.release();
        let got = s.result(Outcome::Copy).unwrap();
        assert!(got.width >= 100);
        assert_eq!(got.bgra[3], 255, "the square keeps its corner");
    }

    #[test]
    fn c_copies_the_color_under_the_cursor_without_a_selection() {
        let shift = Mods {
            shift: true,
            ctrl: false,
        };
        let mut s = session(Options {
            loupe: true,
            ..Options::default()
        });
        let hex = Step::Done(Outcome::ColorAs(ColorFormat::Hex));
        assert_eq!(s.key(Key::Char('c'), NONE), hex);
        let rgb = Step::Done(Outcome::ColorAs(ColorFormat::Rgb));
        assert_eq!(s.key(Key::Char('C'), shift), rgb);
        s.moved(pt(5, 5), NONE);
        s.key(Key::Right, NONE);
        assert_eq!(s.mouse(), pt(6, 5), "arrows nudge the cursor");
        let px = s.result(Outcome::ColorAs(ColorFormat::Hex)).unwrap();
        assert_eq!((px.x, px.y, px.width), (106, 55, 1));
        drag(&mut s, pt(20, 30), pt(120, 80));
        assert_eq!(s.key(Key::Char('c'), NONE), Step::Done(Outcome::Copy));
        let mut off = session(Options::default());
        assert_eq!(off.key(Key::Char('c'), NONE), Step::Stay);
    }
}
