"""Check hs-test's complete wire stream with an independent Python reference."""

import argparse
import hashlib
import struct
import sys
import zlib


def verify(stream, frames, seed):
    state = seed
    digest = hashlib.sha256()
    mask = 0xFFFFFFFF
    for seq in range(1, frames + 1):
        packet = stream.read(32016)
        if len(packet) != 32016:
            raise ValueError(f"sequence {seq}: short input ({len(packet)} bytes)")
        magic, number, length, crc = struct.unpack_from("<4sIII", packet)
        payload = packet[16:]
        if (magic, number, length, crc) != (b"ELH3", seq, 32000, zlib.crc32(payload)):
            raise ValueError(f"sequence {seq}: bad header or payload CRC")

        # Build a conventional MSB-first 640x400 bitmap, independently of the
        # Rust packer. Each bitmap byte produces two scan-byte nibbles.
        words = []
        for index in range(8000):
            state ^= (state << 13) & mask
            state ^= state >> 17
            state ^= (state << 5) & mask
            words.append(seq if index == 0 else state)
        bitmap = struct.pack(">8000I", *words)
        for i, (top, bottom) in enumerate(zip(bitmap[:16000], bitmap[16000:])):
            if (payload[2*i] != ((bottom & 0xF0) | (top >> 4))
                    or payload[2*i+1] != (((bottom & 15) << 4) | (top & 15))):
                raise ValueError(f"sequence {seq}: panel bytes differ at offset {2*i}")
        digest.update(packet)
    if stream.read(1):
        raise ValueError("extra data after requested frame count")
    print(f"verified frames={frames} wire_bytes={frames*32016} sha256={digest.hexdigest()}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", help="ELH3 file or - for stdin")
    parser.add_argument("--frames", type=int, default=7200)
    parser.add_argument("--seed", type=int, default=1)
    args = parser.parse_args()
    if not (0 < args.frames <= 0xFFFFFFFF and 0 < args.seed <= 0xFFFFFFFF):
        parser.error("frames and seed must be positive u32 values")
    try:
        if args.capture == "-":
            verify(sys.stdin.buffer, args.frames, args.seed)
        else:
            with open(args.capture, "rb") as stream:
                verify(stream, args.frames, args.seed)
    except (ValueError, OSError) as exc:
        sys.exit(str(exc))
