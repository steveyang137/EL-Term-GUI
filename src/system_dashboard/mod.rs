//! Background PC telemetry and a monochrome control-center framebuffer.

use std::{
    collections::VecDeque,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

use font8x8::{BASIC_FONTS, UnicodeFonts};
use sysinfo::{Components, Disks, Networks, System};

use crate::domain::frame::Frame;

const HISTORY_LENGTH: usize = 72;

#[derive(Clone, Debug, Default)]
pub struct SystemSnapshot {
    pub hostname: String,
    pub os: String,
    pub cpu_brand: String,
    pub cpu_usage: f32,
    pub per_cpu_usage: Vec<f32>,
    pub cpu_frequency_mhz: u64,
    pub memory_used: u64,
    pub memory_total: u64,
    pub swap_used: u64,
    pub swap_total: u64,
    pub disk_used: u64,
    pub disk_total: u64,
    pub disk_name: String,
    pub network_received_per_second: u64,
    pub network_transmitted_per_second: u64,
    pub temperature_celsius: Option<f32>,
    pub uptime_seconds: u64,
    pub load_average: [f64; 3],
}

pub struct SystemDashboard {
    width: usize,
    height: usize,
    snapshot: SystemSnapshot,
    cpu_history: VecDeque<f32>,
    receive_history: VecDeque<u64>,
    transmit_history: VecDeque<u64>,
    current_frame: Frame,
    snapshots: Receiver<SystemSnapshot>,
    shutdown: Arc<AtomicBool>,
    last_updated: Option<Instant>,
}

impl SystemDashboard {
    pub fn new(width: usize, height: usize) -> Self {
        let (sender, snapshots) = mpsc::sync_channel(2);
        let shutdown = Arc::new(AtomicBool::new(false));
        let worker_shutdown = Arc::clone(&shutdown);
        let _ = thread::Builder::new()
            .name("elterm-system-monitor".to_owned())
            .spawn(move || monitor_system(sender, worker_shutdown));

        let mut dashboard = Self {
            width,
            height,
            snapshot: SystemSnapshot::default(),
            cpu_history: VecDeque::with_capacity(HISTORY_LENGTH),
            receive_history: VecDeque::with_capacity(HISTORY_LENGTH),
            transmit_history: VecDeque::with_capacity(HISTORY_LENGTH),
            current_frame: Frame::blank(width, height),
            snapshots,
            shutdown,
            last_updated: None,
        };
        dashboard.current_frame = dashboard.render_frame();
        dashboard
    }

    pub fn tick(&mut self, now: Instant) -> Option<Frame> {
        let mut latest = None;
        for snapshot in self.snapshots.try_iter() {
            latest = Some(snapshot);
        }
        let snapshot = latest?;
        self.snapshot = snapshot;
        push_history(&mut self.cpu_history, self.snapshot.cpu_usage);
        push_history(
            &mut self.receive_history,
            self.snapshot.network_received_per_second,
        );
        push_history(
            &mut self.transmit_history,
            self.snapshot.network_transmitted_per_second,
        );
        self.last_updated = Some(now);
        self.current_frame = self.render_frame();
        Some(self.current_frame.clone())
    }

    pub fn snapshot(&self) -> &SystemSnapshot {
        &self.snapshot
    }

    pub fn current_frame(&self) -> Frame {
        self.current_frame.clone()
    }

    pub fn last_updated(&self) -> Option<Instant> {
        self.last_updated
    }

    fn render_frame(&self) -> Frame {
        let mut frame = Frame::blank(self.width, self.height);
        draw_text(&mut frame, "SYSTEM CONTROL", 20, 14, 2);
        draw_text(
            &mut frame,
            &truncate(&self.snapshot.hostname, 34),
            22,
            40,
            1,
        );
        draw_text(
            &mut frame,
            &format!("UP {}", format_duration(self.snapshot.uptime_seconds)),
            500,
            20,
            1,
        );

        draw_panel(&mut frame, 20, 62, 290, 148, "CPU");
        draw_text(
            &mut frame,
            &format!("{:05.1}%", self.snapshot.cpu_usage),
            36,
            90,
            2,
        );
        draw_text(
            &mut frame,
            &format!("{} MHZ", self.snapshot.cpu_frequency_mhz),
            178,
            96,
            1,
        );
        draw_bar(
            &mut frame,
            36,
            120,
            256,
            10,
            self.snapshot.cpu_usage / 100.0,
        );
        draw_core_bars(&mut frame, &self.snapshot.per_cpu_usage, 36, 140, 256, 28);
        draw_history(&mut frame, &self.cpu_history, 36, 176, 256, 20, 100.0);

        draw_panel(&mut frame, 330, 62, 290, 148, "MEMORY");
        draw_text(
            &mut frame,
            &format!(
                "{} / {}",
                format_bytes(self.snapshot.memory_used),
                format_bytes(self.snapshot.memory_total)
            ),
            346,
            92,
            1,
        );
        draw_bar(
            &mut frame,
            346,
            116,
            256,
            14,
            ratio(self.snapshot.memory_used, self.snapshot.memory_total),
        );
        draw_text(
            &mut frame,
            &format!(
                "SWAP {} / {}",
                format_bytes(self.snapshot.swap_used),
                format_bytes(self.snapshot.swap_total)
            ),
            346,
            146,
            1,
        );
        draw_text(
            &mut frame,
            &format!(
                "TEMP {}",
                self.snapshot
                    .temperature_celsius
                    .map(|temperature| format!("{temperature:.0} C"))
                    .unwrap_or_else(|| "N/A".to_owned())
            ),
            346,
            174,
            1,
        );

        draw_panel(&mut frame, 20, 226, 290, 154, "STORAGE");
        draw_text(
            &mut frame,
            &truncate(&self.snapshot.disk_name, 28),
            36,
            256,
            1,
        );
        draw_text(
            &mut frame,
            &format!(
                "{} / {}",
                format_bytes(self.snapshot.disk_used),
                format_bytes(self.snapshot.disk_total)
            ),
            36,
            282,
            1,
        );
        draw_bar(
            &mut frame,
            36,
            306,
            256,
            14,
            ratio(self.snapshot.disk_used, self.snapshot.disk_total),
        );
        draw_text(
            &mut frame,
            &format!(
                "LOAD {:.2} {:.2} {:.2}",
                self.snapshot.load_average[0],
                self.snapshot.load_average[1],
                self.snapshot.load_average[2]
            ),
            36,
            342,
            1,
        );

        draw_panel(&mut frame, 330, 226, 290, 154, "NETWORK");
        draw_text(
            &mut frame,
            &format!(
                "DOWN {}/S",
                format_bytes(self.snapshot.network_received_per_second)
            ),
            346,
            256,
            1,
        );
        draw_text(
            &mut frame,
            &format!(
                "UP   {}/S",
                format_bytes(self.snapshot.network_transmitted_per_second)
            ),
            346,
            278,
            1,
        );
        let network_peak = self
            .receive_history
            .iter()
            .chain(&self.transmit_history)
            .copied()
            .max()
            .unwrap_or(1)
            .max(1) as f32;
        draw_history(
            &mut frame,
            &self.receive_history,
            346,
            310,
            256,
            24,
            network_peak,
        );
        draw_history(
            &mut frame,
            &self.transmit_history,
            346,
            342,
            256,
            24,
            network_peak,
        );
        frame
    }
}

impl Drop for SystemDashboard {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
    }
}

fn monitor_system(sender: SyncSender<SystemSnapshot>, shutdown: Arc<AtomicBool>) {
    let mut system = System::new_all();
    let mut networks = Networks::new_with_refreshed_list();
    let mut disks = Disks::new_with_refreshed_list();
    let mut components = Components::new_with_refreshed_list();

    while !shutdown.load(Ordering::Acquire) {
        system.refresh_cpu_usage();
        system.refresh_memory();
        networks.refresh(true);
        disks.refresh(true);
        components.refresh(true);

        let snapshot = collect_snapshot(&system, &networks, &disks, &components);
        let _ = sender.try_send(snapshot);
        for _ in 0..10 {
            if shutdown.load(Ordering::Acquire) {
                return;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
}

fn collect_snapshot(
    system: &System,
    networks: &Networks,
    disks: &Disks,
    components: &Components,
) -> SystemSnapshot {
    let disk = disks
        .iter()
        .find(|disk| disk.mount_point() == Path::new("/"))
        .or_else(|| disks.iter().max_by_key(|disk| disk.total_space()));
    let disk_total = disk.map_or(0, |disk| disk.total_space());
    let disk_available = disk.map_or(0, |disk| disk.available_space());
    let received = networks
        .iter()
        .filter(|(name, _)| name.as_str() != "lo")
        .map(|(_, network)| network.received())
        .sum();
    let transmitted = networks
        .iter()
        .filter(|(name, _)| name.as_str() != "lo")
        .map(|(_, network)| network.transmitted())
        .sum();
    let temperature = components
        .iter()
        .filter_map(|component| component.temperature())
        .filter(|temperature| temperature.is_finite())
        .max_by(f32::total_cmp);
    let load = System::load_average();

    SystemSnapshot {
        hostname: System::host_name().unwrap_or_else(|| "UNKNOWN HOST".to_owned()),
        os: format!(
            "{} {}",
            System::name().unwrap_or_else(|| "Unknown OS".to_owned()),
            System::os_version().unwrap_or_default()
        )
        .trim()
        .to_owned(),
        cpu_brand: system
            .cpus()
            .first()
            .map(|cpu| cpu.brand().to_owned())
            .unwrap_or_else(|| "Unknown CPU".to_owned()),
        cpu_usage: system.global_cpu_usage(),
        per_cpu_usage: system.cpus().iter().map(|cpu| cpu.cpu_usage()).collect(),
        cpu_frequency_mhz: system.cpus().first().map_or(0, |cpu| cpu.frequency()),
        memory_used: system.used_memory(),
        memory_total: system.total_memory(),
        swap_used: system.used_swap(),
        swap_total: system.total_swap(),
        disk_used: disk_total.saturating_sub(disk_available),
        disk_total,
        disk_name: disk
            .map(|disk| disk.name().to_string_lossy().into_owned())
            .unwrap_or_else(|| "No disk".to_owned()),
        network_received_per_second: received,
        network_transmitted_per_second: transmitted,
        temperature_celsius: temperature,
        uptime_seconds: System::uptime(),
        load_average: [load.one, load.five, load.fifteen],
    }
}

fn push_history<T>(history: &mut VecDeque<T>, value: T) {
    if history.len() == HISTORY_LENGTH {
        history.pop_front();
    }
    history.push_back(value);
}

fn draw_panel(frame: &mut Frame, x: usize, y: usize, width: usize, height: usize, title: &str) {
    draw_rect_outline(frame, x, y, width, height, 2);
    fill_rect(frame, x + 8, y - 1, title.len() * 8 + 8, 11, false);
    draw_text(frame, title, x + 12, y + 1, 1);
}

fn draw_bar(frame: &mut Frame, x: usize, y: usize, width: usize, height: usize, value: f32) {
    draw_rect_outline(frame, x, y, width, height, 1);
    let filled = ((width.saturating_sub(4)) as f32 * value.clamp(0.0, 1.0)) as usize;
    fill_rect(frame, x + 2, y + 2, filled, height.saturating_sub(4), true);
}

fn draw_core_bars(
    frame: &mut Frame,
    values: &[f32],
    x: usize,
    y: usize,
    width: usize,
    height: usize,
) {
    let visible = values.len().clamp(1, 32);
    let bar_width = (width / visible).max(2);
    for (index, usage) in values.iter().copied().take(visible).enumerate() {
        let bar_height = ((height as f32 - 2.0) * (usage / 100.0).clamp(0.0, 1.0)) as usize;
        fill_rect(
            frame,
            x + index * bar_width,
            y + height - bar_height,
            bar_width.saturating_sub(1),
            bar_height,
            true,
        );
    }
}

trait HistoryValue {
    fn into_f32(self) -> f32;
}

impl HistoryValue for f32 {
    fn into_f32(self) -> f32 {
        self
    }
}

impl HistoryValue for u64 {
    fn into_f32(self) -> f32 {
        self as f32
    }
}

fn draw_history<T: Copy + HistoryValue>(
    frame: &mut Frame,
    history: &VecDeque<T>,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    maximum: f32,
) {
    if history.is_empty() || maximum <= 0.0 {
        return;
    }
    let step = width as f32 / HISTORY_LENGTH as f32;
    for (index, value) in history.iter().copied().enumerate() {
        let normalized = (value.into_f32() / maximum).clamp(0.0, 1.0);
        let bar_height = (normalized * height as f32).round() as usize;
        fill_rect(
            frame,
            x + (index as f32 * step) as usize,
            y + height - bar_height,
            step.ceil() as usize,
            bar_height.max(1),
            true,
        );
    }
}

fn draw_rect_outline(
    frame: &mut Frame,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    thickness: usize,
) {
    fill_rect(frame, x, y, width, thickness, true);
    fill_rect(frame, x, y + height - thickness, width, thickness, true);
    fill_rect(frame, x, y, thickness, height, true);
    fill_rect(frame, x + width - thickness, y, thickness, height, true);
}

fn fill_rect(frame: &mut Frame, x: usize, y: usize, width: usize, height: usize, on: bool) {
    for pixel_y in y..(y + height).min(frame.height) {
        for pixel_x in x..(x + width).min(frame.width) {
            frame.set_pixel(pixel_x, pixel_y, on);
        }
    }
}

fn draw_text(frame: &mut Frame, text: &str, x: usize, y: usize, scale: usize) {
    let mut cursor_x = x;
    for character in text.chars() {
        let character = if character.is_ascii() {
            character.to_ascii_uppercase()
        } else {
            '?'
        };
        if let Some(glyph) = BASIC_FONTS.get(character) {
            for (glyph_y, row) in glyph.iter().copied().enumerate() {
                for glyph_x in 0..8 {
                    if row & (1 << glyph_x) != 0 {
                        fill_rect(
                            frame,
                            cursor_x + glyph_x * scale,
                            y + glyph_y * scale,
                            scale,
                            scale,
                            true,
                        );
                    }
                }
            }
        }
        cursor_x += 8 * scale;
    }
}

fn ratio(used: u64, total: u64) -> f32 {
    if total == 0 {
        0.0
    } else {
        used as f32 / total as f32
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn format_duration(seconds: u64) -> String {
    let days = seconds / 86_400;
    let hours = (seconds / 3_600) % 24;
    let minutes = (seconds / 60) % 60;
    format!("{days}D {hours:02}:{minutes:02}")
}

fn truncate(text: &str, max_characters: usize) -> String {
    text.chars().take(max_characters).collect()
}

#[cfg(test)]
mod tests {
    use super::{SystemDashboard, format_bytes, ratio};

    #[test]
    fn byte_units_are_human_readable() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1_073_741_824), "1.0 GB");
    }

    #[test]
    fn ratio_handles_missing_capacity() {
        assert_eq!(ratio(10, 0), 0.0);
        assert_eq!(ratio(50, 100), 0.5);
    }

    #[test]
    fn initial_dashboard_frame_is_binary() {
        let dashboard = SystemDashboard::new(640, 400);
        let frame = dashboard.current_frame();
        assert_eq!((frame.width, frame.height), (640, 400));
        assert!(frame.pixels.iter().all(|pixel| matches!(pixel, 0 | 1)));
        assert!(frame.pixels.contains(&1));
    }
}
