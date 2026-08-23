mod app;
mod debug;
mod domain;
mod fonts;
mod games;
mod music;
mod phira;
mod protocol;
mod screen_capture;
mod sources;
mod system_dashboard;
mod terminal;
mod transport;
mod ui;
mod video;

use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("EL-Term PC")
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([900.0, 600.0]),
        renderer: eframe::Renderer::Glow,
        glow_options: eframe::egui_glow::GlowConfiguration {
            vsync: true,
            ..Default::default()
        },
        ..Default::default()
    };

    eframe::run_native(
        "EL-Term PC",
        options,
        Box::new(|creation_context| Ok(Box::new(ui::ElTermApp::new(creation_context)))),
    )
}
