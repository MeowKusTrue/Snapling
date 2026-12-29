//! A place of the screen that stays translated: subtitles of a game or a video. What its bar,
//! its frame and its text show; the windows are elsewhere.

use super::*;
use crate::draw::in_bgra;
use crate::live::{Act, Bit, Found, Lang, LangRow, Panel, State, View};
use snapling_core::annotate::{Element, Kind};
use tiny_skia::StrokeDash;

/// Lines as last read, with their places.
#[derive(Default)]
pub struct Seen {
    pub lines: Option<Vec<(String, [u32; 4])>>,
    /// Almost the same ones: another read tells whether the text has changed.
    pub maybe: Option<Vec<(String, [u32; 4])>>,
}

/// What a press on the bar asks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Todo {
    Stay,
    /// Starts reading anew.
    Read(Act),
    StopFetch,
    Pause,
    Close,
}

const GAP: f32 = 6.0;
const PLATE: [u8; 3] = [12, 16, 24];

pub struct Area {
    pub target: &'static str,
    /// The translation goes next to the text, not over it.
    pub beside: bool,
    pub force: bool,
    pub paused: bool,
    state: State,
    from: Option<Lang>,
    to: Option<Lang>,
    menu: Option<Vec<LangRow>>,
    /// Paragraphs of a read that is not complete yet: the old ones stay till then.
    coming: Vec<(Element, String, bool)>,
    shown: Vec<(Element, String, bool)>,
}

pub struct Bar {
    pub width: u32,
    pub height: u32,
    panel: Panel,
    buttons: Vec<(Rect, Control)>,
}

impl Bar {
    pub fn at(&self, p: Point) -> Option<Control> {
        self.buttons.iter().find(|b| b.0.contains(p)).map(|b| b.1)
    }
}

impl Area {
    pub fn new(target: &'static str, beside: bool) -> Self {
        Self {
            target,
            beside,
            force: false,
            paused: false,
            state: State::Reading,
            from: None,
            to: None,
            menu: None,
            coming: Vec::new(),
            shown: Vec::new(),
        }
    }

    /// Takes in a report; `true`: the shown text changed.
    pub fn found(&mut self, one: Found) -> bool {
        self.state = match one {
            Found::Qr(_) => return false,
            Found::Began { from, to, blocks } => {
                (self.from, self.to) = (Some(from), Some(to));
                self.coming.clear();
                State::Going { done: 0, blocks }
            }
            Found::Block {
                patch, text, same, ..
            } => {
                self.coming.push((patch, text, same));
                let State::Going { blocks, .. } = self.state else {
                    return false;
                };
                let done = self.coming.len();
                self.state = State::Going { done, blocks };
                if done == blocks {
                    self.shown = std::mem::take(&mut self.coming);
                }
                return done == blocks;
            }
            Found::Own { to } => State::Own(to),
            Found::Nothing => State::Nothing,
            Found::Missing { what, mb } => State::Missing { what, mb },
            Found::Fetching { ratio, text } => State::Fetching { ratio, text },
            Found::Failed { text, fetch } => State::Failed { text, fetch },
        };
        // The text that was there is gone.
        let gone = matches!(self.state, State::Own(_) | State::Nothing);
        gone && !std::mem::take(&mut self.shown).is_empty()
    }

    /// The user has something to answer or to wait for: the bar does not hide.
    pub fn asks(&self) -> bool {
        matches!(
            self.state,
            State::Missing { .. } | State::Fetching { .. } | State::Failed { .. }
        )
    }

    pub fn close_menu(&mut self) {
        self.menu = None;
    }

    /// Height of the bar and of its open menu with the gap.
    pub fn bar_height(&self, s: f32) -> (f32, f32) {
        let menu = self.menu.as_ref();
        let menu = menu.map_or(0.0, |m| live::menu_size(m.len(), s).1 + GAP * s);
        (live::H * s, menu)
    }

    pub fn press(&mut self, c: Option<Control>, langs: impl Fn(&str) -> Vec<LangRow>) -> Todo {
        let menu = self.menu.take();
        let read = |area: &mut Self, act| {
            area.paused = false;
            area.state = State::Reading;
            Todo::Read(act)
        };
        match c {
            Some(Control::Lang) if menu.is_none() => {
                self.menu = Some(langs(self.from.map_or("", |l| l.code)));
            }
            Some(Control::SetLang(i)) => {
                if let Some(row) = menu.and_then(|m| m.get(i).copied()) {
                    self.target = row.lang.code;
                    (self.to, self.force) = (None, false);
                    self.shown.clear();
                    return read(self, Act::Read);
                }
            }
            Some(Control::Pause) if self.paused => return read(self, Act::Read),
            Some(Control::Pause) => {
                self.paused = true;
                self.shown.clear();
                return Todo::Pause;
            }
            Some(Control::Beside) => self.beside = !self.beside,
            Some(Control::Fetch) => return read(self, Act::Fetch),
            Some(Control::StopFetch) => return Todo::StopFetch,
            Some(Control::Retry) => {
                let fetch = matches!(self.state, State::Failed { fetch: true, .. });
                return read(self, if fetch { Act::Fetch } else { Act::Read });
            }
            Some(Control::Force) => {
                self.force = true;
                return read(self, Act::Read);
            }
            Some(Control::Close) => return Todo::Close,
            _ => {}
        }
        Todo::Stay
    }

    /// `up`: the menu opens above the bar.
    pub fn bar(&self, langs: &[LangRow], room: f32, up: bool, s: f32) -> Bar {
        let to = self
            .to
            .or_else(|| langs.iter().map(|r| r.lang).find(|l| l.code == self.target));
        let asks = matches!(
            self.state,
            State::Missing { .. } | State::Fetching { .. } | State::Failed { .. } | State::Own(_)
        );
        let mut bits = Vec::new();
        if asks && !self.paused {
            let view = View {
                state: &self.state,
                from: None,
                to: None,
                menu: None,
                copied: false,
                follow: false,
            };
            bits = live::bits(&view);
            bits.retain(|b| !matches!(b, Bit::Press(Control::LiveOff, ..)));
        } else {
            let (dot, said, pause) = if self.paused {
                (ICON_MUTED, t("Пауза"), t("Продолжить"))
            } else {
                (ORANGE, t("Переводит"), t("Пауза"))
            };
            bits.push(Bit::Say("●".into(), dot));
            bits.push(Bit::Say(said.into(), TEXT));
            bits.push(live::press(Control::Pause, pause));
            let place = if self.beside {
                t("Рядом с текстом")
            } else {
                t("Поверх текста")
            };
            bits.push(live::press(Control::Beside, place));
        }
        bits.push(Bit::Line);
        bits.extend(live::lang_bit(None, to));
        bits.push(live::press(Control::Close, t("Закрыть")));
        live::fit(&mut bits, room, s);
        let (row, menu) = self.bar_height(s);
        let top = if up { menu } else { 0.0 };
        let mut panel = Panel::new(bits, 0.0, top, s);
        let (mut width, mut height) = (panel.rect.width, panel.rect.bottom());
        if let Some(rows) = &self.menu {
            panel.open(rows, to, 0.0, if up { 0.0 } else { row + GAP * s }, s);
            if let Some(m) = panel.menu {
                (width, height) = (width.max(m.right()), height.max(m.bottom()));
            }
        }
        Bar {
            width: width.max(1) as u32 + 1,
            height: height.max(1) as u32 + 1,
            buttons: panel.buttons(),
            panel,
        }
    }

    /// The translation over the text; `pm` covers the area.
    pub fn draw_over(&self, pm: &mut PixmapMut<'_>) {
        for (patch, _, _) in self.shown.iter().filter(|b| !b.2) {
            annotate::draw(pm, &in_bgra(patch));
        }
    }

    /// Paragraphs for the box beside the area, `width` wide, and its height; `None`: no text.
    pub fn beside(&self, width: f32, s: f32) -> Option<(Vec<Element>, u32)> {
        let (pad, line) = (10.0 * s, 27.0 * s);
        let mut y = pad;
        let mut out = Vec::new();
        for (_, text, _) in &self.shown {
            let room = [width - 2.0 * pad, line];
            let (text, w, h) = annotate::patch_layout(text, room, [room[0], 4000.0], 1);
            out.push(Element {
                clear: 0,
                kind: Kind::Patch(
                    Pt { x: pad, y },
                    Pt {
                        x: pad + w,
                        y: y + h,
                    },
                    text,
                    [240, 243, 248],
                ),
                color: PLATE,
                size: 5.0,
            });
            y += h;
        }
        (!out.is_empty()).then_some((out, (y + pad).ceil() as u32))
    }
}

pub fn draw_beside(pm: &mut PixmapMut<'_>, text: &[Element], s: f32) {
    let all = r(0.0, 0.0, pm.width() as f32, pm.height() as f32);
    if let Some(p) = rr(all, 10.0 * s) {
        let [r, g, b] = PLATE;
        pm.fill_path(
            &p,
            &paint([r, g, b, 255]),
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
    for e in text {
        annotate::draw(pm, &in_bgra(e));
    }
}

pub fn draw_bar(pm: &mut PixmapMut<'_>, bar: &Bar, hover: Option<Control>, s: f32) {
    live::draw_panel(pm, &bar.panel, hover, false, false, s);
}

/// Dashed frame along the edge of `pm`.
pub fn draw_edge(pm: &mut PixmapMut<'_>, paused: bool, s: f32) {
    let line = (2.0 * s).max(1.0);
    let (w, h) = (pm.width() as f32 - line, pm.height() as f32 - line);
    let Some(edge) = tiny_skia::Rect::from_xywh(line / 2.0, line / 2.0, w, h) else {
        return;
    };
    let color = if paused { [255, 255, 255, 102] } else { ORANGE };
    let dashed = Stroke {
        dash: StrokeDash::new(vec![8.0 * s, 6.0 * s], 0.0),
        ..stroke(line)
    };
    let path = PathBuilder::from_rect(edge);
    pm.stroke_path(&path, &paint(color), &dashed, Transform::identity(), None);
}

#[cfg(test)]
mod tests {
    use super::*;

    const RU: Lang = Lang {
        code: "ru",
        name: "Русский",
    };
    const EN: Lang = Lang {
        code: "en",
        name: "Английский",
    };

    fn langs(from: &str) -> Vec<LangRow> {
        let all = [EN, RU].into_iter().filter(|l| l.code != from);
        all.map(|lang| LangRow { lang, mb: 0 }).collect()
    }

    fn block(text: &str) -> Found {
        let (a, b) = (Pt { x: 0.0, y: 0.0 }, Pt { x: 90.0, y: 20.0 });
        Found::Block {
            at: [0; 4],
            patch: Element {
                clear: 0,
                kind: Kind::Patch(a, b, text.into(), [0; 3]),
                color: [255; 3],
                size: 5.0,
            },
            text: text.into(),
            same: false,
        }
    }

    #[test]
    fn a_read_replaces_the_text_at_once_and_the_bar_answers() {
        let mut a = Area::new("ru", false);
        let began = || Found::Began {
            from: EN,
            to: RU,
            blocks: 2,
        };
        assert!(!a.found(began()) && !a.found(block("раз")));
        assert!(a.beside(300.0, 1.0).is_none(), "half a read is not shown");
        assert!(a.found(block("два")));
        assert!(!a.found(began()) && !a.found(block("три")));
        assert_eq!(
            a.shown.len(),
            2,
            "the old text stays till the new one is ready"
        );
        let (text, height) = a.beside(300.0, 1.0).expect("text");
        assert!(text.len() == 2 && height >= 54);
        let press = |a: &mut Area, c| {
            let bar = a.bar(&langs(""), 2000.0, true, 1.0);
            let r = bar.buttons.iter().find(|b| b.1 == c).expect("button").0;
            let hit = bar.at(Point {
                x: r.left + 2,
                y: r.top + 2,
            });
            assert!(r.right() <= bar.width as i32 && r.bottom() <= bar.height as i32);
            a.press(hit, langs)
        };
        assert_eq!(press(&mut a, Control::Pause), Todo::Pause);
        assert!(a.paused && a.shown.is_empty());
        assert_eq!(press(&mut a, Control::Pause), Todo::Read(Act::Read));
        assert_eq!(press(&mut a, Control::Beside), Todo::Stay);
        assert!(a.beside && !a.asks());
        assert_eq!(press(&mut a, Control::Lang), Todo::Stay);
        assert!(a.menu.is_some());
        assert_eq!(press(&mut a, Control::SetLang(0)), Todo::Read(Act::Read));
        a.found(Found::Missing {
            what: "Модель".into(),
            mb: 105,
        });
        assert!(a.asks());
        assert_eq!(press(&mut a, Control::Fetch), Todo::Read(Act::Fetch));
        a.found(Found::Own { to: EN });
        assert_eq!(press(&mut a, Control::Force), Todo::Read(Act::Read));
        assert!(a.force);
        assert_eq!(press(&mut a, Control::Close), Todo::Close);
    }

    /// `SNAP_PREVIEW=<dir> cargo test -p snapling-scene render_area -- --ignored`
    #[test]
    #[ignore]
    fn render_area() {
        let dir = std::path::PathBuf::from(std::env::var("SNAP_PREVIEW").expect("SNAP_PREVIEW"));
        for (name, state) in [("on", 0), ("beside", 1), ("menu", 2), ("missing", 3)] {
            let mut a = Area::new("ru", state == 1);
            if state == 3 {
                a.found(Found::Missing {
                    what: "Нужна модель: Английский → Русский".into(),
                    mb: 105,
                });
            } else {
                a.found(Found::Began {
                    from: EN,
                    to: RU,
                    blocks: 1,
                });
                a.found(block("Моста больше нет. Пойдём по реке, пока не стемнело."));
            }
            if state == 2 {
                a.press(Some(Control::Lang), |_| langs(""));
            }
            let (w, h) = (760u32, 300u32);
            let mut all = tiny_skia::Pixmap::new(w, h).unwrap();
            all.fill(tiny_skia::Color::from_rgba8(80, 90, 70, 255));
            let mut put = |y: i32, part: tiny_skia::Pixmap| {
                let id = Transform::identity();
                all.draw_pixmap(20, y, part.as_ref(), &Default::default(), id, None);
            };
            let mut edge = tiny_skia::Pixmap::new(640, 90).unwrap();
            draw_edge(&mut edge.as_mut(), false, 1.0);
            a.draw_over(&mut edge.as_mut());
            put(10, edge);
            let mut y = 108;
            if let Some((text, h)) = a.beside(632.0, 1.0).filter(|_| a.beside) {
                let mut pm = tiny_skia::Pixmap::new(632, h).unwrap();
                draw_beside(&mut pm.as_mut(), &text, 1.0);
                put(y, pm);
                y += h as i32 + 8;
            }
            let bar = a.bar(&langs(""), 900.0, false, 1.0);
            let mut pm = tiny_skia::Pixmap::new(bar.width, bar.height).unwrap();
            draw_bar(&mut pm.as_mut(), &bar, Some(Control::Pause), 1.0);
            put(y, pm);
            let png = snapling_core::storage::encode_png(all.data(), w, h).unwrap();
            std::fs::write(dir.join(format!("area_{name}.png")), png).unwrap();
        }
    }
}
