mod app;
mod debug;
mod domain;
mod fonts;
mod games;
mod hs_cli;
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
    if let Some(command) = std::env::args().nth(1) {
        if let Err(error) = hs_cli::run(&command, std::env::args().skip(2).collect()) {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return Ok(());
    }
    let renderer = match std::env::var("ELTERM_RENDERER") {
        Ok(value) if value.eq_ignore_ascii_case("glow") => eframe::Renderer::Glow,
        _ => eframe::Renderer::Wgpu,
    };
    let mut wgpu_options = eframe::egui_wgpu::WgpuConfiguration::default();
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut wgpu_options.wgpu_setup {
        setup.instance_descriptor.backends = eframe::egui_wgpu::wgpu::Backends::from_env()
            .unwrap_or(eframe::egui_wgpu::wgpu::Backends::VULKAN);
        setup.power_preference = eframe::egui_wgpu::wgpu::PowerPreference::HighPerformance;
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("EL-Term PC")
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([900.0, 600.0]),
        renderer,
        glow_options: eframe::egui_glow::GlowConfiguration {
            vsync: true,
            ..Default::default()
        },
        wgpu_options,
        ..Default::default()
    };

    eframe::run_native(
        "EL-Term PC",
        options,
        Box::new(|creation_context| Ok(Box::new(ui::ElTermApp::new(creation_context)))),
    )
}
