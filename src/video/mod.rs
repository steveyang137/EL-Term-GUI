//! FFmpeg-backed video playback that produces binary EL display frames.

use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::Instant,
};

use crate::domain::frame::Frame;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VideoPlaybackState {
    #[default]
    Stopped,
    Playing,
    Paused,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BinarizationMode {
    Threshold,
    #[default]
    OrderedDither,
}

impl BinarizationMode {
    pub const ALL: [Self; 2] = [Self::Threshold, Self::OrderedDither];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Threshold => "Threshold",
            Self::OrderedDither => "Ordered dither (4×4)",
        }
    }
}

pub struct VideoPlayer {
    path: Option<PathBuf>,
    duration: f64,
    position: f64,
    fps: f64,
    state: VideoPlaybackState,
    width: usize,
    height: usize,
    threshold: u8,
    mode: BinarizationMode,
    invert: bool,
    last_gray_frame: Option<Vec<u8>>,
    decoder: Option<VideoDecoder>,
    playback_origin: f64,
    playback_started_at: Instant,
}

impl VideoPlayer {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            path: None,
            duration: 0.0,
            position: 0.0,
            fps: 30.0,
            state: VideoPlaybackState::Stopped,
            width,
            height,
            threshold: 128,
            mode: BinarizationMode::default(),
            invert: false,
            last_gray_frame: None,
            decoder: None,
            playback_origin: 0.0,
            playback_started_at: Instant::now(),
        }
    }

    pub fn load(&mut self, path: impl AsRef<Path>) -> Result<Frame, String> {
        let path = path.as_ref();
        if !path.is_file() {
            return Err(format!("video file does not exist: {}", path.display()));
        }
        let duration = probe_duration(path)?;
        let gray = decode_still(path, 0.0, self.width, self.height)?;

        self.decoder = None;
        self.path = Some(path.to_owned());
        self.duration = duration;
        self.position = 0.0;
        self.state = VideoPlaybackState::Stopped;
        self.last_gray_frame = Some(gray);
        self.current_frame()
            .ok_or_else(|| "FFmpeg returned no first video frame".to_owned())
    }

    pub fn play(&mut self, now: Instant) -> Result<(), String> {
        let path = self
            .path
            .as_deref()
            .ok_or_else(|| "load a video before playing".to_owned())?;
        if self.duration > 0.0 && self.position >= self.duration {
            self.position = 0.0;
        }
        self.decoder = Some(VideoDecoder::spawn(
            path,
            self.position,
            self.fps,
            self.width,
            self.height,
        )?);
        self.playback_origin = self.position;
        self.playback_started_at = now;
        self.state = VideoPlaybackState::Playing;
        Ok(())
    }

    pub fn pause(&mut self, now: Instant) {
        self.advance_clock(now);
        self.decoder = None;
        if self.path.is_some() {
            self.state = VideoPlaybackState::Paused;
        }
    }

    pub fn stop(&mut self) -> Result<Option<Frame>, String> {
        self.decoder = None;
        self.position = 0.0;
        self.state = VideoPlaybackState::Stopped;
        let Some(path) = self.path.as_deref() else {
            return Ok(None);
        };
        self.last_gray_frame = Some(decode_still(path, 0.0, self.width, self.height)?);
        Ok(self.current_frame())
    }

    pub fn seek(&mut self, position: f64, now: Instant) -> Result<Option<Frame>, String> {
        let Some(path) = self.path.as_deref() else {
            return Ok(None);
        };
        let was_playing = self.state == VideoPlaybackState::Playing;
        self.decoder = None;
        self.position = position.clamp(0.0, self.duration.max(0.0));
        if self.duration > 0.0 && self.position >= self.duration {
            self.state = VideoPlaybackState::Paused;
            return Ok(self.current_frame());
        }
        self.last_gray_frame = Some(decode_still(path, self.position, self.width, self.height)?);
        let frame = self.current_frame();
        if was_playing {
            self.play(now)?;
        }
        Ok(frame)
    }

    pub fn tick(&mut self, now: Instant) -> Result<Option<Frame>, String> {
        if self.state != VideoPlaybackState::Playing {
            return Ok(None);
        }
        self.advance_clock(now);

        let mut latest = None;
        let mut reached_end = false;
        if let Some(decoder) = &self.decoder {
            for event in decoder.events.try_iter() {
                match event {
                    DecoderEvent::Frame(gray) => latest = Some(gray),
                    DecoderEvent::Eof => reached_end = true,
                    DecoderEvent::Error(error) => {
                        self.decoder = None;
                        self.state = VideoPlaybackState::Paused;
                        return Err(error);
                    }
                }
            }
        }

        if reached_end || (self.duration > 0.0 && self.position >= self.duration) {
            self.position = self.duration;
            self.decoder = None;
            self.state = VideoPlaybackState::Paused;
        }
        if let Some(gray) = latest {
            self.last_gray_frame = Some(gray);
            return Ok(self.current_frame());
        }
        Ok(None)
    }

    pub fn refresh_current_frame(&self) -> Option<Frame> {
        self.current_frame()
    }

    pub fn set_fps(&mut self, fps: f64, now: Instant) -> Result<(), String> {
        self.fps = fps.clamp(1.0, 60.0);
        if self.state == VideoPlaybackState::Playing {
            self.decoder = None;
            self.play(now)?;
        }
        Ok(())
    }

    pub fn is_loaded(&self) -> bool {
        self.path.is_some()
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn title(&self) -> &str {
        self.path
            .as_deref()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .unwrap_or("No video loaded")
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

    pub fn state(&self) -> VideoPlaybackState {
        self.state
    }

    pub fn threshold(&self) -> u8 {
        self.threshold
    }

    pub fn set_threshold(&mut self, threshold: u8) {
        self.threshold = threshold;
    }

    pub fn mode(&self) -> BinarizationMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: BinarizationMode) {
        self.mode = mode;
    }

    pub fn invert(&self) -> bool {
        self.invert
    }

    pub fn set_invert(&mut self, invert: bool) {
        self.invert = invert;
    }

    fn advance_clock(&mut self, now: Instant) {
        self.position = self.playback_origin
            + now
                .saturating_duration_since(self.playback_started_at)
                .as_secs_f64();
        if self.duration > 0.0 {
            self.position = self.position.min(self.duration);
        }
    }

    fn current_frame(&self) -> Option<Frame> {
        self.last_gray_frame.as_deref().map(|gray| {
            binarize(
                gray,
                self.width,
                self.height,
                self.threshold,
                self.mode,
                self.invert,
            )
        })
    }
}

struct VideoDecoder {
    child: Child,
    events: Receiver<DecoderEvent>,
}

impl VideoDecoder {
    fn spawn(
        path: &Path,
        position: f64,
        fps: f64,
        width: usize,
        height: usize,
    ) -> Result<Self, String> {
        let mut child = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-nostdin"])
            .arg("-ss")
            .arg(format!("{position:.6}"))
            .arg("-re")
            .arg("-i")
            .arg(path)
            .args(["-map", "0:v:0", "-an", "-sn", "-dn"])
            .arg("-vf")
            .arg(video_filter(width, height, fps))
            .args(["-pix_fmt", "gray", "-f", "rawvideo", "pipe:1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("could not start ffmpeg: {error}"))?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| "could not capture ffmpeg video output".to_owned())?;
        let (sender, events) = mpsc::channel();
        thread::Builder::new()
            .name("elterm-video-decoder".to_owned())
            .spawn(move || read_video_frames(&mut stdout, width * height, sender))
            .map_err(|error| format!("could not start video reader: {error}"))?;
        Ok(Self { child, events })
    }
}

impl Drop for VideoDecoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

enum DecoderEvent {
    Frame(Vec<u8>),
    Eof,
    Error(String),
}

fn read_video_frames(reader: &mut impl Read, frame_bytes: usize, sender: Sender<DecoderEvent>) {
    loop {
        let mut frame = vec![0; frame_bytes];
        match reader.read_exact(&mut frame) {
            Ok(()) => {
                if sender.send(DecoderEvent::Frame(frame)).is_err() {
                    return;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                let _ = sender.send(DecoderEvent::Eof);
                return;
            }
            Err(error) => {
                let _ = sender.send(DecoderEvent::Error(format!(
                    "could not read decoded video frame: {error}"
                )));
                return;
            }
        }
    }
}

fn probe_duration(path: &Path) -> Result<f64, String> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
        ])
        .arg(path)
        .output()
        .map_err(|error| format!("could not start ffprobe: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "ffprobe rejected the video: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let duration = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<f64>()
        .map_err(|error| format!("invalid duration returned by ffprobe: {error}"))?;
    if !duration.is_finite() || duration < 0.0 {
        return Err("ffprobe returned an invalid video duration".to_owned());
    }
    Ok(duration)
}

fn decode_still(
    path: &Path,
    position: f64,
    width: usize,
    height: usize,
) -> Result<Vec<u8>, String> {
    let output = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-nostdin"])
        .arg("-ss")
        .arg(format!("{position:.6}"))
        .arg("-i")
        .arg(path)
        .args(["-map", "0:v:0", "-an", "-sn", "-dn"])
        .arg("-vf")
        .arg(video_filter(width, height, 0.0))
        .args([
            "-frames:v",
            "1",
            "-pix_fmt",
            "gray",
            "-f",
            "rawvideo",
            "pipe:1",
        ])
        .output()
        .map_err(|error| format!("could not start ffmpeg: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "ffmpeg could not decode the video: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let expected = width * height;
    if output.stdout.len() != expected {
        return Err(format!(
            "ffmpeg returned {} bytes for a {width}×{height} frame (expected {expected})",
            output.stdout.len()
        ));
    }
    Ok(output.stdout)
}

fn video_filter(width: usize, height: usize, fps: f64) -> String {
    let scale_and_pad = format!(
        "scale={width}:{height}:force_original_aspect_ratio=decrease:flags=lanczos,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2:black"
    );
    if fps > 0.0 {
        format!("{scale_and_pad},fps={fps:.3},format=gray")
    } else {
        format!("{scale_and_pad},format=gray")
    }
}

pub(crate) fn binarize(
    gray: &[u8],
    width: usize,
    height: usize,
    threshold: u8,
    mode: BinarizationMode,
    invert: bool,
) -> Frame {
    const BAYER_4X4: [[i16; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
    let pixels = gray
        .iter()
        .copied()
        .enumerate()
        .map(|(index, value)| {
            let x = index % width;
            let y = index / width;
            let local_threshold = match mode {
                BinarizationMode::Threshold => i16::from(threshold),
                BinarizationMode::OrderedDither => {
                    (i16::from(threshold) + (BAYER_4X4[y % 4][x % 4] - 8) * 12).clamp(0, 255)
                }
            };
            u8::from((i16::from(value) >= local_threshold) ^ invert)
        })
        .collect();
    Frame::new(width, height, pixels).expect("binarization always creates a complete binary frame")
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        process::Command,
        thread,
        time::{Duration, Instant},
    };

    use super::{BinarizationMode, VideoPlayer, binarize, video_filter};

    #[test]
    fn threshold_conversion_stays_binary() {
        let frame = binarize(
            &[0, 127, 128, 255],
            4,
            1,
            128,
            BinarizationMode::Threshold,
            false,
        );
        assert_eq!(frame.pixels, vec![0, 0, 1, 1]);
    }

    #[test]
    fn inversion_flips_every_output_pixel() {
        let normal = binarize(&[0, 255], 2, 1, 128, BinarizationMode::Threshold, false);
        let inverted = binarize(&[0, 255], 2, 1, 128, BinarizationMode::Threshold, true);
        assert_eq!(normal.pixels, vec![0, 1]);
        assert_eq!(inverted.pixels, vec![1, 0]);
    }

    #[test]
    fn ffmpeg_filter_preserves_aspect_ratio_with_letterboxing() {
        let filter = video_filter(640, 400, 30.0);
        assert!(filter.contains("force_original_aspect_ratio=decrease"));
        assert!(filter.contains("pad=640:400"));
        assert!(filter.contains("fps=30.000"));
    }

    #[test]
    fn ffmpeg_round_trip_loads_a_real_video_when_available() {
        let path =
            std::env::temp_dir().join(format!("elterm-video-smoke-{}.mkv", std::process::id()));
        let output = match Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=64x40:rate=5:duration=0.4",
                "-c:v",
                "ffv1",
            ])
            .arg(&path)
            .output()
        {
            Ok(output) => output,
            Err(_) => return,
        };
        assert!(
            output.status.success(),
            "test video generation failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let mut player = VideoPlayer::new(64, 40);
        let frame = player.load(&path).unwrap();
        assert_eq!((frame.width, frame.height), (64, 40));
        assert!(player.duration() > 0.0);
        assert!(frame.pixels.iter().all(|pixel| matches!(pixel, 0 | 1)));

        let started_at = Instant::now();
        player.play(started_at).unwrap();
        let mut received_playback_frame = false;
        for _ in 0..50 {
            thread::sleep(Duration::from_millis(20));
            if player.tick(Instant::now()).unwrap().is_some() {
                received_playback_frame = true;
                break;
            }
        }
        player.pause(Instant::now());
        assert!(received_playback_frame);

        let _ = fs::remove_file(path);
    }
}
