//! Pico-compatible ELI1 image transport and ELA1 ACK state machine.

pub mod hs;

use std::{
    error::Error,
    fmt,
    time::{Duration, Instant},
};

use crate::domain::frame::Frame;

pub const FRAME_WIDTH: usize = 640;
pub const FRAME_HEIGHT: usize = 400;
pub const FRAME_BYTES: usize = FRAME_WIDTH * FRAME_HEIGHT / 8;
pub const IMAGE_MAGIC: [u8; 8] = *b"\0ELI1\r\n\x1a";
pub const ACK_MAGIC: [u8; 8] = *b"\0ELA1\r\n\x1a";
const IMAGE_HEADER_BYTES: usize = 16;
const ACK_PACKET_BYTES: usize = 20;
const FLAG_ROW_MAJOR: u16 = 0x0001;
const DEFAULT_REFRESH_HZ: u8 = 120;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ImageKind {
    Keyframe = 1,
    XorDelta = 2,
}

impl ImageKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Keyframe => "Image Keyframe",
            Self::XorDelta => "Image XOR Delta",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ImageCodec {
    Raw = 0,
    PackBits = 1,
}

impl ImageCodec {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Raw => "RAW",
            Self::PackBits => "PackBits",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum AckStatus {
    Ok = 0,
    BadHeader = 1,
    BadLength = 2,
    BadCodec = 3,
    BadCrc = 4,
    NeedKeyframe = 5,
    OutOfOrder = 6,
    Busy = 7,
    DisplayError = 8,
}

impl AckStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ok => "OK",
            Self::BadHeader => "Bad header",
            Self::BadLength => "Bad length",
            Self::BadCodec => "Bad codec",
            Self::BadCrc => "Frame CRC mismatch",
            Self::NeedKeyframe => "Keyframe required",
            Self::OutOfOrder => "Out of order",
            Self::Busy => "Device busy",
            Self::DisplayError => "Display submission failed",
        }
    }
}

impl TryFrom<u8> for AckStatus {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Ok),
            1 => Ok(Self::BadHeader),
            2 => Ok(Self::BadLength),
            3 => Ok(Self::BadCodec),
            4 => Ok(Self::BadCrc),
            5 => Ok(Self::NeedKeyframe),
            6 => Ok(Self::OutOfOrder),
            7 => Ok(Self::Busy),
            8 => Ok(Self::DisplayError),
            other => Err(ProtocolError::UnknownAckStatus(other)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ack {
    pub sequence: u32,
    pub status: AckStatus,
    pub refresh_hz: u8,
    pub reference_crc: u32,
}

#[derive(Default)]
pub struct AckDecoder {
    buffer: Vec<u8>,
}

impl AckDecoder {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Result<Ack, ProtocolError>> {
        self.buffer.extend_from_slice(bytes);
        let mut acks = Vec::new();

        loop {
            let Some(magic_index) = self
                .buffer
                .windows(ACK_MAGIC.len())
                .position(|window| window == ACK_MAGIC)
            else {
                self.retain_possible_magic_prefix();
                break;
            };
            if magic_index > 0 {
                self.buffer.drain(..magic_index);
            }
            if self.buffer.len() < ACK_PACKET_BYTES {
                break;
            }

            let packet = &self.buffer[..ACK_PACKET_BYTES];
            let sequence = u32::from_le_bytes(packet[8..12].try_into().expect("fixed ACK field"));
            let status = AckStatus::try_from(packet[12]);
            let refresh_hz = packet[13];
            let reference_crc =
                u32::from_le_bytes(packet[16..20].try_into().expect("fixed ACK field"));
            self.buffer.drain(..ACK_PACKET_BYTES);
            acks.push(status.map(|status| Ack {
                sequence,
                status,
                refresh_hz,
                reference_crc,
            }));
        }

        acks
    }

    pub fn clear(&mut self) {
        self.buffer.clear();
    }

    fn retain_possible_magic_prefix(&mut self) {
        let keep = (1..ACK_MAGIC.len())
            .rev()
            .find(|length| self.buffer.ends_with(&ACK_MAGIC[..*length]))
            .unwrap_or(0);
        if keep == 0 {
            self.buffer.clear();
        } else {
            self.buffer.drain(..self.buffer.len() - keep);
        }
    }
}

#[derive(Clone, Debug)]
struct QueuedFrame {
    revision: u64,
    bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
struct PendingFrame {
    revision: u64,
    frame: Vec<u8>,
    sequence: u32,
    kind: ImageKind,
    codec: ImageCodec,
    payload_len: usize,
    frame_crc: u32,
    packet: Vec<u8>,
    attempts: u8,
    last_sent: Option<Instant>,
}

#[derive(Clone, Debug)]
pub struct Transmission {
    pub bytes: Vec<u8>,
    pub sequence: u32,
    pub kind: ImageKind,
    pub codec: ImageCodec,
    pub payload_len: usize,
    pub attempt: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AckOutcome {
    Accepted { sequence: u32, revision: u64 },
    RetryScheduled { sequence: u32, reason: String },
    Unexpected { sequence: u32 },
    Rejected { sequence: u32, reason: String },
}

#[derive(Clone, Debug, Default)]
pub struct SenderPoll {
    pub transmission: Option<Transmission>,
    pub error: Option<String>,
}

pub struct ImageSender {
    reference: Option<Vec<u8>>,
    queued: Option<QueuedFrame>,
    pending: Option<PendingFrame>,
    next_sequence: u32,
    frames_since_keyframe: u32,
    keyframe_interval: u32,
    refresh_hz: u8,
    next_allowed_send: Instant,
    last_transmission_at: Option<Instant>,
    ack_timeout: Duration,
    max_attempts: u8,
}

impl Default for ImageSender {
    fn default() -> Self {
        Self {
            reference: None,
            queued: None,
            pending: None,
            next_sequence: 1,
            frames_since_keyframe: 0,
            keyframe_interval: 120,
            refresh_hz: DEFAULT_REFRESH_HZ,
            next_allowed_send: Instant::now() - Duration::from_secs(1),
            last_transmission_at: None,
            ack_timeout: Duration::from_secs(2),
            max_attempts: 3,
        }
    }
}

impl ImageSender {
    pub fn reset_session(&mut self) {
        self.reference = None;
        self.queued = None;
        self.pending = None;
        self.next_sequence = 1;
        self.frames_since_keyframe = 0;
        self.refresh_hz = DEFAULT_REFRESH_HZ;
        self.next_allowed_send = Instant::now() - Duration::from_secs(1);
        self.last_transmission_at = None;
    }

    pub fn queue_frame(&mut self, revision: u64, frame: &Frame) -> Result<(), ProtocolError> {
        if (frame.width, frame.height) != (FRAME_WIDTH, FRAME_HEIGHT) {
            return Err(ProtocolError::FrameDimensions(frame.width, frame.height));
        }
        let bytes = frame.packed_msb_first();
        if bytes.len() != FRAME_BYTES {
            return Err(ProtocolError::FrameLength(bytes.len()));
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.revision == revision)
            || self
                .queued
                .as_ref()
                .is_some_and(|queued| queued.revision == revision)
        {
            return Ok(());
        }
        self.queued = Some(QueuedFrame { revision, bytes });
        Ok(())
    }

    pub fn poll(&mut self, now: Instant) -> SenderPoll {
        if self.pending.is_none()
            && now >= self.next_allowed_send
            && let Some(queued) = self.queued.take()
        {
            let force_keyframe =
                self.reference.is_none() || self.frames_since_keyframe >= self.keyframe_interval;
            self.pending = Some(build_pending(
                queued,
                self.next_sequence,
                self.reference.as_deref(),
                force_keyframe,
            ));
        }

        let Some(pending) = self.pending.as_mut() else {
            return SenderPoll::default();
        };
        let timed_out = pending
            .last_sent
            .is_some_and(|sent| now.saturating_duration_since(sent) >= self.ack_timeout);
        if pending.last_sent.is_some() && !timed_out {
            return SenderPoll::default();
        }
        if pending.last_sent.is_none() && now < self.next_allowed_send {
            return SenderPoll::default();
        }
        if pending.attempts >= self.max_attempts {
            let pending = self.pending.take().expect("pending retry target exists");
            let sequence = pending.sequence;
            self.reference = None;
            if timed_out {
                self.next_sequence = sequence.wrapping_add(1);
                self.queued.get_or_insert(QueuedFrame {
                    revision: pending.revision,
                    bytes: pending.frame,
                });
            }
            return SenderPoll {
                transmission: None,
                error: Some(format!(
                    "ELI1 sequence {sequence}: ACK timeout after {} attempts",
                    self.max_attempts
                )),
            };
        }

        pending.attempts += 1;
        pending.last_sent = Some(now);
        self.next_allowed_send = now + Duration::from_secs_f64(1.0 / f64::from(self.refresh_hz));
        self.last_transmission_at = Some(now);
        SenderPoll {
            transmission: Some(Transmission {
                bytes: pending.packet.clone(),
                sequence: pending.sequence,
                kind: pending.kind,
                codec: pending.codec,
                payload_len: pending.payload_len,
                attempt: pending.attempts,
            }),
            error: None,
        }
    }

    pub fn handle_ack(&mut self, ack: &Ack) -> AckOutcome {
        if matches!(ack.refresh_hz, 60 | 90 | 120) {
            self.refresh_hz = ack.refresh_hz;
            if let Some(last_sent) = self.last_transmission_at {
                let paced = last_sent + Duration::from_secs_f64(1.0 / f64::from(self.refresh_hz));
                if paced > self.next_allowed_send {
                    self.next_allowed_send = paced;
                }
            }
        }
        let Some(pending) = self.pending.as_ref() else {
            return AckOutcome::Unexpected {
                sequence: ack.sequence,
            };
        };
        if pending.sequence != ack.sequence {
            return AckOutcome::Unexpected {
                sequence: ack.sequence,
            };
        }

        match ack.status {
            AckStatus::Ok if ack.reference_crc == pending.frame_crc => {
                let pending = self.pending.take().expect("pending ACK target exists");
                self.reference = Some(pending.frame);
                self.next_sequence = pending.sequence.wrapping_add(1);
                self.frames_since_keyframe = match pending.kind {
                    ImageKind::Keyframe => 0,
                    ImageKind::XorDelta => self.frames_since_keyframe.saturating_add(1),
                };
                AckOutcome::Accepted {
                    sequence: pending.sequence,
                    revision: pending.revision,
                }
            }
            AckStatus::Ok => {
                let pending = self.pending.take().expect("pending ACK target exists");
                let reason = format!(
                    "ACK reference CRC {:08x} does not match frame CRC {:08x}",
                    ack.reference_crc, pending.frame_crc
                );
                self.reference = None;
                self.pending = Some(build_pending(
                    QueuedFrame {
                        revision: pending.revision,
                        bytes: pending.frame,
                    },
                    pending.sequence,
                    None,
                    true,
                ));
                AckOutcome::RetryScheduled {
                    sequence: ack.sequence,
                    reason,
                }
            }
            AckStatus::NeedKeyframe | AckStatus::BadCrc | AckStatus::OutOfOrder => {
                let pending = self.pending.take().expect("pending ACK target exists");
                let reason = ack.status.label().to_owned();
                self.reference = None;
                self.pending = Some(build_pending(
                    QueuedFrame {
                        revision: pending.revision,
                        bytes: pending.frame,
                    },
                    pending.sequence,
                    None,
                    true,
                ));
                AckOutcome::RetryScheduled {
                    sequence: ack.sequence,
                    reason,
                }
            }
            AckStatus::Busy => {
                let pending = self.pending.as_mut().expect("pending ACK target exists");
                pending.last_sent = None;
                AckOutcome::RetryScheduled {
                    sequence: ack.sequence,
                    reason: ack.status.label().to_owned(),
                }
            }
            status => {
                self.pending = None;
                self.reference = None;
                AckOutcome::Rejected {
                    sequence: ack.sequence,
                    reason: status.label().to_owned(),
                }
            }
        }
    }

    pub fn refresh_hz(&self) -> u8 {
        self.refresh_hz
    }

    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }
}

fn build_pending(
    queued: QueuedFrame,
    sequence: u32,
    reference: Option<&[u8]>,
    force_keyframe: bool,
) -> PendingFrame {
    let frame_crc = crc32fast::hash(&queued.bytes);
    let (key_codec, key_payload) = best_codec(&queued.bytes);
    let (kind, codec, payload) = if !force_keyframe {
        if let Some(reference) = reference {
            let delta = queued
                .bytes
                .iter()
                .zip(reference)
                .map(|(current, previous)| current ^ previous)
                .collect::<Vec<_>>();
            let (delta_codec, delta_payload) = best_codec(&delta);
            if delta_payload.len() < key_payload.len() {
                (ImageKind::XorDelta, delta_codec, delta_payload)
            } else {
                (ImageKind::Keyframe, key_codec, key_payload)
            }
        } else {
            (ImageKind::Keyframe, key_codec, key_payload)
        }
    } else {
        (ImageKind::Keyframe, key_codec, key_payload)
    };
    let payload_len = payload.len();
    let packet = encode_packet(kind, codec, sequence, frame_crc, &payload);
    PendingFrame {
        revision: queued.revision,
        frame: queued.bytes,
        sequence,
        kind,
        codec,
        payload_len,
        frame_crc,
        packet,
        attempts: 0,
        last_sent: None,
    }
}

fn encode_packet(
    kind: ImageKind,
    codec: ImageCodec,
    sequence: u32,
    frame_crc: u32,
    payload: &[u8],
) -> Vec<u8> {
    let payload_len = u32::try_from(payload.len()).expect("ELI1 payload fits in u32");
    let mut packet = Vec::with_capacity(IMAGE_MAGIC.len() + IMAGE_HEADER_BYTES + payload.len());
    packet.extend_from_slice(&IMAGE_MAGIC);
    packet.push(kind as u8);
    packet.push(codec as u8);
    packet.extend_from_slice(&FLAG_ROW_MAJOR.to_le_bytes());
    packet.extend_from_slice(&sequence.to_le_bytes());
    packet.extend_from_slice(&payload_len.to_le_bytes());
    packet.extend_from_slice(&frame_crc.to_le_bytes());
    packet.extend_from_slice(payload);
    packet
}

fn best_codec(data: &[u8]) -> (ImageCodec, Vec<u8>) {
    let packed = packbits_encode(data);
    if packed.len() < data.len() {
        (ImageCodec::PackBits, packed)
    } else {
        (ImageCodec::Raw, data.to_vec())
    }
}

pub fn packbits_encode(data: &[u8]) -> Vec<u8> {
    let mut output = Vec::new();
    let mut position = 0;
    while position < data.len() {
        let run = run_length(data, position);
        if run >= 3 {
            output.push((257 - run) as u8);
            output.push(data[position]);
            position += run;
            continue;
        }

        let literal_start = position;
        position += run;
        while position < data.len() && position - literal_start < 128 {
            let run = run_length(data, position);
            if run >= 3 {
                break;
            }
            position += run.min(128 - (position - literal_start));
        }
        let literal = &data[literal_start..position];
        output.push((literal.len() - 1) as u8);
        output.extend_from_slice(literal);
    }
    output
}

fn run_length(data: &[u8], position: usize) -> usize {
    let mut run = 1;
    while position + run < data.len() && run < 128 && data[position + run] == data[position] {
        run += 1;
    }
    run
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProtocolError {
    UnknownAckStatus(u8),
    FrameDimensions(usize, usize),
    FrameLength(usize),
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownAckStatus(status) => write!(formatter, "unknown ELA1 ACK status {status}"),
            Self::FrameDimensions(width, height) => write!(
                formatter,
                "ELI1 requires a {FRAME_WIDTH}x{FRAME_HEIGHT} frame, got {width}x{height}"
            ),
            Self::FrameLength(length) => {
                write!(
                    formatter,
                    "ELI1 frame is {length} bytes, expected {FRAME_BYTES}"
                )
            }
        }
    }
}

impl Error for ProtocolError {}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        ACK_MAGIC, Ack, AckDecoder, AckOutcome, AckStatus, FRAME_BYTES, IMAGE_MAGIC, ImageCodec,
        ImageKind, ImageSender, packbits_encode,
    };
    use crate::domain::frame::Frame;

    #[test]
    fn zero_frame_matches_the_pico_eli1_layout() {
        let now = Instant::now();
        let mut sender = ImageSender::default();
        sender.queue_frame(1, &Frame::blank(640, 400)).unwrap();
        let transmission = sender.poll(now).transmission.unwrap();

        assert_eq!(&transmission.bytes[..8], &IMAGE_MAGIC);
        assert_eq!(transmission.kind, ImageKind::Keyframe);
        assert_eq!(transmission.codec, ImageCodec::PackBits);
        assert_eq!(transmission.payload_len, 500);
        assert_eq!(&transmission.bytes[8..12], &[1, 1, 1, 0]);
        assert_eq!(
            u32::from_le_bytes(transmission.bytes[12..16].try_into().unwrap()),
            1
        );
        assert_eq!(
            u32::from_le_bytes(transmission.bytes[16..20].try_into().unwrap()),
            500
        );
        assert_eq!(
            u32::from_le_bytes(transmission.bytes[20..24].try_into().unwrap()),
            0x5bd1_2871
        );
    }

    #[test]
    fn packbits_uses_pico_compatible_runs() {
        assert_eq!(packbits_encode(&[0; 128]), vec![129, 0]);
        assert_eq!(packbits_encode(b"abc"), vec![2, b'a', b'b', b'c']);
    }

    #[test]
    fn packbits_matches_pico_size_bound_and_round_trips() {
        let patterns = [
            vec![0; FRAME_BYTES],
            (0..FRAME_BYTES)
                .map(|index| ((index / 2) & 0xff) as u8)
                .collect(),
            (0..FRAME_BYTES).map(|index| (index & 0xff) as u8).collect(),
        ];
        for pattern in patterns {
            let encoded = packbits_encode(&pattern);
            assert!(encoded.len() <= 32_250);
            assert_eq!(packbits_decode(&encoded), pattern);
        }
    }

    #[test]
    fn ack_decoder_handles_noise_and_chunks() {
        let mut packet = ACK_MAGIC.to_vec();
        packet.extend_from_slice(&7_u32.to_le_bytes());
        packet.extend_from_slice(&[0, 90, 0, 0]);
        packet.extend_from_slice(&0x1234_5678_u32.to_le_bytes());
        let mut decoder = AckDecoder::default();
        assert!(decoder.push(&[1, 2, 0, b'E']).is_empty());
        assert!(decoder.push(&packet[..11]).is_empty());
        let ack = decoder.push(&packet[11..]).pop().unwrap().unwrap();
        assert_eq!(ack.sequence, 7);
        assert_eq!(ack.status, AckStatus::Ok);
        assert_eq!(ack.refresh_hz, 90);
        assert_eq!(ack.reference_crc, 0x1234_5678);
    }

    #[test]
    fn accepted_ack_advances_to_xor_delta() {
        let now = Instant::now();
        let packed = (0..FRAME_BYTES)
            .map(|index| (index % 251) as u8)
            .collect::<Vec<_>>();
        let frame = frame_from_packed(&packed);
        let crc = crc32fast::hash(&packed);
        let mut sender = ImageSender::default();
        sender.queue_frame(1, &frame).unwrap();
        let first = sender.poll(now).transmission.unwrap();
        assert_eq!(
            sender.handle_ack(&Ack {
                sequence: first.sequence,
                status: AckStatus::Ok,
                refresh_hz: 60,
                reference_crc: crc,
            }),
            AckOutcome::Accepted {
                sequence: 1,
                revision: 1
            }
        );

        sender.queue_frame(2, &frame).unwrap();
        let second = sender
            .poll(now + Duration::from_millis(20))
            .transmission
            .unwrap();
        assert_eq!(second.sequence, 2);
        assert_eq!(second.kind, ImageKind::XorDelta);
        assert_eq!(second.codec, ImageCodec::PackBits);
        assert_eq!(second.payload_len, 500);
    }

    #[test]
    fn ack_timeout_recovers_a_static_frame_without_another_queue_call() {
        check_ack_timeout_recovery(false);
    }

    #[test]
    fn ack_timeout_recovers_the_latest_queued_frame() {
        check_ack_timeout_recovery(true);
    }

    fn check_ack_timeout_recovery(queue_newer_frame: bool) {
        let mut sender = ImageSender::default();
        let mut now = Instant::now();
        let packed: Vec<_> = (0..FRAME_BYTES).map(|i| (i % 251) as u8).collect();
        let mut frame = frame_from_packed(&packed);
        sender.queue_frame(1, &frame).unwrap();
        let first = sender.poll(now).transmission.unwrap();
        sender.handle_ack(&Ack {
            sequence: first.sequence,
            status: AckStatus::Ok,
            refresh_hz: 120,
            reference_crc: crc32fast::hash(&packed),
        });

        frame.set_pixel(0, 0, true);
        sender.queue_frame(2, &frame).unwrap();
        now += Duration::from_millis(10);
        let delta = sender.poll(now).transmission.unwrap();
        assert_eq!(delta.kind, ImageKind::XorDelta);
        let expected_revision = if queue_newer_frame {
            frame.set_pixel(1, 0, true);
            sender.queue_frame(3, &frame).unwrap();
            3
        } else {
            2
        };

        for attempt in 2..=3 {
            now += sender.ack_timeout;
            let retry = sender.poll(now).transmission.unwrap();
            assert_eq!(retry.bytes, delta.bytes);
            assert_eq!(retry.attempt, attempt);
        }
        now += sender.ack_timeout;
        let exhausted = sender.poll(now);
        assert!(exhausted.error.unwrap().contains("ACK timeout"));
        assert!(exhausted.transmission.is_none());

        let recovery = sender.poll(now).transmission.expect("recovery keyframe");
        assert_eq!(recovery.kind, ImageKind::Keyframe);
        assert_eq!(recovery.attempt, 1);
        assert_ne!(recovery.sequence, delta.sequence);
        let ack = Ack {
            sequence: recovery.sequence,
            status: AckStatus::Ok,
            refresh_hz: 120,
            reference_crc: crc32fast::hash(&frame.packed_msb_first()),
        };
        assert_eq!(
            sender.handle_ack(&Ack {
                sequence: delta.sequence,
                ..ack
            }),
            AckOutcome::Unexpected {
                sequence: delta.sequence
            }
        );
        assert_eq!(
            sender.handle_ack(&ack),
            AckOutcome::Accepted {
                sequence: recovery.sequence,
                revision: expected_revision
            }
        );
        assert!(sender.poll(now + sender.ack_timeout).transmission.is_none());
    }

    #[test]
    fn need_keyframe_reuses_the_sequence() {
        let now = Instant::now();
        let frame = Frame::blank(640, 400);
        let mut sender = ImageSender::default();
        sender.queue_frame(1, &frame).unwrap();
        let first = sender.poll(now).transmission.unwrap();
        let _ = sender.handle_ack(&Ack {
            sequence: first.sequence,
            status: AckStatus::NeedKeyframe,
            refresh_hz: 120,
            reference_crc: 0,
        });
        let retry = sender
            .poll(now + Duration::from_millis(10))
            .transmission
            .unwrap();
        assert_eq!(retry.sequence, first.sequence);
        assert_eq!(retry.kind, ImageKind::Keyframe);
    }

    fn frame_from_packed(bytes: &[u8]) -> Frame {
        let pixels = bytes
            .iter()
            .flat_map(|byte| (0..8).rev().map(move |bit| (byte >> bit) & 1))
            .collect();
        Frame::new(640, 400, pixels).unwrap()
    }

    fn packbits_decode(data: &[u8]) -> Vec<u8> {
        let mut output = Vec::new();
        let mut position = 0;
        while position < data.len() {
            let control = data[position];
            position += 1;
            match control {
                0..=127 => {
                    let count = control as usize + 1;
                    output.extend_from_slice(&data[position..position + count]);
                    position += count;
                }
                128 => {}
                129..=255 => {
                    let count = 257 - control as usize;
                    output.extend(std::iter::repeat_n(data[position], count));
                    position += 1;
                }
            }
        }
        output
    }
}
