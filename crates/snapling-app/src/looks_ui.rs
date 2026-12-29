//! Looks of arrows, labels and numbers in the editor's inspector. The samples come from the
//! export rasterizer, so they show what will be saved.

use crate::ui;
use eframe::egui::{
    self, Color32, ColorImage, Painter, Pos2, RichText, Shape, Stroke, TextureHandle,
    TextureOptions, vec2,
};
use egui_phosphor::regular as icon;
use snapling_core::annotate::{
    self, Align, ArrowStyle, Count, Dash, DrawStyle, Element, Head, Ink, Kind, Look, Pixmap, Pt,
    Route, StepStyle, TextLook, TextStyle,
};
use snapling_core::i18n::t;

const CELL: egui::Vec2 = vec2(49.0, 38.0);
const WIDTH: f32 = 216.0;

fn caption(ui: &mut egui::Ui, name: &str, value: &str) {
    let muted = ui::pal(ui.ctx()).muted;
    ui.horizontal(|ui| {
        ui.label(RichText::new(name).size(ui::TEXT_XS).color(muted));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(value).size(ui::TEXT_XS).color(muted));
        });
    });
}

/// A button with a sample of `e`, drawn in a cell twice its size on screen.
fn swatch(ui: &mut egui::Ui, slot: (&str, usize), e: &Element, on: bool, tip: &str) -> bool {
    let id = egui::Id::new(("look sample", slot));
    let kept = ui.data(|d| d.get_temp::<(Element, TextureHandle)>(id));
    let texture = match kept {
        Some((of, texture)) if of == *e => texture,
        _ => {
            let (w, h) = (CELL.x as u32 * 2, CELL.y as u32 * 2);
            let mut pm = Pixmap::new(w, h).expect("small sample");
            annotate::draw(&mut pm.as_mut(), e);
            let picture = ColorImage::from_rgba_premultiplied([w as usize, h as usize], pm.data());
            let texture = ui
                .ctx()
                .load_texture("look", picture, TextureOptions::LINEAR);
            ui.data_mut(|d| d.insert_temp(id, (e.clone(), texture.clone())));
            texture
        }
    };
    ui.spacing_mut().button_padding = vec2(0.0, 0.0);
    let picture = egui::Image::new(&texture).fit_to_exact_size(CELL);
    let button = egui::Button::image(picture).selected(on).corner_radius(9);
    let r = ui.add(button).on_hover_text(tip);
    r.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, true, on, tip));
    r.clicked()
}

fn grid<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    name: &'static str,
    all: &[T],
    now: &mut T,
    sample: impl Fn(T) -> Element,
    label: impl Fn(T) -> &'static str,
) {
    let gap = (WIDTH - 4.0 * CELL.x) / 3.0;
    let mut table = egui::Grid::new(name).num_columns(4);
    table = table.spacing([gap, 4.0]).min_col_width(CELL.x);
    table.show(ui, |ui| {
        for (i, &v) in all.iter().enumerate() {
            if swatch(ui, (name, i), &sample(v), v == *now, label(v)) {
                *now = v;
            }
            if i % 4 == 3 {
                ui.end_row();
            }
        }
    });
}

fn element(kind: Kind, color: [u8; 3], size: f32) -> Element {
    Element {
        kind,
        color,
        size,
        clear: 0,
    }
}

pub fn arrow(ui: &mut egui::Ui, style: &mut DrawStyle, new: bool) {
    let ink = ui::pal(ui.ctx()).text;
    let ink = [ink.r(), ink.g(), ink.b()];
    let sample = move |style: ArrowStyle, lift: f32| {
        let (a, b) = (
            Pt {
                x: 16.0,
                y: 38.0 + lift,
            },
            Pt {
                x: 82.0,
                y: 38.0 - lift,
            },
        );
        element(Kind::Arrow(a, b, style), ink, 6.0)
    };
    let none = ArrowStyle {
        head: Head::None,
        ..ArrowStyle::NEW
    };
    let a = &mut style.arrow;
    caption(ui, t("Наконечник"), a.head.label());
    let head = |head| sample(ArrowStyle { head, ..none }, 18.0);
    grid(ui, "heads", &Head::ENDS, &mut a.head, head, Head::label);
    caption(ui, t("Начало стрелки"), a.tail.label());
    let tail = |tail| sample(ArrowStyle { tail, ..none }, 18.0);
    grid(ui, "tails", &Head::STARTS, &mut a.tail, tail, Head::label);
    caption(ui, t("Линия"), a.dash.label());
    let dash = |dash| sample(ArrowStyle { dash, ..none }, 0.0);
    grid(ui, "dashes", Dash::EVERY, &mut a.dash, dash, Dash::label);
    // `None`: by hand.
    let mut way = (!style.free).then_some(style.arrow.route);
    let name = |r: Option<Route>| r.map_or_else(|| t("От руки"), Route::label);
    caption(ui, t("Форма"), name(way));
    let mut all: Vec<Option<Route>> = Route::EVERY.iter().copied().map(Some).collect();
    if new || style.free {
        all.push(None);
    }
    let route = |way: Option<Route>| match way {
        Some(route) => sample(ArrowStyle { route, ..none }, 18.0),
        None => {
            let at = |i: i32| {
                let k = i as f32 / 24.0;
                Pt {
                    x: 16.0 + 66.0 * k,
                    y: 38.0 - 22.0 * (k * 8.0).sin() * (1.0 - k * 0.3),
                }
            };
            element(Kind::Pen((0..=24).map(at).collect()), ink, 6.0)
        }
    };
    let before = way;
    grid(ui, "routes", &all, &mut way, route, name);
    if way != before {
        style.free = way.is_none();
        if let Some(route) = way {
            style.arrow.route = route;
            if route == Route::Arc && style.arrow.bend.abs() < 30 {
                style.arrow.bend = ArrowStyle::NEW.bend;
            }
        }
    }
    if way == Some(Route::Arc) {
        let muted = ui::pal(ui.ctx()).muted;
        let hint = t("Дугу гнёт ручка посередине: выбери стрелку и потяни.");
        ui.label(RichText::new(hint).size(ui::TEXT_XS).color(muted));
    }
}

pub fn text(ui: &mut egui::Ui, style: &mut DrawStyle, color: [u8; 3]) {
    caption(ui, t("Стиль"), style.text.style.label());
    let sample = |style| {
        let px = 30.0;
        let (w, h) = annotate::text_size_family("", "Aa", px);
        let at = Pt {
            x: 49.0 - w / 2.0,
            y: 38.0 - h / 2.0,
        };
        let look = TextLook {
            style,
            ..TextLook::default()
        };
        let kind = Kind::Text(at, "Aa".into(), "", None, look);
        // Undoes `annotate::text_px`.
        element(kind, color, (px - 14.0) / 4.0)
    };
    let all = TextStyle::EVERY;
    let now = &mut style.text.style;
    grid(ui, "text styles", all, now, sample, TextStyle::label);
    caption(ui, t("Шрифт"), "");
    let bundled = t("Встроенный");
    let name = |f: &'static str| if f.is_empty() { bundled } else { f };
    egui::ComboBox::from_id_salt("text font")
        .selected_text(name(style.font))
        .width(WIDTH)
        .height(320.0)
        .show_ui(ui, |ui| {
            let all = snapling_core::fonts::families();
            for f in std::iter::once("").chain(all.iter().copied()) {
                ui.selectable_value(&mut style.font, f, name(f));
            }
        });
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = (WIDTH - 5.0 * 36.0) / 4.0;
        let look = &mut style.text;
        let mut on = |glyph, on: bool, tip| ui::rail_button(ui, glyph, on, true, tip).clicked();
        look.bold ^= on(icon::TEXT_B, look.bold, t("Жирный"));
        look.italic ^= on(icon::TEXT_ITALIC, look.italic, t("Курсив"));
        let icons = [
            icon::TEXT_ALIGN_LEFT,
            icon::TEXT_ALIGN_CENTER,
            icon::TEXT_ALIGN_RIGHT,
        ];
        for (&align, glyph) in Align::EVERY.iter().zip(icons) {
            if on(glyph, look.align == align, align.label()) {
                look.align = align;
            }
        }
    });
}

pub fn step(ui: &mut egui::Ui, style: &mut DrawStyle, color: [u8; 3], number: &mut u32) {
    caption(ui, t("Вид"), style.step.label());
    let count = style.count;
    let sample = |style| {
        let lift = match style {
            StepStyle::Pin | StepStyle::Bubble => 6.0,
            _ => 0.0,
        };
        let at = Pt {
            x: 49.0,
            y: 38.0 - lift,
        };
        element(Kind::Step(at, 1, style, count, None), color, 2.0)
    };
    let all = StepStyle::EVERY;
    grid(ui, "steps", all, &mut style.step, sample, StepStyle::label);
    caption(ui, t("Чем нумеровать"), "");
    let now = Count::EVERY.iter().position(|c| *c == style.count);
    let items = ["1 2 3", "A B C", "I II III"];
    if let Some(i) = ui::segmented_w(ui, &items, now.unwrap_or(0), 30.0, Some(WIDTH)) {
        style.count = Count::EVERY[i];
    }
    ui.horizontal(|ui| {
        let muted = ui::pal(ui.ctx()).muted;
        ui.label(RichText::new(t("Номер")).size(ui::TEXT_XS).color(muted));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui::ghost_icon(ui, icon::PLUS, 30.0, t("Следующее число")).clicked() {
                *number = number.saturating_add(1);
            }
            ui.label(RichText::new(style.count.show(*number)).font(ui::semi(ui::TEXT_M)));
            if ui::ghost_icon(ui, icon::MINUS, 30.0, t("Предыдущее число")).clicked()
            {
                *number = number.saturating_sub(1).max(1);
            }
        });
    });
    let muted = ui::pal(ui.ctx()).muted;
    let hint = t("Клик ставит номер. Потяни от него, и появится указатель.");
    ui.label(RichText::new(hint).size(ui::TEXT_XS).color(muted));
}

/// The arrow being drawn, from the same pieces as the finished one.
pub fn arrow_preview(
    painter: &Painter,
    pts: &[Pt],
    el: &Element,
    style: ArrowStyle,
    k: f32,
    to_scr: &impl Fn(Pt) -> Pos2,
) {
    let [r, g, b] = el.color;
    let color = Color32::from_rgb(r, g, b);
    let map = |pts: Vec<Pt>| pts.into_iter().map(to_scr).collect::<Vec<_>>();
    for ink in annotate::arrow_ink(pts, el.size, style) {
        match ink {
            Ink::Stroke(pts, w) => {
                painter.add(Shape::line(map(pts), Stroke::new(w * k, color)));
            }
            Ink::Dashed(pts, w, dash) => {
                // Round caps are part of the finished line; here the dash itself is longer.
                let [on, off] = annotate::dash_steps(w, dash).map(|v| v * k);
                let line = Stroke::new(w * k, color);
                painter.extend(Shape::dashed_line(&map(pts), line, on + w * k, off - w * k));
            }
            Ink::Fill(pts) => {
                painter.add(Shape::convex_polygon(map(pts), color, Stroke::NONE));
            }
            Ink::Taper(points) => {
                for pair in annotate::taper_edges(&points).windows(2) {
                    let quad = vec![pair[0][0], pair[1][0], pair[1][1], pair[0][1]];
                    painter.add(Shape::convex_polygon(map(quad), color, Stroke::NONE));
                }
            }
        }
    }
}

/// The number being placed: the badge as the export paints it, its pointer in plain shapes, so
/// that the picture stays small however far it reaches.
pub fn step_preview(painter: &Painter, el: &Element, k: f32, to_scr: &impl Fn(Pt) -> Pos2) {
    let Kind::Step(c, n, style, count, to) = el.kind else {
        return;
    };
    if let Some(to) = to {
        let [r, g, b] = el.color;
        let r1 = annotate::step_radius(el.size, n, count);
        let way = annotate::pointer(c, to, r1).map(to_scr).to_vec();
        let edge = Stroke::new((r1 * 0.1).max(1.5) * k, Color32::WHITE);
        painter.add(Shape::convex_polygon(way, Color32::from_rgb(r, g, b), edge));
    }
    let mut badge = el.clone();
    badge.kind = Kind::Step(c, n, style, count, None);
    raster_preview(painter, &badge, to_scr);
}

fn raster_preview(painter: &Painter, el: &Element, to_scr: &impl Fn(Pt) -> Pos2) {
    let (a, b) = annotate::bounds(el);
    let (w, h) = ((b.x - a.x).ceil() + 2.0, (b.y - a.y).ceil() + 2.0);
    let Some(mut pm) = Pixmap::new(w.min(8192.0) as u32, h.min(8192.0) as u32) else {
        return;
    };
    let mut moved = el.clone();
    annotate::translate(&mut moved.kind, 1.0 - a.x, 1.0 - a.y);
    annotate::draw(&mut pm.as_mut(), &moved);
    let size = [pm.width() as usize, pm.height() as usize];
    let picture = ColorImage::from_rgba_premultiplied(size, pm.data());
    let texture = painter
        .ctx()
        .load_texture("live number", picture, TextureOptions::LINEAR);
    let corner = |x: f32, y: f32| to_scr(Pt { x, y });
    let rect = egui::Rect::from_two_pos(
        corner(a.x - 1.0, a.y - 1.0),
        corner(a.x - 1.0 + size[0] as f32, a.y - 1.0 + size[1] as f32),
    );
    let uv = egui::Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    painter.image(texture.id(), rect, uv, Color32::WHITE);
    // Its picture is needed until the frame is painted.
    painter
        .ctx()
        .data_mut(|d| d.insert_temp(egui::Id::new("live number"), texture));
}

/// Opacity in percent; returns whether it changed and whether a new change began.
pub fn opacity(ui: &mut egui::Ui, look: &mut Look) -> Option<bool> {
    let mut seen = 100 - look.clear;
    caption(ui, t("Непрозрачность"), &format!("{seen}%"));
    ui.spacing_mut().slider_width = WIDTH;
    let range = 100 - annotate::MAX_CLEAR..=100;
    let r = ui.add(egui::Slider::new(&mut seen, range).show_value(false));
    look.clear = 100 - seen;
    if r.drag_started() || r.clicked() {
        Some(true)
    } else {
        r.changed().then_some(false)
    }
}
