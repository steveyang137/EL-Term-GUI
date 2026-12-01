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
        draw_dot_grid(&mut frame, 8, 54, 624, 334, 32, 24);
        draw_hazard_band(&mut frame, 0, 0, self.width.min(640), 7, 14);
        draw_text(&mut frame, "EL-TERM / MAGI SYS", 16, 13, 2);

        let condition = system_condition(&self.snapshot);
        draw_ui_text(&mut frame, &format!("STATUS:{condition}"), 424, 11);
        draw_ui_text(
            &mut frame,
            &format!("UP {}", format_duration(self.snapshot.uptime_seconds)),
            480,
            29,
        );
        draw_text(
            &mut frame,
            &truncate(&self.snapshot.hostname, 26),
            16,
            37,
            1,
        );
        fill_rect(&mut frame, 0, 49, self.width.min(640), 2, true);
        fill_rect(&mut frame, 318, 49, 92, 4, true);

        draw_tech_panel(&mut frame, 12, 62, 390, 158, "A-01 PROCESSOR");
        draw_ui_text(&mut frame, "SYNC RATIO", 28, 84);
        draw_text(
            &mut frame,
            &format!("{:05.1}%", self.snapshot.cpu_usage),
            28,
            103,
            3,
        );
        draw_ui_text(
            &mut frame,
            &format!("CLOCK {:>5} MHZ", self.snapshot.cpu_frequency_mhz),
            226,
            84,
        );
        draw_core_bars(&mut frame, &self.snapshot.per_cpu_usage, 228, 105, 150, 42);
        draw_segmented_bar(
            &mut frame,
            28,
            153,
            350,
            11,
            self.snapshot.cpu_usage / 100.0,
            20,
        );
        draw_history_grid(&mut frame, 28, 174, 350, 25, 4);
        draw_history(&mut frame, &self.cpu_history, 28, 174, 350, 25, 100.0);
        draw_ui_text(&mut frame, &truncate(&self.snapshot.cpu_brand, 43), 28, 201);

        draw_tech_panel(&mut frame, 12, 230, 390, 158, "B-02 I/O NETWORK");
        draw_ui_text(
            &mut frame,
            &format!(
                "RX {:>10}/S",
                format_bytes(self.snapshot.network_received_per_second)
            ),
            28,
            252,
        );
        draw_ui_text(
            &mut frame,
            &format!(
                "TX {:>10}/S",
                format_bytes(self.snapshot.network_transmitted_per_second)
            ),
            218,
            252,
        );
        let network_peak = self
            .receive_history
            .iter()
            .chain(&self.transmit_history)
            .copied()
            .max()
            .unwrap_or(1)
            .max(1) as f32;
        draw_history_grid(&mut frame, 28, 279, 350, 35, 4);
        draw_history(
            &mut frame,
            &self.receive_history,
            28,
            279,
            350,
            35,
            network_peak,
        );
        draw_ui_text(&mut frame, "RECEIVE CHANNEL / 00", 28, 316);
        draw_history_grid(&mut frame, 28, 335, 350, 34, 4);
        draw_history(
            &mut frame,
            &self.transmit_history,
            28,
            335,
            350,
            34,
            network_peak,
        );
        draw_ui_text(&mut frame, "TRANSMIT CH / 01", 28, 371);

        draw_tech_panel(&mut frame, 414, 62, 214, 96, "C-03 MEMORY");
        draw_ui_text(
            &mut frame,
            &format!(
                "{} / {}",
                format_bytes(self.snapshot.memory_used),
                format_bytes(self.snapshot.memory_total)
            ),
            430,
            84,
        );
        draw_segmented_bar(
            &mut frame,
            430,
            106,
            180,
            12,
            ratio(self.snapshot.memory_used, self.snapshot.memory_total),
            12,
        );
        draw_ui_text(
            &mut frame,
            &format!(
                "SWP {} / {}",
                format_bytes(self.snapshot.swap_used),
                format_bytes(self.snapshot.swap_total)
            ),
            430,
            128,
        );

        draw_tech_panel(&mut frame, 414, 168, 214, 96, "D-04 STORAGE");
        draw_ui_text(
            &mut frame,
            &truncate(&self.snapshot.disk_name, 21),
            430,
            190,
        );
        draw_ui_text(
            &mut frame,
            &format!(
                "{} / {}",
                format_bytes(self.snapshot.disk_used),
                format_bytes(self.snapshot.disk_total)
            ),
            430,
            210,
        );
        draw_segmented_bar(
            &mut frame,
            430,
            231,
            180,
            12,
            ratio(self.snapshot.disk_used, self.snapshot.disk_total),
            12,
        );

        draw_tech_panel(&mut frame, 414, 274, 214, 114, "E-05 ENVIRONMENT");
        draw_ui_text(
            &mut frame,
            &format!(
                "THERMAL  {}",
                self.snapshot
                    .temperature_celsius
                    .map(|temperature| format!("{temperature:>4.0} C"))
                    .unwrap_or_else(|| "  N/A".to_owned())
            ),
            430,
            298,
        );
        draw_ui_text(
            &mut frame,
            &format!("LOAD-01  {:>5.2}", self.snapshot.load_average[0]),
            430,
            318,
        );
        draw_ui_text(
            &mut frame,
            &format!("LOAD-05  {:>5.2}", self.snapshot.load_average[1]),
            430,
            337,
        );
        draw_ui_text(
            &mut frame,
            &format!("LOAD-15  {:>5.2}", self.snapshot.load_average[2]),
            430,
            356,
        );
        draw_hazard_band(&mut frame, 430, 375, 180, 5, 10);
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

fn system_condition(snapshot: &SystemSnapshot) -> &'static str {
    let memory = ratio(snapshot.memory_used, snapshot.memory_total);
    let temperature = snapshot.temperature_celsius.unwrap_or(0.0);
    if snapshot.cpu_usage >= 92.0 || memory >= 0.95 || temperature >= 88.0 {
        "ALERT"
    } else if snapshot.cpu_usage >= 75.0 || memory >= 0.82 || temperature >= 76.0 {
        "CAUTION"
    } else {
        "NOMINAL"
    }
}

fn draw_tech_panel(
    frame: &mut Frame,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    title: &str,
) {
    let cut = 10;
    let right = x + width.saturating_sub(1);
    let bottom = y + height.saturating_sub(1);
    fill_rect(
        frame,
        x + 1,
        y + 1,
        width.saturating_sub(2),
        height.saturating_sub(2),
        false,
    );
    draw_line(frame, x + cut, y, right - cut, y, true);
    draw_line(frame, right - cut, y, right, y + cut, true);
    draw_line(frame, right, y + cut, right, bottom - cut, true);
    draw_line(frame, right, bottom - cut, right - cut, bottom, true);
    draw_line(frame, right - cut, bottom, x + cut, bottom, true);
    draw_line(frame, x + cut, bottom, x, bottom - cut, true);
    draw_line(frame, x, bottom - cut, x, y + cut, true);
    draw_line(frame, x, y + cut, x + cut, y, true);
    let inner_right = right.saturating_sub(1);
    let inner_bottom = bottom.saturating_sub(1);
    draw_line(frame, x + cut + 1, y + 1, inner_right - cut, y + 1, true);
    draw_line(
        frame,
        inner_right - cut,
        y + 1,
        inner_right,
        y + cut + 1,
        true,
    );
    draw_line(
        frame,
        inner_right,
        y + cut + 1,
        inner_right,
        inner_bottom - cut,
        true,
    );
    draw_line(
        frame,
        inner_right,
        inner_bottom - cut,
        inner_right - cut,
        inner_bottom,
        true,
    );
    draw_line(
        frame,
        inner_right - cut,
        inner_bottom,
        x + cut + 1,
        inner_bottom,
        true,
    );
    draw_line(
        frame,
        x + cut + 1,
        inner_bottom,
        x + 1,
        inner_bottom - cut,
        true,
    );
    draw_line(frame, x + 1, inner_bottom - cut, x + 1, y + cut + 1, true);
    draw_line(frame, x + 1, y + cut + 1, x + cut + 1, y + 1, true);

    let label_width = (title.chars().count() * 8 + 14).min(width.saturating_sub(34));
    fill_rect(frame, x + 12, y + 2, label_width, 15, true);
    draw_text_value(frame, title, x + 17, y + 5, 1, false);
    fill_rect(frame, right.saturating_sub(15), y + 4, 3, 7, true);
    fill_rect(frame, right.saturating_sub(9), y + 4, 3, 7, true);
    fill_rect(frame, x + 5, bottom.saturating_sub(5), 28, 2, true);
    fill_rect(
        frame,
        right.saturating_sub(33),
        bottom.saturating_sub(5),
        28,
        2,
        true,
    );
}

fn draw_segmented_bar(
    frame: &mut Frame,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    value: f32,
    segments: usize,
) {
    if segments == 0 || width < segments {
        return;
    }
    let gap = 2;
    let segment_width = (width + gap) / segments;
    let active = (value.clamp(0.0, 1.0) * segments as f32).ceil() as usize;
    for index in 0..segments {
        let segment_x = x + index * segment_width;
        let visible_width = segment_width.saturating_sub(gap).max(1);
        if index < active {
            fill_rect(frame, segment_x, y, visible_width, height, true);
        } else {
            fill_rect(
                frame,
                segment_x,
                y + height.saturating_sub(2),
                visible_width,
                2,
                true,
            );
        }
    }
}

fn draw_dot_grid(
    frame: &mut Frame,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    step_x: usize,
    step_y: usize,
) {
    for dot_y in (y..y.saturating_add(height)).step_by(step_y.max(1)) {
        for dot_x in (x..x.saturating_add(width)).step_by(step_x.max(1)) {
            fill_rect(frame, dot_x, dot_y, 2, 2, true);
        }
    }
}

fn draw_hazard_band(
    frame: &mut Frame,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    period: usize,
) {
    fill_rect(frame, x, y, width, 1, true);
    fill_rect(frame, x, y + height.saturating_sub(1), width, 1, true);
    for stripe_x in (x..x.saturating_add(width + height)).step_by(period.max(2)) {
        let start_x = stripe_x.saturating_sub(height);
        draw_line(
            frame,
            start_x,
            y + height.saturating_sub(1),
            stripe_x,
            y,
            true,
        );
    }
}

fn draw_history_grid(
    frame: &mut Frame,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    rows: usize,
) {
    for row in 0..=rows {
        let line_y = y + row * height / rows.max(1);
        for line_x in (x..x + width).step_by(4) {
            frame.set_pixel(line_x, line_y, true);
        }
    }
    for column in 0..=7 {
        let line_x = x + column * width / 7;
        for line_y in (y..y + height).step_by(4) {
            frame.set_pixel(line_x, line_y, true);
        }
    }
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

fn draw_line(frame: &mut Frame, x0: usize, y0: usize, x1: usize, y1: usize, on: bool) {
    let (mut x0, mut y0) = (x0 as isize, y0 as isize);
    let (x1, y1) = (x1 as isize, y1 as isize);
    let dx = (x1 - x0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let dy = -(y1 - y0).abs();
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut error = dx + dy;

    loop {
        if x0 >= 0 && y0 >= 0 {
            frame.set_pixel(x0 as usize, y0 as usize, on);
        }
        if x0 == x1 && y0 == y1 {
            break;
        }
        let doubled = error * 2;
        if doubled >= dy {
            error += dy;
            x0 += sx;
        }
        if doubled <= dx {
            error += dx;
            y0 += sy;
        }
    }
}

fn fill_rect(frame: &mut Frame, x: usize, y: usize, width: usize, height: usize, on: bool) {
    for pixel_y in y..(y + height).min(frame.height) {
        for pixel_x in x..(x + width).min(frame.width) {
            frame.set_pixel(pixel_x, pixel_y, on);
        }
    }
}

fn draw_text(frame: &mut Frame, text: &str, x: usize, y: usize, scale: usize) {
    draw_text_value(frame, text, x, y, scale, true);
}

fn draw_ui_text(frame: &mut Frame, text: &str, x: usize, y: usize) {
    draw_text_scaled_value(frame, text, x, y, 1, 2, true);
}

fn draw_text_value(frame: &mut Frame, text: &str, x: usize, y: usize, scale: usize, on: bool) {
    draw_text_scaled_value(frame, text, x, y, scale, scale, on);
}

#[allow(clippy::too_many_arguments)]
fn draw_text_scaled_value(
    frame: &mut Frame,
    text: &str,
    x: usize,
    y: usize,
    scale_x: usize,
    scale_y: usize,
    on: bool,
) {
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
                            cursor_x + glyph_x * scale_x,
                            y + glyph_y * scale_y,
                            scale_x,
                            scale_y,
                            on,
                        );
                    }
                }
            }
        }
        cursor_x += 8 * scale_x;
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
    use super::{SystemDashboard, SystemSnapshot, format_bytes, ratio, system_condition};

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
        assert_eq!(frame.pixel(12, 62), Some(0));
        assert_eq!(frame.pixel(22, 62), Some(1));
    }

    #[test]
    fn system_condition_uses_eva_style_alert_thresholds() {
        let mut snapshot = SystemSnapshot::default();
        assert_eq!(system_condition(&snapshot), "NOMINAL");
        snapshot.cpu_usage = 80.0;
        assert_eq!(system_condition(&snapshot), "CAUTION");
        snapshot.cpu_usage = 95.0;
        assert_eq!(system_condition(&snapshot), "ALERT");
    }
}
