//! Transparent GPU-backed pin on Unix; RGB-only softbuffer cannot blend with the desktop.
use crate::ui;
use eframe::egui::{
    self, Align2, Color32, ColorImage, Rect, Sense, Stroke, StrokeKind, TextureHandle,
    TextureOptions, vec2,
};
use egui_phosphor::regular::{COPY, X};
use snapling_overlay::Shot;

pub fn run(shot: Shot) -> Result<(), String> {
    let size = [shot.width as f32, shot.height as f32];
    let opts = eframe::NativeOptions {
        viewport: ui::viewport("Snapling pin", size, [32.0, 32.0])
            .with_transparent(true)
            .with_always_on_top()
            .with_resizable(false),
        ..Default::default()
    };
    eframe::run_native(
        "Snapling pin",
        opts,
        Box::new(move |cc| {
            ui::init(cc);
            let mut rgba = shot.bgra;
            for px in rgba.as_chunks_mut::<4>().0 {
                if px[3] == 0 {
                    *px = [255; 4];
                }
            }
            let bgra = rgba.clone();
            for px in rgba.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
            }
            let image = ColorImage::from_rgba_unmultiplied(
                [shot.width as usize, shot.height as usize],
                &rgba,
            );
            let tex = cc
                .egui_ctx
                .load_texture("pin", image, TextureOptions::LINEAR);
            Ok(Box::new(Pin {
                tex,
                opacity: 255,
                scale: 1.0,
                size,
                bgra,
            }))
        }),
    )
    .map_err(|e| e.to_string())
}

struct Pin {
    tex: TextureHandle,
    opacity: u8,
    scale: f32,
    size: [f32; 2],
    /// Copied as is, white outside a freeform selection.
    bgra: Vec<u8>,
}

impl Pin {
    /// Hover toolbar in the top-right corner: copy, opacity cycle, close.
    fn toolbar(&mut self, ui: &egui::Ui, rect: Rect) {
        let bar = Rect::from_min_size(rect.right_top() + vec2(-92.0, 8.0), vec2(84.0, 32.0));
        let p = ui.painter().clone();
        let bg = Color32::from_rgba_unmultiplied(24, 24, 27, 235);
        let line = Stroke::new(1.0, Color32::from_white_alpha(26));
        p.rect(bar, 7.0, bg, line, StrokeKind::Inside);
        let pct = format!("{}%", snapling_core::pin::opacity_pct(self.opacity));
        for (i, label) in [COPY, pct.as_str(), X].into_iter().enumerate() {
            let min = bar.min + vec2(3.0 + 26.0 * i as f32, 3.0);
            let cell = Rect::from_min_size(min, vec2(26.0, 26.0));
            let r = ui.interact(cell, ui.id().with(("pin_bar", i)), Sense::click());
            if r.hovered() {
                p.rect_filled(cell, 5.0, Color32::from_white_alpha(20));
            }
            let font = if i == 1 {
                ui::semi(11.0)
            } else {
                ui::icon_font(16.0)
            };
            let fg = Color32::from_rgb(0xED, 0xED, 0xEF);
            p.text(cell.center(), Align2::CENTER_CENTER, label, font, fg);
            if !r.clicked() {
                continue;
            }
            match i {
                0 => {
                    let [w, h] = self.tex.size();
                    if let Err(e) = crate::app_unix::copy_shot(&self.bgra, w as u32, h as u32) {
                        tracing::error!("clipboard: {e}");
                    }
                }
                1 => self.opacity = snapling_core::pin::opacity_cycle(self.opacity),
                _ => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
            }
        }
    }
}
impl eframe::App for Pin {
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        ui::preview(&ctx);
        let (scroll, ctrl, close) = ctx.input(|i| {
            (
                i.raw
                    .events
                    .iter()
                    .filter_map(|event| match event {
                        egui::Event::MouseWheel { delta, .. } => Some(delta.y),
                        _ => None,
                    })
                    .sum::<f32>(),
                i.modifiers.ctrl,
                i.key_pressed(egui::Key::Escape) || i.pointer.secondary_clicked(),
            )
        });
        if close {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if scroll != 0.0 {
            if ctrl {
                self.opacity = snapling_core::pin::opacity_step(self.opacity, scroll > 0.0);
            } else {
                self.scale =
                    (self.scale * if scroll > 0.0 { 1.1 } else { 1.0 / 1.1 }).clamp(0.2, 4.0);
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
                    self.size[0] * self.scale,
                    self.size[1] * self.scale,
                )));
            }
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                let response = ui.add(
                    egui::Image::new(&self.tex)
                        .fit_to_exact_size(ui.available_size())
                        .tint(Color32::from_white_alpha(self.opacity))
                        .sense(egui::Sense::click_and_drag()),
                );
                if response.drag_started() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                if response.double_clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                let rect = response.rect;
                let orange = Stroke::new(2.0, Color32::from_rgb(0xFF, 0x8A, 0x1F));
                ui.painter()
                    .rect_stroke(rect, 0.0, orange, StrokeKind::Inside);
                if ui.rect_contains_pointer(rect) {
                    self.toolbar(ui, rect);
                }
                response.on_hover_text(
                    "Ctrl + колесо — прозрачность · колесо — размер · Esc — закрыть",
                );
            });
    }
}
