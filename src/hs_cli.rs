use std::{
    error::Error,
    fs::File,
    io::{self, BufRead, Write},
    thread,
    time::{Duration, Instant},
};

use crate::{
    domain::frame::Frame,
    protocol::{FRAME_HEIGHT, FRAME_WIDTH, hs},
};

const USAGE: &str = "\
elterm-pc                                      Launch GUI
elterm-pc hs-list                              List provisioned boards (Linux)
elterm-pc hs-test [--frames N] [--fps HZ] [--seed U32] [--output PATH|-]
elterm-pc hs-send --serial SERIAL [--fps HZ | --unpaced] [--dump PATH] < frames.elh3

hs-test defaults to 7200 frames, 120 Hz, seed 1 and a discard sink.
Use --output - for binary stdout. Files must be new. Rates are 1..120 Hz.
hs-send --unpaced drains stdin at USB/FIFO speed, one complete write at a time.
hs-send checks complete packets from stdin and dumps completed USB writes.
Counts and measured wire rates go to stderr.";

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub fn run(command: &str, args: Vec<String>) -> Result<()> {
    if command == "--help" || command == "-h" || args == ["--help"] {
        println!("{USAGE}");
        return Ok(());
    }
    let mut fps = None;
    let mut unpaced = false;
    let mut frames = 7200_u32;
    let mut seed = 1_u32;
    let mut output = None;
    let mut dump = None;
    let mut serial = None;
    let mut options = args.into_iter();
    while let Some(key) = options.next() {
        if command == "hs-send" && key == "--unpaced" {
            unpaced = true;
            continue;
        }
        let value = options
            .next()
            .ok_or_else(|| format!("missing value for {key}"))?;
        match (command, key.as_str()) {
            ("hs-test" | "hs-send", "--fps") => fps = Some(value.parse()?),
            ("hs-test", "--frames") => frames = value.parse()?,
            ("hs-test", "--seed") => seed = value.parse()?,
            ("hs-test", "--output") => output = Some(value),
            ("hs-send", "--serial") => serial = Some(value),
            ("hs-send", "--dump") => dump = Some(value),
            _ => return Err(format!("unknown option {key} for {command}\n{USAGE}").into()),
        }
    }
    if unpaced && fps.is_some() {
        return Err("choose either --unpaced or --fps for hs-send".into());
    }
    let fps = fps.unwrap_or(hs::MAX_FPS);
    if !(1..=hs::MAX_FPS).contains(&fps) || frames == 0 || seed == 0 {
        return Err("fps must be 1..120, frames and seed must be positive u32 values".into());
    }
    match command {
        "hs-test" => {
            let mut sink: Box<dyn Write> = match output.as_deref() {
                Some("-") => Box::new(io::stdout().lock()),
                Some(path) => Box::new(File::create_new(path)?),
                None => Box::new(io::sink()),
            };
            let mut frame = Frame::blank(FRAME_WIDTH, FRAME_HEIGHT);
            let mut meter = StreamClock::new(Some(fps));
            for sequence in 1..=frames {
                fill_noise(&mut frame, &mut seed, sequence);
                let packet = hs::encode(&frame, sequence)?;
                meter.pace();
                sink.write_all(&packet)?;
                meter.completed(sequence);
            }
            sink.flush()?;
            meter.report();
        }
        #[cfg(target_os = "linux")]
        "hs-list" => {
            for device in crate::transport::hs::devices()? {
                println!("{}\t{}", device.address, device.description);
            }
        }
        #[cfg(target_os = "linux")]
        "hs-send" => {
            let serial = serial
                .filter(|s| !s.trim().is_empty())
                .ok_or("hs-send requires --serial SERIAL")?;
            let mut usb = crate::transport::hs::Usb::open(&serial)?;
            let dump = dump.map(File::create_new).transpose()?;
            let cancelled = std::sync::atomic::AtomicBool::new(false);
            replay(
                &mut io::stdin().lock(),
                dump,
                (!unpaced).then_some(fps),
                |packet| {
                    if !usb.write_packet(packet, &cancelled)? {
                        return Err("USB write cancelled".into());
                    }
                    Ok(())
                },
            )?
            .report();
        }
        #[cfg(not(target_os = "linux"))]
        "hs-list" | "hs-send" => return Err("the HS_R3 USB backend requires Linux".into()),
        _ => return Err(format!("unknown command {command}\n{USAGE}").into()),
    }
    Ok(())
}

fn read_packet(input: &mut impl BufRead, packet: &mut [u8]) -> io::Result<bool> {
    if input.fill_buf()?.is_empty() {
        return Ok(false);
    }
    input.read_exact(packet)?;
    Ok(true)
}

fn replay(
    input: &mut impl BufRead,
    mut dump: Option<impl Write>,
    fps: Option<u8>,
    mut write_packet: impl FnMut(&mut [u8]) -> Result<()>,
) -> Result<StreamClock> {
    let mut meter = StreamClock::new(fps);
    let mut packet = vec![0; hs::PACKET];
    let mut expected = None;
    while read_packet(input, &mut packet)? {
        let sequence = hs::validate(&packet)?;
        if let Some(next) = expected
            && sequence != next
        {
            return Err(format!("expected sequence {next}, got {sequence}").into());
        }
        meter.pace();
        write_packet(&mut packet)?;
        if let Some(file) = &mut dump {
            file.write_all(&packet)?;
        }
        expected = Some(sequence.wrapping_add(1));
        meter.completed(sequence);
    }
    if let Some(file) = &mut dump {
        file.flush()?;
    }
    Ok(meter)
}

// Continuous xorshift32. Consume the first word of each frame as usual,
// then replace its pixels with the sequence, MSB first.
fn fill_noise(frame: &mut Frame, state: &mut u32, sequence: u32) {
    for (index, chunk) in frame.pixels.chunks_exact_mut(32).enumerate() {
        *state ^= *state << 13;
        *state ^= *state >> 17;
        *state ^= *state << 5;
        let word = if index == 0 { sequence } else { *state };
        for (bit, pixel) in chunk.iter_mut().enumerate() {
            *pixel = ((word >> (31 - bit)) & 1) as u8;
        }
    }
}

struct StreamClock {
    period: Option<Duration>,
    start: Instant,
    next: Instant,
    last_report: Instant,
    frames: u64,
    last_sequence: u32,
}

impl StreamClock {
    fn new(fps: Option<u8>) -> Self {
        let start = Instant::now();
        Self {
            period: fps.map(|hz| Duration::from_secs_f64(1.0 / f64::from(hz))),
            start,
            next: start,
            last_report: start,
            frames: 0,
            last_sequence: 0,
        }
    }

    fn pace(&mut self) {
        let Some(period) = self.period else { return };
        thread::sleep(self.next.saturating_duration_since(Instant::now()));
        // Preserve cadence over normal scheduler jitter. After a whole missed
        // period, rebase the schedule so a stalled sink never builds up credits.
        let now = Instant::now();
        if now >= self.next + period {
            self.next = now;
        }
        self.next += period;
    }

    fn completed(&mut self, sequence: u32) {
        self.frames += 1;
        self.last_sequence = sequence;
        if self.last_report.elapsed() >= Duration::from_secs(5) {
            self.report();
            self.last_report = Instant::now();
        }
    }

    fn report(&self) {
        let elapsed = self.start.elapsed().as_secs_f64();
        let bytes = self.frames * hs::PACKET as u64;
        eprintln!(
            "frames={} last_seq={} wire_bytes={bytes} elapsed_s={elapsed:.3} fps={:.2} wire_MB/s={:.3}",
            self.frames,
            self.last_sequence,
            self.frames as f64 / elapsed,
            bytes as f64 / elapsed / 1e6
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eof_after_part_of_a_packet_is_an_error() {
        assert!(!read_packet(&mut &b""[..], &mut [0; 16]).unwrap());
        assert!(read_packet(&mut &b"ELH3"[..], &mut [0; 16]).is_err());
    }

    #[test]
    fn unpaced_replay_drains_the_last_frame_and_dumps_only_completed_writes() {
        let mut frame = Frame::blank(FRAME_WIDTH, FRAME_HEIGHT);
        let mut state = 1;
        let mut input = Vec::new();
        for seq in [u32::MAX, 0, 1] {
            fill_noise(&mut frame, &mut state, seq);
            input.extend(hs::encode(&frame, seq).unwrap());
        }
        let mut dump = Vec::new();
        let mut sink = Vec::new();
        let meter = replay(&mut &input[..], Some(&mut dump), None, |packet| {
            sink.extend_from_slice(packet);
            Ok(())
        })
        .unwrap();
        assert_eq!(meter.period, None);
        assert_eq!((meter.frames, meter.last_sequence), (3, 1));
        assert_eq!(dump, input);
        assert_eq!(sink, input);

        dump.clear();
        let result = replay(&mut &input[..], Some(&mut dump), None, |packet| {
            if hs::validate(packet)? == 1 {
                return Err("disconnected".into());
            }
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(dump, input[..2 * hs::PACKET]);
    }
}
