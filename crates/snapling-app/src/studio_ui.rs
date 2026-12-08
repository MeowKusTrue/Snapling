//! «Студио» in the cut window: the look of a studio recording, zoom pieces on the timeline and the
//! picture they make for the preview.
use crate::ui;
use eframe::egui::{self, Color32, Sense, Stroke, StrokeKind, vec2};
use snapling_core::i18n::t;
use snapling_core::studio::{self, Bg, Click, GRADIENTS, Look, Motion, Plan, Seg, Track};
use snapling_core::studio_comp::{Comp, Pointer};
use std::path::Path;

pub struct StudioUi {
    pub track: Track,
    pub look: Look,
    pub segs: Vec<Seg>,
    duration: f64,
    picked: Option<usize>,
    edge: Option<(usize, bool)>,
    motion: Motion,
    clicks: Vec<Click>,
    plan: Plan,
    comp: Option<Comp>,
}

fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

impl StudioUi {
    /// The studio of `video`, when its cursor log is beside it.
    pub fn load(video: &Path, duration: f64) -> Option<Self> {
        let track = Track::load(video)?;
        let look = Look::default();
        let segs = studio::from_clicks(&track.clicks(), duration);
        let (motion, plan) = Self::build(&track, &look, &segs, duration);
        Some(Self {
            clicks: track.clicks(),
            track,
            look,
            segs,
            duration,
            picked: None,
            edge: None,
            motion,
            plan,
            comp: None,
        })
    }

    fn build(track: &Track, look: &Look, segs: &[Seg], duration: f64) -> (Motion, Plan) {
        let motion = track.motion(look.smooth);
        let area = (track.w as f32, track.h as f32);
        let on = if look.zoom { segs } else { &[] };
        let plan = Plan::new(area, &motion, on, look.level, duration);
        (motion, plan)
    }

    fn changed(&mut self) {
        (self.motion, self.plan) = Self::build(&self.track, &self.look, &self.segs, self.duration);
        self.comp = None;
    }

    /// `rgba` of `w`×`h` shown at `at` seconds, with the look applied.
    pub fn compose(&mut self, at: f64, w: u32, h: u32, rgba: &[u8]) -> Option<Vec<u8>> {
        if !self.comp.as_ref().is_some_and(|c| c.fits(w, h)) {
            let area = (self.track.w as f32, self.track.h as f32);
            self.comp = Comp::new(w, h, area, &self.look, false);
        }
        let (x, y) = self.motion.at(at as f32);
        let pointer = Pointer {
            x,
            y,
            shape: self.motion.shape(at as f32),
        };
        let clicks = if self.look.ripple {
            &self.clicks[..]
        } else {
            &[]
        };
        let comp = self.comp.as_mut()?;
        Some(
            comp.draw(rgba, self.plan.at(at), at, Some(pointer), clicks)
                .to_vec(),
        )
    }

    /// The controls; `true` when something changed and the picture must be made again.
    pub fn panel(&mut self, ui: &mut egui::Ui, pos: f64) -> bool {
        let mut hit = false;
        let p = ui::pal(ui.ctx());
        ui.label(egui::RichText::new(t("Студио")).strong());
        ui.add_space(6.0);
        ui.label(egui::RichText::new(t("Фон")).color(p.muted));
        ui.horizontal_wrapped(|ui| {
            let l = &mut self.look;
            if ui.selectable_label(l.bg == Bg::None, t("Нет")).clicked() {
                l.bg = Bg::None;
                hit = true;
            }
            for (i, (a, b)) in GRADIENTS.iter().enumerate() {
                let (rect, r) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
                let mid = |k: usize| ((u16::from(a[k]) + u16::from(b[k])) / 2) as u8;
                let m = Color32::from_rgb(mid(0), mid(1), mid(2));
                let mut mesh = egui::Mesh::default();
                mesh.colored_vertex(rect.left_top(), rgb(*a));
                mesh.colored_vertex(rect.right_top(), m);
                mesh.colored_vertex(rect.left_bottom(), m);
                mesh.colored_vertex(rect.right_bottom(), rgb(*b));
                mesh.add_triangle(0, 1, 2);
                mesh.add_triangle(1, 3, 2);
                ui.painter().add(egui::Shape::mesh(mesh));
                if l.bg == Bg::Gradient(i) {
                    let ring = Stroke::new(2.0, ui::ACCENT);
                    ui.painter()
                        .rect_stroke(rect.expand(2.0), 4.0, ring, StrokeKind::Outside);
                }
                if r.clicked() {
                    l.bg = Bg::Gradient(i);
                    hit = true;
                }
            }
            let mut c = if let Bg::Solid(c) = l.bg {
                c
            } else {
                [32, 36, 48]
            };
            if ui.color_edit_button_srgb(&mut c).changed() {
                l.bg = Bg::Solid(c);
                hit = true;
            }
        });
        ui.add_space(8.0);
        let l = &mut self.look;
        let framed = l.bg != Bg::None;
        ui.add_enabled_ui(framed, |ui| {
            hit |= ui
                .add(
                    egui::Slider::new(&mut l.pad, 0.0..=20.0)
                        .text(t("Отступ"))
                        .suffix(" %"),
                )
                .changed();
            hit |= ui
                .add(egui::Slider::new(&mut l.radius, 0.0..=48.0).text(t("Скругление")))
                .changed();
            hit |= ui.checkbox(&mut l.shadow, t("Тень")).changed();
        });
        ui.add_space(6.0);
        hit |= ui
            .add(
                egui::Slider::new(&mut l.cursor, 1.0..=3.0)
                    .step_by(0.25)
                    .text(t("Размер курсора"))
                    .suffix("×"),
            )
            .changed();
        hit |= ui.checkbox(&mut l.smooth, t("Сглаживать курсор")).changed();
        hit |= ui.checkbox(&mut l.ripple, t("Кольца кликов")).changed();
        ui.add_space(6.0);
        hit |= ui.checkbox(&mut l.zoom, t("Авто-зум к кликам")).changed();
        ui.add_enabled_ui(l.zoom, |ui| {
            hit |= ui
                .add(
                    egui::Slider::new(&mut l.level, 1.25..=4.0)
                        .step_by(0.25)
                        .text(t("Увеличение"))
                        .suffix("×"),
                )
                .changed();
        });
        ui.horizontal_wrapped(|ui| {
            if ui::tone(ui, t("Добавить зум"), None, ui::BTN_S).clicked() {
                studio::add_at(&mut self.segs, pos, self.duration);
                self.picked = None;
                hit = true;
            }
            ui.add_enabled_ui(self.picked.is_some(), |ui| {
                if ui::tone(ui, t("Удалить зум"), None, ui::BTN_S).clicked()
                    && let Some(i) = self.picked.take()
                {
                    self.segs.remove(i);
                    hit = true;
                }
            });
            if ui::tone(ui, t("Зум по кликам"), None, ui::BTN_S).clicked() {
                self.segs = studio::from_clicks(&self.clicks, self.duration);
                self.picked = None;
                hit = true;
            }
        });
        if hit {
            self.changed();
        }
        hit
    }

    /// The row of zoom pieces under the timeline: click one to pick it, drag its ends to move
    /// them. `true` when they moved.
    pub fn blocks(&mut self, ui: &mut egui::Ui, pos: f64) -> bool {
        let p = ui::pal(ui.ctx());
        let (rect, r) =
            ui.allocate_exact_size(vec2(ui.available_width(), 16.0), Sense::click_and_drag());
        let end = self.duration.max(1e-3);
        let x = |s: f64| rect.left() + rect.width() * (s / end) as f32;
        let sec = |px: f32| f64::from((px - rect.left()) / rect.width().max(1.0)) * end;
        let mut moved = false;
        if let Some(at) = r.interact_pointer_pos() {
            if r.drag_started() || r.clicked() {
                let near = |a: f64| (x(a) - at.x).abs() < 6.0;
                self.edge = None;
                self.picked = self
                    .segs
                    .iter()
                    .position(|s| at.x >= x(s.start) && at.x <= x(s.end));
                if r.drag_started() {
                    for (i, s) in self.segs.iter().enumerate() {
                        if near(s.start) {
                            self.edge = Some((i, true));
                        } else if near(s.end) {
                            self.edge = Some((i, false));
                        }
                    }
                    if let Some((i, _)) = self.edge {
                        self.picked = Some(i);
                    }
                }
            }
            if let Some((i, start)) = self.edge
                && r.dragged()
            {
                studio::set_edge(&mut self.segs, i, start, sec(at.x), self.duration);
                moved = true;
            }
        }
        if r.drag_stopped() {
            self.edge = None;
        }
        let paint = ui.painter();
        paint.rect_filled(rect, 4.0, p.line);
        for (i, s) in self.segs.iter().enumerate() {
            let block = egui::Rect::from_x_y_ranges(x(s.start)..=x(s.end), rect.y_range());
            let fill = if self.picked == Some(i) {
                ui::ACCENT
            } else {
                ui::ACCENT.gamma_multiply(0.55)
            };
            paint.rect_filled(block, 4.0, fill);
            for e in [block.left(), block.right()] {
                let grip = egui::Rect::from_center_size(
                    egui::pos2(e, rect.center().y),
                    vec2(3.0, rect.height() - 6.0),
                );
                paint.rect_filled(grip, 1.5, Color32::WHITE);
            }
        }
        let line = egui::Rect::from_x_y_ranges(x(pos) - 1.0..=x(pos) + 1.0, rect.y_range());
        paint.rect_filled(line, 1.0, p.text);
        if moved {
            self.changed();
        }
        moved
    }
}
