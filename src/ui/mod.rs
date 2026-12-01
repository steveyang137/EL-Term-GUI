mod glow_renderer;
mod preview;
mod wgpu_glow_renderer;

use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Event, Key, RichText, Sense, Stroke};

use crate::{
    app::{AppState, Page},
    debug::{LogDirection, format_timestamp},
    fonts::FontLoadReport,
    games::{GameInput, GameKind, GameState},
    phira::PlaybackState,
    screen_capture::{CaptureScaleMode, ScreenCaptureState},
    sources::TestPattern,
    system_dashboard::format_bytes,
    transport::Profile,
    video::{BinarizationMode, VideoPlaybackState},
};

use preview::{FramePreview, PreviewStatus};

pub struct ElTermApp {
    state: AppState,
    preview: FramePreview,
    chart_path: String,
    video_path: String,
    ui_error: Option<String>,
    font_report: FontLoadReport,
    preview_fullscreen: bool,
    terminal_captured: bool,
}

impl ElTermApp {
    pub fn new(creation_context: &eframe::CreationContext<'_>) -> Self {
        let font_report = crate::fonts::install_gui_fonts(&creation_context.egui_ctx);
        configure_style(&creation_context.egui_ctx);

        Self {
            state: AppState::default(),
            preview: FramePreview::new(
                creation_context.gl.as_ref(),
                creation_context.wgpu_render_state.as_ref(),
            ),
            chart_path: String::new(),
            video_path: String::new(),
            ui_error: None,
            font_report,
            preview_fullscreen: false,
            terminal_captured: false,
        }
    }

    fn show_header(&self, root_ui: &mut egui::Ui) {
        egui::Panel::top("header")
            .exact_size(58.0)
            .frame(egui::Frame::new().fill(Color32::from_rgb(18, 21, 26)))
            .show(root_ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.add_space(20.0);
                    ui.heading(RichText::new("EL-Term PC").size(22.0).strong());
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new("PC controller for EL display terminals")
                            .color(Color32::from_gray(145)),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(20.0);
                        let (text, color) = if self.state.device.is_connected() {
                            ("●  Connected", Color32::from_rgb(75, 196, 128))
                        } else if self.state.device.connecting {
                            ("●  Connecting", Color32::from_rgb(239, 183, 74))
                        } else {
                            ("●  Disconnected", Color32::from_rgb(150, 158, 170))
                        };
                        ui.label(RichText::new(text).color(color));
                        ui.label(RichText::new("Pico").strong());
                    });
                });
            });
    }

    fn show_navigation(&mut self, root_ui: &mut egui::Ui) {
        egui::Panel::left("navigation")
            .exact_size(170.0)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(Color32::from_rgb(23, 27, 33))
                    .inner_margin(egui::Margin::symmetric(12, 18)),
            )
            .show(root_ui, |ui| {
                ui.label(
                    RichText::new("WORKSPACE")
                        .size(11.0)
                        .color(Color32::from_gray(115)),
                );
                ui.add_space(10.0);

                for page in Page::ALL {
                    let selected = self.state.active_page() == page;
                    if ui
                        .add_sized(
                            [ui.available_width(), 38.0],
                            egui::Button::new(page.label()).selected(selected),
                        )
                        .clicked()
                    {
                        self.state.set_active_page(page);
                    }
                    ui.add_space(4.0);
                }

                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    ui.label(
                        RichText::new(format!("Source: {}", self.state.active_source().label()))
                            .size(12.0)
                            .color(Color32::from_gray(135)),
                    );
                });
            });
    }

    fn show_page(&mut self, ui: &mut egui::Ui) {
        match self.state.active_page() {
            Page::Terminal => self.show_terminal_page(ui),
            Page::Phira => self.show_phira_page(ui),
            Page::Music => self.show_music_page(ui),
            Page::ScreenShare => self.show_screen_share_page(ui),
            Page::System => self.show_system_page(ui),
            Page::Video => self.show_video_page(ui),
            Page::Games => self.show_games_page(ui),
            Page::Debug => self.show_debug_page(ui),
            Page::Device => self.show_device_page(ui),
            Page::Settings => self.show_settings_page(ui),
        }
    }

    fn show_terminal_page(&mut self, ui: &mut egui::Ui) {
        if !ui.input(|input| input.focused) {
            self.terminal_captured = false;
        }
        page_heading(
            ui,
            "Terminal",
            "PTY shell output rendered to the EL framebuffer.",
        );
        ui.horizontal(|ui| {
            if ui
                .button(if self.state.terminal.is_running() {
                    "Restart shell"
                } else {
                    "Start shell"
                })
                .clicked()
            {
                if let Err(error) = self.state.terminal.restart() {
                    self.ui_error = Some(error);
                } else {
                    self.state.activate_terminal();
                }
            }
            if ui
                .add_enabled(self.state.terminal.is_running(), egui::Button::new("Stop"))
                .clicked()
            {
                self.state.terminal.stop();
                self.terminal_captured = false;
            }
            if ui.button("Use as frame source").clicked() {
                self.state.activate_terminal();
            }
        });
        ui.label(
            RichText::new(self.state.terminal.status())
                .size(12.0)
                .color(Color32::from_gray(145)),
        );
        ui.label(
            RichText::new("80×25 cells · 8×16 pixels per cell")
                .size(11.0)
                .color(Color32::from_gray(125)),
        );
        ui.add_space(10.0);

        let screen = self.state.terminal.screen_text();
        let border_color = if self.terminal_captured {
            Color32::from_rgb(75, 196, 128)
        } else {
            Color32::from_rgb(55, 64, 76)
        };
        let terminal_frame = egui::Frame::new()
            .fill(Color32::BLACK)
            .stroke(Stroke::new(1.0, border_color))
            .corner_radius(6.0)
            .inner_margin(12.0)
            .show(ui, |ui| {
                egui::ScrollArea::both()
                    .stick_to_bottom(true)
                    .max_height(390.0)
                    .show(ui, |ui| {
                        let display = if screen.is_empty() { " " } else { &screen };
                        ui.add(
                            egui::Label::new(
                                RichText::new(display)
                                    .monospace()
                                    .size(14.0)
                                    .color(Color32::from_gray(230)),
                            )
                            .selectable(false)
                            .wrap_mode(egui::TextWrapMode::Extend),
                        );
                    });
            });

        let terminal_id = ui.make_persistent_id("terminal_keyboard_capture");
        let capture_response =
            ui.interact(terminal_frame.response.rect, terminal_id, Sense::click());
        if capture_response.clicked() && self.state.terminal.is_running() {
            self.terminal_captured = true;
        } else if self.terminal_captured && capture_response.clicked_elsewhere() {
            self.terminal_captured = false;
        }

        if self.terminal_captured {
            ui.memory_mut(|memory| memory.request_focus(terminal_id));
            let events = ui.input(|input| input.events.clone());
            for event in events {
                if let Some(bytes) = terminal_input(&event) {
                    self.state.send_terminal_input(&bytes);
                }
            }
            ui.label(
                RichText::new("Keyboard captured — click outside the terminal to release")
                    .size(11.0)
                    .color(Color32::from_rgb(75, 196, 128)),
            );
        } else {
            ui.label(
                RichText::new("Click anywhere inside the terminal to capture keyboard input")
                    .size(11.0)
                    .color(Color32::from_gray(125)),
            );
        }
        self.show_error(ui);
    }

    fn show_phira_page(&mut self, ui: &mut egui::Ui) {
        page_heading(
            ui,
            "Phira",
            "Playback controls backed by the optional phira-renderer Rust library.",
        );
        if self.state.phira.is_available() {
            ui.label(
                RichText::new(format!(
                    "Renderer: {}",
                    self.state.phira.renderer_name().unwrap_or("Unknown")
                ))
                .size(12.0)
                .color(Color32::from_rgb(75, 196, 128)),
            );
        } else {
            card(ui, |ui| {
                ui.label(RichText::new("Phira integration disabled").strong());
                ui.label(self.state.phira.unavailable_message());
            });
            ui.add_space(8.0);
        }

        ui.add_enabled_ui(self.state.phira.is_available(), |ui| {
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.chart_path)
                        .hint_text("Path to .pez, chart directory, JSON or PEC")
                        .desired_width(300.0),
                );
                if ui.button("Browse…").clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter("Phira charts", &["pez", "json", "pec"])
                        .pick_file()
                {
                    self.chart_path = path.to_string_lossy().into_owned();
                }
                if ui.button("Directory…").clicked()
                    && let Some(path) = rfd::FileDialog::new().pick_folder()
                {
                    self.chart_path = path.to_string_lossy().into_owned();
                }
                if ui.button("Load").clicked() {
                    match self.state.load_chart(self.chart_path.trim()) {
                        Ok(()) => self.ui_error = None,
                        Err(error) => self.ui_error = Some(error),
                    }
                }
            });
        });
        self.show_error(ui);
        ui.add_space(12.0);

        card(ui, |ui| {
            ui.label(RichText::new(self.state.phira.title()).strong());
            ui.label(format!(
                "Format: {}    Duration: {}    FPS: {:.0}",
                self.state.phira.format(),
                format_duration(self.state.phira.duration()),
                self.state.phira.fps()
            ));
            if let Some(path) = self.state.phira.path() {
                ui.label(
                    RichText::new(path)
                        .size(11.0)
                        .color(Color32::from_gray(125)),
                );
            }
        });
        ui.add_space(12.0);

        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.state.phira.is_loaded(), egui::Button::new("▶ Play"))
                .clicked()
            {
                self.state.phira.play();
                self.state.activate_phira();
            }
            if ui
                .add_enabled(
                    self.state.phira.state() == PlaybackState::Playing,
                    egui::Button::new("Ⅱ Pause"),
                )
                .clicked()
            {
                self.state.phira.pause();
            }
            if ui
                .add_enabled(self.state.phira.is_loaded(), egui::Button::new("■ Stop"))
                .clicked()
            {
                self.state.stop_chart();
            }
            ui.separator();
            ui.label("Render FPS");
            let mut fps = self.state.phira.fps();
            if ui
                .add(egui::DragValue::new(&mut fps).range(1.0..=120.0).speed(1.0))
                .changed()
            {
                self.state.phira.set_fps(fps);
            }
        });

        let mut position = self.state.phira.position();
        let duration = self.state.phira.duration().max(0.001);
        let seek = ui.add_enabled(
            self.state.phira.is_loaded(),
            egui::Slider::new(&mut position, 0.0..=duration).show_value(false),
        );
        if seek.changed() {
            self.state.seek_chart(position);
        }
        ui.horizontal(|ui| {
            ui.label(format_duration(self.state.phira.position()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(format_duration(self.state.phira.duration()));
            });
        });
    }

    fn show_video_page(&mut self, ui: &mut egui::Ui) {
        page_heading(
            ui,
            "Video",
            "FFmpeg video playback converted into the final binary EL framebuffer.",
        );
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.video_path)
                    .hint_text("Path to a video file")
                    .desired_width(300.0),
            );
            if ui.button("Browse…").clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("Video", &["mp4", "mkv", "webm", "mov", "avi", "m4v", "gif"])
                    .pick_file()
            {
                self.video_path = path.to_string_lossy().into_owned();
            }
            if ui.button("Load").clicked() {
                match self.state.load_video(self.video_path.trim()) {
                    Ok(()) => self.ui_error = None,
                    Err(error) => self.ui_error = Some(error),
                }
            }
        });
        self.show_error(ui);
        ui.add_space(12.0);

        card(ui, |ui| {
            ui.label(RichText::new(self.state.video.title()).strong());
            ui.label(format!(
                "Duration: {}    Output: 640×400 binary    Decoder: FFmpeg",
                format_duration(self.state.video.duration())
            ));
            if let Some(path) = self.state.video.path() {
                ui.label(
                    RichText::new(path.display().to_string())
                        .size(11.0)
                        .color(Color32::from_gray(125)),
                );
            }
        });
        ui.add_space(12.0);

        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.state.video.is_loaded(), egui::Button::new("▶ Play"))
                .clicked()
            {
                match self.state.play_video(Instant::now()) {
                    Ok(()) => self.ui_error = None,
                    Err(error) => self.ui_error = Some(error),
                }
            }
            if ui
                .add_enabled(
                    self.state.video.state() == VideoPlaybackState::Playing,
                    egui::Button::new("Ⅱ Pause"),
                )
                .clicked()
            {
                self.state.pause_video(Instant::now());
            }
            if ui
                .add_enabled(self.state.video.is_loaded(), egui::Button::new("■ Stop"))
                .clicked()
            {
                match self.state.stop_video() {
                    Ok(()) => self.ui_error = None,
                    Err(error) => self.ui_error = Some(error),
                }
            }
            if ui.button("Use as frame source").clicked() {
                self.state.activate_video();
            }
        });

        let mut position = self.state.video.position();
        let duration = self.state.video.duration().max(0.001);
        if ui
            .add_enabled(
                self.state.video.is_loaded(),
                egui::Slider::new(&mut position, 0.0..=duration).show_value(false),
            )
            .changed()
        {
            match self.state.seek_video(position, Instant::now()) {
                Ok(()) => self.ui_error = None,
                Err(error) => self.ui_error = Some(error),
            }
        }
        ui.horizontal(|ui| {
            ui.label(format_duration(self.state.video.position()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(format_duration(self.state.video.duration()));
            });
        });
        ui.add_space(8.0);

        card(ui, |ui| {
            ui.label(RichText::new("EL conversion").strong());
            let mut fps = self.state.video.fps();
            ui.horizontal(|ui| {
                ui.label("Output FPS");
                if ui
                    .add(egui::DragValue::new(&mut fps).range(1.0..=60.0).speed(1.0))
                    .changed()
                    && let Err(error) = self.state.set_video_fps(fps, Instant::now())
                {
                    self.ui_error = Some(error);
                }
            });

            let mut mode = self.state.video.mode();
            let mut threshold = self.state.video.threshold();
            let mut invert = self.state.video.invert();
            let mut processing_changed = false;
            egui::ComboBox::from_id_salt("video_binarization")
                .selected_text(mode.label())
                .show_ui(ui, |ui| {
                    for candidate in BinarizationMode::ALL {
                        processing_changed |= ui
                            .selectable_value(&mut mode, candidate, candidate.label())
                            .changed();
                    }
                });
            processing_changed |= ui
                .add(egui::Slider::new(&mut threshold, 0..=255).text("Threshold"))
                .changed();
            processing_changed |= ui.checkbox(&mut invert, "Invert black / white").changed();
            if processing_changed {
                self.state.set_video_processing(mode, threshold, invert);
            }
            ui.label(
                RichText::new(
                    "Ordered dithering preserves more apparent detail on the monochrome panel. Audio is not played in this first version.",
                )
                .size(12.0)
                .color(Color32::from_gray(140)),
            );
        });
    }

    fn show_music_page(&mut self, ui: &mut egui::Ui) {
        page_heading(
            ui,
            "Music",
            "MPRIS now-playing metadata plus a live system-output frequency spectrum.",
        );
        ui.horizontal(|ui| {
            if ui
                .button(if self.state.music.is_running() {
                    "Restart visualizer"
                } else {
                    "Start visualizer"
                })
                .clicked()
            {
                if self.state.music.is_running() {
                    self.state.stop_music_visualizer();
                }
                match self.state.start_music_visualizer(Instant::now()) {
                    Ok(()) => self.ui_error = None,
                    Err(error) => self.ui_error = Some(error),
                }
            }
            if ui
                .add_enabled(
                    self.state.music.is_running(),
                    egui::Button::new("Stop capture"),
                )
                .clicked()
            {
                self.state.stop_music_visualizer();
            }
            if ui.button("Use as frame source").clicked() {
                self.state.activate_music_visualizer(Instant::now());
            }
        });
        self.show_error(ui);
        ui.add_space(12.0);

        let snapshot = self.state.music.snapshot().clone();
        card(ui, |ui| {
            ui.label(RichText::new(&snapshot.title).size(18.0).strong());
            if !snapshot.artist.is_empty() {
                ui.label(RichText::new(&snapshot.artist).color(Color32::from_gray(180)));
            }
            ui.label(format!(
                "Player: {}    State: {}",
                snapshot.player,
                snapshot.state.label()
            ));
            let position = snapshot.estimated_position(Instant::now());
            let fraction = if snapshot.duration.is_zero() {
                0.0
            } else {
                (position.as_secs_f64() / snapshot.duration.as_secs_f64()) as f32
            };
            ui.add(
                egui::ProgressBar::new(fraction.clamp(0.0, 1.0)).text(format!(
                    "{} / {}",
                    format_duration(position.as_secs_f64()),
                    format_duration(snapshot.duration.as_secs_f64())
                )),
            );
        });
        ui.add_space(12.0);

        card(ui, |ui| {
            egui::Grid::new("music_backends")
                .num_columns(2)
                .spacing([18.0, 7.0])
                .show(ui, |ui| {
                    status_row(ui, "Metadata", self.state.music.mpris_status());
                    status_row(ui, "Spectrum", self.state.music.capture_status());
                    status_row(ui, "Audio source", "PipeWire/PulseAudio default monitor");
                    status_row(ui, "FFT", "2048 samples · 48 logarithmic bands");
                });
        });
        ui.add_space(8.0);
        ui.label(
            RichText::new(
                "MPRIS supplies title, artist, playback state, duration and position. The frequency graph is calculated separately from the system output PCM captured through parec. Japanese metadata is rasterized with the same discovered CJK fallback fonts as Terminal.",
            )
            .size(12.0)
            .color(Color32::from_gray(140)),
        );
    }

    fn show_screen_share_page(&mut self, ui: &mut egui::Ui) {
        page_heading(
            ui,
            "Screen Share",
            "Wayland screen sharing converted live into the final 640×400 binary framebuffer.",
        );

        let capture_state = self.state.screen_capture.state();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    matches!(
                        capture_state,
                        ScreenCaptureState::Stopped | ScreenCaptureState::Error
                    ),
                    egui::Button::new("Choose screen…"),
                )
                .clicked()
            {
                match self.state.start_screen_capture() {
                    Ok(()) => self.ui_error = None,
                    Err(error) => self.ui_error = Some(error),
                }
            }
            if ui
                .add_enabled(
                    matches!(
                        capture_state,
                        ScreenCaptureState::Selecting | ScreenCaptureState::Capturing
                    ),
                    egui::Button::new("Stop sharing"),
                )
                .clicked()
            {
                self.state.stop_screen_capture();
            }
            if ui
                .add_enabled(
                    self.state.screen_capture.current_frame().is_some(),
                    egui::Button::new("Use as frame source"),
                )
                .clicked()
            {
                self.state.activate_screen_capture();
            }
        });
        self.show_error(ui);
        ui.add_space(12.0);

        card(ui, |ui| {
            egui::Grid::new("screen_share_status")
                .num_columns(2)
                .spacing([18.0, 7.0])
                .show(ui, |ui| {
                    status_row(ui, "State", capture_state.label());
                    status_row(ui, "Portal / PipeWire", self.state.screen_capture.status());
                    let source = self
                        .state
                        .screen_capture
                        .source_size()
                        .map(|(width, height)| format!("{width}×{height}"))
                        .unwrap_or_else(|| "Waiting for first frame".to_owned());
                    status_row(ui, "Selected source", &source);
                    status_row(ui, "EL output", "640×400 binary");
                    status_row(
                        ui,
                        "Capture FPS",
                        &format!("{:.1}", self.state.screen_capture.measured_fps()),
                    );
                });
        });
        ui.add_space(12.0);

        card(ui, |ui| {
            ui.label(RichText::new("EL conversion").strong());

            let mut fps = self.state.screen_capture.target_fps();
            ui.horizontal(|ui| {
                ui.label("Output FPS");
                if ui
                    .add(egui::DragValue::new(&mut fps).range(1..=120).speed(1.0))
                    .changed()
                {
                    self.state.screen_capture.set_target_fps(fps);
                }
            });

            let mut scale_mode = self.state.screen_capture.scale_mode();
            let mut mode = self.state.screen_capture.mode();
            let mut threshold = self.state.screen_capture.threshold();
            let mut invert = self.state.screen_capture.invert();
            let mut processing_changed = false;
            egui::ComboBox::from_id_salt("screen_share_scale")
                .selected_text(scale_mode.label())
                .show_ui(ui, |ui| {
                    for candidate in CaptureScaleMode::ALL {
                        processing_changed |= ui
                            .selectable_value(&mut scale_mode, candidate, candidate.label())
                            .changed();
                    }
                });
            egui::ComboBox::from_id_salt("screen_share_binarization")
                .selected_text(mode.label())
                .show_ui(ui, |ui| {
                    for candidate in BinarizationMode::ALL {
                        processing_changed |= ui
                            .selectable_value(&mut mode, candidate, candidate.label())
                            .changed();
                    }
                });
            processing_changed |= ui
                .add(egui::Slider::new(&mut threshold, 0..=255).text("Threshold"))
                .changed();
            processing_changed |= ui.checkbox(&mut invert, "Invert black / white").changed();
            if processing_changed {
                self.state
                    .set_screen_capture_processing(mode, threshold, invert, scale_mode);
            }
        });
        ui.add_space(8.0);
        ui.label(
            RichText::new(
                "The desktop portal controls capture permission. Starting a new session opens the compositor's monitor picker; capture and scaling run outside the GUI thread.",
            )
            .size(12.0)
            .color(Color32::from_gray(140)),
        );
    }

    fn show_system_page(&mut self, ui: &mut egui::Ui) {
        page_heading(
            ui,
            "System Control",
            "Live PC telemetry rendered as an EVA-inspired monochrome command interface.",
        );
        if ui.button("Use as frame source").clicked() {
            self.state.activate_system_dashboard();
        }
        ui.add_space(12.0);

        let snapshot = self.state.system_dashboard.snapshot().clone();
        card(ui, |ui| {
            ui.label(
                RichText::new(if snapshot.hostname.is_empty() {
                    "Collecting system information…"
                } else {
                    &snapshot.hostname
                })
                .size(18.0)
                .strong(),
            );
            if !snapshot.os.is_empty() {
                ui.label(RichText::new(&snapshot.os).color(Color32::from_gray(170)));
            }
            if !snapshot.cpu_brand.is_empty() {
                ui.label(
                    RichText::new(&snapshot.cpu_brand)
                        .size(11.0)
                        .color(Color32::from_gray(135)),
                );
            }
        });
        ui.add_space(12.0);

        card(ui, |ui| {
            egui::Grid::new("system_dashboard_metrics")
                .num_columns(2)
                .spacing([18.0, 7.0])
                .show(ui, |ui| {
                    status_row(ui, "CPU", &format!("{:.1}%", snapshot.cpu_usage));
                    status_row(
                        ui,
                        "CPU frequency",
                        &format!("{} MHz", snapshot.cpu_frequency_mhz),
                    );
                    status_row(
                        ui,
                        "Memory",
                        &format!(
                            "{} / {}",
                            format_bytes(snapshot.memory_used),
                            format_bytes(snapshot.memory_total)
                        ),
                    );
                    status_row(
                        ui,
                        "Disk",
                        &format!(
                            "{} / {}",
                            format_bytes(snapshot.disk_used),
                            format_bytes(snapshot.disk_total)
                        ),
                    );
                    status_row(
                        ui,
                        "Network down",
                        &format!("{}/s", format_bytes(snapshot.network_received_per_second)),
                    );
                    status_row(
                        ui,
                        "Network up",
                        &format!(
                            "{}/s",
                            format_bytes(snapshot.network_transmitted_per_second)
                        ),
                    );
                    status_row(
                        ui,
                        "Temperature",
                        &snapshot
                            .temperature_celsius
                            .map(|temperature| format!("{temperature:.1} °C"))
                            .unwrap_or_else(|| "Unavailable".to_owned()),
                    );
                    status_row(ui, "Uptime", &format_system_uptime(snapshot.uptime_seconds));
                });
        });
        ui.add_space(8.0);
        let freshness = self
            .state
            .system_dashboard
            .last_updated()
            .map(|updated| format!("Updated {:.1}s ago", updated.elapsed().as_secs_f32()))
            .unwrap_or_else(|| "Waiting for the first background sample".to_owned());
        ui.label(
            RichText::new(format!(
                "{freshness}. CPU, memory, disks, sensors and network counters are sampled once per second outside the GUI thread."
            ))
            .size(12.0)
            .color(Color32::from_gray(140)),
        );
    }

    fn show_games_page(&mut self, ui: &mut egui::Ui) {
        page_heading(
            ui,
            "Games",
            "Retro games rendered directly into the EL framebuffer.",
        );
        self.handle_game_keyboard(ui);

        let mut selected_game = self.state.game.active();
        egui::ComboBox::from_id_salt("retro_game")
            .selected_text(selected_game.label())
            .show_ui(ui, |ui| {
                for game in GameKind::ALL {
                    ui.selectable_value(&mut selected_game, game, game.label());
                }
            });
        if selected_game != self.state.game.active() {
            self.state.select_game(selected_game);
        }

        card(ui, |ui| {
            ui.label(
                RichText::new(self.state.game.active().label())
                    .size(18.0)
                    .strong(),
            );
            ui.label(format!(
                "State: {}    Score: {}    Controls: Arrow keys / WASD",
                self.state.game.state().label(),
                self.state.game.score()
            ));
            if let (Some(lives), Some(pellets)) =
                (self.state.game.lives(), self.state.game.remaining_pellets())
            {
                ui.label(format!("Lives: {lives}    Pellets remaining: {pellets}"));
            }
            if let (Some(generation), Some(population)) = (
                self.state.game.life_generation(),
                self.state.game.life_population(),
            ) {
                ui.label(format!(
                    "Generation: {generation}    Living cells: {population}    Grid: 128×80"
                ));
            }
        });
        ui.add_space(12.0);

        ui.horizontal(|ui| {
            if ui.button("New game").clicked() {
                self.state.reset_game();
                self.state.play_game(Instant::now());
            }
            if self.state.game.state() == GameState::Running {
                if ui.button("Ⅱ Pause").clicked() {
                    self.state.pause_game();
                }
            } else if ui.button("▶ Play").clicked() {
                self.state.play_game(Instant::now());
            }
            if ui.button("Use as frame source").clicked() {
                self.state.activate_game();
            }
        });

        if self.state.game.active() == GameKind::Life {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Random field").clicked() {
                    self.state.randomize_life();
                }
                if ui.button("Clear").clicked() {
                    self.state.clear_life();
                }
                if ui.button("Place glider").clicked() {
                    self.state.seed_life_glider();
                }
                if ui.button("Single step").clicked() {
                    self.state.step_life();
                }
                if ui
                    .add_enabled(
                        self.state.game.state() != GameState::Running,
                        egui::Button::new("Toggle cell (Enter)"),
                    )
                    .clicked()
                {
                    self.state.toggle_life_cursor();
                }
            });
        }

        let mut speed = self.state.game.speed();
        let (speed_range, speed_label) = if self.state.game.active() == GameKind::Life {
            (1.0..=60.0, "Generations per second")
        } else {
            (2.0..=20.0, "Cells per second")
        };
        if ui
            .add(egui::Slider::new(&mut speed, speed_range).text(speed_label))
            .changed()
        {
            self.state.game.set_speed(speed);
        }
        ui.add_space(10.0);
        ui.vertical_centered(|ui| {
            if ui.button("↑").clicked() {
                self.state.send_game_input(GameInput::Up);
            }
            ui.horizontal(|ui| {
                if ui.button("←").clicked() {
                    self.state.send_game_input(GameInput::Left);
                }
                if ui.button("↓").clicked() {
                    self.state.send_game_input(GameInput::Down);
                }
                if ui.button("→").clicked() {
                    self.state.send_game_input(GameInput::Right);
                }
            });
        });
        ui.label(
            RichText::new(
                "Snake, Pac-Man and Game of Life are independent states behind the same binary Frame source. In Life, pause first, move the cursor with arrows/WASD, then press Enter to toggle a cell.",
            )
            .size(12.0)
            .color(Color32::from_gray(140)),
        );
    }

    fn handle_game_keyboard(&mut self, ui: &egui::Ui) {
        let direction = ui.input(|input| {
            if input.key_pressed(Key::ArrowUp) || input.key_pressed(Key::W) {
                Some(GameInput::Up)
            } else if input.key_pressed(Key::ArrowDown) || input.key_pressed(Key::S) {
                Some(GameInput::Down)
            } else if input.key_pressed(Key::ArrowLeft) || input.key_pressed(Key::A) {
                Some(GameInput::Left)
            } else if input.key_pressed(Key::ArrowRight) || input.key_pressed(Key::D) {
                Some(GameInput::Right)
            } else {
                None
            }
        });
        if let Some(direction) = direction {
            self.state.send_game_input(direction);
        }
        if ui.input(|input| input.key_pressed(Key::Space)) {
            if self.state.game.state() == GameState::Running {
                self.state.pause_game();
            } else {
                self.state.play_game(Instant::now());
            }
        }
        if self.state.game.active() == GameKind::Life
            && self.state.game.state() != GameState::Running
            && ui.input(|input| input.key_pressed(Key::Enter))
        {
            self.state.toggle_life_cursor();
        }
    }

    fn show_debug_page(&mut self, ui: &mut egui::Ui) {
        page_heading(ui, "Debug", "Protocol events and PC ↔ Pico traffic.");
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.state.debug.filters.show_tx, "Show TX");
            ui.checkbox(&mut self.state.debug.filters.show_rx, "Show RX");
            if self.state.device.profile == Profile::Cdc {
                ui.checkbox(&mut self.state.debug.filters.show_ack, "Show ELA1 ACK");
            }
            ui.checkbox(
                &mut self.state.debug.filters.show_frame_packets,
                "Show Frame packets",
            );
            ui.checkbox(
                &mut self.state.debug.filters.show_events,
                "Show events/errors",
            );
        });
        ui.horizontal(|ui| {
            ui.label(format!("{} retained entries", self.state.debug.len()));
            if ui.button("Clear log").clicked() {
                self.state.debug.clear();
            }
        });
        ui.add_space(8.0);

        card(ui, |ui| {
            egui::Grid::new("debug_metrics")
                .num_columns(4)
                .spacing([16.0, 6.0])
                .show(ui, |ui| {
                    metric_cell(
                        ui,
                        "Frame FPS",
                        format!("{:.0}", self.state.metrics.frame_fps()),
                    );
                    metric_cell(
                        ui,
                        "TX throughput",
                        format!(
                            "{:.1} KB/s",
                            self.state.metrics.tx_bytes_per_second() / 1024.0
                        ),
                    );
                    metric_cell(ui, "Frame ID", self.state.metrics.frame_id.to_string());
                    metric_cell(
                        ui,
                        if self.state.device.profile == Profile::Cdc {
                            "Last ACK"
                        } else {
                            "ACK (unused)"
                        },
                        self.state
                            .metrics
                            .last_ack_frame_id
                            .map_or_else(|| "—".to_owned(), |id| id.to_string()),
                    );
                    ui.end_row();
                    metric_cell(
                        ui,
                        if self.state.device.profile == Profile::Cdc {
                            "Requested Hz"
                        } else {
                            "Host limit (Hz)"
                        },
                        self.state.requested_refresh_hz().to_string(),
                    );
                    metric_cell(
                        ui,
                        "Payload",
                        format!("{} B", self.state.metrics.last_payload_bytes),
                    );
                    metric_cell(
                        ui,
                        "Compression",
                        format!("{:.1}%", self.state.metrics.last_compression_ratio * 100.0),
                    );
                    metric_cell(
                        ui,
                        "Retries / rejected",
                        format!(
                            "{} / {}",
                            self.state.metrics.retransmissions, self.state.metrics.rejected_frames
                        ),
                    );
                    metric_cell(
                        ui,
                        "Total TX",
                        format!("{} KB", self.state.metrics.total_tx_bytes / 1024),
                    );
                    ui.end_row();
                });
        });
        ui.add_space(8.0);

        let filters = self.state.debug.filters.clone();
        egui::Frame::new()
            .fill(Color32::from_rgb(10, 12, 15))
            .stroke(Stroke::new(1.0, Color32::from_rgb(48, 54, 64)))
            .corner_radius(6.0)
            .inner_margin(8.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .max_height(330.0)
                    .show(ui, |ui| {
                        for entry in self
                            .state
                            .debug
                            .entries()
                            .filter(|entry| filters.matches(entry))
                        {
                            let color = match entry.direction {
                                LogDirection::Tx => Color32::from_rgb(96, 165, 250),
                                LogDirection::Rx => Color32::from_rgb(75, 196, 128),
                                LogDirection::Event => Color32::from_gray(165),
                                LogDirection::Error => Color32::from_rgb(239, 104, 104),
                            };
                            let direction = match entry.direction {
                                LogDirection::Tx => "TX",
                                LogDirection::Rx => "RX",
                                LogDirection::Event => "EV",
                                LogDirection::Error => "ER",
                            };
                            let kind = entry.packet_kind.map_or("—", |kind| kind.label());
                            let frame = entry
                                .frame_id
                                .map_or_else(String::new, |id| format!(" frame={id}"));
                            ui.label(
                                RichText::new(format!(
                                    "{} [{direction}] {kind:<14} {:>5} B{frame}  {}",
                                    format_timestamp(entry.timestamp),
                                    entry.length,
                                    entry.summary
                                ))
                                .monospace()
                                .size(11.0)
                                .color(color),
                            );
                        }
                    });
            });
    }

    fn show_device_page(&mut self, ui: &mut egui::Ui) {
        page_heading(ui, "Device", "Select the transport and device.");
        let mut profile = self.state.device.profile;
        ui.add_enabled_ui(
            !self.state.device.is_connected() && !self.state.device.connecting,
            |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut profile, Profile::Cdc, "Serial / USB CDC");
                    #[cfg(target_os = "linux")]
                    ui.selectable_value(&mut profile, Profile::HsR3, "HS_R3 · FT232H bulk OUT");
                });
            },
        );
        self.state.set_profile(profile);
        ui.horizontal(|ui| {
            if ui.button("Refresh devices").clicked() {
                self.state.refresh_devices();
            }
            if self.state.device.is_connected() {
                if ui.button("Disconnect").clicked() {
                    self.state.disconnect_device();
                }
            } else if ui
                .add_enabled(!self.state.device.connecting, egui::Button::new("Connect"))
                .clicked()
            {
                self.state.connect_selected_device();
            }
        });
        ui.add_space(10.0);

        let selected_text = self
            .state
            .device
            .selected_device
            .and_then(|index| self.state.device.devices.get(index))
            .map_or("Select a device", |device| device.address.as_str());
        egui::ComboBox::from_id_salt("serial_device")
            .selected_text(selected_text)
            .width(340.0)
            .show_ui(ui, |ui| {
                for (index, device) in self.state.device.devices.iter().enumerate() {
                    ui.selectable_value(
                        &mut self.state.device.selected_device,
                        Some(index),
                        format!("{} — {}", device.address, device.description),
                    );
                }
            });
        if profile == Profile::Cdc {
            ui.horizontal(|ui| {
                ui.label("Manual device");
                ui.add(
                    egui::TextEdit::singleline(&mut self.state.device.manual_address)
                        .hint_text("/dev/ttyACM0 or COM3")
                        .desired_width(220.0),
                );
            });
            ui.horizontal(|ui| {
                ui.label("Baud rate");
                ui.add(
                    egui::DragValue::new(&mut self.state.device.baud_rate)
                        .range(9_600..=12_000_000)
                        .speed(9_600.0),
                );
            });
        } else {
            ui.horizontal(|ui| {
                ui.label("Host frame limit (Hz)");
                ui.add(
                    egui::DragValue::new(&mut self.state.device.hs_fps)
                        .range(1..=crate::protocol::hs::MAX_FPS),
                );
            });
        }
        ui.add_space(12.0);

        card(ui, |ui| {
            egui::Grid::new("device_status")
                .num_columns(2)
                .spacing([18.0, 7.0])
                .show(ui, |ui| {
                    status_row(
                        ui,
                        "Connection",
                        if self.state.device.is_connected() {
                            "Connected"
                        } else if self.state.device.connecting {
                            "Connecting"
                        } else {
                            "Disconnected"
                        },
                    );
                    status_row(
                        ui,
                        "Current device",
                        self.state
                            .device
                            .connected_address
                            .as_deref()
                            .unwrap_or("—"),
                    );
                    status_row(ui, "Protocol", profile.protocol());
                    status_row(
                        ui,
                        if profile == Profile::Cdc {
                            "Requested refresh"
                        } else {
                            "Host frame limit"
                        },
                        &format!("{} Hz", self.state.requested_refresh_hz()),
                    );
                    if profile == Profile::Cdc {
                        status_row(
                            ui,
                            "ACK state",
                            if self.state.waiting_for_ack() {
                                "Waiting"
                            } else {
                                "Idle"
                            },
                        );
                    }
                    status_row(
                        ui,
                        "Current Frame ID",
                        &self.state.metrics.frame_id.to_string(),
                    );
                    status_row(
                        ui,
                        "TX rate",
                        &format!(
                            "{:.1} KB/s",
                            self.state.metrics.tx_bytes_per_second() / 1024.0
                        ),
                    );
                    status_row(
                        ui,
                        "Error",
                        self.state.device.last_error.as_deref().unwrap_or("None"),
                    );
                });
        });
        ui.add_space(8.0);
        ui.label(
            RichText::new(if profile == Profile::Cdc {
                "USB CDC ignores the configured baud rate; ELI1 frames are ACK-gated."
            } else {
                "Select the EEPROM serial of the FT245 asynchronous FIFO board."
            })
            .size(11.0)
            .color(Color32::from_gray(130)),
        );
    }

    fn show_settings_page(&mut self, ui: &mut egui::Ui) {
        page_heading(ui, "Settings", "Frame pipeline and device-test controls.");
        card(ui, |ui| {
            ui.label(RichText::new("Transmission").strong());
            ui.checkbox(
                &mut self.state.auto_send_frames,
                "Automatically send final framebuffer when it changes",
            );
            ui.label(
                RichText::new(match self.state.device.profile {
                    Profile::Cdc => {
                        "Frames use Pico ELI1 keyframe/XOR + RAW/PackBits and wait for ELA1 ACK."
                    }
                    Profile::HsR3 => {
                        "ELH3 streams complete raw panel frames with hardware FIFO backpressure."
                    }
                })
                .size(12.0)
                .color(Color32::from_gray(140)),
            );
        });
        ui.add_space(12.0);
        card(ui, |ui| {
            ui.label(RichText::new("EL Screen Preview").strong());
            let gpu_available = self.preview.gpu_available();
            let backend = self.preview.backend_label();
            let gpu_error = self.preview.gpu_error().map(ToOwned::to_owned);
            let measured_refresh_hz = self.preview.measured_refresh_hz();
            let appearance = self.preview.appearance_mut();
            ui.checkbox(
                &mut appearance.yellow_el_glow,
                "Simulate yellow EL phosphor glow",
            );
            ui.add_enabled(
                appearance.yellow_el_glow,
                egui::Slider::new(&mut appearance.glow_strength, 0.25..=2.5).text("Glow strength"),
            );
            ui.add_enabled(
                appearance.yellow_el_glow,
                egui::Slider::new(&mut appearance.glow_radius, 1..=18).text("Glow radius"),
            );
            ui.add_enabled(
                appearance.yellow_el_glow && gpu_available,
                egui::Checkbox::new(
                    &mut appearance.gpu_acceleration,
                    "Use GPU shader acceleration",
                ),
            );
            ui.label(format!("Graphics backend: {backend}"));
            if appearance.yellow_el_glow && !appearance.gpu_acceleration {
                ui.label("EL effect path: CPU fallback");
            }
            if appearance.yellow_el_glow && appearance.gpu_acceleration && gpu_available {
                ui.label("Simulation output: physical preview pixels · display VSync");
            }
            ui.label(format!(
                "Measured preview repaint rate: {measured_refresh_hz} Hz"
            ));
            if !gpu_available && let Some(error) = gpu_error {
                ui.label(
                    RichText::new(format!("GPU unavailable: {error}"))
                        .size(11.0)
                        .color(Color32::from_rgb(239, 183, 74)),
                );
            }
            ui.label(
                RichText::new(
                    "The GPU path reconstructs a physical-resolution emission mask and applies full-resolution near glow plus a half-resolution far halo. It has no rise/fall history: pixels follow the current Frame immediately. Spatial passes are cached between source changes. The previous 640×400 CPU blur remains as a fallback. Preview processing never changes the binary Frame sent to Pico.",
                )
                .size(12.0)
                .color(Color32::from_gray(140)),
            );
        });
        ui.add_space(12.0);
        card(ui, |ui| {
            ui.label(RichText::new("Font fallbacks").strong());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("CJK / Japanese:").color(Color32::from_gray(135)));
                ui.label(font_path_label(self.font_report.cjk.as_deref()));
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Symbols:").color(Color32::from_gray(135)));
                ui.label(font_path_label(self.font_report.symbols.as_deref()));
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Icons / Nerd Font:").color(Color32::from_gray(135)));
                ui.label(font_path_label(self.font_report.icons.as_deref()));
            });
            ui.label("Glyph check: 日本語・中文・한국어  ● ▶ ■ ↔ ✓  \u{e0b0} \u{f07b}");
            ui.label(
                RichText::new(
                    "Override discovery with ELTERM_CJK_FONT, ELTERM_SYMBOL_FONT and ELTERM_ICON_FONT if needed.",
                )
                .size(12.0)
                .color(Color32::from_gray(140)),
            );
        });
        ui.add_space(12.0);
        card(ui, |ui| {
            ui.label(RichText::new("Test Pattern / Device Test").strong());
            ui.label(
                RichText::new("Selecting a pattern makes it the active Frame Source.")
                    .size(12.0)
                    .color(Color32::from_gray(140)),
            );
            let mut selected = self.state.test_pattern();
            egui::ComboBox::from_id_salt("test_pattern")
                .width(260.0)
                .selected_text(selected.label())
                .show_ui(ui, |ui| {
                    for pattern in TestPattern::ALL {
                        ui.selectable_value(&mut selected, pattern, pattern.label());
                    }
                });
            if selected != self.state.test_pattern() {
                self.state.set_test_pattern(selected);
            }
            if ui.button("Use selected pattern").clicked() {
                self.state.set_test_pattern(selected);
            }
        });
    }

    fn show_error(&mut self, ui: &mut egui::Ui) {
        if let Some(error) = &self.ui_error {
            ui.label(RichText::new(error).color(Color32::from_rgb(239, 104, 104)));
        }
    }

    fn show_status_bar(&self, root_ui: &mut egui::Ui) {
        egui::Panel::bottom("status_bar")
            .exact_size(34.0)
            .frame(
                egui::Frame::new()
                    .fill(Color32::from_rgb(18, 21, 26))
                    .inner_margin(egui::Margin::symmetric(16, 0)),
            )
            .show(root_ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(format!(
                        "Pico: {}",
                        self.state
                            .device
                            .connected_address
                            .as_deref()
                            .unwrap_or("No device")
                    ));
                    ui.separator();
                    ui.label(if self.state.device.is_connected() {
                        "Connected"
                    } else {
                        "Disconnected"
                    });
                    ui.separator();
                    ui.label(format!(
                        "{} · {} Hz",
                        self.state.device.profile.protocol(),
                        self.state.requested_refresh_hz()
                    ));
                });
            });
    }
}

impl eframe::App for ElTermApp {
    fn ui(&mut self, root_ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.state.tick(Instant::now());
        if self.state.active_page() != Page::Terminal {
            self.terminal_captured = false;
        }
        let context = root_ui.ctx().clone();
        if self.preview.wants_continuous_repaint()
            || (self.state.device.profile == Profile::HsR3
                && self.state.device.is_connected()
                && self.state.auto_send_frames)
        {
            context.request_repaint();
        } else {
            context.request_repaint_after(Duration::from_millis(16));
        }

        let f11_pressed = context.input(|input| input.key_pressed(Key::F11));
        let escape_pressed = context.input(|input| input.key_pressed(Key::Escape));
        if f11_pressed || (self.preview_fullscreen && escape_pressed) {
            self.preview_fullscreen = !self.preview_fullscreen;
            context.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.preview_fullscreen));
        }

        if self.preview_fullscreen {
            let mut exit_requested = false;
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(Color32::BLACK))
                .show(root_ui, |ui| {
                    exit_requested = self.preview.show(
                        ui,
                        self.state.final_frame(),
                        self.state.active_source().label(),
                        PreviewStatus {
                            pico_fps: self.state.metrics.frame_fps(),
                            tx_bytes_per_second: self.state.metrics.tx_bytes_per_second(),
                            frame_id: self.state.metrics.frame_id,
                            frame_revision: self.state.frame_revision(),
                        },
                        true,
                    );
                });
            let preview_hz = self.preview.measured_refresh_hz();
            egui::Area::new("fullscreen_preview_controls".into())
                .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-16.0, 16.0))
                .show(&context, |ui| {
                    egui::Frame::new()
                        .fill(Color32::from_black_alpha(190))
                        .corner_radius(6.0)
                        .inner_margin(8.0)
                        .show(ui, |ui| {
                            ui.label(format!("Preview {preview_hz} Hz"));
                            if ui.button("Exit fullscreen  Esc / F11").clicked() {
                                exit_requested = true;
                            }
                        });
                });
            if exit_requested {
                self.preview_fullscreen = false;
                context.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            }
            return;
        }

        self.show_header(root_ui);
        self.show_status_bar(root_ui);
        self.show_navigation(root_ui);

        let mut fullscreen_requested = false;
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(Color32::from_rgb(15, 18, 22))
                    .inner_margin(24.0),
            )
            .show(root_ui, |ui| {
                ui.columns(2, |columns| {
                    columns[0].set_min_width(390.0);
                    egui::ScrollArea::vertical().show(&mut columns[0], |ui| {
                        self.show_page(ui);
                    });
                    fullscreen_requested = self.preview.show(
                        &mut columns[1],
                        self.state.final_frame(),
                        self.state.active_source().label(),
                        PreviewStatus {
                            pico_fps: self.state.metrics.frame_fps(),
                            tx_bytes_per_second: self.state.metrics.tx_bytes_per_second(),
                            frame_id: self.state.metrics.frame_id,
                            frame_revision: self.state.frame_revision(),
                        },
                        false,
                    );
                });
            });
        if fullscreen_requested {
            self.preview_fullscreen = true;
            context.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
        }
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        if let Some(gl) = gl {
            self.preview.destroy(gl);
        }
    }
}

fn configure_style(context: &egui::Context) {
    context.set_theme(egui::Theme::Dark);
    context.style_mut_of(egui::Theme::Dark, |style| {
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        style.visuals.selection.bg_fill = Color32::from_rgb(47, 105, 178);
        style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(42, 48, 58);
        style.visuals.widgets.active.bg_fill = Color32::from_rgb(47, 105, 178);
    });
}

fn font_path_label(path: Option<&std::path::Path>) -> String {
    path.map_or_else(
        || "Not found (using built-in fallback)".to_owned(),
        |path| path.display().to_string(),
    )
}

fn terminal_input(event: &Event) -> Option<Vec<u8>> {
    match event {
        Event::Copy => Some(vec![3]),
        Event::Cut => Some(vec![24]),
        Event::Text(text) => Some(text.as_bytes().to_vec()),
        Event::Paste(text) => Some(text.as_bytes().to_vec()),
        Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } if modifiers.ctrl => key_to_control(*key).map(|byte| vec![byte]),
        Event::Key {
            key, pressed: true, ..
        } => match key {
            Key::Enter => Some(vec![b'\r']),
            Key::Backspace => Some(vec![0x7f]),
            Key::Tab => Some(vec![b'\t']),
            Key::Escape => Some(vec![0x1b]),
            Key::ArrowUp => Some(b"\x1b[A".to_vec()),
            Key::ArrowDown => Some(b"\x1b[B".to_vec()),
            Key::ArrowRight => Some(b"\x1b[C".to_vec()),
            Key::ArrowLeft => Some(b"\x1b[D".to_vec()),
            Key::Home => Some(b"\x1b[H".to_vec()),
            Key::End => Some(b"\x1b[F".to_vec()),
            Key::Delete => Some(b"\x1b[3~".to_vec()),
            Key::PageUp => Some(b"\x1b[5~".to_vec()),
            Key::PageDown => Some(b"\x1b[6~".to_vec()),
            _ => None,
        },
        _ => None,
    }
}

fn key_to_control(key: Key) -> Option<u8> {
    let index = match key {
        Key::A => 1,
        Key::B => 2,
        Key::C => 3,
        Key::D => 4,
        Key::E => 5,
        Key::F => 6,
        Key::G => 7,
        Key::H => 8,
        Key::I => 9,
        Key::J => 10,
        Key::K => 11,
        Key::L => 12,
        Key::M => 13,
        Key::N => 14,
        Key::O => 15,
        Key::P => 16,
        Key::Q => 17,
        Key::R => 18,
        Key::S => 19,
        Key::T => 20,
        Key::U => 21,
        Key::V => 22,
        Key::W => 23,
        Key::X => 24,
        Key::Y => 25,
        Key::Z => 26,
        _ => return None,
    };
    Some(index)
}

fn page_heading(ui: &mut egui::Ui, title: &str, description: &str) {
    ui.heading(title);
    ui.label(RichText::new(description).color(Color32::from_gray(150)));
    ui.add_space(14.0);
}

fn card(ui: &mut egui::Ui, contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::group(ui.style())
        .fill(Color32::from_rgb(23, 27, 33))
        .stroke(Stroke::new(1.0, Color32::from_rgb(48, 54, 64)))
        .corner_radius(8.0)
        .inner_margin(14.0)
        .show(ui, |ui| {
            ui.set_min_width((ui.available_width() - 4.0).max(1.0));
            contents(ui);
        });
}

fn metric_cell(ui: &mut egui::Ui, label: &str, value: String) {
    ui.vertical(|ui| {
        ui.label(
            RichText::new(label)
                .size(10.0)
                .color(Color32::from_gray(125)),
        );
        ui.label(RichText::new(value).strong());
    });
}

fn status_row(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.label(RichText::new(label).color(Color32::from_gray(135)));
    ui.label(value);
    ui.end_row();
}

fn format_duration(seconds: f64) -> String {
    let seconds = seconds.max(0.0);
    let minutes = (seconds / 60.0).floor() as u64;
    let remaining = seconds - minutes as f64 * 60.0;
    format!("{minutes:02}:{remaining:05.2}")
}

fn format_system_uptime(seconds: u64) -> String {
    let days = seconds / 86_400;
    let hours = (seconds / 3_600) % 24;
    let minutes = (seconds / 60) % 60;
    format!("{days}d {hours:02}h {minutes:02}m")
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Event, Key, Modifiers};

    use super::{key_to_control, terminal_input};

    #[test]
    fn common_terminal_keys_are_encoded() {
        assert_eq!(key_to_control(Key::C), Some(3));
        assert_eq!(key_to_control(Key::D), Some(4));
        assert_eq!(key_to_control(Key::Z), Some(26));
        let event = Event::Key {
            key: Key::ArrowUp,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        assert_eq!(terminal_input(&event), Some(b"\x1b[A".to_vec()));

        for (key, expected) in [
            (Key::Enter, b"\r".as_slice()),
            (Key::Backspace, b"\x7f".as_slice()),
            (Key::Tab, b"\t".as_slice()),
            (Key::Escape, b"\x1b".as_slice()),
        ] {
            let event = Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            };
            assert_eq!(terminal_input(&event).as_deref(), Some(expected));
        }
    }
}
