//! Playback clock and optional adapter for the independent `phira-renderer` crate.

use std::{path::Path, time::Instant};

#[cfg(feature = "phira")]
use phira_renderer::{Chart, Renderer};

use crate::domain::frame::Frame;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlaybackState {
    #[default]
    Stopped,
    Playing,
    Paused,
}

pub struct PhiraPlayer {
    #[cfg(feature = "phira")]
    renderer: Option<Renderer>,
    path: Option<String>,
    title: String,
    format: String,
    duration: f64,
    position: f64,
    fps: f64,
    state: PlaybackState,
    last_tick: Instant,
    last_render: Option<Instant>,
}

impl Default for PhiraPlayer {
    fn default() -> Self {
        Self {
            #[cfg(feature = "phira")]
            renderer: None,
            path: None,
            title: "No chart loaded".to_owned(),
            format: "—".to_owned(),
            duration: 0.0,
            position: 0.0,
            fps: 60.0,
            state: PlaybackState::Stopped,
            last_tick: Instant::now(),
            last_render: None,
        }
    }
}

impl PhiraPlayer {
    pub fn load(
        &mut self,
        path: impl AsRef<Path>,
        width: usize,
        height: usize,
    ) -> Result<Frame, String> {
        let path = path.as_ref();

        #[cfg(feature = "phira")]
        {
            let chart = Chart::load(path).map_err(|error| error.to_string())?;
            let title = chart
                .metadata
                .name
                .clone()
                .or_else(|| {
                    path.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                })
                .unwrap_or_else(|| "Untitled chart".to_owned());
            let duration = chart.duration.max(0.0);
            let format = format!("{:?}", chart.format);
            let renderer =
                Renderer::try_new(chart, width, height).map_err(|error| error.to_string())?;

            self.renderer = Some(renderer);
            self.path = Some(path.to_string_lossy().into_owned());
            self.title = title;
            self.format = format;
            self.duration = duration;
            self.position = 0.0;
            self.state = PlaybackState::Stopped;
            self.last_tick = Instant::now();
            self.last_render = None;
            self.render_current()
                .ok_or_else(|| "renderer was not installed after loading".to_owned())
        }

        #[cfg(not(feature = "phira"))]
        {
            let _ = (path, width, height);
            Err(self.unavailable_message().to_owned())
        }
    }

    pub fn play(&mut self) {
        if self.is_loaded() {
            if self.position >= self.duration && self.duration > 0.0 {
                self.position = 0.0;
            }
            self.state = PlaybackState::Playing;
            self.last_tick = Instant::now();
            self.last_render = None;
        }
    }

    pub fn pause(&mut self) {
        if self.state == PlaybackState::Playing {
            self.advance_clock(Instant::now());
            self.state = PlaybackState::Paused;
        }
    }

    pub fn stop(&mut self) -> Option<Frame> {
        self.state = PlaybackState::Stopped;
        self.position = 0.0;
        self.last_render = None;
        self.render_current()
    }

    pub fn seek(&mut self, position: f64) -> Option<Frame> {
        self.position = position.clamp(0.0, self.duration.max(0.0));
        self.last_tick = Instant::now();
        self.last_render = None;
        self.render_current()
    }

    pub fn tick(&mut self, now: Instant) -> Option<Frame> {
        if self.state != PlaybackState::Playing {
            return None;
        }
        self.advance_clock(now);
        let interval = 1.0 / self.fps.max(1.0);
        if self
            .last_render
            .is_none_or(|last| now.duration_since(last).as_secs_f64() >= interval)
        {
            self.last_render = Some(now);
            return self.render_current();
        }
        None
    }

    pub fn set_fps(&mut self, fps: f64) {
        self.fps = fps.clamp(1.0, 120.0);
        self.last_render = None;
    }

    pub const fn is_available(&self) -> bool {
        cfg!(feature = "phira")
    }

    pub const fn unavailable_message(&self) -> &'static str {
        if cfg!(feature = "phira") {
            "Phira renderer integration is available"
        } else {
            "Phira support is not compiled in; restart with `cargo run --features phira`"
        }
    }

    pub const fn renderer_name(&self) -> Option<&'static str> {
        if cfg!(feature = "phira") {
            Some("phira-renderer Rust library")
        } else {
            None
        }
    }

    pub fn is_loaded(&self) -> bool {
        self.path.is_some()
    }

    pub fn state(&self) -> PlaybackState {
        self.state
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    pub fn format(&self) -> &str {
        &self.format
    }

    pub fn duration(&self) -> f64 {
        self.duration
    }

    pub fn position(&self) -> f64 {
        self.position
    }

    pub fn fps(&self) -> f64 {
        self.fps
    }

    fn advance_clock(&mut self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.last_tick).as_secs_f64();
        self.last_tick = now;
        self.position += elapsed;
        if self.duration > 0.0 && self.position >= self.duration {
            self.position = self.duration;
            self.state = PlaybackState::Paused;
        }
    }

    fn render_current(&self) -> Option<Frame> {
        #[cfg(feature = "phira")]
        {
            self.renderer
                .as_ref()
                .map(|renderer| convert_frame(renderer.render(self.position)))
        }
        #[cfg(not(feature = "phira"))]
        {
            None
        }
    }
}

#[cfg(feature = "phira")]
fn convert_frame(frame: phira_renderer::Frame) -> Frame {
    Frame::new(frame.width, frame.height, frame.pixels)
        .expect("phira-renderer guarantees a binary frame with matching dimensions")
}

#[cfg(test)]
mod tests {
    use super::{PhiraPlayer, PlaybackState};

    #[test]
    fn empty_player_controls_are_safe() {
        let mut player = PhiraPlayer::default();
        player.play();
        assert_eq!(player.state(), PlaybackState::Stopped);
        assert!(player.stop().is_none());
        assert!(player.seek(1.0).is_none());
    }

    #[cfg(not(feature = "phira"))]
    #[test]
    fn default_build_explains_how_to_enable_phira() {
        let player = PhiraPlayer::default();
        assert!(!player.is_available());
        assert!(player.unavailable_message().contains("--features phira"));
    }

    #[cfg(feature = "phira")]
    #[test]
    fn stop_rewinds_an_installed_renderer() {
        use phira_renderer::{Chart, Renderer};

        let chart = Chart::from_json(
            r#"{"META":{"offset":0},"BPMList":[{"bpm":120,"startTime":[0,0,1]}],"judgeLineList":[]}"#,
        )
        .unwrap();
        let mut player = PhiraPlayer {
            renderer: Some(Renderer::new(chart, 640, 400)),
            position: 1.0,
            ..PhiraPlayer::default()
        };

        let frame = player.stop().unwrap();
        assert_eq!(player.position(), 0.0);
        assert_eq!(player.state(), PlaybackState::Stopped);
        assert_eq!((frame.width, frame.height), (640, 400));
    }
}
