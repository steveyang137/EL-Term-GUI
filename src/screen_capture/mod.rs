//! Wayland portal/PipeWire screen capture converted into binary EL frames.

use std::{
    os::fd::{AsRawFd, OwnedFd},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use ashpd::desktop::{
    PersistMode, Session,
    screencast::{
        CursorMode, Screencast, SelectSourcesOptions, SourceType, Stream as ScreencastStream,
    },
};
use gst::prelude::*;
use gst_video::prelude::*;

use crate::{
    domain::frame::Frame,
    video::{BinarizationMode, binarize},
};

#[derive(Debug)]
struct CaptureFrame {
    width: u32,
    height: u32,
    raw: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CaptureScaleMode {
    #[default]
    Fit,
    Fill,
}

impl CaptureScaleMode {
    pub const ALL: [Self; 2] = [Self::Fit, Self::Fill];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Fit => "Fit (letterbox)",
            Self::Fill => "Fill (crop edges)",
        }
    }

    const fn as_u8(self) -> u8 {
        match self {
            Self::Fit => 0,
            Self::Fill => 1,
        }
    }

    fn from_u8(value: u8) -> Self {
        if value == 1 { Self::Fill } else { Self::Fit }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScreenCaptureState {
    #[default]
    Stopped,
    Selecting,
    Capturing,
    Stopping,
    Error,
}

impl ScreenCaptureState {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Stopped => "Stopped",
            Self::Selecting => "Waiting for portal selection",
            Self::Capturing => "Capturing",
            Self::Stopping => "Stopping",
            Self::Error => "Error",
        }
    }
}

enum CaptureEvent {
    State(ScreenCaptureState, String),
    Frame {
        source_width: u32,
        source_height: u32,
        gray: Vec<u8>,
    },
    Error(String),
    Exited,
}

/// GUI-independent controller for a portal-authorized screen-cast session.
pub struct ScreenCapture {
    width: usize,
    height: usize,
    state: ScreenCaptureState,
    status: String,
    source_size: Option<(u32, u32)>,
    target_fps: Arc<AtomicU32>,
    measured_fps: f64,
    threshold: u8,
    mode: BinarizationMode,
    invert: bool,
    scale_mode: CaptureScaleMode,
    shared_scale_mode: Arc<AtomicU8>,
    last_gray_frame: Option<Vec<u8>>,
    events: Option<Receiver<CaptureEvent>>,
    desired_running: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    worker_alive: bool,
    rate_window_started: Instant,
    frames_in_rate_window: u64,
}

impl ScreenCapture {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            state: ScreenCaptureState::Stopped,
            status: "Not sharing".to_owned(),
            source_size: None,
            target_fps: Arc::new(AtomicU32::new(30)),
            measured_fps: 0.0,
            threshold: 128,
            mode: BinarizationMode::default(),
            invert: false,
            scale_mode: CaptureScaleMode::default(),
            shared_scale_mode: Arc::new(AtomicU8::new(CaptureScaleMode::Fit.as_u8())),
            last_gray_frame: None,
            events: None,
            desired_running: Arc::new(AtomicBool::new(false)),
            shutdown: Arc::new(AtomicBool::new(false)),
            worker_alive: false,
            rate_window_started: Instant::now(),
            frames_in_rate_window: 0,
        }
    }

    /// Starts capture asynchronously. On Wayland, the desktop portal will show its source picker.
    pub fn start(&mut self) -> Result<(), String> {
        self.desired_running.store(true, Ordering::Release);
        self.shutdown.store(false, Ordering::Release);
        self.rate_window_started = Instant::now();
        self.frames_in_rate_window = 0;

        if self.worker_alive {
            return Err("the previous screen-share session is still stopping".to_owned());
        }

        let (event_tx, event_rx) = mpsc::channel();
        let desired_running = Arc::clone(&self.desired_running);
        let shutdown = Arc::clone(&self.shutdown);
        let target_fps = Arc::clone(&self.target_fps);
        let scale_mode = Arc::clone(&self.shared_scale_mode);
        let width = self.width;
        let height = self.height;

        thread::Builder::new()
            .name("elterm-wayland-capture".to_owned())
            .spawn(move || {
                capture_worker(
                    width,
                    height,
                    desired_running,
                    shutdown,
                    target_fps,
                    scale_mode,
                    event_tx,
                )
            })
            .map_err(|error| format!("could not start screen-capture worker: {error}"))?;

        self.events = Some(event_rx);
        self.worker_alive = true;
        self.state = ScreenCaptureState::Selecting;
        self.status = "Choose a monitor in the Wayland screen-share dialog".to_owned();
        Ok(())
    }

    pub fn stop(&mut self) {
        self.desired_running.store(false, Ordering::Release);
        self.measured_fps = 0.0;
        if self.worker_alive {
            self.state = ScreenCaptureState::Stopping;
            self.status = "Stopping capture".to_owned();
        } else {
            self.state = ScreenCaptureState::Stopped;
            self.status = "Not sharing".to_owned();
        }
    }

    /// Drains capture events and returns only the newest converted frame.
    pub fn tick(&mut self, now: Instant) -> Option<Frame> {
        let mut latest_gray = None;
        let mut exited = false;
        if let Some(events) = &self.events {
            for event in events.try_iter() {
                match event {
                    CaptureEvent::State(state, status) => {
                        self.state = state;
                        self.status = status;
                    }
                    CaptureEvent::Frame {
                        source_width,
                        source_height,
                        gray,
                    } => {
                        self.source_size = Some((source_width, source_height));
                        latest_gray = Some(gray);
                        self.frames_in_rate_window = self.frames_in_rate_window.saturating_add(1);
                    }
                    CaptureEvent::Error(error) => {
                        self.state = ScreenCaptureState::Error;
                        self.status = error;
                        self.measured_fps = 0.0;
                    }
                    CaptureEvent::Exited => exited = true,
                }
            }
        }
        if exited {
            self.worker_alive = false;
            self.events = None;
        }

        let elapsed = now.saturating_duration_since(self.rate_window_started);
        if elapsed >= Duration::from_secs(1) {
            self.measured_fps = self.frames_in_rate_window as f64 / elapsed.as_secs_f64();
            self.frames_in_rate_window = 0;
            self.rate_window_started = now;
        }

        if let Some(gray) = latest_gray {
            self.last_gray_frame = Some(gray);
            return self.current_frame();
        }
        None
    }

    pub fn current_frame(&self) -> Option<Frame> {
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

    pub fn set_processing(
        &mut self,
        mode: BinarizationMode,
        threshold: u8,
        invert: bool,
        scale_mode: CaptureScaleMode,
    ) -> Option<Frame> {
        self.mode = mode;
        self.threshold = threshold;
        self.invert = invert;
        self.scale_mode = scale_mode;
        self.shared_scale_mode
            .store(scale_mode.as_u8(), Ordering::Release);
        self.current_frame()
    }

    pub fn state(&self) -> ScreenCaptureState {
        self.state
    }

    pub fn status(&self) -> &str {
        &self.status
    }

    pub fn source_size(&self) -> Option<(u32, u32)> {
        self.source_size
    }

    pub fn target_fps(&self) -> u32 {
        self.target_fps.load(Ordering::Acquire)
    }

    pub fn set_target_fps(&self, fps: u32) {
        self.target_fps.store(fps.clamp(1, 120), Ordering::Release);
    }

    pub fn measured_fps(&self) -> f64 {
        self.measured_fps
    }

    pub fn threshold(&self) -> u8 {
        self.threshold
    }

    pub fn mode(&self) -> BinarizationMode {
        self.mode
    }

    pub fn invert(&self) -> bool {
        self.invert
    }

    pub fn scale_mode(&self) -> CaptureScaleMode {
        self.scale_mode
    }
}

impl Drop for ScreenCapture {
    fn drop(&mut self) {
        self.desired_running.store(false, Ordering::Release);
        self.shutdown.store(true, Ordering::Release);
    }
}

fn capture_worker(
    output_width: usize,
    output_height: usize,
    desired_running: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    target_fps: Arc<AtomicU32>,
    scale_mode: Arc<AtomicU8>,
    events: Sender<CaptureEvent>,
) {
    if let Err(error) = run_capture_worker(
        output_width,
        output_height,
        &desired_running,
        &shutdown,
        &target_fps,
        &scale_mode,
        &events,
    ) {
        let _ = events.send(CaptureEvent::Error(error));
    }
    let _ = events.send(CaptureEvent::Exited);
}

fn run_capture_worker(
    output_width: usize,
    output_height: usize,
    desired_running: &AtomicBool,
    shutdown: &AtomicBool,
    target_fps: &AtomicU32,
    scale_mode: &AtomicU8,
    events: &Sender<CaptureEvent>,
) -> Result<(), String> {
    let _ = events.send(CaptureEvent::State(
        ScreenCaptureState::Selecting,
        "Waiting for the Wayland portal screen selector".to_owned(),
    ));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("could not create portal runtime: {error}"))?;
    let (session, stream, remote) = match runtime.block_on(open_portal(desired_running, shutdown)) {
        Ok(portal) => portal,
        Err(_) if !desired_running.load(Ordering::Acquire) || shutdown.load(Ordering::Acquire) => {
            let _ = events.send(CaptureEvent::State(
                ScreenCaptureState::Stopped,
                "Screen sharing cancelled".to_owned(),
            ));
            return Ok(());
        }
        Err(error) => {
            return Err(format!("screen sharing was cancelled or failed: {error}"));
        }
    };

    let capture_result =
        if desired_running.load(Ordering::Acquire) && !shutdown.load(Ordering::Acquire) {
            let _ = events.send(CaptureEvent::State(
                ScreenCaptureState::Capturing,
                "Capturing through xdg-desktop-portal and PipeWire".to_owned(),
            ));
            capture_pipewire_frames(
                stream.pipe_wire_node_id(),
                remote,
                output_width,
                output_height,
                desired_running,
                shutdown,
                target_fps,
                scale_mode,
                events,
            )
        } else {
            Ok(())
        };

    let close_result = runtime
        .block_on(session.close())
        .map_err(|error| format!("could not close screen-share portal session: {error}"));
    capture_result?;
    close_result?;
    let _ = events.send(CaptureEvent::State(
        ScreenCaptureState::Stopped,
        "Screen-share session closed".to_owned(),
    ));
    Ok(())
}

async fn open_portal(
    desired_running: &AtomicBool,
    shutdown: &AtomicBool,
) -> Result<(Session<Screencast>, ScreencastStream, OwnedFd), String> {
    let portal = Screencast::new().await.map_err(|error| error.to_string())?;
    let session = portal
        .create_session(Default::default())
        .await
        .map_err(|error| error.to_string())?;
    let setup_result = async {
        portal
            .select_sources(
                &session,
                SelectSourcesOptions::default()
                    .set_cursor_mode(CursorMode::Embedded)
                    .set_sources(SourceType::Monitor | SourceType::Window)
                    .set_multiple(false)
                    .set_persist_mode(PersistMode::DoNot),
            )
            .await
            .map_err(|error| error.to_string())?;

        let start = portal.start(&session, None, Default::default());
        tokio::pin!(start);
        let request = tokio::select! {
            response = &mut start => response.map_err(|error| error.to_string())?,
            () = wait_for_capture_cancel(desired_running, shutdown) => {
                return Err("capture cancelled before source selection completed".to_owned());
            }
        };
        let response = request.response().map_err(|error| error.to_string())?;
        let stream = response
            .streams()
            .first()
            .cloned()
            .ok_or_else(|| "the portal returned no PipeWire stream".to_owned())?;
        let remote = portal
            .open_pipe_wire_remote(&session, Default::default())
            .await
            .map_err(|error| error.to_string())?;
        Ok((stream, remote))
    }
    .await;

    match setup_result {
        Ok((stream, remote)) => Ok((session, stream, remote)),
        Err(error) => {
            let _ = session.close().await;
            Err(error)
        }
    }
}

async fn wait_for_capture_cancel(desired_running: &AtomicBool, shutdown: &AtomicBool) {
    while desired_running.load(Ordering::Acquire) && !shutdown.load(Ordering::Acquire) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[allow(clippy::too_many_arguments)]
fn capture_pipewire_frames(
    node_id: u32,
    remote: OwnedFd,
    output_width: usize,
    output_height: usize,
    desired_running: &AtomicBool,
    shutdown: &AtomicBool,
    target_fps: &AtomicU32,
    scale_mode: &AtomicU8,
    events: &Sender<CaptureEvent>,
) -> Result<(), String> {
    gst::init().map_err(|error| format!("could not initialize GStreamer: {error}"))?;
    let source = gst::ElementFactory::make("pipewiresrc")
        .property("fd", remote.as_raw_fd())
        .property("path", node_id.to_string())
        .build()
        .map_err(|error| format!("could not create PipeWire source: {error}"))?;
    let convert = gst::ElementFactory::make("videoconvert")
        .build()
        .map_err(|error| format!("could not create video converter: {error}"))?;
    let caps = gst::Caps::builder("video/x-raw")
        .field("format", "RGBA")
        .build();
    let sink = gst_app::AppSink::builder()
        .caps(&caps)
        .max_buffers(1)
        .drop(true)
        .sync(false)
        .build();
    let pipeline = gst::Pipeline::default();
    pipeline
        .add(&source)
        .and_then(|_| pipeline.add(&convert))
        .and_then(|_| pipeline.add(&sink))
        .map_err(|error| format!("could not assemble capture pipeline: {error}"))?;
    source
        .link(&convert)
        .and_then(|_| convert.link(&sink))
        .map_err(|error| format!("could not link capture pipeline: {error}"))?;
    pipeline
        .set_state(gst::State::Playing)
        .map_err(|error| format!("could not start capture pipeline: {error}"))?;

    let bus = pipeline
        .bus()
        .ok_or_else(|| "capture pipeline has no message bus".to_owned())?;
    let result = (|| {
        let mut last_emitted = Instant::now()
            .checked_sub(Duration::from_secs(1))
            .unwrap_or_else(Instant::now);
        while desired_running.load(Ordering::Acquire) && !shutdown.load(Ordering::Acquire) {
            if let Some(message) =
                bus.pop_filtered(&[gst::MessageType::Error, gst::MessageType::Eos])
            {
                return match message.view() {
                    gst::MessageView::Error(error) => Err(format!(
                        "PipeWire pipeline error: {} ({})",
                        error.error(),
                        error.debug().unwrap_or_else(|| "no details".into())
                    )),
                    gst::MessageView::Eos(_) => Err("PipeWire screen stream closed".to_owned()),
                    _ => continue,
                };
            }

            let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_mseconds(20)) else {
                continue;
            };
            let fps = target_fps.load(Ordering::Acquire).clamp(1, 120);
            if last_emitted.elapsed() < Duration::from_secs_f64(1.0 / f64::from(fps)) {
                continue;
            }

            let capture = capture_frame_from_sample(&sample)?;
            let gray = scale_capture_to_gray(
                &capture,
                output_width,
                output_height,
                CaptureScaleMode::from_u8(scale_mode.load(Ordering::Acquire)),
            )?;
            last_emitted = Instant::now();
            if events
                .send(CaptureEvent::Frame {
                    source_width: capture.width,
                    source_height: capture.height,
                    gray,
                })
                .is_err()
            {
                break;
            }
        }
        Ok(())
    })();

    let stop_result = pipeline
        .set_state(gst::State::Null)
        .map_err(|error| format!("could not stop capture pipeline: {error}"));
    result?;
    stop_result?;
    Ok(())
}

fn capture_frame_from_sample(sample: &gst::Sample) -> Result<CaptureFrame, String> {
    let caps = sample
        .caps()
        .ok_or_else(|| "captured sample has no video format".to_owned())?;
    let info = gst_video::VideoInfo::from_caps(caps)
        .map_err(|error| format!("invalid captured video format: {error}"))?;
    let buffer = sample
        .buffer()
        .ok_or_else(|| "captured sample has no pixel buffer".to_owned())?;
    let mapped = gst_video::VideoFrameRef::from_buffer_ref_readable(buffer, &info)
        .map_err(|error| format!("could not map captured frame: {error}"))?;
    let width = usize::try_from(info.width()).map_err(|error| error.to_string())?;
    let height = usize::try_from(info.height()).map_err(|error| error.to_string())?;
    let row_bytes = width
        .checked_mul(4)
        .ok_or_else(|| "captured row size overflowed".to_owned())?;
    let stride = usize::try_from(mapped.plane_stride()[0])
        .map_err(|_| "captured frame has a negative row stride".to_owned())?;
    let plane = mapped
        .plane_data(0)
        .map_err(|error| format!("captured frame has no RGBA plane: {error}"))?;
    if stride < row_bytes || plane.len() < stride.saturating_mul(height) {
        return Err("captured frame has an invalid RGBA row stride".to_owned());
    }
    let mut raw = Vec::with_capacity(row_bytes * height);
    for row in plane.chunks(stride).take(height) {
        raw.extend_from_slice(&row[..row_bytes]);
    }
    Ok(CaptureFrame {
        width: info.width(),
        height: info.height(),
        raw,
    })
}

fn scale_capture_to_gray(
    frame: &CaptureFrame,
    output_width: usize,
    output_height: usize,
    mode: CaptureScaleMode,
) -> Result<Vec<u8>, String> {
    let source_width = usize::try_from(frame.width).map_err(|error| error.to_string())?;
    let source_height = usize::try_from(frame.height).map_err(|error| error.to_string())?;
    let required = source_width
        .checked_mul(source_height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| "captured frame dimensions overflowed".to_owned())?;
    if source_width == 0 || source_height == 0 || frame.raw.len() < required {
        return Err(format!(
            "invalid captured RGBA frame: {}×{}, {} bytes",
            source_width,
            source_height,
            frame.raw.len()
        ));
    }

    let scale_x = output_width as f64 / source_width as f64;
    let scale_y = output_height as f64 / source_height as f64;
    let scale = match mode {
        CaptureScaleMode::Fit => scale_x.min(scale_y),
        CaptureScaleMode::Fill => scale_x.max(scale_y),
    };
    let displayed_width = source_width as f64 * scale;
    let displayed_height = source_height as f64 * scale;
    let offset_x = (output_width as f64 - displayed_width) * 0.5;
    let offset_y = (output_height as f64 - displayed_height) * 0.5;
    let mut gray = vec![0_u8; output_width * output_height];

    for output_y in 0..output_height {
        for output_x in 0..output_width {
            let source_x = (output_x as f64 + 0.5 - offset_x) / scale - 0.5;
            let source_y = (output_y as f64 + 0.5 - offset_y) / scale - 0.5;
            if source_x < -0.5
                || source_y < -0.5
                || source_x >= source_width as f64 - 0.5
                || source_y >= source_height as f64 - 0.5
            {
                continue;
            }
            gray[output_y * output_width + output_x] =
                bilinear_luma(&frame.raw, source_width, source_height, source_x, source_y);
        }
    }
    Ok(gray)
}

fn bilinear_luma(rgba: &[u8], width: usize, height: usize, x: f64, y: f64) -> u8 {
    let x = x.clamp(0.0, (width - 1) as f64);
    let y = y.clamp(0.0, (height - 1) as f64);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(width - 1);
    let y1 = (y0 + 1).min(height - 1);
    let fx = x - x0 as f64;
    let fy = y - y0 as f64;

    let top = luma(rgba, width, x0, y0) * (1.0 - fx) + luma(rgba, width, x1, y0) * fx;
    let bottom = luma(rgba, width, x0, y1) * (1.0 - fx) + luma(rgba, width, x1, y1) * fx;
    (top * (1.0 - fy) + bottom * fy).round().clamp(0.0, 255.0) as u8
}

fn luma(rgba: &[u8], width: usize, x: usize, y: usize) -> f64 {
    let index = (y * width + x) * 4;
    (f64::from(rgba[index]) * 77.0
        + f64::from(rgba[index + 1]) * 150.0
        + f64::from(rgba[index + 2]) * 29.0)
        / 256.0
}

#[cfg(test)]
mod tests {
    use super::{CaptureFrame, CaptureScaleMode, scale_capture_to_gray};

    fn solid_frame(width: u32, height: u32, value: u8) -> CaptureFrame {
        let mut raw = vec![0; width as usize * height as usize * 4];
        for pixel in raw.chunks_exact_mut(4) {
            pixel.copy_from_slice(&[value, value, value, 255]);
        }
        CaptureFrame { width, height, raw }
    }

    #[test]
    fn fit_adds_black_bars_when_aspect_ratios_differ() {
        let source = solid_frame(4, 4, 255);
        let gray = scale_capture_to_gray(&source, 8, 4, CaptureScaleMode::Fit).unwrap();
        assert!(gray.chunks_exact(8).all(|row| row[0..2] == [0, 0]));
        assert!(gray.chunks_exact(8).all(|row| row[2..6] == [255; 4]));
    }

    #[test]
    fn fill_uses_the_whole_output_surface() {
        let source = solid_frame(4, 4, 200);
        let gray = scale_capture_to_gray(&source, 8, 4, CaptureScaleMode::Fill).unwrap();
        assert_eq!(gray, vec![200; 32]);
    }

    #[test]
    fn invalid_capture_buffer_is_rejected() {
        let source = CaptureFrame {
            width: 2,
            height: 2,
            raw: vec![0; 3],
        };
        assert!(scale_capture_to_gray(&source, 8, 4, CaptureScaleMode::Fit).is_err());
    }
}
