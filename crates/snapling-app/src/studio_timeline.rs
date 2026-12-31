//! The timeline of the cut window: the film strip with the kept pieces, zoom blocks and subtitles.
use crate::studio_sound::{MIC, SYSTEM, wave};
use crate::studio_ui::{StudioUi, ease};
use crate::ui::{self, ACCENT};
use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Id, LayerId, Order, Painter, Pos2, Rect, Sense,
    Stroke, StrokeKind, TextureHandle, TextureOptions, pos2, vec2,
};
use egui_phosphor::regular as icon;
use snapling_core::captions;
use snapling_core::cut::Edit;
use snapling_core::i18n::{t, tf};
use snapling_core::look::Word;
use snapling_core::mix::{MUSIC_MIN, Music, out_second};
use snapling_core::studio::{self, Seg};
use snapling_core::track::Area;
use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

const STRIP: f32 = 22.0;
const STRIP_H: f32 = 48.0;
const LANE_H: f32 = 28.0;
const GAP: f32 = 8.0;
/// Room for the buttons left of the lanes.
const GUTTER: f32 = 38.0;
const CARD_W: f32 = 160.0;
const CARDS: usize = 200;
const CARD_WAIT: Duration = Duration::from_millis(120);

/// What Del removes: a kept piece, a zoom block, the subtitle line with this word, the music or
/// a blurred area.
#[derive(Clone, Copy, PartialEq, Default)]
pub enum Pick {
    #[default]
    None,
    Piece(usize),
    Zoom(usize),
    Line(usize),
    Music,
    Blur(usize),
}

enum Drag {
    Head,
    Piece(usize, bool),
    Zoom(usize, bool),
    /// A whole block, held this far from its start.
    Block(usize, f64),
    Line {
        range: Range<usize>,
        start: bool,
        was: Vec<Word>,
    },
    /// The start or the end of the music, or all of it held this far from its start.
    Music(Option<bool>, f64, Box<Music>),
    /// The start or the end of a blurred area.
    Blur(usize, bool),
}

/// A lane under the film.
#[derive(Clone, Copy, PartialEq)]
enum Row {
    Zoom,
    Lines,
    Voice(usize),
    Music,
    Blur(usize),
}

fn rows(studio: Option<&StudioUi>, blurs: usize) -> Vec<Row> {
    let mut v = Vec::new();
    if let Some(s) = studio {
        v.push(Row::Zoom);
        v.extend((!s.words.is_empty()).then_some(Row::Lines));
        v.extend((0..s.sounds.lanes).map(Row::Voice));
        v.extend(s.mix.music.is_some().then_some(Row::Music));
    }
    v.extend((0..blurs).map(Row::Blur));
    v
}

struct Thumbs {
    rx: Receiver<(usize, egui::ColorImage)>,
    tex: Vec<Option<TextureHandle>>,
    aspect: f32,
    over: bool,
}

struct Cards {
    ask: Sender<i64>,
    rx: Receiver<(i64, Option<egui::ColorImage>)>,
    tex: HashMap<i64, TextureHandle>,
    order: VecDeque<i64>,
    waiting: bool,
    asked: Instant,
}

pub struct Timeline {
    pub pick: Pick,
    zoom: f64,
    /// The first second in sight.
    from: f64,
    drag: Option<Drag>,
    /// The second the drag began at and the edge it took.
    grab: (f64, f64),
    thumbs: Thumbs,
    cards: Cards,
}

pub fn height(studio: Option<&StudioUi>, blurs: usize) -> f32 {
    let lanes = rows(studio, blurs).len();
    STRIP + STRIP_H + lanes as f32 * (GAP + LANE_H) + 6.0
}

pub fn clock(s: f64) -> String {
    let d = (s * 10.0).round() as u64;
    format!("{}:{:02}.{}", d / 600, d / 10 % 60, d % 10)
}

fn image(w: u32, h: u32, px: &[u8]) -> egui::ColorImage {
    egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], px)
}

fn segs(v: &[(f64, f64)]) -> Vec<Seg> {
    v.iter().map(|&(start, end)| Seg { start, end }).collect()
}

/// The edit that keeps exactly `v`, sorted pieces.
fn keep_only(edit: &mut Edit, v: &[Seg]) {
    let (Some(first), Some(last)) = (v.first(), v.last()) else {
        return;
    };
    (edit.in_s, edit.out_s) = (first.start, last.end);
    edit.removed.clear();
    edit.splits.clear();
    for w in v.windows(2) {
        if w[1].start - w[0].end > 1e-3 {
            edit.removed.push((w[0].end, w[1].start));
        } else {
            edit.splits.push(w[0].end);
        }
    }
}

/// Subtitle lines and when their words are said.
fn lines(words: &[Word], per: u32) -> Vec<(Range<usize>, Seg)> {
    captions::groups(words, per)
        .into_iter()
        .map(|r| {
            let seg = Seg {
                start: words[r.start].start,
                end: words[r.end - 1].end,
            };
            (r, seg)
        })
        .collect()
}

/// Where a grabbed edge goes with the mouse at `at`: exactly where it was until the mouse moves.
fn pulled((from, edge): (f64, f64), at: f64) -> f64 {
    edge + (at - from)
}

/// The words of a line moved and stretched from `a` to `b`.
fn retime(words: &mut [Word], a: Seg, b: Seg) {
    let k = (b.end - b.start) / (a.end - a.start).max(1e-3);
    for w in words {
        w.start = b.start + (w.start - a.start) * k;
        w.end = b.start + (w.end - a.start) * k;
    }
}

/// The edge under second `at`, `true` for a start; `px` is seconds in a point.
fn edge_at(list: &[Seg], at: f64, px: f64) -> Option<(usize, bool)> {
    list.iter()
        .enumerate()
        .flat_map(|(i, s)| {
            let deep = (10.0 * px).min((s.end - s.start) / 3.0);
            [(i, true, at - s.start, deep), (i, false, s.end - at, deep)]
        })
        .filter(|e| e.2 > -5.0 * px && e.2 < e.3)
        .min_by(|a, b| {
            let out = (a.2 < 0.0).cmp(&(b.2 < 0.0));
            out.then(a.2.abs().total_cmp(&b.2.abs()))
        })
        .map(|e| (e.0, e.1))
}

fn inside(list: &[Seg], at: f64) -> Option<usize> {
    list.iter().position(|s| at >= s.start && at < s.end)
}

impl Thumbs {
    fn start(src: &Path, seconds: f64, ctx: &egui::Context) -> Self {
        let n = ((seconds * 2.0) as usize).clamp(8, 60);
        let (tx, rx) = channel();
        let (src, ctx) = (src.to_path_buf(), ctx.clone());
        std::thread::spawn(move || {
            let _ = snapling_win::play::thumbs(&src, n, 96, |i, w, h, px| {
                let ok = tx.send((i, image(w, h, &px))).is_ok();
                ctx.request_repaint();
                ok
            });
            drop(tx);
            ctx.request_repaint();
        });
        Self {
            rx,
            tex: vec![None; n],
            aspect: 16.0 / 9.0,
            over: false,
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        while !self.over {
            match self.rx.try_recv() {
                Ok((i, img)) => {
                    self.aspect = img.size[0] as f32 / img.size[1].max(1) as f32;
                    if let Some(slot) = self.tex.get_mut(i) {
                        *slot = Some(ctx.load_texture("strip", img, TextureOptions::LINEAR));
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.over = true,
            }
        }
    }

    fn at(&self, part: f64) -> Option<&TextureHandle> {
        let i = (part.max(0.0) * self.tex.len() as f64) as usize;
        self.tex[i.min(self.tex.len() - 1)].as_ref()
    }
}

impl Cards {
    fn start(src: PathBuf, ctx: egui::Context) -> Self {
        let (ask, asks) = channel::<i64>();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let mut open = None;
            while let Ok(mut key) = asks.recv() {
                while let Ok(last) = asks.try_recv() {
                    key = last;
                }
                if open.is_none() {
                    open = snapling_win::export::Preview::open(&src, 320).ok();
                }
                let shot = open
                    .as_mut()
                    .and_then(|p| p.frame(key as f64 / 10.0).ok())
                    .map(|(w, h, px)| image(w, h, &px));
                if tx.send((key, shot)).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
        Self {
            ask,
            rx,
            tex: HashMap::new(),
            order: VecDeque::new(),
            waiting: false,
            asked: Instant::now(),
        }
    }

    /// The frame of `at`, asked for when it is not here yet.
    fn get(&mut self, ctx: &egui::Context, at: f64) -> Option<&TextureHandle> {
        while let Ok((key, shot)) = self.rx.try_recv() {
            self.waiting = false;
            if let Some(img) = shot {
                let tex = ctx.load_texture("card", img, TextureOptions::LINEAR);
                self.tex.insert(key, tex);
                self.order.push_back(key);
                if self.order.len() > CARDS
                    && let Some(old) = self.order.pop_front()
                {
                    self.tex.remove(&old);
                }
            }
        }
        let key = (at * 10.0) as i64;
        if !self.tex.contains_key(&key) && !self.waiting {
            let left = CARD_WAIT.saturating_sub(self.asked.elapsed());
            if left.is_zero() {
                self.waiting = self.ask.send(key).is_ok();
                self.asked = Instant::now();
            } else {
                ctx.request_repaint_after(left);
            }
        }
        self.tex.get(&key)
    }
}

/// One line of text in the middle of `rect`, cut with an ellipsis.
fn label(paint: &Painter, rect: Rect, text: &str, color: Color32, glyph: Option<&str>) {
    let room = rect.width() - 16.0 - if glyph.is_some() { 20.0 } else { 0.0 };
    if room < 12.0 {
        return;
    }
    let font = FontId::proportional(ui::TEXT_XS);
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(room);
    let g = paint.layout_job(job);
    let mut at = rect.center() - g.size() / 2.0;
    if let Some(glyph) = glyph {
        at.x += 10.0;
        let mid = pos2(at.x - 12.0, rect.center().y);
        paint.text(
            mid,
            Align2::CENTER_CENTER,
            glyph,
            ui::icon_font(14.0),
            color,
        );
    }
    paint.galley(at, g, color);
}

/// The pin of a subtitle block with a place of its own.
fn pin_at(block: Rect) -> Option<Rect> {
    let at = block.left_top() + vec2(10.0, 0.0);
    (block.width() > 44.0).then(|| Rect::from_min_size(at, vec2(18.0, LANE_H)))
}

fn block(ui: &egui::Ui, paint: &Painter, rect: Rect, on: f32, hover: bool) {
    let p = ui::pal(ui.ctx());
    let quiet = p.text.gamma_multiply(if hover { 0.16 } else { 0.1 });
    let fill = quiet.lerp_to_gamma(ACCENT.gamma_multiply(0.28), on);
    let line = Stroke::new(1.5, ACCENT.gamma_multiply(on));
    paint.rect(rect, 8.0, fill, line, StrokeKind::Inside);
}

impl Timeline {
    pub fn new(src: &Path, seconds: f64, ctx: &egui::Context) -> Self {
        Self {
            pick: Pick::None,
            zoom: 1.0,
            from: 0.0,
            drag: None,
            grab: (0.0, 0.0),
            thumbs: Thumbs::start(src, seconds, ctx),
            cards: Cards::start(src.to_path_buf(), ctx.clone()),
        }
    }

    /// What was dragged is not there any more.
    pub fn let_go(&mut self) {
        self.drag = None;
        self.pick = Pick::None;
    }

    /// Draws everything and applies the drags to `edit` and `studio`; the answer is where the
    /// playhead was put.
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        edit: &mut Edit,
        mut studio: Option<&mut StudioUi>,
        marks: &[f64],
        blurs: &mut [Area],
        pos: f64,
        playing: bool,
    ) -> Option<f64> {
        let ctx = ui.ctx().clone();
        let p = ui::pal(&ctx);
        self.thumbs.poll(&ctx);
        let size = vec2(ui.available_width(), height(studio.as_deref(), blurs.len()));
        let (whole, r) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let mut rect = whole;
        if studio.is_some() {
            rect.min.x += GUTTER;
        }
        let dur = edit.duration.max(1e-3);
        let wide = f64::from(rect.width().max(1.0));

        let mouse = ctx.input(|i| i.pointer.interact_pos());
        // The buttons on the left are no part of the time.
        let over =
            r.contains_pointer() && r.enabled() && mouse.is_some_and(|m| m.x > rect.left() - 7.0);
        if let Some(m) = mouse
            && over
        {
            let (pinch, roll) = ctx.input(|i| (f64::from(i.zoom_delta()), i.smooth_scroll_delta()));
            let part = f64::from(m.x - rect.left()) / wide;
            if pinch != 1.0 {
                let held = self.from + part * dur / self.zoom;
                self.zoom = (self.zoom * pinch).clamp(1.0, (dur / 2.0).max(1.0));
                self.from = held - part * dur / self.zoom;
            } else {
                self.from -= f64::from(roll.x + roll.y) / wide * dur / self.zoom;
            }
        }
        let span = dur / self.zoom;
        if playing && self.drag.is_none() && !(self.from..=self.from + span).contains(&pos) {
            self.from = pos;
        }
        self.from = self.from.clamp(0.0, dur - span);
        let from = self.from;
        let x = move |s: f64| rect.left() + ((s - from) / span * wide) as f32;
        let raw = move |px: f32| from + f64::from(px - rect.left()) / wide * span;
        let sec = move |px: f32| raw(px).clamp(0.0, dur);
        let lane = |n: f32| {
            let top = rect.top() + STRIP + STRIP_H + GAP + n * (LANE_H + GAP);
            Rect::from_min_size(pos2(rect.left(), top), vec2(rect.width(), LANE_H))
        };
        let strip = Rect::from_min_size(
            pos2(rect.left(), rect.top() + STRIP),
            vec2(rect.width(), STRIP_H),
        );

        let rows = rows(studio.as_deref(), blurs.len());
        let row_of = |r: Row| rows.iter().position(|x| *x == r).map(|i| lane(i as f32));
        let tune = studio.as_ref().and_then(|s| {
            let m = s.mix.music.as_ref()?;
            Some(Seg {
                start: m.at,
                end: m.end,
            })
        });
        let per = studio.as_ref().map_or(1, |s| captions::per(&s.look.caps));
        let pieces = segs(&edit.pieces());
        let zooms = studio.as_ref().map_or_else(Vec::new, |s| s.segs.clone());
        let said = studio
            .as_ref()
            .map_or_else(Vec::new, |s| lines(&s.words, per));
        let spoken: Vec<Seg> = said.iter().map(|l| l.1).collect();
        let areas: Vec<Seg> = blurs
            .iter()
            .map(|a| Seg {
                start: a.start,
                end: a.end,
            })
            .collect();
        let hit = |m: Pos2| -> (Pick, Option<bool>) {
            let (at, px) = (sec(m.x), span / wide);
            let find = |list: &[Seg]| {
                edge_at(list, at, px)
                    .map(|(i, start)| (i, Some(start)))
                    .or_else(|| inside(list, at).map(|i| (i, None)))
            };
            let found = if strip.contains(m) {
                find(&pieces).map(|(i, e)| (Pick::Piece(i), e))
            } else if studio.is_some() && lane(0.0).contains(m) {
                find(&zooms).map(|(i, e)| (Pick::Zoom(i), e))
            } else if row_of(Row::Lines).is_some_and(|r| r.contains(m)) {
                find(&spoken).map(|(i, e)| (Pick::Line(said[i].0.start), e))
            } else if row_of(Row::Music).is_some_and(|r| r.contains(m)) {
                find(tune.as_slice()).map(|(_, e)| (Pick::Music, e))
            } else {
                areas.iter().enumerate().find_map(|(i, a)| {
                    let inside = row_of(Row::Blur(i)).is_some_and(|r| r.contains(m));
                    let (_, edge) = find(std::slice::from_ref(a)).filter(|_| inside)?;
                    Some((Pick::Blur(i), edge))
                })
            };
            found.unwrap_or((Pick::None, None))
        };

        let mut seek = None;
        let under = mouse.filter(|_| over).map_or((Pick::None, None), hit);
        let pin = mouse.filter(|_| over).and_then(|m| {
            let s = studio.as_ref()?;
            let on = |l: &&(Range<usize>, Seg)| {
                let part = Rect::from_x_y_ranges(x(l.1.start)..=x(l.1.end), lane(1.0).y_range());
                pin_at(part).is_some_and(|p| p.contains(m)) && s.pinned(&l.0)
            };
            said.iter().find(on).map(|l| l.0.clone())
        });
        let pressed = over && ctx.input(|i| i.pointer.primary_pressed());
        if pressed
            && let Some(line) = &pin
            && let Some(s) = studio.as_mut()
        {
            s.unpin(line.clone());
        } else if let Some(m) = mouse
            && pressed
        {
            if m.y >= strip.top() {
                self.pick = under.0;
            }
            let held = match under.0 {
                Pick::Piece(i) => pieces.get(i).copied(),
                Pick::Zoom(i) => zooms.get(i).copied(),
                Pick::Line(w) => said.iter().find(|l| l.0.start == w).map(|l| l.1),
                Pick::Music => tune,
                Pick::Blur(i) => areas.get(i).copied(),
                Pick::None => None,
            };
            let at = raw(m.x);
            let edge = held.map_or(at, |s| {
                if under.1 == Some(false) {
                    s.end
                } else {
                    s.start
                }
            });
            self.grab = (at, edge);
            self.drag = Some(match under {
                (Pick::Piece(i), Some(start)) => Drag::Piece(i, start),
                (Pick::Zoom(i), Some(start)) => Drag::Zoom(i, start),
                (Pick::Zoom(i), None) => Drag::Block(i, sec(m.x) - zooms[i].start),
                (Pick::Line(w), Some(start)) => {
                    let range = said
                        .iter()
                        .find(|l| l.0.start == w)
                        .map_or(w..w + 1, |l| l.0.clone());
                    let was = studio
                        .as_ref()
                        .map_or_else(Vec::new, |s| s.words[range.clone()].to_vec());
                    Drag::Line { range, start, was }
                }
                (Pick::Music, edge) => {
                    let was = studio.as_ref().and_then(|s| s.mix.music.clone());
                    was.map_or(Drag::Head, |was| {
                        Drag::Music(edge, sec(m.x) - was.at, Box::new(was))
                    })
                }
                (Pick::Blur(i), Some(start)) => Drag::Blur(i, start),
                _ => Drag::Head,
            });
        }
        if !ctx.input(|i| i.pointer.primary_down()) || !r.enabled() {
            self.drag = None;
        }
        if let (Some(drag), Some(m)) = (&self.drag, mouse) {
            let at = sec(m.x);
            let edge_to = pulled(self.grab, raw(m.x));
            match drag {
                Drag::Head => seek = Some(at),
                Drag::Piece(i, start) if *i < pieces.len() => {
                    let mut v = pieces.clone();
                    studio::set_edge(&mut v, *i, *start, edge_to, dur);
                    if v != pieces {
                        keep_only(edit, &v);
                    }
                }
                Drag::Zoom(i, start) => {
                    if let Some(s) = studio.as_mut()
                        && *i < s.segs.len()
                    {
                        studio::set_edge(&mut s.segs, *i, *start, edge_to, dur);
                    }
                }
                Drag::Block(i, held) => {
                    if let Some(s) = studio.as_mut()
                        && let Some(&seg) = s.segs.get(*i)
                    {
                        let lo = i.checked_sub(1).map_or(0.0, |k| s.segs[k].end);
                        let hi = s.segs.get(i + 1).map_or(dur, |n| n.start);
                        let len = seg.end - seg.start;
                        let start = (at - held).clamp(lo, (hi - len).max(lo));
                        let end = start + len;
                        s.segs[*i] = Seg { start, end };
                    }
                }
                Drag::Line { range, start, was } => {
                    if let Some(s) = studio.as_mut()
                        && range.end <= s.words.len()
                        && let (Some(first), Some(last)) = (was.first(), was.last())
                    {
                        let a = Seg {
                            start: first.start,
                            end: last.end,
                        };
                        let lo = range
                            .start
                            .checked_sub(1)
                            .map_or(0.0, |k| s.words[k].end)
                            .min(a.start);
                        let hi = s.words.get(range.end).map_or(dur, |w| w.start).max(a.end);
                        let mut b = a;
                        if *start {
                            b.start = edge_to.clamp(lo, (a.end - 0.2).max(a.start));
                        } else {
                            b.end = edge_to.clamp((a.start + 0.2).min(a.end), hi);
                        }
                        let mut now = was.clone();
                        if b != a {
                            retime(&mut now, a, b);
                        }
                        s.words[range.clone()].clone_from_slice(&now);
                    }
                }
                Drag::Music(edge, held, was) => {
                    if let Some(s) = studio.as_mut() {
                        let len = s.sounds.music_len();
                        if let Some(now) = &mut s.mix.music {
                            let ranges = edit.keep_ranges();
                            let out = |t| out_second(t, &ranges, edit.speed.max(0.1));
                            let to = if edge.is_some() { edge_to } else { at };
                            place_music(now, was, *edge, to, *held, (dur, len), out);
                        }
                    }
                }
                Drag::Blur(i, start) => {
                    if let Some(a) = blurs.get_mut(*i) {
                        if *start {
                            a.start = edge_to.min((a.end - 0.2).max(a.start)).max(0.0);
                        } else {
                            a.end = edge_to.max((a.start + 0.2).min(a.end)).min(dur);
                        }
                    }
                }
                Drag::Piece(..) => {}
            }
        }
        let grip = match &self.drag {
            Some(
                Drag::Piece(..)
                | Drag::Zoom(..)
                | Drag::Line { .. }
                | Drag::Blur(..)
                | Drag::Music(Some(_), ..),
            ) => Some(CursorIcon::ResizeHorizontal),
            Some(Drag::Block(..) | Drag::Music(None, ..)) => Some(CursorIcon::Grabbing),
            Some(Drag::Head) => None,
            None if pin.is_some() => Some(CursorIcon::PointingHand),
            None => match under {
                (Pick::None, _) => None,
                (_, Some(_)) => Some(CursorIcon::ResizeHorizontal),
                (Pick::Zoom(_) | Pick::Music, None) => Some(CursorIcon::Grab),
                _ => None,
            },
        };
        if let Some(icon) = grip {
            ctx.set_cursor_icon(icon);
        }

        // What the drags left.
        let pieces = segs(&edit.pieces());
        let paint = ui
            .painter()
            .with_clip_rect(rect.expand2(vec2(7.0, 0.0)).intersect(ui.clip_rect()));
        self.ruler(&paint, rect, span, &x, p.muted);
        for m in marks {
            let tick = Rect::from_center_size(pos2(x(*m), strip.top() - 4.0), vec2(2.0, 6.0));
            paint.rect_filled(tick, 1.0, p.warn);
        }

        let film = paint.with_clip_rect(strip.intersect(paint.clip_rect()));
        film.rect_filled(strip, 8.0, p.card);
        self.film(ui, &film, strip, span, dur, 0.28);
        for w in edges_out(&pieces, dur) {
            let gap = Rect::from_x_y_ranges(x(w.start)..=x(w.end), strip.y_range());
            if gap.width() > 70.0 && w.start > 0.0 && w.end < dur {
                label(&film, gap, t("Вырезано"), p.muted, None);
            }
        }
        let last = pieces.len().saturating_sub(1);
        for (i, s) in pieces.iter().enumerate() {
            let part = Rect::from_x_y_ranges(x(s.start)..=x(s.end), strip.y_range());
            let clip = film.with_clip_rect(part.intersect(film.clip_rect()));
            self.film(ui, &clip, strip, span, dur, 1.0);
            let on = ease(&ctx, r.id.with(("piece", i)), self.pick == Pick::Piece(i));
            film.rect_filled(part, 8.0, ACCENT.gamma_multiply(0.18 * on));
            let line = Stroke::new(2.0 + on, ACCENT);
            film.rect_stroke(part, 8.0, line, StrokeKind::Inside);
            for (left, show) in [(true, i == 0), (false, i == last)] {
                let k = if show { 1.0 } else { on };
                if k <= 0.0 || part.width() < 24.0 {
                    continue;
                }
                let at = if left {
                    part.min
                } else {
                    pos2(part.right() - 10.0, part.top())
                };
                let bar = Rect::from_min_size(at, vec2(10.0, STRIP_H));
                film.rect_filled(bar, 4.0, ACCENT.gamma_multiply(k));
                let notch = Rect::from_center_size(bar.center(), vec2(2.0, 16.0));
                film.rect_filled(
                    notch,
                    1.0,
                    Color32::from_rgb(0x0E, 0x0E, 0x10).gamma_multiply(k),
                );
            }
        }

        if let Some(s) = studio.as_ref() {
            let row = lane(0.0);
            paint.rect_filled(row, 8.0, p.card);
            let dim = if s.look.zoom { 1.0 } else { 0.45 };
            let text = tf("Зум {n}×", &[("n", &s.look.level)]);
            for (i, z) in s.segs.iter().enumerate() {
                let part = Rect::from_x_y_ranges(x(z.start)..=x(z.end), row.y_range());
                let on = ease(&ctx, r.id.with(("zoom", i)), self.pick == Pick::Zoom(i));
                block(ui, &paint, part, on, under.0 == Pick::Zoom(i));
                let color = p.soft.lerp_to_gamma(p.text, on).gamma_multiply(dim);
                label(
                    &paint,
                    part,
                    &text,
                    color,
                    Some(icon::MAGNIFYING_GLASS_PLUS),
                );
            }
            if !s.words.is_empty() {
                let row = lane(1.0);
                paint.rect_filled(row, 8.0, p.card);
                let seen = from..from + span;
                for (range, l) in lines(&s.words, per) {
                    if l.end < seen.start || l.start > seen.end {
                        continue;
                    }
                    let part = Rect::from_x_y_ranges(x(l.start)..=x(l.end), row.y_range());
                    let pick = Pick::Line(range.start);
                    let picked = matches!(self.pick, Pick::Line(w) if range.contains(&w));
                    let on = ease(&ctx, r.id.with(("line", range.start)), picked);
                    block(ui, &paint, part, on, under.0 == pick);
                    let gone = s.words[range.clone()].iter().all(|w| s.gone(w));
                    let color = p.text.gamma_multiply(if gone { 0.35 } else { 1.0 });
                    let mut room = part;
                    if let Some(pin) = pin_at(part)
                        && s.pinned(&range)
                    {
                        let (mid, font) = (pin.center(), ui::icon_font(14.0));
                        paint.text(mid, Align2::CENTER_CENTER, icon::PUSH_PIN, font, ACCENT);
                        room.min.x = pin.right() - 4.0;
                    }
                    let text: Vec<&str> = s.words[range].iter().map(|w| w.text.as_str()).collect();
                    label(&paint, room, &text.join(" "), color, None);
                }
            }
            let keep = edit.keep_ranges();
            let kept = |t: f64| keep.iter().any(|k| t >= k.0 && t < k.1);
            let time = |px: f32| from + f64::from(px - rect.left()) / wide * span;
            for i in 0..s.sounds.lanes {
                let Some(row) = row_of(Row::Voice(i)) else {
                    continue;
                };
                paint.rect_filled(row, 8.0, p.card);
                let (level, color) = [(s.mix.system, SYSTEM), (s.mix.mic, MIC)][i.min(1)];
                let gain = level.gain();
                let color = if gain > 0.0 { color } else { p.muted };
                let loud = if gain > 0.0 { gain } else { 1.0 };
                wave(&paint, row, |a, b| {
                    let (a, b) = (time(a), time(b));
                    let dim = if gain > 0.0 && kept(a) { 0.8 } else { 0.25 };
                    let v = s.sounds.voice(i, a, b) * loud;
                    (v, color.gamma_multiply(dim))
                });
            }
            if let (Some(m), Some(row)) = (&s.mix.music, row_of(Row::Music)) {
                paint.rect_filled(row, 8.0, p.card);
                let part = Rect::from_x_y_ranges(x(m.at)..=x(m.end), row.y_range());
                let on = ease(&ctx, r.id.with("music"), self.pick == Pick::Music);
                let heard = m.level.gain() > 0.0;
                let color = if heard { ACCENT } else { p.muted };
                let hot = if under.0 == Pick::Music { 0.05 } else { 0.0 };
                paint.rect(
                    part,
                    8.0,
                    color.gamma_multiply(0.14 + 0.1 * on + hot),
                    Stroke::new(1.0 + 0.5 * on, color.gamma_multiply(0.55 + 0.45 * on)),
                    StrokeKind::Inside,
                );
                let out = |t| out_second(t, &keep, edit.speed.max(0.1));
                let (begin, len) = (out(m.at), s.sounds.music_len().unwrap_or(1.0));
                let clip = paint.with_clip_rect(part.shrink(2.0).intersect(paint.clip_rect()));
                wave(&clip, part, |a, b| {
                    let a = time(a);
                    let mut at = m.skip + out(a) - begin;
                    if m.looped {
                        at = at.rem_euclid(len);
                    }
                    let v = s.sounds.tune(at, at + time(b) - a);
                    let dim = if kept(a) { 0.75 } else { 0.25 };
                    (v * 0.7, color.gamma_multiply(dim))
                });
                let room = part.width() - 16.0;
                if room > 24.0 {
                    let font = FontId::proportional(ui::TEXT_XS);
                    let name = m.name.clone();
                    let mut job = egui::text::LayoutJob::simple_singleline(name, font, p.text);
                    job.wrap = egui::text::TextWrapping::truncate_at_width(room.min(180.0));
                    let g = clip.layout_job(job);
                    // In sight even when the block begins left of the window.
                    let left = (part.left() + 8.0)
                        .max(rect.left() + 8.0)
                        .min(part.right() - g.size().x - 8.0);
                    let at = pos2(left, row.center().y - g.size().y / 2.0);
                    let back = Rect::from_min_size(at, g.size()).expand2(vec2(5.0, 2.0));
                    clip.rect_filled(back, 5.0, p.bg.gamma_multiply(0.8));
                    clip.galley(at, g, p.text);
                }
            }
        }

        for (i, a) in blurs.iter().enumerate() {
            let Some(row) = row_of(Row::Blur(i)) else {
                continue;
            };
            paint.rect_filled(row, 8.0, p.card);
            let part = Rect::from_x_y_ranges(x(a.start)..=x(a.end), row.y_range());
            let on = ease(&ctx, r.id.with(("blur", i)), self.pick == Pick::Blur(i));
            paint.rect(
                part,
                8.0,
                ACCENT.gamma_multiply(0.45 + 0.25 * on),
                Stroke::new(1.5, ACCENT.gamma_multiply(on)),
                StrokeKind::Inside,
            );
            for (from, to) in a.lost_runs() {
                let run = Rect::from_x_y_ranges(x(from)..=x(to), row.y_range());
                let clip = paint.with_clip_rect(run.intersect(paint.clip_rect()));
                clip.rect_filled(run, 0.0, p.card);
                let slant = run.height();
                let mut at = run.left() - slant;
                while at < run.right() {
                    let line = [pos2(at, run.bottom()), pos2(at + slant, run.top())];
                    clip.line_segment(line, Stroke::new(4.0, p.warn));
                    at += 10.0;
                }
            }
            label(&paint, part, t("Размытие"), p.text, Some(icon::EYE_SLASH));
        }

        let head = x(seek.unwrap_or(pos));
        let line = Rect::from_min_max(
            pos2(head - 1.0, rect.top() + 16.0),
            pos2(head + 1.0, rect.bottom()),
        );
        paint.rect_filled(line, 1.0, p.text);
        let cap = Rect::from_center_size(pos2(head, rect.top() + 18.0), vec2(12.0, 12.0));
        paint.rect_filled(cap, 4.0, p.text);

        let still = matches!(self.drag, None | Some(Drag::Head));
        if let Some(m) = mouse
            && over
            && still
            && strip.contains(m)
        {
            self.card(&ctx, strip, m.x, sec(m.x), dur);
        }
        if let Some(s) = studio {
            for (i, row) in rows.iter().enumerate() {
                if matches!(row, Row::Blur(_)) {
                    continue;
                }
                let at = pos2(whole.left(), lane(i as f32).top());
                gutter(ui, Rect::from_min_size(at, vec2(28.0, LANE_H)), *row, s);
            }
        }
        seek
    }

    fn ruler(
        &self,
        paint: &Painter,
        rect: Rect,
        span: f64,
        x: &impl Fn(f64) -> f32,
        color: Color32,
    ) {
        const STEPS: [f64; 14] = [
            0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0,
        ];
        let least = span * 70.0 / f64::from(rect.width().max(1.0));
        let step = STEPS.into_iter().find(|s| *s >= least).unwrap_or(3600.0);
        let mut n = (self.from / step).ceil();
        while n * step <= self.from + span + 1e-6 {
            let s = n * step;
            let text = if step < 1.0 {
                clock(s)
            } else {
                format!("{}:{:02}", s as u64 / 60, s as u64 % 60)
            };
            let g = paint.layout_no_wrap(text, ui::mono(11.0), color);
            let left = (x(s) - g.size().x / 2.0)
                .min(rect.right() - g.size().x)
                .max(rect.left());
            paint.galley(pos2(left, rect.top()), g, color);
            n += 1.0;
        }
    }

    /// Frames side by side over the whole recording; those still loading pulse.
    fn film(&self, ui: &egui::Ui, paint: &Painter, strip: Rect, span: f64, dur: f64, tint: f32) {
        let tile = (STRIP_H * self.thumbs.aspect).max(16.0);
        let len = f64::from(tile) / f64::from(strip.width().max(1.0)) * span;
        let uv = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        let mut n = (self.from / len).floor();
        while n * len < self.from + span && n * len < dur {
            let left = strip.left() + ((n * len - self.from) / span) as f32 * strip.width();
            let cell = Rect::from_min_size(pos2(left, strip.top()), vec2(tile, STRIP_H));
            n += 1.0;
            if !cell.intersects(paint.clip_rect()) {
                continue;
            }
            match self.thumbs.at((n - 0.5) * len / dur) {
                Some(tex) => {
                    paint.image(tex.id(), cell, uv, Color32::WHITE.gamma_multiply(tint));
                }
                None if !self.thumbs.over && tint < 1.0 => {
                    let cell = cell.shrink(1.0).intersect(strip);
                    ui::skeleton(ui, cell, 4.0);
                }
                None => {}
            }
        }
    }

    fn card(&mut self, ctx: &egui::Context, strip: Rect, x: f32, at: f64, dur: f64) {
        let p = ui::pal(ctx);
        let near = self.thumbs.at(at / dur).map(TextureHandle::id);
        let shot = vec2(CARD_W, CARD_W / self.thumbs.aspect.max(0.4));
        let size = shot + vec2(8.0, 32.0);
        let room = ctx.content_rect().shrink(8.0);
        let left = (x - size.x / 2.0)
            .min(room.right() - size.x)
            .max(room.left());
        let card = Rect::from_min_size(pos2(left, strip.top() - 26.0 - size.y), size);
        let paint = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::new("cut-card")));
        let line = Stroke::new(1.0, p.line);
        paint.rect(card, 10.0, p.card, line, StrokeKind::Inside);
        let pic = Rect::from_min_size(card.min + vec2(4.0, 4.0), shot);
        let uv = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        match self.cards.get(ctx, at).map(TextureHandle::id).or(near) {
            Some(tex) => {
                paint.image(tex, pic, uv, Color32::WHITE);
            }
            None => {
                paint.rect_filled(pic, 6.0, p.ghost);
            }
        }
        paint.text(
            pos2(card.center().x, card.bottom() - 14.0),
            Align2::CENTER_CENTER,
            clock(at),
            ui::mono(ui::TEXT_XS),
            p.text,
        );
    }
}

/// Moves the start or the end of the music to second `at`, or all of it. `len`: seconds of the
/// recording and of the music file, `out`: a second of the recording in the finished video.
fn place_music(
    now: &mut Music,
    was: &Music,
    edge: Option<bool>,
    at: f64,
    held: f64,
    (dur, len): (f64, Option<f64>),
    out: impl Fn(f64) -> f64,
) {
    match edge {
        Some(true) => {
            now.at = at.clamp(0.0, (was.end - MUSIC_MIN).max(0.0));
            // The tune stays where it was, only its start is cut off.
            let skip = was.skip + out(now.at) - out(was.at);
            now.skip = match len {
                Some(len) if was.looped => skip.rem_euclid(len),
                Some(len) => skip.clamp(0.0, (len - MUSIC_MIN).max(0.0)),
                None => was.skip,
            };
        }
        Some(false) => now.end = at.clamp((was.at + MUSIC_MIN).min(dur), dur),
        None => {
            let long = was.end - was.at;
            now.at = (at - held).clamp(0.0, (dur - long).max(0.0));
            now.end = now.at + long;
        }
    }
}

/// The button of a lane: turns it off and on.
fn gutter(ui: &egui::Ui, rect: Rect, row: Row, s: &mut StudioUi) {
    let p = ui::pal(ui.ctx());
    let r = ui.interact(
        rect,
        ui.id().with(("lane", rect.top() as i32)),
        Sense::click(),
    );
    let (glyph, color, on, name) = match row {
        Row::Zoom => (icon::MAGNIFYING_GLASS_PLUS, p.text, s.look.zoom, t("Зум")),
        Row::Lines => (icon::SUBTITLES, p.text, s.look.caps.on, t("Субтитры")),
        Row::Blur(_) => return,
        Row::Voice(0) if s.sounds.lanes == 1 => {
            let on = !s.mix.system.mute;
            (icon::SPEAKER_HIGH, SYSTEM, on, t("Звук записи"))
        }
        Row::Voice(0) => {
            let on = !s.mix.system.mute;
            (icon::MONITOR, SYSTEM, on, t("Компьютер"))
        }
        Row::Voice(_) => (icon::MICROPHONE, MIC, !s.mix.mic.mute, t("Микрофон")),
        Row::Music => {
            let on = s.mix.music.as_ref().is_some_and(|m| !m.level.mute);
            (icon::MUSIC_NOTES, ACCENT, on, t("Музыка"))
        }
    };
    let over = ease(ui.ctx(), r.id.with("over"), r.hovered());
    let paint = ui.painter();
    paint.rect_filled(rect, 8.0, p.tone.lerp_to_gamma(p.ghost, over));
    let ink = if on {
        color
    } else {
        p.muted.gamma_multiply(0.6)
    };
    let mid = rect.center();
    paint.text(mid, Align2::CENTER_CENTER, glyph, ui::icon_font(15.0), ink);
    if !on {
        let v = vec2(7.0, 7.0);
        paint.line_segment([mid - v, mid + v], Stroke::new(1.5, p.muted));
    }
    ui::focus_ring(ui, &r, rect, 8.0);
    r.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, on, name));
    let tip = if on {
        tf("{name}: выключить", &[("name", &name)])
    } else {
        tf("{name}: включить", &[("name", &name)])
    };
    if r.on_hover_text(tip).clicked() {
        match row {
            Row::Zoom => s.look.zoom = !on,
            Row::Lines => s.look.caps.on = !on,
            Row::Voice(0) => s.mix.system.mute = on,
            Row::Voice(_) => s.mix.mic.mute = on,
            Row::Music => {
                if let Some(m) = &mut s.mix.music {
                    m.level.mute = on;
                }
            }
            Row::Blur(_) => {}
        }
    }
}

/// What lies between and around the pieces.
fn edges_out(pieces: &[Seg], dur: f64) -> Vec<Seg> {
    let mut at = 0.0;
    let mut out = Vec::new();
    for s in pieces {
        out.push(Seg {
            start: at,
            end: s.start,
        });
        at = s.end;
    }
    out.push(Seg {
        start: at,
        end: dur,
    });
    out.retain(|s| s.end - s.start > 1e-3);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragged_pieces_become_the_edit() {
        let mut e = Edit::new(20.0);
        e.removed.push((5.0, 8.0));
        assert!(e.split(12.0));
        let mut v = segs(&e.pieces());
        studio::set_edge(&mut v, 1, true, 6.0, 20.0);
        studio::set_edge(&mut v, 2, false, 15.0, 20.0);
        keep_only(&mut e, &v);
        assert_eq!(e.pieces(), [(0.0, 5.0), (6.0, 12.0), (12.0, 15.0)]);
    }

    #[test]
    fn edges_of_touching_pieces_go_to_the_side_of_the_pointer() {
        let v = segs(&[(0.0, 5.0), (5.0, 10.0)]);
        assert_eq!(edge_at(&v, 4.95, 0.02), Some((0, false)));
        assert_eq!(edge_at(&v, 5.05, 0.02), Some((1, true)));
        assert_eq!(edge_at(&v, 2.5, 0.02), None);
    }

    #[test]
    fn a_click_beside_an_edge_leaves_it() {
        let was = segs(&[(0.0, 5.1), (7.3, 10.0)]);
        let at = 7.3 + 4.7;
        let grab = (at, was[1].start);
        let mut v = was.clone();
        studio::set_edge(&mut v, 1, true, pulled(grab, at), 20.0);
        assert!(v == was);
        studio::set_edge(&mut v, 1, true, pulled(grab, at + 1.0), 20.0);
        assert!((v[1].start - 8.3).abs() < 1e-9);
    }

    #[test]
    fn music_moves_and_is_cut() {
        let mut was = Music::new("a".into(), String::new(), 10.0);
        (was.at, was.end) = (2.0, 8.0);
        let go = |was: &Music, edge, at, held| {
            let mut m = was.clone();
            place_music(&mut m, was, edge, at, held, (10.0, Some(3.0)), |t| t / 2.0);
            (m.at, m.end, m.skip)
        };
        assert_eq!(go(&was, None, 9.0, 1.0), (4.0, 10.0, 0.0));
        assert_eq!(go(&was, Some(false), 99.0, 0.0), (2.0, 10.0, 0.0));
        assert_eq!(go(&was, Some(true), 6.0, 0.0), (6.0, 8.0, 2.0));
        assert_eq!(go(&was, Some(true), 0.0, 0.0), (0.0, 8.0, 2.0));
        was.looped = false;
        assert_eq!(go(&was, Some(true), 0.0, 0.0), (0.0, 8.0, 0.0));
        assert_eq!(go(&was, Some(true), 99.0, 0.0).0, 7.5);
    }

    #[test]
    fn a_line_stretches_with_its_words() {
        let word = |start, end| Word {
            start,
            end,
            text: String::new(),
            at: None,
        };
        let mut v = [word(1.0, 2.0), word(2.0, 3.0)];
        let seg = |start, end| Seg { start, end };
        retime(&mut v, seg(1.0, 3.0), seg(2.0, 3.0));
        assert_eq!((v[0].start, v[1].start, v[1].end), (2.0, 2.5, 3.0));
    }
}
