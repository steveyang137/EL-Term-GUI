# Pico ELI1 image transport

EL-Term PC implements the protocol defined by the Pico firmware's
`docs/protocol.md`. All multi-byte integers are unsigned little-endian values.

## Image packet

| Field | Size | Value |
|---|---:|---|
| Magic | 8 | `00 45 4c 49 31 0d 0a 1a` (`\0ELI1\r\n\x1a`) |
| Kind | 1 | `1` keyframe, `2` XOR delta |
| Codec | 1 | `0` RAW, `1` PackBits |
| Flags | 2 | `0x0001`: row-major layout |
| Sequence | 4 | Frame sequence |
| Payload length | 4 | Compressed payload size |
| Frame CRC32 | 4 | CRC32 of the reconstructed 32,000-byte frame |
| Payload | variable | RAW or PackBits bytes |

The logical image is `uint8_t frame[400][80]`: rows are top-to-bottom, pixels
are left-to-right, and the leftmost pixel in a byte is bit 7.

Keyframes reconstruct directly. XOR deltas reconstruct using:

```text
new_frame[i] = acknowledged_reference[i] XOR delta[i]
```

PackBits uses the standard rules:

- `0..127`: copy the following `control + 1` literal bytes;
- `128`: NOP;
- `129..255`: repeat the following byte `257 - control` times.

Both RAW and decoded PackBits must produce exactly 32,000 bytes. The sender
chooses the smallest keyframe/XOR and RAW/PackBits representation, with a forced
keyframe at least every 120 accepted frames.

## ACK packet

Pico replies with a fixed 20-byte packet:

| Field | Size | Value |
|---|---:|---|
| Magic | 8 | `00 45 4c 41 31 0d 0a 1a` (`\0ELA1\r\n\x1a`) |
| Sequence | 4 | Acknowledged sequence |
| Status | 1 | Status code |
| Refresh Hz | 1 | Requested 60, 90 or 120 Hz mode |
| Reserved | 2 | Zero |
| Reference CRC32 | 4 | CRC of Pico's accepted image reference |

| Status | Meaning |
|---:|---|
| 0 | OK |
| 1 | Bad header |
| 2 | Bad compressed length or PackBits |
| 3 | Unsupported codec |
| 4 | Frame CRC mismatch |
| 5 | Keyframe required |
| 6 | Out-of-order/conflicting sequence |
| 7 | Device busy |
| 8 | Display submission failed |

Only one image is in flight. The PC advances its XOR reference only after an
OK ACK with the expected reference CRC. ACK timeout retransmits the identical
packet and sequence up to three attempts. Status 4, 5 or 6 schedules a keyframe
with the same sequence. The sender never exceeds the refresh rate returned in
the latest valid ACK.
