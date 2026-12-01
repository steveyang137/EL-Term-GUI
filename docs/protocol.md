# Pico image transports

## HS_R3 bulk OUT (ELH3)

The Linux host selects the FT232H by VID:PID `0403:6014`, exact EEPROM
product `EL-Term HS R3` and unique, nonempty serial. Discovery reads sysfs.
Connect rechecks the opened USB device and its active configuration before
claiming interface 0, alternate 0, high-speed bulk OUT `0x02` (512-byte
USB packets). The selected board boots in EEPROM FT245 asynchronous FIFO
mode. The host uses the bulk endpoint directly, without a mode-setting command.

| Offset | Bytes | Contents |
|---:|---:|---|
| 0 | 4 | ASCII `ELH3` |
| 4 | 4 | Sequence, u32 LE |
| 8 | 4 | 32000, u32 LE |
| 12 | 4 | IEEE/zlib CRC32 of the payload, u32 LE |
| 16 | 32000 | Raw panel scan bytes |

For scan row `y = 0..199` and aligned column `x = 0,4,…,636`, byte
`payload[y*160+x/4]` contains the four pixels starting at `(x,y)` in
bits 3..0 and those at `(x,y+200)` in bits 7..4. Each transfer can carry a
whole 32,016-byte packet. Short writes and timeouts resume at the exact
unsent offset. FIFO backpressure can pause a write indefinitely. Disconnect
cancels the session, and a new GUI connection starts with a complete frame
at sequence 1. The host sends each changed GUI revision at most once per
connection, coalescing pending revisions during USB stalls. Upload completion
measures bytes accepted by USB. There is no return channel.

The HS_R3 receiver uses FT232H D0..7 on GP14..21, RXF# on GP22 and RD#
from GP26. WR# is pulled inactive. The R2 scan pins GP2..13 and power
scheme are retained. The receiver is responsible for stalling RD# when
buffers are full, validating length and CRC, recovering framing after an
interrupted stream, and presenting consecutive complete frames on scan
boundaries.

## CDC (ELI1 / ELA1)

EL-Term PC implements the protocol defined by the Pico firmware's
`docs/protocol.md`. All multi-byte integers are unsigned little-endian values.

### Image packet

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

### ACK packet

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
