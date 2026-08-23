//! MPRIS metadata and system-output audio spectrum rendered as a binary `Frame`.

use std::{
    collections::HashMap,
    io::Read,
    process::{Child, ChildStdout, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use font8x8::{BASIC_FONTS, UnicodeFonts};
use fontdue::{Font, FontSettings};
use mpris::{PlaybackStatus, PlayerFinder};
use rustfft::{FftPlanner, num_complex::Complex32};
use unicode_width::UnicodeWidthChar;

use crate::{
    domain::frame::Frame,
    fonts::{FontRole, load_font},
};

const SAMPLE_RATE: f32 = 48_000.0;
const CHANNELS: usize = 2;
const FFT_SIZE: usize = 2_048;
const FFT_HOP: usize = 1_024;
const SPECTRUM_BANDS: usize = 48;
const SPECTRUM_MIN_HZ: f32 = 35.0;
const SPECTRUM_MAX_HZ: f32 = 18_000.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MusicPlaybackState {
    Playing,
    Paused,
    #[default]
    Stopped,
}

impl MusicPlaybackState {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Playing => "Playing",
            Self::Paused => "Paused",
            Self::Stopped => "Stopped",
        }
    }
}

#[derive(Clone, Debug)]
pub struct PlaybackSnapshot {
    pub player: String,
    pub title: String,
    pub artist: String,
    pub duration: Duration,
    pub position: Duration,
    pub state: MusicPlaybackState,
    queried_at: Instant,
}

impl Default for PlaybackSnapshot {
    fn default() -> Self {
        Self {
            player: "No MPRIS player".to_owned(),
            title: "Nothing playing".to_owned(),
            artist: String::new(),
            duration: Duration::ZERO,
            position: Duration::ZERO,
            state: MusicPlaybackState::Stopped,
            queried_at: Instant::now(),
        }
    }
}

impl PlaybackSnapshot {
    pub fn estimated_position(&self, now: Instant) -> Duration {
        let position = if self.state == MusicPlaybackState::Playing {
            self.position
                .saturating_add(now.saturating_duration_since(self.queried_at))
        } else {
            self.position
        };
        if self.duration.is_zero() {
            position
        } else {
            position.min(self.duration)
        }
    }
}

enum WorkerEvent {
    Metadata(PlaybackSnapshot),
    Spectrum(Vec<f32>),
    MprisError(String),
    CaptureStatus(String),
}

/// Owns the platform adapters but exposes only complete binary frames to `AppState`.
pub struct MusicVisualizer {
    width: usize,
    height: usize,
    snapshot: PlaybackSnapshot,
    spectrum: Vec<f32>,
    mpris_status: String,
    capture_status: String,
    running: bool,
    events: Option<Receiver<WorkerEvent>>,
    stop: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
    capture_child: Option<Child>,
    last_rendered_at: Instant,
    text: FrameTextRenderer,
}

impl MusicVisualizer {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            snapshot: PlaybackSnapshot::default(),
            spectrum: vec![0.0; SPECTRUM_BANDS],
            mpris_status: "Not started".to_owned(),
            capture_status: "Not started".to_owned(),
            running: false,
            events: None,
            stop: Arc::new(AtomicBool::new(false)),
            workers: Vec::new(),
            capture_child: None,
            last_rendered_at: Instant::now(),
            text: FrameTextRenderer::load(),
        }
    }

    pub fn start(&mut self) -> Result<(), String> {
        if self.running {
            return Ok(());
        }
        self.stop();
        self.stop = Arc::new(AtomicBool::new(false));
        let (event_tx, event_rx) = mpsc::channel();

        let mpris_stop = Arc::clone(&self.stop);
        let mpris_tx = event_tx.clone();
        let mpris_worker = thread::Builder::new()
            .name("elterm-mpris".to_owned())
            .spawn(move || run_mpris_worker(mpris_tx, mpris_stop))
            .map_err(|error| format!("could not start MPRIS worker: {error}"))?;
        self.workers.push(mpris_worker);

        match spawn_default_monitor() {
            Ok((child, stdout)) => {
                let capture_stop = Arc::clone(&self.stop);
                let capture_worker = thread::Builder::new()
                    .name("elterm-audio-spectrum".to_owned())
                    .spawn(move || run_audio_worker(stdout, event_tx, capture_stop))
                    .map_err(|error| format!("could not start audio spectrum worker: {error}"))?;
                self.capture_child = Some(child);
                self.workers.push(capture_worker);
                self.capture_status = "Connecting to default output monitor…".to_owned();
            }
            Err(error) => {
                self.capture_status = error;
            }
        }

        self.events = Some(event_rx);
        self.running = true;
        self.mpris_status = "Discovering players…".to_owned();
        self.last_rendered_at = Instant::now() - Duration::from_secs(1);
        Ok(())
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(mut child) = self.capture_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
        self.events = None;
        self.running = false;
        self.mpris_status = "Stopped".to_owned();
        self.capture_status = "Stopped".to_owned();
    }

    pub fn tick(&mut self, now: Instant) -> Option<Frame> {
        let events: Vec<_> = self
            .events
            .as_ref()
            .map(|receiver| receiver.try_iter().collect())
            .unwrap_or_default();
        let mut changed = false;
        for event in events {
            match event {
                WorkerEvent::Metadata(snapshot) => {
                    self.snapshot = snapshot;
                    self.mpris_status = "Connected".to_owned();
                    changed = true;
                }
                WorkerEvent::Spectrum(spectrum) => {
                    self.spectrum = spectrum;
                    changed = true;
                }
                WorkerEvent::MprisError(error) => self.mpris_status = error,
                WorkerEvent::CaptureStatus(status) => self.capture_status = status,
            }
        }

        let progress_due = self.running
            && self.snapshot.state == MusicPlaybackState::Playing
            && now.saturating_duration_since(self.last_rendered_at) >= Duration::from_millis(33);
        if changed || progress_due {
            self.last_rendered_at = now;
            Some(self.render_frame(now))
        } else {
            None
        }
    }

    pub fn render_frame(&mut self, now: Instant) -> Frame {
        let mut frame = Frame::blank(self.width, self.height);
        let position = self.snapshot.estimated_position(now);

        self.text.draw_line(
            &mut frame,
            &format!(
                "NOW PLAYING  ·  {}  ·  {}",
                self.snapshot.player,
                self.snapshot.state.label()
            ),
            20,
            10,
            16,
            self.width.saturating_sub(40),
        );
        self.text.draw_wrapped(
            &mut frame,
            &self.snapshot.title,
            TextBox {
                x: 20,
                y: 36,
                width: self.width.saturating_sub(40),
                cell_height: 28,
                max_lines: 2,
            },
        );
        if !self.snapshot.artist.is_empty() {
            self.text.draw_line(
                &mut frame,
                &self.snapshot.artist,
                20,
                96,
                18,
                self.width.saturating_sub(40),
            );
        }

        draw_spectrum(&mut frame, &self.spectrum, 20, 128, 600, 174);
        self.text.draw_line(&mut frame, "35", 20, 307, 12, 30);
        self.text.draw_line(&mut frame, "250", 154, 307, 12, 40);
        self.text.draw_line(&mut frame, "1k", 300, 307, 12, 30);
        self.text.draw_line(&mut frame, "4k", 438, 307, 12, 30);
        self.text.draw_line(&mut frame, "18k Hz", 559, 307, 12, 62);

        let progress = if self.snapshot.duration.is_zero() {
            0.0
        } else {
            position.as_secs_f64() / self.snapshot.duration.as_secs_f64()
        };
        draw_progress(&mut frame, 20, 348, 600, 8, progress as f32);
        self.text
            .draw_line(&mut frame, &format_duration(position), 20, 368, 16, 80);
        self.text.draw_line(
            &mut frame,
            &format_duration(self.snapshot.duration),
            548,
            368,
            16,
            72,
        );
        frame
    }

    pub fn activate_frame(&mut self, now: Instant) -> Frame {
        self.render_frame(now)
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn snapshot(&self) -> &PlaybackSnapshot {
        &self.snapshot
    }

    pub fn mpris_status(&self) -> &str {
        &self.mpris_status
    }

    pub fn capture_status(&self) -> &str {
        &self.capture_status
    }
}

impl Drop for MusicVisualizer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_mpris_worker(sender: Sender<WorkerEvent>, stop: Arc<AtomicBool>) {
    let finder = match PlayerFinder::new() {
        Ok(finder) => finder,
        Err(error) => {
            let _ = sender.send(WorkerEvent::MprisError(format!(
                "MPRIS unavailable: {error}"
            )));
            return;
        }
    };
    while !stop.load(Ordering::Relaxed) {
        match query_active_player(&finder) {
            Ok(snapshot) => {
                if sender.send(WorkerEvent::Metadata(snapshot)).is_err() {
                    return;
                }
            }
            Err(error) => {
                if sender.send(WorkerEvent::MprisError(error)).is_err() {
                    return;
                }
            }
        }
        for _ in 0..10 {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
}

fn query_active_player(finder: &PlayerFinder) -> Result<PlaybackSnapshot, String> {
    let player = finder
        .find_active()
        .map_err(|error| format!("No active MPRIS player: {error}"))?;
    let metadata = player
        .get_metadata()
        .map_err(|error| format!("Could not read MPRIS metadata: {error}"))?;
    let state = match player
        .get_playback_status()
        .map_err(|error| format!("Could not read MPRIS playback state: {error}"))?
    {
        PlaybackStatus::Playing => MusicPlaybackState::Playing,
        PlaybackStatus::Paused => MusicPlaybackState::Paused,
        PlaybackStatus::Stopped => MusicPlaybackState::Stopped,
    };
    let artist = metadata
        .artists()
        .map(|artists| artists.join(" · "))
        .unwrap_or_default();
    Ok(PlaybackSnapshot {
        player: player.identity().to_owned(),
        title: metadata.title().unwrap_or("Untitled media").to_owned(),
        artist,
        duration: metadata.length().unwrap_or(Duration::ZERO),
        position: player.get_position().unwrap_or(Duration::ZERO),
        state,
        queried_at: Instant::now(),
    })
}

fn spawn_default_monitor() -> Result<(Child, ChildStdout), String> {
    let mut child = Command::new("parec")
        .args([
            "--device=@DEFAULT_MONITOR@",
            "--format=float32le",
            "--rate=48000",
            "--channels=2",
            "--raw",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("Audio spectrum unavailable (could not start parec): {error}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Audio spectrum unavailable (parec stdout missing)".to_owned())?;
    Ok((child, stdout))
}

fn run_audio_worker(mut input: impl Read, sender: Sender<WorkerEvent>, stop: Arc<AtomicBool>) {
    let _ = sender.send(WorkerEvent::CaptureStatus(
        "Capturing default PipeWire/PulseAudio monitor".to_owned(),
    ));
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(FFT_SIZE);
    let mut fft_input = vec![Complex32::new(0.0, 0.0); FFT_SIZE];
    let mut samples = vec![0.0_f32; FFT_SIZE];
    let mut bytes = vec![0_u8; FFT_HOP * CHANNELS * size_of::<f32>()];
    let mut smoothed = vec![0.0_f32; SPECTRUM_BANDS];

    while !stop.load(Ordering::Relaxed) {
        if let Err(error) = input.read_exact(&mut bytes) {
            if !stop.load(Ordering::Relaxed) {
                let _ = sender.send(WorkerEvent::CaptureStatus(format!(
                    "Audio capture stopped: {error}"
                )));
            }
            return;
        }
        samples.copy_within(FFT_HOP.., 0);
        for (sample_index, destination) in samples[FFT_SIZE - FFT_HOP..].iter_mut().enumerate() {
            let byte_index = sample_index * CHANNELS * size_of::<f32>();
            let left = f32::from_le_bytes(bytes[byte_index..byte_index + 4].try_into().unwrap());
            let right =
                f32::from_le_bytes(bytes[byte_index + 4..byte_index + 8].try_into().unwrap());
            *destination = (left + right) * 0.5;
        }
        for (index, (sample, value)) in samples.iter().zip(&mut fft_input).enumerate() {
            let phase = std::f32::consts::TAU * index as f32 / (FFT_SIZE - 1) as f32;
            let hann = 0.5 - 0.5 * phase.cos();
            *value = Complex32::new(sample * hann, 0.0);
        }
        fft.process(&mut fft_input);
        let spectrum = logarithmic_spectrum(&fft_input);
        for (smoothed_band, target) in smoothed.iter_mut().zip(spectrum) {
            let coefficient = if target > *smoothed_band { 0.72 } else { 0.16 };
            *smoothed_band += (target - *smoothed_band) * coefficient;
        }
        if sender
            .send(WorkerEvent::Spectrum(smoothed.clone()))
            .is_err()
        {
            return;
        }
    }
}

fn logarithmic_spectrum(fft: &[Complex32]) -> Vec<f32> {
    (0..SPECTRUM_BANDS)
        .map(|band| {
            let low = log_frequency_edge(band);
            let high = log_frequency_edge(band + 1);
            let low_bin = ((low * FFT_SIZE as f32 / SAMPLE_RATE).floor() as usize).max(1);
            let high_bin = ((high * FFT_SIZE as f32 / SAMPLE_RATE).ceil() as usize)
                .max(low_bin + 1)
                .min(FFT_SIZE / 2);
            let magnitude = fft[low_bin..high_bin]
                .iter()
                .map(|sample| sample.norm())
                .fold(0.0_f32, f32::max)
                / (FFT_SIZE as f32 * 0.5);
            let decibels = 20.0 * magnitude.max(1.0e-7).log10();
            ((decibels + 72.0) / 66.0).clamp(0.0, 1.0)
        })
        .collect()
}

fn log_frequency_edge(edge: usize) -> f32 {
    let ratio = SPECTRUM_MAX_HZ / SPECTRUM_MIN_HZ;
    SPECTRUM_MIN_HZ * ratio.powf(edge as f32 / SPECTRUM_BANDS as f32)
}

fn draw_spectrum(
    frame: &mut Frame,
    spectrum: &[f32],
    x: usize,
    y: usize,
    width: usize,
    height: usize,
) {
    for division in 0..=4 {
        let grid_y = y + division * height / 4;
        for grid_x in (x..x + width).step_by(8) {
            frame.set_pixel(grid_x, grid_y.min(frame.height.saturating_sub(1)), true);
        }
    }
    let gap = 3;
    let bar_width = width.saturating_sub(gap * (spectrum.len() - 1)) / spectrum.len().max(1);
    for (index, level) in spectrum.iter().enumerate() {
        let bar_height = (level.powf(0.82) * height as f32).round() as usize;
        let bar_x = x + index * (bar_width + gap);
        fill_rect(
            frame,
            bar_x,
            y + height.saturating_sub(bar_height),
            bar_width,
            bar_height,
        );
    }
}

fn draw_progress(
    frame: &mut Frame,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    progress: f32,
) {
    for px in x..x + width {
        frame.set_pixel(px, y, true);
        frame.set_pixel(px, y + height.saturating_sub(1), true);
    }
    let filled = ((width.saturating_sub(4)) as f32 * progress.clamp(0.0, 1.0)) as usize;
    fill_rect(frame, x + 2, y + 2, filled, height.saturating_sub(4));
}

fn fill_rect(frame: &mut Frame, x: usize, y: usize, width: usize, height: usize) {
    for py in y..y.saturating_add(height).min(frame.height) {
        for px in x..x.saturating_add(width).min(frame.width) {
            frame.set_pixel(px, py, true);
        }
    }
}

fn format_duration(duration: Duration) -> String {
    let total = duration.as_secs();
    format!("{}:{:02}", total / 60, total % 60)
}

#[derive(Clone, Copy)]
struct TextBox {
    x: usize,
    y: usize,
    width: usize,
    cell_height: usize,
    max_lines: usize,
}

struct FrameTextRenderer {
    fonts: Vec<Font>,
    cache: HashMap<(char, usize, usize), Vec<u8>>,
}

impl FrameTextRenderer {
    fn load() -> Self {
        let fonts = [FontRole::Cjk, FontRole::Symbols, FontRole::Icons]
            .into_iter()
            .filter_map(load_font)
            .filter_map(|loaded| {
                Font::from_bytes(
                    loaded.bytes,
                    FontSettings {
                        collection_index: loaded.collection_index,
                        ..FontSettings::default()
                    },
                )
                .ok()
            })
            .collect();
        Self {
            fonts,
            cache: HashMap::new(),
        }
    }

    fn draw_line(
        &mut self,
        frame: &mut Frame,
        text: &str,
        x: usize,
        y: usize,
        cell_height: usize,
        max_width: usize,
    ) {
        self.draw_wrapped(
            frame,
            text,
            TextBox {
                x,
                y,
                width: max_width,
                cell_height,
                max_lines: 1,
            },
        );
    }

    fn draw_wrapped(&mut self, frame: &mut Frame, text: &str, text_box: TextBox) {
        let mut cursor_x = text_box.x;
        let mut cursor_y = text_box.y;
        let mut line = 0;
        for character in text.chars() {
            if character == '\n' {
                line += 1;
                if line >= text_box.max_lines {
                    break;
                }
                cursor_x = text_box.x;
                cursor_y += text_box.cell_height + 2;
                continue;
            }
            let wide = UnicodeWidthChar::width(character).unwrap_or(1) >= 2;
            let cell_width = if wide {
                text_box.cell_height
            } else {
                text_box.cell_height.div_ceil(2)
            };
            if cursor_x + cell_width > text_box.x + text_box.width {
                line += 1;
                if line >= text_box.max_lines {
                    break;
                }
                cursor_x = text_box.x;
                cursor_y += text_box.cell_height + 2;
            }
            let glyph = self.glyph(character, cell_width, text_box.cell_height);
            for glyph_y in 0..text_box.cell_height {
                for glyph_x in 0..cell_width {
                    if glyph[glyph_y * cell_width + glyph_x] != 0 {
                        frame.set_pixel(cursor_x + glyph_x, cursor_y + glyph_y, true);
                    }
                }
            }
            cursor_x += cell_width;
        }
    }

    fn glyph(&mut self, character: char, width: usize, height: usize) -> Vec<u8> {
        let key = (character, width, height);
        if let Some(glyph) = self.cache.get(&key) {
            return glyph.clone();
        }
        let glyph = self
            .fonts
            .iter()
            .find(|font| font.has_glyph(character))
            .and_then(|font| {
                let (metrics, bitmap) = font.rasterize(character, height as f32 * 0.86);
                fit_bitmap(&bitmap, metrics.width, metrics.height, width, height)
            })
            .unwrap_or_else(|| fallback_glyph(character, width, height));
        self.cache.insert(key, glyph.clone());
        glyph
    }
}

fn fit_bitmap(
    bitmap: &[u8],
    source_width: usize,
    source_height: usize,
    target_width: usize,
    target_height: usize,
) -> Option<Vec<u8>> {
    if source_width == 0 || source_height == 0 || bitmap.is_empty() {
        return None;
    }
    let scale = (target_width as f32 / source_width as f32)
        .min(target_height as f32 / source_height as f32)
        .min(1.0);
    let width = ((source_width as f32 * scale).round() as usize).max(1);
    let height = ((source_height as f32 * scale).round() as usize).max(1);
    let offset_x = (target_width - width) / 2;
    let offset_y = (target_height - height) / 2;
    let mut output = vec![0; target_width * target_height];
    for y in 0..height {
        for x in 0..width {
            let source_x = x * source_width / width;
            let source_y = y * source_height / height;
            if bitmap[source_y * source_width + source_x] >= 72 {
                output[(offset_y + y) * target_width + offset_x + x] = 1;
            }
        }
    }
    Some(output)
}

fn fallback_glyph(character: char, width: usize, height: usize) -> Vec<u8> {
    let bitmap = BASIC_FONTS
        .get(character)
        .or_else(|| BASIC_FONTS.get('?'))
        .unwrap_or([0; 8]);
    let mut output = vec![0; width * height];
    for y in 0..height {
        let source_y = y * 8 / height;
        for x in 0..width {
            let source_x = x * 8 / width;
            if bitmap[source_y] & (1 << source_x) != 0 {
                output[y * width + x] = 1;
            }
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::{
        FFT_SIZE, MusicPlaybackState, PlaybackSnapshot, SPECTRUM_BANDS, logarithmic_spectrum,
    };
    use rustfft::num_complex::Complex32;
    use std::time::{Duration, Instant};

    #[test]
    fn logarithmic_spectrum_has_expected_binary_display_band_count() {
        let spectrum = logarithmic_spectrum(&vec![Complex32::new(0.0, 0.0); FFT_SIZE]);
        assert_eq!(spectrum.len(), SPECTRUM_BANDS);
        assert!(spectrum.iter().all(|level| *level == 0.0));
    }

    #[test]
    fn playing_position_advances_between_mpris_polls() {
        let queried_at = Instant::now();
        let snapshot = PlaybackSnapshot {
            duration: Duration::from_secs(30),
            position: Duration::from_secs(4),
            state: MusicPlaybackState::Playing,
            queried_at,
            ..PlaybackSnapshot::default()
        };
        assert_eq!(
            snapshot.estimated_position(queried_at + Duration::from_secs(2)),
            Duration::from_secs(6)
        );
    }

    #[test]
    fn music_renderer_preserves_binary_frame_invariant() {
        let mut visualizer = super::MusicVisualizer::new(640, 400);
        let frame = visualizer.render_frame(Instant::now());
        assert_eq!((frame.width, frame.height), (640, 400));
        assert!(frame.pixels.iter().all(|pixel| *pixel <= 1));
    }

    #[test]
    fn live_linux_backends_work_when_explicitly_requested() {
        if std::env::var_os("ELTERM_TEST_LIVE_MUSIC").is_none() {
            return;
        }
        let mut visualizer = super::MusicVisualizer::new(640, 400);
        visualizer.start().unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let _ = visualizer.tick(Instant::now());
            if visualizer.mpris_status() == "Connected"
                && visualizer.capture_status().starts_with("Capturing")
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(visualizer.mpris_status(), "Connected");
        assert!(visualizer.capture_status().starts_with("Capturing"));
        assert_ne!(visualizer.snapshot().title, "Nothing playing");
        visualizer.stop();
    }
}
