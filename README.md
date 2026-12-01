# EL-Term PC

EL-Term PC is the Rust desktop controller for an EL display terminal. It owns
the PC-side UI, frame selection, preview, protocol and transport. Optional chart
parsing and drawing are delegated to the independent `phira-renderer` Rust crate;
Pico PIO/DMA code remains outside this project.

## Run

On Linux, use a Rust toolchain with Cargo (tested with Rust 1.96), a C
compiler, pkg-config and the development files for libusb-1.0, D-Bus,
GStreamer and its base plugins. Run the desktop application from a graphical
Wayland or X11 session. Building and testing the host does not require a panel.

```bash
git clone https://github.com/steveyang137/EL-Term-GUI.git
cd EL-Term-GUI
cargo run --locked
```

Enable the optional Phira integration with a Cargo feature:

```bash
cargo run --locked --features phira
```

Cargo obtains the renderer from its pinned public Git revision. The commands
above work with a standalone GUI checkout. [Phira-Render](https://github.com/steveyang137/Phira-Render)

To develop both projects together, use the relative path override in a
development checkout. From the GUI root, run:

```bash
git clone https://github.com/steveyang137/Phira-Render.git ../Phira-Render
cargo --config .cargo/config.local.example.toml run --features phira
```

The override makes Cargo record a local package in that checkout's lockfile.
Keep the published `Cargo.lock` on the pinned Git source. Machine-specific
Cargo configuration stays local.

Linux uses the WGPU/Vulkan backend by default. To force the retained OpenGL
backend for driver troubleshooting:

```bash
ELTERM_RENDERER=glow cargo run
```

## Data flow

```text
Test Pattern ─┐
Terminal ─────┤
Phira ────────┼─> Frame ─> Preview
Music ────────┤      └───> ELI1 / USB CDC or ELH3 / FT232H bulk OUT ─> Pico
Screen Share ─┤
System ───────┤
Video ────────┤
Games ────────┘
```

`AppState::final_frame` is authoritative. The preview and transmission pipeline
consume the same frame; renderers do not know about Pico or serial bytes.
The current hardware target is a landscape 640×400 monochrome display.

## Modules

- `domain/frame.rs`: validated row-major binary framebuffer.
- `sources/`: transport-independent frame sources and device-test patterns.
- `fonts.rs`: cross-platform CJK and Unicode-symbol fallback font discovery.
- `terminal/`: PTY session, VT100/ANSI state, persistent keyboard capture and binary text rendering with double-width CJK glyphs. The terminal uses the original fixed 8×16 cell size, giving an 80×25 PTY on the 640×400 framebuffer.
- `phira/`: playback clock and feature-gated adapter for the independent
  `phira-renderer` crate.
- `music/`: MPRIS now-playing metadata, default-output PCM capture, FFT spectrum and CJK-aware binary rendering.
- `screen_capture/`: Wayland xdg-desktop-portal/PipeWire capture, stale-frame dropping, aspect-ratio scaling and live conversion to the common binary frame.
- `video/`: asynchronous FFmpeg decoding, aspect-ratio fitting and binary dithering.
- `games/`: interactive Snake, Pac-Man and Conway's Game of Life state machines and framebuffer rendering.
- `system_dashboard/`: background CPU, memory, disk, sensor and network telemetry with a 640×400 control-center renderer.
- `protocol/`: ELI1/ELA1 with ACK-gated deltas and ELH3 raw panel packing.
- `transport/`: threaded serial and Linux HS_R3 bulk OUT backends.
- `debug/`: bounded structured logs, filters and transfer/device metrics.
- `app/`: GUI-independent orchestration and the authoritative final-frame pipeline.
- `ui/`: egui-only presentation and input handling.

The wire format is documented in [`docs/protocol.md`](docs/protocol.md).

## HS_R3 on Linux

Building the normal GUI on Linux requires the libusb-1.0 development headers,
library and pkg-config metadata (`pkg-config --modversion libusb-1.0`).
On the Device page select **HS_R3 · FT232H bulk OUT**, choose the EEPROM
serial, then connect. The session requires read/write access to the selected
USB device. CDC is the default profile.

The headless frame source runs without a board. The following commands build
the same binary used by the GUI, generate one minute of test data and check
every header, CRC and panel pixel with a separate Python reference.

```sh
cargo build --release --locked
bin=target/release/elterm-pc
"$bin" hs-test --fps 120 --frames 7200 --seed 1 --output frames.elh3
python3 tools/verify_hs_test.py --frames 7200 --seed 1 frames.elh3
```

Omit `--output` to discard the packed bytes, or use `--output -` for a
binary stdout stream. Each frame consumes 8,000 successive xorshift32 words
(shifts left 13, right 17, left 5, truncated to 32 bits after each shift).
The nonzero decimal seed initializes the stream once. Each word fills 32
row-major pixels MSB first. The first word's pixels are overwritten with
the frame sequence, starting at 1. This makes each logical frame unique.

Replay the capture through the hardware sink with the serial printed by
`hs-list`. The sink checks framing, length, sequence continuity and CRC
before each USB write. Use the pre-generated file with `--unpaced` to measure
the hardware sink or fill the panel's receive queue. One packet is in flight
at a time, with the FT245 FIFO applying backpressure. For host-paced replay,
use `--fps 120` instead. The sink can also consume a binary stdin pipe.

```sh
"$bin" hs-list
"$bin" hs-send --serial "$SERIAL" --unpaced --dump sent.elh3 < frames.elh3
cmp frames.elh3 sent.elh3
```

Output and dump paths must be new. The optional dump contains complete packets
accepted by USB. Both commands print frame counts, last sequence, elapsed time,
FPS and decimal wire MB/s to stderr. At 120 Hz the offered load is 3,841,920
bytes/s. Panel presentation counts require receiver-side measurement.

For local movie files, see [Video playback](#video-playback).

## EL preview shader

The optional yellow EL simulation uses a multi-pass WGPU/Vulkan pipeline by default.
The 640×400 binary `R8` input is reconstructed with nearest-neighbour sampling
into a physical-preview-resolution emission surface. A full-resolution near
Gaussian spread, bandwidth-efficient half-resolution far spread, phosphor color
and grain are then evaluated on the GPU. There is no rise/fall history or
afterimage. Spatial passes are cached between source changes so high-refresh
repaint frames only run one direct composite pass. The previous 640×400 CPU box
blur is kept as a manually selectable fallback. See
[`docs/el-glow.md`](docs/el-glow.md) for the model and references.

The original GLSL/Glow renderer remains available through `ELTERM_RENDERER=glow`.
Both GPU implementations consume the same binary `Frame` and preserve the same
physical-resolution emission/blur pipeline.

## Video playback

The GUI **Video** page uses `ffmpeg` and `ffprobe` from `PATH`. It letterboxes
video to 640×400, converts it with a fixed threshold or 4×4 ordered dithering,
and offers 1–60 output fps. Playback is video-only.

GUI live sources submit the latest frame on egui repaints. With VSync on a
60 Hz desktop output, the window normally gets at most about 60 opportunities
per second to send a new frame. The HS_R3 **Host frame limit** sets a ceiling.
Slow repaints or USB backpressure can reduce the actual send rate further.

For local video at up to **120 fps** on HS_R3, disconnect the board on the
Device page and use the hardware repository's `ELTerm_HS_R3/tools/encode_video.py`.
FFmpeg decodes the first video track and the script streams ELH3 packets to
`hs-send`, which paces playback independently of desktop VSync. A 120 fps
source can supply 120 distinct images per second. FFmpeg repeats frames from
lower-rate sources to preserve playback duration.

Run from the GUI checkout after building the release binary. Set `R3` to the
hardware checkout's `ELTerm_HS_R3` directory and `SERIAL` to the board's
EEPROM serial from `hs-list`.

```bash
set -o pipefail
bin=target/release/elterm-pc
python3 "$R3/tools/encode_video.py" input.mkv --fps 120 |
    "$bin" hs-send --serial "$SERIAL" --fps 120
```

## Wayland screen sharing

The Screen Share page uses the compositor's xdg-desktop-portal monitor picker and
receives the authorized stream through PipeWire. Captured frames are processed on
a worker thread, scaled with letterboxing or center-cropping, and converted to the
same 640×400 binary `Frame` used by Preview and Pico transmission. On Linux, build
dependencies and runtime plugins for the desktop portal, PipeWire and GStreamer
are required. On KDE/Arch Linux:

```bash
sudo pacman -S xdg-desktop-portal xdg-desktop-portal-kde pipewire \
  gstreamer gst-plugins-base-libs gst-plugin-pipewire
```

## Music visualization

The Music page reads track title, artist, state, duration and position through
MPRIS. MPRIS does not contain audio samples, so the 48-band logarithmic spectrum
is calculated separately from the PipeWire/PulseAudio default output monitor
using `parec` and a 2048-point FFT. On Linux, `parec` must be available in
`PATH`; PipeWire systems normally provide it through `pipewire-pulse`.
The complete data flow is documented in [`docs/music.md`](docs/music.md).

## Terminal demo compatibility

[`Portal_StillAlive_Python`](https://github.com/errorer/Portal_StillAlive_Python)
targets an 80×24 ANSI terminal. EL-Term exposes an 80×25 PTY, exports matching
`COLUMNS` and `LINES` values, and handles the cursor positioning, clear-screen and
SGR sequences used by the demo. A dependency-free visual-only run is:

```bash
git clone https://github.com/errorer/Portal_StillAlive_Python.git
cd Portal_StillAlive_Python
TERM=vt100 python3 still_alive_credit.py --no-sound
```

The default sound mode additionally requires the Python `playsound` package and
its platform audio backend. EL-Term maps ANSI colors to the monochrome panel.

## Games and system control

The Games page can switch between Snake, Pac-Man and Conway's Game of Life.
All three render only the common binary `Frame`; Space pauses or resumes. Pac-Man
includes a 28×29 maze, pellets, power pellets, four ghosts, lives, scoring and
win/game-over states. Game of Life maps a 128×80 toroidal cell grid to the
640×400 panel and supports 1–60 generations/s, random fields, clearing, single
steps and a glider preset. While paused, move its edit cursor with arrow keys or
WASD and press Enter to toggle the selected cell.

The System page samples telemetry once per second on a worker thread. It displays
CPU load and per-core activity, memory and swap use, disk capacity, sensor
temperature, uptime, load average and network throughput. Selecting it as the
frame source sends exactly the dashboard frame shown in Preview to the Pico.

The preview footer distinguishes `Preview Hz` (actual GUI repaint count) from
`Pico FPS` (accepted/transmitted device frames). With EL simulation active the
application continuously repaints with VSync, so the former follows the output
containing the window; it is not capped by the Pico protocol rate.

## Font fallbacks

At startup the GUI looks for Noto CJK/Japanese and Noto Symbols fonts in
`assets/fonts` and common Linux, Windows and macOS font directories. The same
fonts are used to rasterize otherwise unsupported terminal glyphs into the
binary EL framebuffer. To select explicit font files, set:

```bash
ELTERM_CJK_FONT=/path/to/CJK-font.ttf \
ELTERM_SYMBOL_FONT=/path/to/symbol-font.ttf \
ELTERM_ICON_FONT=/path/to/nerd-font.ttf \
cargo run
```

The Settings page shows the font files selected by the application.

## Validation

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked
cargo test --locked --features phira
```
