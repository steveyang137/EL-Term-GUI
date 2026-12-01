//! HS_R3 self-contained raw scan frames.
use super::{FRAME_BYTES, FRAME_HEIGHT, FRAME_WIDTH};
use crate::domain::frame::Frame;

pub const HEADER: usize = 16;
pub const PACKET: usize = HEADER + FRAME_BYTES;
pub const MAX_FPS: u8 = 120;
const MAGIC: &[u8; 4] = b"ELH3";

pub fn encode(frame: &Frame, sequence: u32) -> Result<Vec<u8>, String> {
    if (frame.width, frame.height, frame.pixels.len())
        != (FRAME_WIDTH, FRAME_HEIGHT, FRAME_WIDTH * FRAME_HEIGHT)
    {
        return Err("ELH3 requires a 640×400 binary frame".into());
    }
    let mut packet = vec![0; PACKET];
    let (header, payload) = packet.split_at_mut(HEADER);
    let (upper, lower) = frame.pixels.split_at(FRAME_WIDTH * FRAME_HEIGHT / 2);
    for ((byte, u), l) in payload
        .iter_mut()
        .zip(upper.chunks_exact(4))
        .zip(lower.chunks_exact(4))
    {
        *byte = u[0] << 3
            | u[1] << 2
            | u[2] << 1
            | u[3]
            | l[0] << 7
            | l[1] << 6
            | l[2] << 5
            | l[3] << 4;
    }
    header[..4].copy_from_slice(MAGIC);
    header[4..8].copy_from_slice(&sequence.to_le_bytes());
    header[8..12].copy_from_slice(&(FRAME_BYTES as u32).to_le_bytes());
    header[12..].copy_from_slice(&crc32fast::hash(payload).to_le_bytes());
    Ok(packet)
}

pub fn validate(packet: &[u8]) -> Result<u32, String> {
    if packet.len() != PACKET
        || &packet[..4] != MAGIC
        || packet[8..12] != (FRAME_BYTES as u32).to_le_bytes()
    {
        return Err("invalid ELH3 magic or frame length".into());
    }
    let seq = u32::from_le_bytes(packet[4..8].try_into().unwrap());
    if packet[12..16] != crc32fast::hash(&packet[HEADER..]).to_le_bytes() {
        return Err(format!("ELH3 sequence {seq}: payload CRC mismatch"));
    }
    Ok(seq)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_byte_lanes_header_and_crc() {
        let mut frame = Frame::blank(640, 400);
        for bit in 0..8 {
            let x = 4 * bit + (bit % 4);
            frame.set_pixel(x, 199 + 200 * usize::from(bit >= 4), true);
        }
        frame.set_pixel(639, 399, true);
        let mut wire = encode(&frame, 0x12345678).unwrap();
        assert_eq!(&wire[..12], b"ELH3\x78\x56\x34\x12\x00\x7d\x00\x00");
        assert_eq!(
            &wire[HEADER + 199 * 160..][..8],
            &[8, 4, 2, 1, 128, 64, 32, 16]
        );
        assert_eq!(wire.last(), Some(&0x10));
        assert_eq!(validate(&wire).unwrap(), 0x12345678);
        wire[HEADER] ^= 1;
        assert!(validate(&wire).is_err());
        assert!(validate(&wire[..15]).is_err());
    }
}
