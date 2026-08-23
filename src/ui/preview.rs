use std::{collections::VecDeque, sync::Arc, time::Instant};

use eframe::{
    egui::{self, Color32, RichText, Stroke, TextureHandle, TextureOptions},
    egui_glow, glow,
};

use crate::domain::frame::Frame;

use super::{
    glow_renderer::{ElGlowRenderer, PhysicalViewport, SharedElGlowRenderer},
    wgpu_glow_renderer::WgpuElGlowRenderer,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PreviewAppearance {
    pub yellow_el_glow: bool,
    pub glow_strength: f32,
    pub glow_radius: usize,
    pub gpu_acceleration: bool,
}

pub struct PreviewStatus {
    pub pico_fps: f64,
    pub tx_bytes_per_second: f64,
    pub frame_id: u32,
    pub frame_revision: u64,
}

impl Default for PreviewAppearance {
    fn default() -> Self {
        Self {
            yellow_el_glow: false,
            glow_strength: 1.0,
            glow_radius: 7,
            gpu_acceleration: true,
        }
    }
}

pub struct FramePreview {
    texture: Option<TextureHandle>,
    uploaded_size: [usize; 2],
    uploaded_revision: Option<u64>,
    uploaded_appearance: Option<PreviewAppearance>,
    gpu_queued_size: [usize; 2],
    gpu_queued_revision: Option<u64>,
    glow_renderer: Option<SharedElGlowRenderer>,
    wgpu_renderer: Option<WgpuElGlowRenderer>,
    gpu_error: Option<String>,
    appearance: PreviewAppearance,
    repaint_samples: VecDeque<Instant>,
}

impl FramePreview {
    pub fn new(
        gl: Option<&Arc<glow::Context>>,
        wgpu_render_state: Option<&eframe::egui_wgpu::RenderState>,
    ) -> Self {
        let wgpu_renderer = wgpu_render_state.map(WgpuElGlowRenderer::new);
        let (glow_renderer, glow_error) = match gl {
            Some(gl) => match ElGlowRenderer::new(gl) {
                Ok(renderer) => (Some(Arc::new(egui::mutex::Mutex::new(renderer))), None),
                Err(error) => {
                    eprintln!("EL preview Glow renderer unavailable: {error}");
                    (None, Some(error))
                }
            },
            None => (None, None),
        };
        let gpu_error = (wgpu_renderer.is_none() && glow_renderer.is_none()).then(|| {
            glow_error.unwrap_or_else(|| "no WGPU or OpenGL render state is available".to_owned())
        });
        Self {
            texture: None,
            uploaded_size: [0, 0],
            uploaded_revision: None,
            uploaded_appearance: None,
            gpu_queued_size: [0, 0],
            gpu_queued_revision: None,
            glow_renderer,
            wgpu_renderer,
            gpu_error,
            appearance: PreviewAppearance::default(),
            repaint_samples: VecDeque::new(),
        }
    }

    pub fn appearance_mut(&mut self) -> &mut PreviewAppearance {
        &mut self.appearance
    }

    pub fn gpu_available(&self) -> bool {
        self.wgpu_renderer.is_some() || self.glow_renderer.is_some()
    }

    pub fn backend_label(&self) -> String {
        if self.appearance.yellow_el_glow && !self.gpu_available() {
            return "CPU fallback".to_owned();
        }
        self.wgpu_renderer.as_ref().map_or_else(
            || {
                self.glow_renderer
                    .as_ref()
                    .map_or_else(|| "Unavailable".to_owned(), |_| "OpenGL / Glow".to_owned())
            },
            |renderer| renderer.backend_label().to_owned(),
        )
    }

    pub fn gpu_error(&self) -> Option<&str> {
        self.gpu_error.as_deref()
    }

    pub fn destroy(&mut self, gl: &glow::Context) {
        if let Some(renderer) = &self.glow_renderer {
            renderer.lock().destroy(gl);
        }
    }

    pub fn wants_continuous_repaint(&self) -> bool {
        self.appearance.yellow_el_glow
    }

    pub fn measured_refresh_hz(&self) -> usize {
        self.repaint_samples.len()
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        frame: &Frame,
        source: &str,
        status: PreviewStatus,
        fullscreen: bool,
    ) -> bool {
        self.record_repaint(Instant::now());
        let mut fullscreen_requested = false;
        if !fullscreen {
            ui.horizontal(|ui| {
                ui.heading("EL Screen Preview");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("⛶  Fullscreen").clicked() {
                        fullscreen_requested = true;
                    }
                    ui.checkbox(&mut self.appearance.yellow_el_glow, "Yellow EL glow")
                        .on_hover_text(
                            "Preview-only simulation; transmitted framebuffer is unchanged",
                        );
                });
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("{}×{}", frame.width, frame.height))
                        .color(Color32::from_gray(150)),
                );
                ui.separator();
                ui.label(RichText::new(source).color(Color32::from_gray(150)));
            });
            ui.add_space(16.0);
        }

        let gpu_active = self.gpu_effect_active();
        if gpu_active {
            self.queue_gpu_if_changed(frame, status.frame_revision);
        } else {
            self.upload_cpu_if_changed(ui.ctx(), frame, status.frame_revision);
        }

        let available = ui.available_size();
        let reserved_footer = if fullscreen { 0.0 } else { 52.0 };
        let horizontal_padding = if fullscreen { 0.0 } else { 32.0 };
        let max_size = egui::vec2(
            (available.x - horizontal_padding).max(1.0),
            (available.y - reserved_footer).max(1.0),
        );
        let display_size = fit_aspect_ratio(max_size, frame.width as f32 / frame.height as f32);

        let (screen_fill, screen_stroke) = if self.appearance.yellow_el_glow {
            (Color32::from_rgb(8, 8, 3), Color32::from_rgb(89, 77, 30))
        } else {
            (Color32::from_rgb(8, 10, 12), Color32::from_rgb(58, 66, 78))
        };

        let screen_frame = if fullscreen {
            egui::Frame::new().fill(screen_fill)
        } else {
            egui::Frame::new()
                .fill(screen_fill)
                .stroke(Stroke::new(1.0, screen_stroke))
                .corner_radius(8.0)
                .inner_margin(16.0)
        };
        if fullscreen {
            ui.add_space(((available.y - display_size.y) * 0.5).max(0.0));
        }
        ui.vertical_centered(|ui| {
            screen_frame.show(ui, |ui| {
                ui.set_min_size(display_size);
                if gpu_active {
                    self.paint_gpu(ui, display_size);
                } else if let Some(texture) = &self.texture {
                    ui.add(
                        egui::Image::new(texture)
                            .fit_to_exact_size(display_size)
                            .texture_options(self.texture_options()),
                    );
                }
            });
        });

        if !fullscreen {
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                metric(ui, "Preview Hz", &self.measured_refresh_hz().to_string());
                ui.separator();
                metric(ui, "Pico FPS", &format!("{:.0}", status.pico_fps));
                ui.separator();
                metric(
                    ui,
                    "TX",
                    &format!("{:.1} KB/s", status.tx_bytes_per_second / 1024.0),
                );
                ui.separator();
                metric(ui, "Frame", &status.frame_id.to_string());
            });
        }
        fullscreen_requested
    }

    fn upload_cpu_if_changed(&mut self, context: &egui::Context, frame: &Frame, revision: u64) {
        let size = [frame.width, frame.height];
        if self.uploaded_size == size
            && self.uploaded_revision == Some(revision)
            && self.uploaded_appearance == Some(self.appearance)
        {
            return;
        }

        let pixels = render_preview_pixels(frame, self.appearance);
        let image = egui::ColorImage::new(size, pixels);
        let texture_options = self.texture_options();

        if let Some(texture) = &mut self.texture {
            texture.set(image, texture_options);
        } else {
            self.texture =
                Some(context.load_texture("el-screen-final-frame", image, texture_options));
        }

        self.uploaded_size = size;
        self.uploaded_revision = Some(revision);
        self.uploaded_appearance = Some(self.appearance);
    }

    fn queue_gpu_if_changed(&mut self, frame: &Frame, revision: u64) {
        let size = [frame.width, frame.height];
        if self.gpu_queued_size == size && self.gpu_queued_revision == Some(revision) {
            return;
        }
        if let Some(renderer) = &self.wgpu_renderer {
            renderer.queue_frame(frame);
            self.gpu_queued_size = size;
            self.gpu_queued_revision = Some(revision);
        } else if let Some(renderer) = &self.glow_renderer {
            renderer.lock().queue_frame(frame);
            self.gpu_queued_size = size;
            self.gpu_queued_revision = Some(revision);
        }
    }

    fn paint_gpu(&self, ui: &mut egui::Ui, display_size: egui::Vec2) {
        let strength = self.appearance.glow_strength;
        let radius = self.appearance.glow_radius as f32;
        let (rect, _) = ui.allocate_exact_size(display_size, egui::Sense::hover());
        if let Some(renderer) = &self.wgpu_renderer {
            ui.painter()
                .add(renderer.paint_callback(rect, strength, radius));
            return;
        }
        let Some(renderer) = self.glow_renderer.as_ref().map(Arc::clone) else {
            return;
        };
        ui.painter().add(egui::PaintCallback {
            rect,
            callback: Arc::new(egui_glow::CallbackFn::new(move |info, painter| {
                let viewport = info.viewport_in_pixels();
                renderer.lock().paint(
                    painter.gl(),
                    painter.intermediate_fbo(),
                    PhysicalViewport {
                        left: viewport.left_px,
                        bottom: viewport.from_bottom_px,
                        width: viewport.width_px,
                        height: viewport.height_px,
                    },
                    strength,
                    radius,
                );
            })),
        });
    }

    fn gpu_effect_active(&self) -> bool {
        self.appearance.yellow_el_glow && self.appearance.gpu_acceleration && self.gpu_available()
    }

    fn record_repaint(&mut self, now: Instant) {
        self.repaint_samples.push_back(now);
        let cutoff = now - std::time::Duration::from_secs(1);
        while self
            .repaint_samples
            .front()
            .is_some_and(|sample| *sample < cutoff)
        {
            self.repaint_samples.pop_front();
        }
    }

    fn texture_options(&self) -> TextureOptions {
        if self.appearance.yellow_el_glow {
            TextureOptions::LINEAR
        } else {
            TextureOptions::NEAREST
        }
    }
}

fn render_preview_pixels(frame: &Frame, appearance: PreviewAppearance) -> Vec<Color32> {
    if !appearance.yellow_el_glow {
        return (0..frame.height)
            .flat_map(|y| (0..frame.width).map(move |x| frame.pixel(x, y).unwrap_or(0)))
            .map(|pixel| {
                if pixel == 1 {
                    Color32::WHITE
                } else {
                    Color32::BLACK
                }
            })
            .collect();
    }

    let mask: Vec<f32> = frame.pixels.iter().map(|pixel| f32::from(*pixel)).collect();
    let radius = appearance.glow_radius.max(1);
    let close_glow = box_blur(&mask, frame.width, frame.height, radius.div_ceil(3));
    let wide_glow = box_blur(&mask, frame.width, frame.height, radius);
    let strength = appearance.glow_strength.max(0.0);

    mask.iter()
        .zip(close_glow.iter().zip(&wide_glow))
        .map(|(lit, (close, wide))| {
            if *lit > 0.0 {
                // Warm phosphor-like core. It stays bright enough to preserve pixel readability.
                Color32::from_rgb(255, 239, 126)
            } else {
                let glow = ((close * 1.15 + wide * 0.85) * strength).clamp(0.0, 1.0);
                Color32::from_rgb(
                    (3.0 + 185.0 * glow) as u8,
                    (3.0 + 148.0 * glow) as u8,
                    (1.0 + 27.0 * glow) as u8,
                )
            }
        })
        .collect()
}

/// Fast separable box blur used only by the optional preview effect.
fn box_blur(input: &[f32], width: usize, height: usize, radius: usize) -> Vec<f32> {
    if width == 0 || height == 0 || radius == 0 {
        return input.to_vec();
    }

    let mut horizontal = vec![0.0; input.len()];
    for y in 0..height {
        let row = &input[y * width..(y + 1) * width];
        let mut sum = 0.0;
        for x in 0..width {
            if x == 0 {
                sum = row[..=radius.min(width - 1)].iter().sum();
            } else {
                if let Some(remove_x) = x.checked_sub(radius + 1) {
                    sum -= row[remove_x];
                }
                if let Some(add_x) = x.checked_add(radius).filter(|value| *value < width) {
                    sum += row[add_x];
                }
            }
            let start = x.saturating_sub(radius);
            let end = x.saturating_add(radius).min(width - 1);
            horizontal[y * width + x] = sum / (end - start + 1) as f32;
        }
    }

    let mut output = vec![0.0; input.len()];
    for x in 0..width {
        let mut sum = 0.0;
        for y in 0..height {
            if y == 0 {
                sum = (0..=radius.min(height - 1))
                    .map(|sample_y| horizontal[sample_y * width + x])
                    .sum();
            } else {
                if let Some(remove_y) = y.checked_sub(radius + 1) {
                    sum -= horizontal[remove_y * width + x];
                }
                if let Some(add_y) = y.checked_add(radius).filter(|value| *value < height) {
                    sum += horizontal[add_y * width + x];
                }
            }
            let start = y.saturating_sub(radius);
            let end = y.saturating_add(radius).min(height - 1);
            output[y * width + x] = sum / (end - start + 1) as f32;
        }
    }

    output
}

fn fit_aspect_ratio(max_size: egui::Vec2, aspect_ratio: f32) -> egui::Vec2 {
    let width_from_height = max_size.y * aspect_ratio;
    if width_from_height <= max_size.x {
        egui::vec2(width_from_height, max_size.y)
    } else {
        egui::vec2(max_size.x, max_size.x / aspect_ratio)
    }
}

fn metric(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.label(RichText::new(label).color(Color32::from_gray(130)));
    ui.label(RichText::new(value).strong());
}

#[cfg(test)]
mod tests {
    use eframe::egui::Color32;

    use super::{PreviewAppearance, fit_aspect_ratio, render_preview_pixels};
    use crate::domain::frame::Frame;

    #[test]
    fn preview_fits_by_height_for_tall_frames() {
        let fitted = fit_aspect_ratio(eframe::egui::vec2(500.0, 500.0), 0.8);
        assert_eq!(fitted, eframe::egui::vec2(400.0, 500.0));
    }

    #[test]
    fn el_simulation_defaults_to_gpu_spatial_glow() {
        let appearance = PreviewAppearance::default();
        assert!(appearance.gpu_acceleration);
    }

    #[test]
    fn normal_preview_remains_strictly_black_and_white() {
        let frame = Frame::new(2, 1, vec![0, 1]).unwrap();
        assert_eq!(
            render_preview_pixels(&frame, PreviewAppearance::default()),
            vec![Color32::BLACK, Color32::WHITE]
        );
    }

    #[test]
    fn el_effect_adds_a_yellow_core_and_neighboring_glow() {
        let frame = Frame::new(3, 1, vec![0, 1, 0]).unwrap();
        let appearance = PreviewAppearance {
            yellow_el_glow: true,
            glow_strength: 1.0,
            glow_radius: 2,
            gpu_acceleration: false,
        };
        let rendered = render_preview_pixels(&frame, appearance);

        assert_eq!(rendered[1], Color32::from_rgb(255, 239, 126));
        assert!(rendered[0].r() > rendered[0].b());
        assert!(rendered[0].g() > rendered[0].b());
        assert_ne!(rendered[0], Color32::BLACK);
    }

    #[test]
    fn missing_gpu_automatically_selects_the_cpu_fallback() {
        let mut preview = super::FramePreview::new(None, None);
        preview.appearance.yellow_el_glow = true;
        assert!(!preview.gpu_available());
        assert_eq!(preview.backend_label(), "CPU fallback");
        assert!(preview.gpu_error().is_some());
    }
}
