use std::time::{Duration, Instant};

use crate::{
    debug::{DebugState, LogDirection, LogEntry, Metrics, TrafficKind},
    domain::frame::Frame,
    games::{GameHub, GameInput, GameKind},
    music::MusicVisualizer,
    phira::PhiraPlayer,
    protocol::{
        Ack, AckDecoder, AckOutcome, AckStatus, FRAME_BYTES, FRAME_HEIGHT, FRAME_WIDTH, ImageKind,
        ImageSender, Transmission, hs,
    },
    screen_capture::{CaptureScaleMode, ScreenCapture},
    sources::{FrameSource, TestPattern, TestPatternSource},
    system_dashboard::SystemDashboard,
    terminal::TerminalModel,
    transport::{DeviceInfo, Profile, SerialTransport, Transport, TransportConfig, TransportEvent},
    video::{BinarizationMode, VideoPlayer},
};

pub const EL_SCREEN_WIDTH: usize = FRAME_WIDTH;
pub const EL_SCREEN_HEIGHT: usize = FRAME_HEIGHT;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Terminal,
    Phira,
    Music,
    ScreenShare,
    System,
    Video,
    Games,
    Debug,
    Device,
    Settings,
}

impl Page {
    pub const ALL: [Self; 10] = [
        Self::Terminal,
        Self::Phira,
        Self::Music,
        Self::ScreenShare,
        Self::System,
        Self::Video,
        Self::Games,
        Self::Debug,
        Self::Device,
        Self::Settings,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Terminal => "Terminal",
            Self::Phira => "Phira",
            Self::Music => "Music",
            Self::ScreenShare => "Screen Share",
            Self::System => "System",
            Self::Video => "Video",
            Self::Games => "Games",
            Self::Debug => "Debug",
            Self::Device => "Device",
            Self::Settings => "Settings",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrameSourceKind {
    #[default]
    TestPattern,
    Terminal,
    Phira,
    Music,
    ScreenShare,
    System,
    Video,
    Game,
}

impl FrameSourceKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::TestPattern => "Test Pattern",
            Self::Terminal => "Terminal",
            Self::Phira => "Phira",
            Self::Music => "Music Visualizer",
            Self::ScreenShare => "Screen Share",
            Self::System => "System Control",
            Self::Video => "Video",
            Self::Game => "Games",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct DeviceState {
    pub profile: Profile,
    pub hs_fps: u8,
    pub devices: Vec<DeviceInfo>,
    pub selected_device: Option<usize>,
    pub manual_address: String,
    pub baud_rate: u32,
    pub connected_address: Option<String>,
    pub connecting: bool,
    pub last_error: Option<String>,
}

impl DeviceState {
    pub fn is_connected(&self) -> bool {
        self.connected_address.is_some()
    }

    pub fn selected_address(&self) -> Option<&str> {
        (self.profile == Profile::Cdc && !self.manual_address.trim().is_empty())
            .then_some(self.manual_address.trim())
            .or_else(|| {
                self.selected_device
                    .and_then(|index| self.devices.get(index))
                    .map(|device| device.address.as_str())
            })
    }
}

/// GUI-independent coordinator for frame sources, protocol and transport.
pub struct AppState {
    active_page: Page,
    active_source: FrameSourceKind,
    test_pattern_source: TestPatternSource,
    final_frame: Frame,
    frame_revision: u64,
    last_queued_revision: u64,
    started_at: Instant,
    last_test_pattern_tick: Instant,
    ack_decoder: AckDecoder,
    image_sender: ImageSender,
    hs_next_sequence: u32,
    hs_in_flight: Option<u32>,
    hs_next_send: Instant,
    transport: Box<dyn Transport>,
    pub device: DeviceState,
    pub debug: DebugState,
    pub metrics: Metrics,
    pub terminal: TerminalModel,
    pub phira: PhiraPlayer,
    pub music: MusicVisualizer,
    pub screen_capture: ScreenCapture,
    pub system_dashboard: SystemDashboard,
    pub video: VideoPlayer,
    pub game: GameHub,
    pub auto_send_frames: bool,
}

impl Default for AppState {
    fn default() -> Self {
        let test_pattern_source = TestPatternSource::new(EL_SCREEN_WIDTH, EL_SCREEN_HEIGHT);
        let final_frame = test_pattern_source.render_frame();
        let transport: Box<dyn Transport> = Box::new(SerialTransport::default());
        let _ = transport.refresh_devices();
        Self {
            active_page: Page::default(),
            active_source: FrameSourceKind::TestPattern,
            test_pattern_source,
            final_frame,
            frame_revision: 1,
            last_queued_revision: 0,
            started_at: Instant::now(),
            last_test_pattern_tick: Instant::now(),
            ack_decoder: AckDecoder::default(),
            image_sender: ImageSender::default(),
            hs_next_sequence: 1,
            hs_in_flight: None,
            hs_next_send: Instant::now(),
            transport,
            device: DeviceState {
                // USB CDC ignores the configured baud rate; 115200 matches the Pico tool default.
                baud_rate: 115_200,
                hs_fps: hs::MAX_FPS,
                ..DeviceState::default()
            },
            debug: DebugState::default(),
            metrics: Metrics::default(),
            terminal: TerminalModel::new(EL_SCREEN_WIDTH, EL_SCREEN_HEIGHT),
            phira: PhiraPlayer::default(),
            music: MusicVisualizer::new(EL_SCREEN_WIDTH, EL_SCREEN_HEIGHT),
            screen_capture: ScreenCapture::new(EL_SCREEN_WIDTH, EL_SCREEN_HEIGHT),
            system_dashboard: SystemDashboard::new(EL_SCREEN_WIDTH, EL_SCREEN_HEIGHT),
            video: VideoPlayer::new(EL_SCREEN_WIDTH, EL_SCREEN_HEIGHT),
            game: GameHub::new(EL_SCREEN_WIDTH, EL_SCREEN_HEIGHT),
            auto_send_frames: true,
        }
    }
}

impl AppState {
    pub fn tick(&mut self, now: Instant) {
        self.metrics.update(self.elapsed());
        self.update_frame_sources(now);

        for event in self.transport.poll() {
            self.handle_transport_event(event);
        }

        if self.auto_send_frames && self.device.is_connected() {
            if self.device.profile == Profile::HsR3 {
                self.tick_hs(now);
                return;
            }
            if self.frame_revision != self.last_queued_revision {
                match self
                    .image_sender
                    .queue_frame(self.frame_revision, &self.final_frame)
                {
                    Ok(()) => self.last_queued_revision = self.frame_revision,
                    Err(error) => self.record_error(error.to_string()),
                }
            }
            let poll = self.image_sender.poll(now);
            if let Some(error) = poll.error {
                self.metrics.rejected_frames = self.metrics.rejected_frames.saturating_add(1);
                self.record_error(error);
            }
            if let Some(transmission) = poll.transmission {
                self.transmit_image(transmission);
            }
        }
    }

    pub fn active_page(&self) -> Page {
        self.active_page
    }

    pub fn set_active_page(&mut self, page: Page) {
        self.active_page = page;
    }

    pub fn active_source(&self) -> FrameSourceKind {
        self.active_source
    }

    pub fn activate_terminal(&mut self) {
        self.active_source = FrameSourceKind::Terminal;
        let frame = self
            .terminal
            .render_frame(EL_SCREEN_WIDTH, EL_SCREEN_HEIGHT);
        self.set_final_frame(frame);
    }

    pub fn activate_phira(&mut self) {
        if let Some(frame) = self.phira.seek(self.phira.position()) {
            self.active_source = FrameSourceKind::Phira;
            self.set_final_frame(frame);
        }
    }

    pub fn test_pattern(&self) -> TestPattern {
        self.test_pattern_source.pattern()
    }

    pub fn set_test_pattern(&mut self, pattern: TestPattern) {
        self.test_pattern_source.set_pattern(pattern);
        self.last_test_pattern_tick = Instant::now();
        self.active_source = FrameSourceKind::TestPattern;
        self.set_final_frame(self.test_pattern_source.render_frame());
    }

    pub fn final_frame(&self) -> &Frame {
        &self.final_frame
    }

    pub fn frame_revision(&self) -> u64 {
        self.frame_revision
    }

    pub fn refresh_devices(&mut self) {
        if let Err(error) = self.transport.refresh_devices() {
            self.record_error(error);
        }
    }

    pub fn set_profile(&mut self, profile: Profile) {
        if self.device.profile == profile || self.device.connecting || self.device.is_connected() {
            return;
        }
        self.transport = match profile {
            Profile::Cdc => Box::new(SerialTransport::default()),
            #[cfg(target_os = "linux")]
            Profile::HsR3 => Box::new(crate::transport::hs::BulkTransport::default()),
            #[cfg(not(target_os = "linux"))]
            Profile::HsR3 => return,
        };
        self.device.profile = profile;
        self.device.devices.clear();
        self.device.selected_device = None;
        self.device.last_error = None;
        self.metrics = Metrics::default();
        self.refresh_devices();
    }

    pub fn connect_selected_device(&mut self) {
        let Some(address) = self.device.selected_address().map(ToOwned::to_owned) else {
            self.record_error(
                match self.device.profile {
                    Profile::Cdc => "select a serial device or enter a device path",
                    Profile::HsR3 => "select an EL-Term HS R3 EEPROM serial",
                }
                .to_owned(),
            );
            return;
        };
        self.device.connecting = true;
        self.device.last_error = None;
        if let Err(error) = self.transport.connect(TransportConfig {
            address,
            baud_rate: self.device.baud_rate,
        }) {
            self.device.connecting = false;
            self.record_error(error);
        }
    }

    pub fn disconnect_device(&mut self) {
        if let Err(error) = self.transport.disconnect() {
            self.record_error(error);
        }
    }

    pub fn send_terminal_input(&mut self, bytes: &[u8]) {
        if let Err(error) = self.terminal.send(bytes) {
            self.record_error(error);
        }
    }

    pub fn load_chart(&mut self, path: &str) -> Result<(), String> {
        let frame = self.phira.load(path, EL_SCREEN_WIDTH, EL_SCREEN_HEIGHT)?;
        self.active_source = FrameSourceKind::Phira;
        self.set_final_frame(frame);
        Ok(())
    }

    pub fn seek_chart(&mut self, position: f64) {
        if let Some(frame) = self.phira.seek(position) {
            self.active_source = FrameSourceKind::Phira;
            self.set_final_frame(frame);
        }
    }

    pub fn stop_chart(&mut self) {
        if let Some(frame) = self.phira.stop() {
            self.active_source = FrameSourceKind::Phira;
            self.set_final_frame(frame);
        }
    }

    pub fn start_music_visualizer(&mut self, now: Instant) -> Result<(), String> {
        self.music.start()?;
        self.active_source = FrameSourceKind::Music;
        let frame = self.music.activate_frame(now);
        self.set_final_frame(frame);
        Ok(())
    }

    pub fn stop_music_visualizer(&mut self) {
        self.music.stop();
    }

    pub fn activate_music_visualizer(&mut self, now: Instant) {
        self.active_source = FrameSourceKind::Music;
        let frame = self.music.activate_frame(now);
        self.set_final_frame(frame);
    }

    pub fn start_screen_capture(&mut self) -> Result<(), String> {
        self.screen_capture.start()?;
        self.active_source = FrameSourceKind::ScreenShare;
        self.set_final_frame(Frame::blank(EL_SCREEN_WIDTH, EL_SCREEN_HEIGHT));
        Ok(())
    }

    pub fn stop_screen_capture(&mut self) {
        self.screen_capture.stop();
    }

    pub fn activate_screen_capture(&mut self) {
        if let Some(frame) = self.screen_capture.current_frame() {
            self.active_source = FrameSourceKind::ScreenShare;
            self.set_final_frame(frame);
        }
    }

    pub fn set_screen_capture_processing(
        &mut self,
        mode: BinarizationMode,
        threshold: u8,
        invert: bool,
        scale_mode: CaptureScaleMode,
    ) {
        if let Some(frame) = self
            .screen_capture
            .set_processing(mode, threshold, invert, scale_mode)
            && self.active_source == FrameSourceKind::ScreenShare
        {
            self.set_final_frame(frame);
        }
    }

    pub fn activate_system_dashboard(&mut self) {
        self.active_source = FrameSourceKind::System;
        self.set_final_frame(self.system_dashboard.current_frame());
    }

    pub fn load_video(&mut self, path: &str) -> Result<(), String> {
        let frame = self.video.load(path)?;
        self.active_source = FrameSourceKind::Video;
        self.set_final_frame(frame);
        Ok(())
    }

    pub fn play_video(&mut self, now: Instant) -> Result<(), String> {
        self.video.play(now)?;
        self.active_source = FrameSourceKind::Video;
        Ok(())
    }

    pub fn pause_video(&mut self, now: Instant) {
        self.video.pause(now);
    }

    pub fn stop_video(&mut self) -> Result<(), String> {
        if let Some(frame) = self.video.stop()? {
            self.active_source = FrameSourceKind::Video;
            self.set_final_frame(frame);
        }
        Ok(())
    }

    pub fn seek_video(&mut self, position: f64, now: Instant) -> Result<(), String> {
        if let Some(frame) = self.video.seek(position, now)? {
            self.active_source = FrameSourceKind::Video;
            self.set_final_frame(frame);
        }
        Ok(())
    }

    pub fn set_video_fps(&mut self, fps: f64, now: Instant) -> Result<(), String> {
        self.video.set_fps(fps, now)
    }

    pub fn set_video_processing(&mut self, mode: BinarizationMode, threshold: u8, invert: bool) {
        self.video.set_mode(mode);
        self.video.set_threshold(threshold);
        self.video.set_invert(invert);
        if let Some(frame) = self.video.refresh_current_frame()
            && self.active_source == FrameSourceKind::Video
        {
            self.set_final_frame(frame);
        }
    }

    pub fn activate_video(&mut self) {
        if let Some(frame) = self.video.refresh_current_frame() {
            self.active_source = FrameSourceKind::Video;
            self.set_final_frame(frame);
        }
    }

    pub fn reset_game(&mut self) {
        self.game.reset();
        self.active_source = FrameSourceKind::Game;
        self.set_final_frame(self.game.render_frame());
    }

    pub fn select_game(&mut self, game: GameKind) {
        self.game.set_active(game);
        self.active_source = FrameSourceKind::Game;
        self.set_final_frame(self.game.render_frame());
    }

    pub fn play_game(&mut self, now: Instant) {
        self.game.play(now);
        self.active_source = FrameSourceKind::Game;
        self.set_final_frame(self.game.render_frame());
    }

    pub fn pause_game(&mut self) {
        self.game.pause();
        if self.active_source == FrameSourceKind::Game {
            self.set_final_frame(self.game.render_frame());
        }
    }

    pub fn send_game_input(&mut self, input: GameInput) {
        self.game.handle_input(input);
        if self.active_source == FrameSourceKind::Game {
            self.set_final_frame(self.game.render_frame());
        }
    }

    pub fn randomize_life(&mut self) {
        self.game.randomize_life();
        self.activate_game();
    }

    pub fn clear_life(&mut self) {
        self.game.clear_life();
        self.activate_game();
    }

    pub fn seed_life_glider(&mut self) {
        self.game.seed_life_glider();
        self.activate_game();
    }

    pub fn toggle_life_cursor(&mut self) {
        self.game.toggle_life_cursor();
        self.activate_game();
    }

    pub fn step_life(&mut self) {
        self.game.step_life();
        self.activate_game();
    }

    pub fn activate_game(&mut self) {
        self.active_source = FrameSourceKind::Game;
        self.set_final_frame(self.game.render_frame());
    }

    pub fn elapsed(&self) -> Duration {
        self.started_at.elapsed()
    }

    pub fn requested_refresh_hz(&self) -> u8 {
        match self.device.profile {
            Profile::Cdc => self.image_sender.refresh_hz(),
            Profile::HsR3 => self.device.hs_fps,
        }
    }

    pub fn waiting_for_ack(&self) -> bool {
        self.image_sender.has_pending()
    }

    fn update_frame_sources(&mut self, now: Instant) {
        if self.active_source == FrameSourceKind::TestPattern
            && now.duration_since(self.last_test_pattern_tick) >= Duration::from_millis(50)
        {
            self.last_test_pattern_tick = now;
            if self.test_pattern_source.advance() {
                self.set_final_frame(self.test_pattern_source.render_frame());
            }
        }
        if self.terminal.poll() && self.active_source == FrameSourceKind::Terminal {
            let frame = self
                .terminal
                .render_frame(EL_SCREEN_WIDTH, EL_SCREEN_HEIGHT);
            self.set_final_frame(frame);
        }
        if let Some(frame) = self.phira.tick(now)
            && self.active_source == FrameSourceKind::Phira
        {
            self.set_final_frame(frame);
        }
        if let Some(frame) = self.music.tick(now)
            && self.active_source == FrameSourceKind::Music
        {
            self.set_final_frame(frame);
        }
        if let Some(frame) = self.screen_capture.tick(now)
            && self.active_source == FrameSourceKind::ScreenShare
        {
            self.set_final_frame(frame);
        }
        if let Some(frame) = self.system_dashboard.tick(now)
            && self.active_source == FrameSourceKind::System
        {
            self.set_final_frame(frame);
        }
        match self.video.tick(now) {
            Ok(Some(frame)) if self.active_source == FrameSourceKind::Video => {
                self.set_final_frame(frame);
            }
            Ok(_) => {}
            Err(error) => self.record_error(error),
        }
        if let Some(frame) = self.game.tick(now)
            && self.active_source == FrameSourceKind::Game
        {
            self.set_final_frame(frame);
        }
    }

    fn set_final_frame(&mut self, frame: Frame) {
        if self.final_frame != frame {
            self.final_frame = frame;
            self.frame_revision = self.frame_revision.wrapping_add(1);
        }
    }

    fn transmit_image(&mut self, transmission: Transmission) {
        let length = transmission.bytes.len();
        if let Err(error) = self.transport.send(transmission.bytes) {
            self.record_error(error);
            return;
        }
        if transmission.attempt > 1 {
            self.metrics.retransmissions = self.metrics.retransmissions.saturating_add(1);
        }
        self.metrics
            .record_frame(self.elapsed(), transmission.sequence);
        self.metrics.last_payload_bytes = transmission.payload_len;
        self.metrics.last_compression_ratio = transmission.payload_len as f32 / FRAME_BYTES as f32;
        self.debug.push(LogEntry {
            timestamp: self.elapsed(),
            direction: LogDirection::Tx,
            packet_kind: Some(match transmission.kind {
                ImageKind::Keyframe => TrafficKind::ImageKeyframe,
                ImageKind::XorDelta => TrafficKind::ImageDelta,
            }),
            length,
            frame_id: Some(transmission.sequence),
            summary: format!(
                "{} / {}, payload {} B ({:.1}%), attempt {}",
                transmission.kind.label(),
                transmission.codec.label(),
                transmission.payload_len,
                self.metrics.last_compression_ratio * 100.0,
                transmission.attempt
            ),
        });
    }

    fn tick_hs(&mut self, now: Instant) {
        // final_frame is the one replaceable waiting slot. Assign a sequence
        // only when dispatching it, and finish that packet before dispatching another.
        if self.hs_in_flight.is_some()
            || now < self.hs_next_send
            || self.frame_revision == self.last_queued_revision
        {
            return;
        }
        let sequence = self.hs_next_sequence;
        let period = Duration::from_secs_f64(1.0 / f64::from(self.device.hs_fps));
        // Keep the scheduled phase across repaint jitter. After a missed
        // period, resume from this frame without accumulating send credits.
        self.hs_next_send += period;
        if self.hs_next_send <= now {
            self.hs_next_send = now + period;
        }
        match hs::encode(&self.final_frame, sequence).and_then(|bytes| self.transport.send(bytes)) {
            Ok(()) => {
                self.hs_in_flight = Some(sequence);
                self.hs_next_sequence = sequence.wrapping_add(1);
                self.last_queued_revision = self.frame_revision;
            }
            Err(error) => self.record_error(error),
        }
    }

    fn handle_transport_event(&mut self, event: TransportEvent) {
        match event {
            TransportEvent::Devices(devices) => {
                let selected = self
                    .device
                    .selected_device
                    .and_then(|i| self.device.devices.get(i))
                    .map(|d| d.address.clone());
                self.device.devices = devices;
                if self.device.profile == Profile::HsR3 {
                    self.device.selected_device = self
                        .device
                        .devices
                        .iter()
                        .position(|d| Some(&d.address) == selected.as_ref())
                        .or_else(|| (self.device.devices.len() == 1).then_some(0));
                } else if self.device.devices.is_empty() {
                    self.device.selected_device = None;
                } else if self
                    .device
                    .selected_device
                    .is_none_or(|index| index >= self.device.devices.len())
                {
                    self.device.selected_device = Some(0);
                }
                self.record_event(format!("Found {} device(s)", self.device.devices.len()));
            }
            TransportEvent::Connected(address) => {
                self.device.connected_address = Some(address.clone());
                self.device.connecting = false;
                self.device.last_error = None;
                self.last_queued_revision = 0;
                self.ack_decoder.clear();
                self.image_sender.reset_session();
                self.hs_next_sequence = 1;
                self.hs_in_flight = None;
                self.hs_next_send = self.started_at;
                self.record_event(format!(
                    "Connected to {address} using {}",
                    self.device.profile.protocol()
                ));
            }
            TransportEvent::ConnectFailed(error) => {
                self.device.connecting = false;
                self.record_error(error);
            }
            TransportEvent::Disconnected(address) => {
                self.device.connected_address = None;
                self.hs_in_flight = None;
                self.device.connecting = false;
                self.last_queued_revision = 0;
                self.ack_decoder.clear();
                self.image_sender.reset_session();
                self.record_event(format!("Disconnected from {address}"));
            }
            TransportEvent::Received(bytes) => {
                for decoded in self.ack_decoder.push(&bytes) {
                    match decoded {
                        Ok(ack) => self.handle_ack(ack),
                        Err(error) => self.record_error(format!("ELA1: {error}")),
                    }
                }
            }
            TransportEvent::Sent(length) => {
                self.metrics.record_tx(self.elapsed(), length);
                if let Some(sequence) = self.hs_in_flight.take() {
                    self.metrics.record_frame(self.elapsed(), sequence);
                    self.metrics.last_payload_bytes = FRAME_BYTES;
                    self.metrics.last_compression_ratio = 1.0;
                    self.debug.push(LogEntry {
                        timestamp: self.elapsed(),
                        direction: LogDirection::Tx,
                        packet_kind: Some(TrafficKind::HsFrame),
                        length,
                        frame_id: Some(sequence),
                        summary: "Raw panel frame written to USB".into(),
                    });
                }
            }
            TransportEvent::Error(error) => self.record_error(error),
        }
    }

    fn handle_ack(&mut self, ack: Ack) {
        self.metrics.requested_refresh_hz = if matches!(ack.refresh_hz, 60 | 90 | 120) {
            ack.refresh_hz
        } else {
            self.metrics.requested_refresh_hz
        };
        let outcome = self.image_sender.handle_ack(&ack);
        let (direction, summary) = match &outcome {
            AckOutcome::Accepted { sequence, .. } => {
                self.metrics.last_ack_frame_id = Some(*sequence);
                (
                    LogDirection::Rx,
                    format!(
                        "OK, refresh {} Hz, reference CRC {:08x}",
                        ack.refresh_hz, ack.reference_crc
                    ),
                )
            }
            AckOutcome::RetryScheduled { reason, .. } => (
                LogDirection::Error,
                format!("{}; keyframe/retry scheduled", reason),
            ),
            AckOutcome::Unexpected { .. } => {
                (LogDirection::Error, "Unexpected or stale ACK".to_owned())
            }
            AckOutcome::Rejected { reason, .. } => {
                self.metrics.rejected_frames = self.metrics.rejected_frames.saturating_add(1);
                (LogDirection::Error, format!("Frame rejected: {reason}"))
            }
        };
        if ack.status != AckStatus::Ok && !matches!(outcome, AckOutcome::Unexpected { .. }) {
            self.device.last_error = Some(format!(
                "ELI1 sequence {}: {}",
                ack.sequence,
                ack.status.label()
            ));
        }
        self.debug.push(LogEntry {
            timestamp: self.elapsed(),
            direction,
            packet_kind: Some(TrafficKind::Ack),
            length: 20,
            frame_id: Some(ack.sequence),
            summary,
        });
    }

    fn record_event(&mut self, summary: String) {
        self.debug.push(LogEntry {
            timestamp: self.elapsed(),
            direction: LogDirection::Event,
            packet_kind: None,
            length: 0,
            frame_id: None,
            summary,
        });
    }

    fn record_error(&mut self, summary: String) {
        self.device.last_error = Some(summary.clone());
        self.debug.push(LogEntry {
            timestamp: self.elapsed(),
            direction: LogDirection::Error,
            packet_kind: None,
            length: 0,
            frame_id: None,
            summary,
        });
    }
}

#[cfg(test)]
mod tests {
    use std::{
        path::Path,
        thread,
        time::{Duration, Instant},
    };

    use super::{AppState, EL_SCREEN_HEIGHT, EL_SCREEN_WIDTH, FrameSourceKind};
    use crate::sources::TestPattern;
    use crate::transport::TransportEvent;

    #[test]
    fn serial_open_failure_allows_another_connection_attempt() {
        let mut state = AppState::default();
        let address = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("Cargo.toml")
            .join("missing-port")
            .display()
            .to_string();
        state.device.manual_address = address.clone();

        for _ in 0..2 {
            state.connect_selected_device();
            assert!(state.device.connecting);
            assert!(state.device.last_error.is_none());
            state.handle_transport_event(TransportEvent::Error("device discovery failed".into()));
            assert!(state.device.connecting);

            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                state.tick(Instant::now());
                if state
                    .device
                    .last_error
                    .as_ref()
                    .is_some_and(|error| error.contains(&address))
                {
                    break;
                }
                assert!(Instant::now() < deadline, "missing serial open error");
                thread::sleep(Duration::from_millis(2));
            }
            assert!(!state.device.connecting);
            assert!(!state.device.is_connected());
        }
    }

    #[test]
    fn pattern_updates_the_authoritative_frame() {
        let mut state = AppState::default();
        state.set_test_pattern(TestPattern::White);

        assert_eq!(state.active_source(), FrameSourceKind::TestPattern);
        assert_eq!(state.final_frame().width, EL_SCREEN_WIDTH);
        assert_eq!(state.final_frame().height, EL_SCREEN_HEIGHT);
        assert!(state.final_frame().pixels.iter().all(|pixel| *pixel == 1));
    }

    #[test]
    fn bulk_completion_releases_only_the_latest_revision_at_the_host_rate() {
        use crate::protocol::hs;
        use crate::transport::{Profile, Transport, TransportConfig};
        use std::sync::mpsc::{self, Sender};

        struct Recorder(Sender<Vec<u8>>);
        impl Transport for Recorder {
            fn refresh_devices(&self) -> Result<(), String> {
                Ok(())
            }
            fn connect(&self, _: TransportConfig) -> Result<(), String> {
                Ok(())
            }
            fn disconnect(&self) -> Result<(), String> {
                Ok(())
            }
            fn send(&self, bytes: Vec<u8>) -> Result<(), String> {
                self.0.send(bytes).map_err(|e| e.to_string())
            }
            fn poll(&mut self) -> Vec<TransportEvent> {
                vec![]
            }
        }

        let mut state = AppState::default();
        let (tx, rx) = mpsc::channel();
        state.transport = Box::new(Recorder(tx));
        state.device.profile = Profile::HsR3;
        state.handle_transport_event(TransportEvent::Connected("R3".into()));
        let now = Instant::now();
        state.hs_next_send = now;
        let period = Duration::from_secs_f64(1.0 / 120.0);
        state.set_test_pattern(TestPattern::White);
        state.tick(now);
        assert_eq!(hs::validate(&rx.try_recv().unwrap()).unwrap(), 1);
        state.set_test_pattern(TestPattern::Black);
        state.tick(now);
        state.set_test_pattern(TestPattern::Border);
        state.tick(now);
        assert!(rx.try_recv().is_err());
        state.handle_transport_event(TransportEvent::Sent(hs::PACKET));
        state.tick(now);
        assert!(rx.try_recv().is_err());
        let later = now + Duration::from_millis(10);
        state.tick(later);
        assert_eq!(
            rx.try_recv().unwrap(),
            hs::encode(state.final_frame(), 2).unwrap()
        );
        state.handle_transport_event(TransportEvent::Sent(hs::PACKET));
        // The second tick was late. A changed frame is still eligible at
        // the original third slot, even though less than one period elapsed.
        state.set_test_pattern(TestPattern::Black);
        state.tick(now + 2 * period);
        assert_eq!(hs::validate(&rx.try_recv().unwrap()).unwrap(), 3);
        state.handle_transport_event(TransportEvent::Sent(hs::PACKET));
        state.tick(later + Duration::from_millis(20));
        assert!(rx.try_recv().is_err());
        let resume = now + Duration::from_secs(1);
        state.set_test_pattern(TestPattern::White);
        state.tick(resume);
        assert_eq!(hs::validate(&rx.try_recv().unwrap()).unwrap(), 4);
        assert_eq!(state.hs_next_send, resume + period);
        state.handle_transport_event(TransportEvent::Disconnected("R3".into()));
        state.handle_transport_event(TransportEvent::Connected("R3".into()));
        state.tick(resume + period);
        assert_eq!(
            rx.try_recv().unwrap(),
            hs::encode(state.final_frame(), 1).unwrap()
        );
    }
}
