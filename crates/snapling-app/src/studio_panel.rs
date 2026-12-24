//! The side panel of the studio: tabs, pickers drawn by the real compositor, sliders.
use crate::studio_timeline::Pick;
use crate::studio_ui::{StudioUi, ease, moves};
use crate::studio_words::Speech;
use crate::ui::{self, ACCENT};
use eframe::egui::{
    self, Align, Align2, Color32, FontId, Frame, Layout, Margin, Rect, Response, RichText, Sense,
    Stroke, StrokeKind, TextureHandle, TextureOptions, Vec2, pos2, vec2,
};
use egui_phosphor::regular as icon;
use snapling_core::i18n::{n, t};
use snapling_core::look::{
    self, Bg, CapMotion, CapStyle, Caps, ClickFx, CursorStyle, Format, Look, Word,
};
use snapling_core::studio::{self, Click, Sample, Shape, Track};
use snapling_core::studio_comp::{Comp, Moment};
use snapling_core::zoom::View;
use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::path::Path;
use std::time::{Duration, Instant};

pub const WIDTH: f32 = 288.0;
pub const RAIL: f32 = 64.0;
/// Pixels of a picker picture, twice the points of its cell.
const W: u32 = 152;
const H: u32 = 104;
const CELL_H: f32 = 52.0;
const FRAME: Duration = Duration::from_millis(33);
const LOOP: f64 = 2.4;

#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    Bg,
    Cursor,
    Zoom,
    Cam,
    Text,
}

const TABS: [(Tab, &str, &str); 5] = [
    (Tab::Bg, icon::IMAGE, n("Фон")),
    (Tab::Cursor, icon::CURSOR, n("Курсор")),
    (Tab::Zoom, icon::MAGNIFYING_GLASS_PLUS, n("Зум")),
    (Tab::Cam, icon::USER, n("Камера")),
    (Tab::Text, icon::SUBTITLES, n("Текст")),
];

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Bg,
    Cursor,
    Click,
    Caps,
}

/// One picture of a picker: the look it shows and how it moves under the pointer.
struct Demo {
    key: String,
    sort: Sort,
    look: Look,
    moves: bool,
}

impl Demo {
    fn bg(bg: &Bg) -> Self {
        Self {
            key: format!("{bg:?}"),
            sort: Sort::Bg,
            moves: bg.live() && *bg != Bg::Blur,
            look: Look {
                bg: bg.clone(),
                pad: 16.0,
                radius: 40.0,
                ..Look::default()
            },
        }
    }

    fn cursor(style: CursorStyle, tint: [u8; 3]) -> Self {
        Self {
            key: format!("{style:?}{tint:?}"),
            sort: Sort::Cursor,
            moves: true,
            look: Look {
                bg: Bg::None,
                style,
                tint,
                ..Look::default()
            },
        }
    }

    fn click(click: ClickFx, tint: [u8; 3]) -> Self {
        Self {
            key: format!("click {click:?}{tint:?}"),
            sort: Sort::Click,
            moves: click != ClickFx::None,
            look: Look {
                bg: Bg::None,
                click,
                click_tint: tint,
                ..Look::default()
            },
        }
    }

    fn caps(style: CapStyle, motion: CapMotion, tint: [u8; 3]) -> Self {
        Self {
            key: format!("caps {style:?}{motion:?}{tint:?}"),
            sort: Sort::Caps,
            moves: true,
            look: Look {
                bg: Bg::None,
                caps: Caps {
                    on: true,
                    style,
                    motion,
                    size: 4.6,
                    words: 2,
                    y: 0.5,
                    tint,
                },
                ..Look::default()
            },
        }
    }

    /// The moment to show: `None` for the resting picture, else seconds under the pointer.
    fn at(&self, hovered: Option<f64>) -> f64 {
        match self.sort {
            Sort::Bg => hovered.unwrap_or(0.0),
            Sort::Cursor => LOOP + hovered.map_or(0.0, |s| s % LOOP),
            Sort::Click => hovered.map_or(0.42, |s| s % 1.4),
            Sort::Caps => hovered.map_or(0.85, |s| s % 1.9),
        }
    }

    fn picture(&self, time: f64, held: &mut Option<(String, Comp)>) -> Option<egui::ColorImage> {
        let (w, h) = (W as f32, H as f32);
        if held.as_ref().is_none_or(|c| c.0 != self.key) {
            let comp = Comp::new((W, H), (W, H), (w, h), 2.0, &self.look, false)?;
            *held = Some((self.key.clone(), comp));
        }
        let colors = self.look.bg == Bg::Blur;
        let mut frame = Vec::with_capacity((W * H * 4) as usize);
        for i in 0..W * H {
            let (x, y) = ((i % W) as f32 / w, (i / W) as f32 / h);
            let mix = |a: f32, b: f32, k: f32| (a + (b - a) * k) as u8;
            let px = match self.sort {
                Sort::Bg if colors => [mix(201., 63., x), mix(139., 110., x), mix(75., 140., x)],
                Sort::Bg => [0x20, 0x24, 0x2B],
                Sort::Caps => [mix(91., 38., y), mix(107., 48., y), mix(98., 44., y)],
                _ => [0x2A, 0x2C, 0x31],
            };
            frame.extend_from_slice(&[px[0], px[1], px[2], 255]);
        }
        let still = self.sort != Sort::Cursor;
        let track = Track {
            w: W,
            h: H,
            scale: 1.0,
            samples: (0..=(LOOP * 2.0 * 60.0) as u32)
                .map(|i| {
                    let a = f64::from(i) / 60.0 / LOOP * std::f64::consts::TAU;
                    let (sx, sy) = if still {
                        (0.0, 0.0)
                    } else {
                        (0.24 * a.sin(), 0.14 * (a * 2.0).sin())
                    };
                    Sample {
                        t_ms: i * 1000 / 60,
                        x: (f64::from(W) * (0.46 + sx)) as i32,
                        y: (f64::from(H) * (0.36 + sy)) as i32,
                        buttons: 0,
                        shape: if matches!(self.sort, Sort::Bg | Sort::Caps) {
                            Shape::Hidden
                        } else {
                            Shape::Arrow
                        },
                    }
                })
                .collect(),
        };
        let motion = track.motion(false);
        let clicks = [Click {
            t: 0.2,
            x: w * 0.46,
            y: h * 0.36,
        }];
        let word = |start, end, text: &str| Word {
            start,
            end,
            text: text.into(),
        };
        let words = [word(0.1, 0.5, t("это")), word(0.6, 1.1, t("просто"))];
        let moment = Moment {
            t: time,
            view: View {
                x: 0.0,
                y: 0.0,
                w,
                h,
            },
            motion: &motion,
            clicks: if self.sort == Sort::Click {
                &clicks[..]
            } else {
                &[]
            },
            words: if self.sort == Sort::Caps {
                &words[..]
            } else {
                &[]
            },
            cam: None,
        };
        let mut out = Vec::new();
        held.as_mut()?.1.draw_into(&frame, &moment, &mut out);
        let size = [W as usize, H as usize];
        Some(egui::ColorImage::from_rgba_unmultiplied(size, &out))
    }
}

pub struct Panel {
    pub tab: Tab,
    turned: Instant,
    cells: HashMap<String, TextureHandle>,
    /// The picture under the pointer and since when.
    hover: Option<(String, Instant)>,
    comp: Option<(String, Comp)>,
    /// Pictures that may still be made in this frame.
    budget: u32,
    pub speech: Speech,
}

/// A titled part of a tab with a line under it.
pub fn section(ui: &mut egui::Ui, title: &str, right: &str, body: impl FnOnce(&mut egui::Ui)) {
    let p = ui::pal(ui.ctx());
    ui.add_space(16.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).font(ui::semi(ui::TEXT_S)));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui::short(ui, RichText::new(right).size(ui::TEXT_XS).color(p.muted));
        });
    });
    ui.add_space(4.0);
    ui.vertical(body);
    ui.add_space(12.0);
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(line, 0.0, p.line);
}

/// A thin orange rail of `width` with a round handle.
pub fn rail(
    ui: &mut egui::Ui,
    v: &mut f32,
    range: RangeInclusive<f32>,
    step: f64,
    width: f32,
) -> Response {
    ui.scope(|ui| {
        let p = ui::pal(ui.ctx());
        let s = ui.spacing_mut();
        (s.slider_width, s.slider_rail_height, s.interact_size.y) = (width, 4.0, 16.0);
        ui.visuals_mut().selection.bg_fill = ACCENT;
        let (a, b) = (*range.start(), *range.end());
        let r = ui.add(
            egui::Slider::new(v, range)
                .step_by(step)
                .show_value(false)
                .trailing_fill(true)
                .handle_shape(egui::style::HandleShape::Circle),
        );
        let edge = r.rect.height() / 2.5;
        let k = ((*v - a) / (b - a)).clamp(0.0, 1.0);
        let x = egui::lerp((r.rect.left() + edge)..=(r.rect.right() - edge), k);
        let grow = ease(ui.ctx(), r.id.with("grow"), r.hovered() || r.dragged());
        let fill = if ui.is_enabled() { p.text } else { p.muted };
        ui.painter()
            .circle_filled(pos2(x, r.rect.center().y), 6.5 + grow, fill);
        r
    })
    .inner
}

fn slider(
    ui: &mut egui::Ui,
    title: &str,
    value: String,
    v: &mut f32,
    range: RangeInclusive<f32>,
    step: f64,
) {
    let p = ui::pal(ui.ctx());
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).color(p.soft));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let text = RichText::new(value).font(ui::mono(ui::TEXT_XS));
            ui.label(text.color(p.muted));
        });
    });
    let width = ui.available_width();
    let r = rail(ui, v, range, step, width);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Slider, true, title));
    ui.add_space(4.0);
}

fn switch(ui: &mut egui::Ui, title: &str, on: &mut bool) {
    let p = ui::pal(ui.ctx());
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let r = ui::toggle(ui, on);
            let on = *on;
            r.widget_info(|| {
                egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, on, title)
            });
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui::short(ui, RichText::new(title).color(p.soft));
            });
        });
    });
}

fn tint(ui: &mut egui::Ui, title: &str, c: &mut [u8; 3]) {
    let p = ui::pal(ui.ctx());
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).color(p.soft));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.color_edit_button_srgb(c);
        });
    });
}

fn hint(ui: &mut egui::Ui, text: &str) {
    let p = ui::pal(ui.ctx());
    ui::wrapped(ui, RichText::new(text).size(ui::TEXT_XS).color(p.muted));
}

fn times(v: f32) -> String {
    format!("{v}×")
}

fn percent(v: f32) -> String {
    format!("{:.0} %", v * 100.0)
}

/// Frames of a choice: an orange one when `on`, a thin one under the pointer.
fn ring(ui: &egui::Ui, r: &Response, rect: Rect, on: bool) {
    let p = ui::pal(ui.ctx());
    let k = ease(ui.ctx(), r.id.with("ring"), on);
    let over = ease(ui.ctx(), r.id.with("over"), r.hovered());
    let thin = Stroke::new(1.0, p.soft.gamma_multiply(over * 0.8));
    let paint = ui.painter();
    paint.rect_stroke(rect, 8.0, thin, StrokeKind::Outside);
    let line = Stroke::new(2.0, ACCENT.gamma_multiply(k));
    paint.rect_stroke(rect.expand(1.0 + k), 10.0, line, StrokeKind::Outside);
    ui::focus_ring(ui, r, rect, 8.0);
}

fn grid(ui: &mut egui::Ui, n: usize, mut each: impl FnMut(&mut egui::Ui, usize, Vec2)) {
    let size = vec2(((ui.available_width() - 16.0) / 3.0).floor(), CELL_H);
    for from in (0..n).step_by(3) {
        ui.horizontal(|ui| {
            for i in from..(from + 3).min(n) {
                each(ui, i, size);
            }
        });
    }
}

impl Panel {
    pub fn new(src: &Path) -> Self {
        let tab = if cfg!(debug_assertions) {
            std::env::var("SNAP_TAB")
                .ok()
                .and_then(|n| n.parse::<usize>().ok())
                .and_then(|n| TABS.get(n))
                .map_or(Tab::Bg, |t| t.0)
        } else {
            Tab::Bg
        };
        Self {
            tab,
            turned: Instant::now(),
            cells: HashMap::new(),
            hover: None,
            comp: None,
            budget: 0,
            speech: Speech::new(src),
        }
    }

    pub fn open(&mut self, tab: Tab) {
        if self.tab != tab {
            (self.tab, self.turned) = (tab, Instant::now());
        }
    }

    /// The column of tabs.
    pub fn tabs(&mut self, ui: &mut egui::Ui) {
        let p = ui::pal(ui.ctx());
        ui.spacing_mut().item_spacing.y = 4.0;
        for (tab, glyph, name) in TABS {
            let size = vec2(ui.available_width(), 52.0);
            let (rect, r) = ui.allocate_exact_size(size, Sense::click());
            let on = ease(ui.ctx(), r.id.with("on"), self.tab == tab);
            let over = ease(ui.ctx(), r.id.with("over"), r.hovered());
            let fill = p.text.gamma_multiply((0.09 * on).max(0.05 * over));
            let color = p.muted.lerp_to_gamma(p.text, on.max(over * 0.5));
            let paint = ui.painter();
            paint.rect_filled(rect, 8.0, fill);
            let mid = rect.center();
            let (mid_glyph, mid_name) = (mid - vec2(0.0, 9.0), mid + vec2(0.0, 13.0));
            paint.text(
                mid_glyph,
                Align2::CENTER_CENTER,
                glyph,
                ui::icon_font(20.0),
                color,
            );
            let font = FontId::proportional(11.0);
            paint.text(mid_name, Align2::CENTER_CENTER, t(name), font, color);
            ui::focus_ring(ui, &r, rect, 8.0);
            r.widget_info(|| {
                let on = self.tab == tab;
                egui::WidgetInfo::selected(egui::WidgetType::Button, true, on, t(name))
            });
            if r.clicked() {
                self.open(tab);
            }
        }
    }

    /// The open tab; the answer is where a click on a subtitle line asked to go. `srt` asks for
    /// the subtitle file.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        s: &mut StudioUi,
        pick: &mut Pick,
        pos: f64,
        srt: &mut bool,
    ) -> Option<f64> {
        self.budget = 2;
        let k = (self.turned.elapsed().as_secs_f32() / 0.16).min(1.0);
        if k < 1.0 && moves() {
            ui.set_opacity(1.0 - (1.0 - k).powi(3));
            ui.ctx().request_repaint();
        }
        let mut seek = None;
        egui::ScrollArea::vertical()
            .id_salt(("studio-tab", self.tab as u8))
            .auto_shrink(false)
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin::symmetric(20, 0))
                    .show(ui, |ui| match self.tab {
                        Tab::Bg => self.bg(ui, s),
                        Tab::Cursor => self.cursor(ui, s),
                        Tab::Zoom => zoom(ui, s, pick, pos),
                        Tab::Cam => cam(ui, s),
                        Tab::Text => {
                            self.text(ui, s);
                            seek = self.speech.show(ui, s, pick, pos, srt);
                        }
                    });
            });
        seek
    }

    fn cell(&mut self, ui: &mut egui::Ui, size: Vec2, demo: &Demo, on: bool, title: &str) -> bool {
        let ctx = ui.ctx().clone();
        let p = ui::pal(&ctx);
        let (rect, r) = ui.allocate_exact_size(size, Sense::click());
        if !ui.is_rect_visible(rect) {
            return r.clicked();
        }
        let hovered = r.hovered() && demo.moves && moves();
        let was = self.hover.as_ref().is_some_and(|h| h.0 == demo.key);
        let mut shot = None;
        if hovered {
            if !was {
                let new = (demo.key.clone(), Instant::now());
                if let Some(old) = self.hover.replace(new) {
                    self.cells.remove(&old.0);
                }
            }
            let since = self
                .hover
                .as_ref()
                .map_or(0.0, |h| h.1.elapsed().as_secs_f64());
            shot = demo.picture(demo.at(Some(since)), &mut self.comp);
            ctx.request_repaint_after(FRAME);
        } else if was {
            self.hover = None;
            shot = demo.picture(demo.at(None), &mut self.comp);
        } else if !self.cells.contains_key(&demo.key) {
            if self.budget > 0 {
                self.budget -= 1;
                shot = demo.picture(demo.at(None), &mut self.comp);
            } else {
                ctx.request_repaint();
            }
        }
        if let Some(img) = shot {
            // Colours dragged in the picker leave pictures behind.
            if self.cells.len() > 120 {
                self.cells.clear();
            }
            match self.cells.get_mut(&demo.key) {
                Some(tex) => tex.set(img, TextureOptions::LINEAR),
                None => {
                    let tex = ctx.load_texture("pick", img, TextureOptions::LINEAR);
                    self.cells.insert(demo.key.clone(), tex);
                }
            }
        }
        match self.cells.get(&demo.key) {
            Some(tex) => egui::Image::new((tex.id(), rect.size()))
                .corner_radius(8)
                .paint_at(ui, rect),
            None => {
                ui.painter().rect_filled(rect, 8.0, p.ghost);
            }
        }
        ring(ui, &r, rect, on);
        r.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, on, title)
        });
        r.on_hover_text(title).clicked()
    }

    fn bg(&mut self, ui: &mut egui::Ui, s: &mut StudioUi) {
        let p = ui::pal(ui.ctx());
        let named = |list: &[Bg], bg: &Bg| {
            if list.contains(bg) { t(bg.title()) } else { "" }
        };
        section(
            ui,
            t("Живые фоны"),
            named(&Bg::LIVE, &s.look.bg),
            |ui| {
                grid(ui, Bg::LIVE.len(), |ui, i, size| {
                    let bg = &Bg::LIVE[i];
                    let on = s.look.bg == *bg;
                    if self.cell(ui, size, &Demo::bg(bg), on, t(bg.title())) {
                        s.look.bg = bg.clone();
                    }
                });
                ui.add_space(4.0);
                switch(ui, t("Живой фон"), &mut s.look.alive);
            },
        );
        section(
            ui,
            t("Обычные фоны"),
            named(&Bg::STILL, &s.look.bg),
            |ui| {
                grid(ui, Bg::STILL.len() + 1, |ui, i, size| {
                    if let Some(bg) = Bg::STILL.get(i) {
                        let on = s.look.bg == *bg;
                        if self.cell(ui, size, &Demo::bg(bg), on, t(bg.title())) {
                            s.look.bg = bg.clone();
                        }
                        return;
                    }
                    let tip = t("Выбрать картинку или перетащить её в окно");
                    if matches!(s.look.bg, Bg::Image(_)) {
                        if self.cell(ui, size, &Demo::bg(&s.look.bg), true, tip)
                            && let Some(file) = snapling_win::pick_image()
                        {
                            s.look.bg = Bg::Image(file);
                        }
                    } else {
                        let (rect, r) = ui.allocate_exact_size(size, Sense::click());
                        let dash = Stroke::new(1.0, p.muted);
                        let box_ = rect.shrink(0.5);
                        let path = [
                            box_.left_top(),
                            box_.right_top(),
                            box_.right_bottom(),
                            box_.left_bottom(),
                            box_.left_top(),
                        ];
                        ui.painter()
                            .extend(egui::Shape::dashed_line(&path, dash, 4.0, 3.0));
                        let font = FontId::proportional(ui::TEXT_XS);
                        let mid = rect.center();
                        ui.painter()
                            .text(mid, Align2::CENTER_CENTER, t("Картинка"), font, p.soft);
                        if r.on_hover_text(tip).clicked()
                            && let Some(file) = snapling_win::pick_image()
                        {
                            s.look.bg = Bg::Image(file);
                        }
                    }
                });
            },
        );
        section(ui, t("Ровные цвета"), "", |ui| {
            ui.horizontal_wrapped(|ui| {
                let side = Vec2::splat(34.0);
                let none = s.look.bg == Bg::None;
                let (rect, r) = ui.allocate_exact_size(side, Sense::click());
                ui::outline(ui, rect, 8.0);
                let font = FontId::proportional(11.0);
                let mid = rect.center();
                ui.painter()
                    .text(mid, Align2::CENTER_CENTER, t("Нет"), font, p.muted);
                ring(ui, &r, rect, none);
                let tip = t("Без фона");
                r.widget_info(|| {
                    egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, none, tip)
                });
                if r.on_hover_text(tip).clicked() {
                    s.look.bg = Bg::None;
                }
                for c in Bg::SOLID {
                    let (rect, r) = ui.allocate_exact_size(side, Sense::click());
                    let fill = Color32::from_rgb(c[0], c[1], c[2]);
                    ui.painter().rect_filled(rect, 8.0, fill);
                    ui::outline(ui, rect, 8.0);
                    let on = s.look.bg == Bg::Solid(c);
                    ring(ui, &r, rect, on);
                    let name = format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2]);
                    r.widget_info(|| {
                        egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, on, &name)
                    });
                    if r.on_hover_text(name).clicked() {
                        s.look.bg = Bg::Solid(c);
                    }
                }
                let plus = ui::ghost_icon(ui, icon::PLUS, 32.0, t("Свой цвет"));
                egui::Popup::menu(&plus)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        let now = match s.look.bg {
                            Bg::Solid(c) => c,
                            _ => Bg::SOLID[0],
                        };
                        let mut c = Color32::from_rgb(now[0], now[1], now[2]);
                        let alpha = egui::color_picker::Alpha::Opaque;
                        if egui::color_picker::color_picker_color32(ui, &mut c, alpha) {
                            s.look.bg = Bg::Solid([c.r(), c.g(), c.b()]);
                        }
                    });
            });
        });
        section(ui, t("Кадр"), "", |ui| {
            ui.add_enabled_ui(s.look.bg != Bg::None, |ui| {
                let l = &mut s.look;
                let text = format!("{:.0} %", l.pad);
                slider(ui, t("Отступ"), text, &mut l.pad, 0.0..=20.0, 1.0);
                let text = format!("{:.0}", l.radius);
                slider(ui, t("Скругление"), text, &mut l.radius, 0.0..=48.0, 1.0);
                switch(ui, t("Тень"), &mut l.shadow);
            });
            if ui::ghost_text(ui, t("Сбросить фон"), ui::BTN_S).clicked() {
                let d = Look::default();
                let l = &mut s.look;
                (l.bg, l.alive, l.shadow) = (d.bg, d.alive, d.shadow);
                (l.pad, l.radius) = (d.pad, d.radius);
            }
        });
    }

    fn cursor(&mut self, ui: &mut egui::Ui, s: &mut StudioUi) {
        section(ui, t("Курсор"), t(s.look.style.title()), |ui| {
            let l = &mut s.look;
            grid(ui, CursorStyle::ALL.len(), |ui, i, size| {
                let style = CursorStyle::ALL[i];
                let demo = Demo::cursor(style, l.tint);
                if self.cell(ui, size, &demo, l.style == style, t(style.title())) {
                    l.style = style;
                }
            });
            ui.add_space(4.0);
            let text = times(l.cursor);
            slider(ui, t("Размер"), text, &mut l.cursor, 1.0..=3.0, 0.25);
            if l.style == CursorStyle::Tinted {
                tint(ui, t("Цвет"), &mut l.tint);
            }
            switch(ui, t("Сглаживать движение"), &mut l.smooth);
            switch(ui, t("Прятать без движения"), &mut l.hide_idle);
        });
        section(
            ui,
            t("Эффект клика"),
            t(s.look.click.title()),
            |ui| {
                let l = &mut s.look;
                grid(ui, ClickFx::ALL.len(), |ui, i, size| {
                    let fx = ClickFx::ALL[i];
                    let demo = Demo::click(fx, l.click_tint);
                    if self.cell(ui, size, &demo, l.click == fx, t(fx.title())) {
                        l.click = fx;
                    }
                });
                ui.add_space(4.0);
                ui.add_enabled_ui(l.click != ClickFx::None, |ui| {
                    let text = percent(l.click_power);
                    slider(ui, t("Сила"), text, &mut l.click_power, 0.5..=2.0, 0.1);
                    tint(ui, t("Цвет"), &mut l.click_tint);
                });
            },
        );
    }

    fn text(&mut self, ui: &mut egui::Ui, s: &mut StudioUi) {
        section(
            ui,
            t("Субтитры"),
            t(s.look.caps.style.title()),
            |ui| {
                let c = &mut s.look.caps;
                switch(ui, t("Показывать"), &mut c.on);
                grid(ui, CapStyle::ALL.len(), |ui, i, size| {
                    let style = CapStyle::ALL[i];
                    let demo = Demo::caps(style, c.motion, c.tint);
                    if self.cell(ui, size, &demo, c.style == style, t(style.title())) {
                        c.style = style;
                    }
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let p = ui::pal(ui.ctx());
                    ui.label(RichText::new(t("Появление")).color(p.soft));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        egui::ComboBox::from_id_salt("caps-motion")
                            .selected_text(t(c.motion.title()))
                            .show_ui(ui, |ui| {
                                for m in CapMotion::ALL {
                                    ui.selectable_value(&mut c.motion, *m, t(m.title()));
                                }
                            });
                    });
                });
                let text = percent(c.size);
                slider(ui, t("Размер"), text, &mut c.size, 0.5..=2.0, 0.05);
                let mut words = c.words as f32;
                let text = c.words.to_string();
                slider(ui, t("Слов сразу"), text, &mut words, 1.0..=8.0, 1.0);
                c.words = words as u32;
                tint(ui, t("Цвет"), &mut c.tint);
                hint(ui, t("Высоту можно потянуть прямо на видео"));
            },
        );
    }
}

fn zoom(ui: &mut egui::Ui, s: &mut StudioUi, pick: &mut Pick, pos: f64) {
    section(ui, t("Зум"), "", |ui| {
        switch(ui, t("Приближать"), &mut s.look.zoom);
        ui.add_enabled_ui(s.look.zoom, |ui| {
            let l = &mut s.look;
            let text = times(l.level);
            slider(ui, t("Увеличение"), text, &mut l.level, 1.25..=4.0, 0.25);
        });
        ui.horizontal_wrapped(|ui| {
            if ui::tone(ui, t("Добавить зум"), None, ui::BTN_S).clicked() {
                studio::add_at(&mut s.segs, pos, s.duration);
                s.look.zoom = true;
                *pick = Pick::None;
            }
            if let Pick::Zoom(i) = *pick
                && i < s.segs.len()
                && ui::tone(ui, t("Удалить зум"), None, ui::BTN_S).clicked()
            {
                s.segs.remove(i);
                *pick = Pick::None;
            }
            if ui::tone(ui, t("Зум по кликам"), None, ui::BTN_S)
                .on_hover_text(t("Расставить блоки заново по кликам записи"))
                .clicked()
            {
                s.segs = studio::from_clicks(&s.clicks, s.duration);
                *pick = Pick::None;
            }
        });
        hint(ui, t("Блоки зума двигаются на дорожке под видео"));
    });
}

fn cam(ui: &mut egui::Ui, s: &mut StudioUi) {
    let have = s.cam.is_some();
    section(ui, t("Камера"), "", |ui| {
        if !have {
            let text = t(
                "У этой записи нет видео камеры. Включите «Отдельным файлом» в настройках: «Звук и камера».",
            );
            return hint(ui, text);
        }
        let c = &mut s.look.cam;
        switch(ui, t("Показывать"), &mut c.on);
        ui.add_enabled_ui(c.on, |ui| {
            let text = percent(c.size);
            slider(ui, t("Размер"), text, &mut c.size, 0.1..=0.6, 0.01);
        });
        hint(ui, t("Круг можно потянуть прямо на видео"));
    });
    if s.look.format == Format::Wide {
        return;
    }
    section(ui, t("Расположение"), "", |ui| {
        for l in look::Layout::ALL {
            let on = have || *l != look::Layout::CamTop;
            ui.add_enabled_ui(on, |ui| {
                ui.radio_value(&mut s.look.layout, *l, t(l.title()));
            });
        }
    });
}
