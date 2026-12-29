//! Live translation of a finished selection: what its reader reports and the panel under the
//! action toolbar.

use super::*;
use crate::draw::clip_text;
use crate::session::Lookup;
use snapling_core::annotate::Element;
use snapling_core::i18n::tf;

/// Code and shown name.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Lang {
    pub code: &'static str,
    pub name: &'static str,
}

/// A language the text can go to; `mb`: what has to be downloaded first.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct LangRow {
    pub lang: Lang,
    pub mb: u32,
}

/// What a read of the selection should do about a missing model.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Act {
    #[default]
    Read,
    /// The user agreed to the download.
    Fetch,
}

/// One report of the reader; places are in the selection's pixels.
#[derive(Clone, Debug)]
pub enum Found {
    Qr(bool),
    /// That many paragraphs follow, one [`Found::Block`] each.
    Began {
        from: Lang,
        to: Lang,
        blocks: usize,
    },
    /// `same`: needs no translation, the picture keeps it as it is.
    Block {
        /// Where the original text is.
        at: [u32; 4],
        patch: Element,
        text: String,
        same: bool,
    },
    /// All of it is in the wanted language; `to`: where it could go instead.
    Own {
        to: Lang,
    },
    Nothing,
    /// `what`: the model to download, `mb` megabytes.
    Missing {
        what: String,
        mb: u32,
    },
    Fetching {
        ratio: Option<f32>,
        text: String,
    },
    /// `fetch`: the download failed, not the reading.
    Failed {
        text: String,
        fetch: bool,
    },
}

/// Reads a selection and reports as it goes; the last argument says when nobody waits any more.
pub type ReadFn = fn(&Lookup, &dyn Fn(Found), &dyn Fn() -> bool);
/// Languages a text can go to; an empty code: the source is not known yet.
pub type LangsFn = fn(&str) -> Vec<LangRow>;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum State {
    Reading,
    Going { done: usize, blocks: usize },
    Own(Lang),
    Nothing,
    Missing { what: String, mb: u32 },
    Fetching { ratio: Option<f32>, text: String },
    Failed { text: String, fetch: bool },
}

pub(crate) struct View<'a> {
    pub state: &'a State,
    pub from: Option<Lang>,
    pub to: Option<Lang>,
    /// Open language menu.
    pub menu: Option<&'a [LangRow]>,
    pub copied: bool,
    /// The place can be watched after the overlay closes.
    pub follow: bool,
}

#[derive(Debug, Clone)]
pub(crate) enum Bit {
    Say(String, [u8; 4]),
    /// Label, key hint, chevron.
    Press(Control, String, &'static str, bool),
    Bar(Option<f32>),
    Line,
}

#[derive(Debug, Clone)]
pub(crate) struct Panel {
    pub rect: Rect,
    pub menu: Option<Rect>,
    bits: Vec<(Rect, Bit)>,
    rows: Vec<(Rect, LangRow, bool)>,
}

pub(crate) const H: f32 = 44.0;
const CELL: f32 = 32.0;
const PAD: f32 = 6.0;
const PX: f32 = 13.0;
const KEY_PX: f32 = 10.5;
const RED: [u8; 4] = [0xFF, 0xB4, 0xA8, 255];

impl Control {
    pub(crate) fn is_live(self) -> bool {
        matches!(
            self,
            Self::Lang
                | Self::SetLang(_)
                | Self::Original
                | Self::CopyText
                | Self::Fetch
                | Self::StopFetch
                | Self::Retry
                | Self::Force
                | Self::LiveOff
                | Self::Follow
                | Self::Pause
                | Self::Beside
                | Self::Close
        )
    }
}

pub(crate) fn press(c: Control, label: &str) -> Bit {
    Bit::Press(c, label.into(), "", false)
}

pub(crate) fn lang_bit(from: Option<Lang>, to: Option<Lang>) -> Option<Bit> {
    to.map(|to| {
        let from = from.map_or("", |l| l.name);
        let label = format!("{from} → {}", to.name).trim().to_string();
        Bit::Press(Control::Lang, label, "", true)
    })
}

pub(crate) fn bits(v: &View<'_>) -> Vec<Bit> {
    let say = |s: &str| Bit::Say(s.into(), TEXT);
    let off = || press(Control::LiveOff, t("Выключить перевод"));
    let follow = || {
        let label = t("Следить за областью").into();
        v.follow
            .then_some(Bit::Press(Control::Follow, label, "W", false))
    };
    let mut out: Vec<Bit> = lang_bit(v.from, v.to).into_iter().collect();
    if !out.is_empty() {
        out.push(Bit::Line);
    }
    match v.state {
        State::Reading => out.push(say(t("Распознаю и перевожу…"))),
        State::Going { done, blocks } => {
            out.push(Bit::Press(
                Control::Original,
                t("Оригинал").into(),
                "Tab",
                false,
            ));
            let copy = if v.copied {
                t("Скопировано")
            } else {
                t("Копировать текст")
            };
            out.push(Bit::Press(Control::CopyText, copy.into(), "Shift+C", false));
            out.extend(follow());
            if done < blocks {
                out.push(Bit::Line);
                out.push(Bit::Bar(Some(*done as f32 / *blocks as f32)));
                let n = tf("{a} из {b}", &[("a", done), ("b", blocks)]);
                out.push(Bit::Say(n, TEXT));
            }
        }
        State::Own(to) => {
            out.push(say(t("Текст уже на этом языке")));
            let label = tf("Перевести: {b}", &[("b", &to.name)]);
            out.push(press(Control::Force, &label));
        }
        State::Nothing => {
            out.push(say(t("Текста не видно")));
            out.extend(follow());
        }
        State::Missing { what, mb } => {
            out.push(say(what));
            out.push(Bit::Say(tf("{n} МБ", &[("n", mb)]), ICON_MUTED));
            out.push(press(Control::Fetch, t("Скачать")));
            out.push(off());
        }
        State::Fetching { ratio, text } => {
            out.push(Bit::Bar(*ratio));
            out.push(say(text));
            out.push(press(Control::StopFetch, t("Отменить")));
        }
        State::Failed { text, .. } => {
            out.push(Bit::Say(text.clone(), RED));
            out.push(press(Control::Retry, t("Повторить")));
            out.push(off());
        }
    }
    out
}

fn width(b: &Bit, s: f32) -> f32 {
    let f = fonts();
    match b {
        Bit::Say(text, _) => text_w(&f.regular, text, PX * s) + 16.0 * s,
        Bit::Press(_, label, key, arrow) => {
            let key = match *key {
                "" => 0.0,
                key => text_w(&f.mono, key, KEY_PX * s) + 20.0 * s,
            };
            let arrow = if *arrow { 18.0 * s } else { 0.0 };
            text_w(&f.semibold, label, PX * s) + 20.0 * s + key + arrow
        }
        Bit::Bar(_) => 76.0 * s,
        Bit::Line => 9.0 * s,
    }
}

pub(crate) fn total(bits: &[Bit], s: f32) -> f32 {
    2.0 * PAD * s + bits.iter().map(|b| width(b, s) + 2.0 * s).sum::<f32>()
}

/// Makes `bits` at most `room` wide: the key hints go first, then the words are cut.
pub(crate) fn fit(bits: &mut [Bit], room: f32, s: f32) {
    if total(bits, s) > room {
        for b in bits.iter_mut() {
            if let Bit::Press(_, _, key, _) = b {
                *key = "";
            }
        }
    }
    let over = total(bits, s) - room;
    if over > 0.0
        && let Some(Bit::Say(text, _)) = bits.iter_mut().rfind(|b| matches!(b, Bit::Say(..)))
    {
        let f = fonts();
        let max = (text_w(&f.regular, text, PX * s) - over).max(40.0 * s);
        *text = clip_text(&f.regular, text, max, PX * s);
    }
}

pub(crate) fn menu_size(rows: usize, s: f32) -> (f32, f32) {
    let per = rows.div_ceil(2) as f32;
    (412.0 * s, per * 30.0 * s + 12.0 * s)
}

impl Panel {
    pub fn new(bits: Vec<Bit>, x: f32, y: f32, s: f32) -> Self {
        let rect = r(x, y, total(&bits, s), H * s);
        let mut at = x + PAD * s;
        let mut placed = Vec::new();
        for b in bits {
            let bw = width(&b, s);
            placed.push((r(at, y + (H - CELL) / 2.0 * s, bw, CELL * s), b));
            at += bw + 2.0 * s;
        }
        Self {
            rect,
            menu: None,
            bits: placed,
            rows: Vec::new(),
        }
    }

    pub fn open(&mut self, rows: &[LangRow], to: Option<Lang>, x: f32, y: f32, s: f32) {
        let (w, h) = menu_size(rows.len(), s);
        let per = rows.len().div_ceil(2);
        let (cw, ch) = (200.0 * s, 30.0 * s);
        for (i, row) in rows.iter().enumerate() {
            let (left, top) = ((i / per) as f32 * cw, (i % per) as f32 * ch);
            let cell = r(x + 6.0 * s + left, y + 6.0 * s + top, cw, ch);
            self.rows
                .push((cell, *row, to.is_some_and(|l| l.code == row.lang.code)));
        }
        self.menu = Some(r(x, y, w, h));
    }

    /// What can be clicked, the menu first: it lies over the rest.
    pub fn buttons(&self) -> Vec<(Rect, Control)> {
        let rows = self.rows.iter().enumerate();
        let bits = self.bits.iter().filter_map(|(cell, b)| match b {
            Bit::Press(c, ..) => Some((*cell, *c)),
            _ => None,
        });
        rows.map(|(i, row)| (row.0, Control::SetLang(i)))
            .chain(bits)
            .collect()
    }
}

/// Adds the panel to `lay`: under the toolbar, over it where there is no room.
pub(crate) fn place(lay: &mut Layout, v: &View<'_>, mon: Rect, s: f32) {
    let Some(bar) = lay.toolbar else { return };
    let mut bits = bits(v);
    fit(&mut bits, mon.width as f32 - 24.0 * s, s);
    let (w, h) = (total(&bits, s), H * s);
    let x = (bar.left as f32)
        .min(mon.right() as f32 - w - 8.0 * s)
        .max(mon.left as f32 + 8.0 * s);
    let below = bar.bottom() as f32 + 8.0 * s;
    let y = if below + h + 8.0 * s <= mon.bottom() as f32 {
        below
    } else {
        (bar.top as f32 - 8.0 * s - h).max(mon.top as f32)
    };
    let mut panel = Panel::new(bits, x, y, s);
    if let Some(rows) = v.menu {
        let (mw, mh) = menu_size(rows.len(), s);
        let mx = x
            .min(mon.right() as f32 - mw - 8.0 * s)
            .max(mon.left as f32);
        let under = y + h + 6.0 * s;
        let my = if under + mh <= mon.bottom() as f32 {
            under
        } else {
            (y - 6.0 * s - mh).max(mon.top as f32)
        };
        panel.open(rows, v.to, mx, my, s);
    }
    for area in [Some(panel.rect), panel.menu].into_iter().flatten() {
        // What it covers cannot be clicked through its gaps.
        lay.buttons.retain(|b| b.0.intersect(area).is_none());
        lay.bounds = union(lay.bounds, inflate(area, (40.0 * s) as i32));
        if lay.hint_bar.is_some_and(|h| h.intersect(area).is_some()) {
            lay.hint_bar = None;
        }
    }
    lay.buttons.extend(panel.buttons());
    lay.live = Some(panel);
}

pub(crate) fn draw(
    pm: &mut PixmapMut<'_>,
    lay: &Layout,
    hover: Option<Control>,
    peek: bool,
    s: f32,
) {
    if let Some(panel) = &lay.live {
        draw_panel(pm, panel, hover, peek, true, s);
    }
}

pub(crate) fn draw_panel(
    pm: &mut PixmapMut<'_>,
    panel: &Panel,
    hover: Option<Control>,
    peek: bool,
    shadow: bool,
    s: f32,
) {
    let f = fonts();
    let id = Transform::identity();
    let solid = [22, 27, 39, 236];
    let fill = |pm: &mut PixmapMut<'_>, a: Rect, rad: f32, c: [u8; 4]| {
        if let Some(p) = rr(a, rad) {
            pm.fill_path(&p, &paint(c), FillRule::Winding, id, None);
        }
    };
    glass(pm, panel.rect, 14.0 * s, solid, 20.0 * s, shadow);
    for (cell, bit) in &panel.bits {
        let (x, w) = (cell.left as f32, cell.width as f32);
        let cy = cell.top as f32 + cell.height as f32 / 2.0;
        match bit {
            Bit::Say(said, color) => {
                text(pm, &f.regular, said, x + 8.0 * s, cy, PX * s, *color);
            }
            Bit::Line => {
                let line = r(x + 4.0 * s, cy - 10.0 * s, s.max(1.0), 20.0 * s);
                fill(pm, line, 0.0, [255, 255, 255, 31]);
            }
            Bit::Bar(ratio) => {
                let bar = r(x + 6.0 * s, cy - 2.0 * s, w - 12.0 * s, 4.0 * s);
                fill(pm, bar, 2.0 * s, [255, 255, 255, 41]);
                let part = ratio.unwrap_or(0.0).clamp(0.0, 1.0) * bar.width as f32;
                if part >= 1.0 {
                    let done = r(bar.left as f32, bar.top as f32, part, bar.height as f32);
                    fill(pm, done, 2.0 * s, ORANGE);
                }
            }
            Bit::Press(c, label, key, arrow) => {
                let primary = matches!(c, Control::Fetch | Control::Retry);
                let on = *c == Control::Original && peek;
                let hovered = hover == Some(*c);
                if primary || on {
                    let blue = if hovered {
                        [0x37, 0x67, 0xEE, 255]
                    } else {
                        BLUE
                    };
                    fill(pm, *cell, 9.0 * s, blue);
                } else if hovered {
                    fill(pm, *cell, 9.0 * s, [255, 255, 255, 26]);
                }
                let mut at = x + 10.0 * s;
                at += text(pm, &f.semibold, label, at, cy, PX * s, TEXT);
                if *arrow {
                    icon(
                        pm,
                        &["M 6 9 L 12 15 L 18 9"],
                        at + 11.0 * s,
                        cy,
                        13.0 * s,
                        ICON,
                    );
                }
                if !key.is_empty() {
                    let kw = text_w(&f.mono, key, KEY_PX * s) + 12.0 * s;
                    let cap = r(at + 8.0 * s, cy - 9.0 * s, kw, 18.0 * s);
                    fill(pm, cap, 5.0 * s, [255, 255, 255, 26]);
                    text(pm, &f.mono, key, at + 14.0 * s, cy, KEY_PX * s, ICON);
                }
            }
        }
    }
    let Some(menu) = panel.menu else { return };
    glass(pm, menu, 14.0 * s, solid, 20.0 * s, shadow);
    for (i, (cell, row, on)) in panel.rows.iter().enumerate() {
        if hover == Some(Control::SetLang(i)) {
            fill(pm, *cell, 8.0 * s, [255, 255, 255, 26]);
        }
        let cy = cell.top as f32 + cell.height as f32 / 2.0;
        let font = if *on { &f.semibold } else { &f.regular };
        let x = cell.left as f32 + 10.0 * s;
        text(pm, font, row.lang.name, x, cy, PX * s, TEXT);
        let note = match (on, row.mb) {
            (true, _) => t("выбран").to_string(),
            (_, 0) => continue,
            (_, mb) => tf("{n} МБ", &[("n", &mb)]),
        };
        let w = text_w(&f.regular, &note, 11.5 * s);
        let x = cell.right() as f32 - 10.0 * s - w;
        text(pm, &f.regular, &note, x, cy, 11.5 * s, ICON_MUTED);
    }
}
