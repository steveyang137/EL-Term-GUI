# EL-Term PC

EL-Term PC is the Rust desktop controller for an EL display terminal. It owns
the PC-side UI, frame selection, preview, protocol and transport. Chart parsing
and drawing are delegated to the sibling `../Phira-Render` Rust library; Pico
PIO/DMA code remains outside this project.

## Run

The repository expects this layout:

```text
parent/
├── EL-Term-GUI/
└── Phira-Render/    # Cargo package: phira-renderer
```

Then run:

```bash
cargo run
```

## Data flow

```text
Test Pattern ─┐
Terminal ─────┤
Phira ────────┼─> Frame ─> Preview
Music ────────┤      └───> Protocol ─> Transport ─> Serial / USB CDC ─> Pico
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
- `phira/`: playback clock and adapter for the independent `phira-renderer` crate.
- `music/`: MPRIS now-playing metadata, default-output PCM capture, FFT spectrum and CJK-aware binary rendering.
- `screen_capture/`: Wayland xdg-desktop-portal/PipeWire capture, stale-frame dropping, aspect-ratio scaling and live conversion to the common binary frame.
- `video/`: asynchronous FFmpeg decoding, aspect-ratio fitting and binary dithering.
- `games/`: interactive Snake, Pac-Man and Conway's Game of Life state machines and framebuffer rendering.
- `system_dashboard/`: background CPU, memory, disk, sensor and network telemetry with a 640×400 control-center renderer.
- `protocol/`: Pico-compatible ELI1/ELA1 framing, CRC, PackBits, XOR deltas,
  ACK-gated retransmission and adaptive refresh pacing.
- `transport/`: byte-oriented `Transport` trait and threaded serial implementation.
- `debug/`: bounded structured logs, filters and transfer/device metrics.
- `app/`: GUI-independent orchestration and the authoritative final-frame pipeline.
- `ui/`: egui-only presentation and input handling.

The wire format is documented in [`docs/protocol.md`](docs/protocol.md).

## EL preview shader

The optional yellow EL simulation uses a multi-pass OpenGL pipeline by default.
The 640×400 binary `R8` input is reconstructed with nearest-neighbour sampling
into a physical-preview-resolution emission surface. A full-resolution near
Gaussian spread, bandwidth-efficient half-resolution far spread, phosphor color
and grain are then evaluated on the GPU. There is no rise/fall history or
afterimage. Spatial passes are cached between source changes so high-refresh
repaint frames only run one direct composite pass. The previous 640×400 CPU box
blur is kept as an automatic or manually selectable fallback. See
[`docs/el-glow.md`](docs/el-glow.md) for the model and references.

The current renderer remains OpenGL after evaluating a Vulkan migration. The
installed Intel/Mesa stack supports Vulkan, and `eframe` can run through wgpu,
but the custom multi-pass callback must be ported from GLSL/OpenGL resources to
WGSL/wgpu resources at the same time. The assessment and migration boundary are
recorded in [`docs/el-glow.md`](docs/el-glow.md#vulkan-backend-assessment).

## Video playback

Video playback requires `ffmpeg` and `ffprobe` in `PATH`. Frames are scaled with
letterboxing to 640×400 and converted using a fixed threshold or 4×4 ordered
dithering. The first version intentionally ignores audio.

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
cargo clippy --all-targets -- -D warnings
cargo test
```
