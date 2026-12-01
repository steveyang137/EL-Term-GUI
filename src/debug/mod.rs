use std::{collections::VecDeque, time::Duration};

const MAX_LOG_ENTRIES: usize = 4_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrafficKind {
    ImageKeyframe,
    ImageDelta,
    HsFrame,
    Ack,
}

impl TrafficKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::ImageKeyframe => "ELI1 Keyframe",
            Self::ImageDelta => "ELI1 XOR Delta",
            Self::HsFrame => "ELH3 raw",
            Self::Ack => "ELA1 ACK",
        }
    }

    const fn is_frame(self) -> bool {
        matches!(self, Self::ImageKeyframe | Self::ImageDelta | Self::HsFrame)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogDirection {
    Tx,
    Rx,
    Event,
    Error,
}

#[derive(Clone, Debug)]
pub struct LogEntry {
    pub timestamp: Duration,
    pub direction: LogDirection,
    pub packet_kind: Option<TrafficKind>,
    pub length: usize,
    pub frame_id: Option<u32>,
    pub summary: String,
}

#[derive(Clone, Debug)]
pub struct LogFilters {
    pub show_tx: bool,
    pub show_rx: bool,
    pub show_ack: bool,
    pub show_frame_packets: bool,
    pub show_events: bool,
}

impl Default for LogFilters {
    fn default() -> Self {
        Self {
            show_tx: true,
            show_rx: true,
            show_ack: true,
            show_frame_packets: false,
            show_events: true,
        }
    }
}

impl LogFilters {
    pub fn matches(&self, entry: &LogEntry) -> bool {
        match entry.direction {
            LogDirection::Tx if !self.show_tx => return false,
            LogDirection::Rx if !self.show_rx => return false,
            LogDirection::Event | LogDirection::Error if !self.show_events => return false,
            _ => {}
        }
        if entry.packet_kind == Some(TrafficKind::Ack) && !self.show_ack {
            return false;
        }
        if entry.packet_kind.is_some_and(TrafficKind::is_frame) && !self.show_frame_packets {
            return false;
        }
        true
    }
}

#[derive(Default)]
pub struct DebugState {
    entries: VecDeque<LogEntry>,
    pub filters: LogFilters,
}

impl DebugState {
    pub fn push(&mut self, entry: LogEntry) {
        if self.entries.len() == MAX_LOG_ENTRIES {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
    }

    pub fn entries(&self) -> impl DoubleEndedIterator<Item = &LogEntry> {
        self.entries.iter()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

#[derive(Clone, Debug)]
pub struct Metrics {
    tx_samples: VecDeque<(Duration, usize)>,
    frame_samples: VecDeque<Duration>,
    pub total_tx_bytes: u64,
    pub frame_id: u32,
    pub last_ack_frame_id: Option<u32>,
    pub rejected_frames: u32,
    pub retransmissions: u64,
    pub requested_refresh_hz: u8,
    pub last_payload_bytes: usize,
    pub last_compression_ratio: f32,
}

impl Default for Metrics {
    fn default() -> Self {
        Self {
            tx_samples: VecDeque::new(),
            frame_samples: VecDeque::new(),
            total_tx_bytes: 0,
            frame_id: 0,
            last_ack_frame_id: None,
            rejected_frames: 0,
            retransmissions: 0,
            requested_refresh_hz: 120,
            last_payload_bytes: 0,
            last_compression_ratio: 0.0,
        }
    }
}

impl Metrics {
    pub fn update(&mut self, now: Duration) {
        self.retain_recent(now);
    }

    pub fn record_tx(&mut self, now: Duration, bytes: usize) {
        self.total_tx_bytes = self.total_tx_bytes.saturating_add(bytes as u64);
        self.tx_samples.push_back((now, bytes));
        self.retain_recent(now);
    }

    pub fn record_frame(&mut self, now: Duration, frame_id: u32) {
        self.frame_id = frame_id;
        self.frame_samples.push_back(now);
        self.retain_recent(now);
    }

    pub fn tx_bytes_per_second(&self) -> f64 {
        self.tx_samples
            .iter()
            .map(|(_, bytes)| *bytes)
            .sum::<usize>() as f64
    }

    pub fn frame_fps(&self) -> f64 {
        self.frame_samples.len() as f64
    }

    fn retain_recent(&mut self, now: Duration) {
        let cutoff = now.saturating_sub(Duration::from_secs(1));
        while self
            .tx_samples
            .front()
            .is_some_and(|(timestamp, _)| *timestamp < cutoff)
        {
            self.tx_samples.pop_front();
        }
        while self
            .frame_samples
            .front()
            .is_some_and(|timestamp| *timestamp < cutoff)
        {
            self.frame_samples.pop_front();
        }
    }
}

pub fn format_timestamp(timestamp: Duration) -> String {
    let minutes = timestamp.as_secs() / 60;
    let seconds = timestamp.as_secs() % 60;
    format!(
        "+{minutes:02}:{seconds:02}.{:03}",
        timestamp.subsec_millis()
    )
}
