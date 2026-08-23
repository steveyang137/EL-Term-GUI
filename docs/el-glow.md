# EL preview simulation

The EL effect is strictly a preview post-process. It does not modify the binary
`Frame` used by ELI1 transmission.

## Physical and perceptual model

Classic monochrome thin-film EL panels commonly use manganese-doped zinc
sulfide (`ZnS:Mn`) for yellow emission. Their luminance has a steep onset above
the electrical drive threshold and varies with the applied electric field and
AC drive conditions. The preview therefore uses a warm yellow core with a
non-linear emission curve instead of treating an active pixel as a white LED.

The visible softness in a photographed or viewed panel is represented as two
optical scales:

1. a tight spread for scattering through the phosphor and protective stack;
2. a weaker outer halo for viewing/camera point-spread.

This is a perceptual real-time approximation, not a device-level electrical
simulation. Drive voltage, frequency, ageing and panel-specific spectra are not
currently modeled.

Measured ZnS:Mn response times are much shorter than a normal desktop refresh
interval. The preview therefore does not retain temporal history: energized and
de-energized cells follow the current `Frame` immediately. This also avoids two
full-resolution history textures and one extra full-screen presentation pass.

References:

- C. N. King, *Electroluminescent displays*, Journal of the Society for
  Information Display 4(1), 1996: <https://doi.org/10.1889/1.1984982>
- *Properties and performance of TFEL structures*, describing commercial
  yellow-emitting ZnS:Mn material and threshold-like luminance behavior:
  <https://doi.org/10.1016/0022-0248(85)90202-7>
- *Alternating-current thin-film electroluminescent device characterization*,
  reporting yellow-green ZnS:Mn/filter color coordinates and luminance:
  <https://dspace.vut.cz/bitstreams/32cf0d2f-1f82-4b55-9e70-912b93cbe97d/download>
- *Kinetics of energy transfer in electroluminescent thin ZnS:Mn films*,
  reporting two measured decay components:
  <https://doi.org/10.1016/0040-6090(94)06321-4>

## Rendering paths

The default accelerated path uploads the 640×400 binary frame as one `R8`
source texture with nearest-neighbour sampling. That texture defines which EL
cells are energized, but it is not used as the surface on which the optical
effect is calculated. The GPU pipeline is:

1. reconstruct a crisp emission mask at the preview callback's physical-pixel
   dimensions;
2. calculate a separable near-field Gaussian spread at full physical
   resolution;
3. calculate a wider, weaker spread at half resolution;
4. combine the full-resolution core and both spreads into warm ZnS:Mn-like
   emission;
5. composite the result directly into egui's framebuffer.

Consequently, 640×400 remains only the Pico/source cell grid. Linear filtering
never turns a source-cell edge into a scale-dependent ramp before the effect is
evaluated. The near optical field, phosphor grain and color response are all
evaluated point-for-point at the current window or fullscreen physical
resolution. The half-resolution far field is deliberately bandwidth
limited because it contains no fine spatial detail. There is no simulated
brightening, fading, or afterimage.

The application requests continuous repaint while EL simulation is active and
keeps OpenGL VSync enabled. Rendering therefore follows the active monitor's
configured refresh rather than imposing the old 16 ms (~60 Hz) timer. A source
frame is still uploaded only when `AppState::frame_revision` changes. The
spatial emission and blur passes are cached and recalculated only when that
frame, the physical viewport size, or the glow radius changes. At intervening
high-refresh repaints, only one direct composite pass runs.

The previous separable CPU box blur is retained as a fallback. It is selected
automatically if the OpenGL shader cannot be created, or manually by disabling
GPU acceleration in Settings. The official egui API requires a backend-specific
`egui_glow::CallbackFn` for custom OpenGL painting:
<https://docs.rs/egui/0.36.1/egui/struct.PaintCallback.html>.

## Vulkan backend assessment

`eframe 0.36.1` can use its `wgpu` renderer, and wgpu treats Vulkan as a
first-tier native backend. The current machine exposes Vulkan 1.4 through the
Intel open-source Mesa driver, so there is no hardware or driver blocker.

This is not a one-line `Renderer` change because egui custom paint callbacks are
backend-specific. A Vulkan migration must also replace `egui_glow::CallbackFn`,
the GLSL programs and OpenGL framebuffer ownership with
`egui_wgpu::CallbackTrait`, WGSL pipelines and wgpu textures. The intended
mapping is straightforward: cached off-screen emission/blur passes are encoded
in `CallbackTrait::prepare`, and the direct composite is drawn inside
`CallbackTrait::paint`.

The immediate OpenGL optimization removes the temporal history before a backend
migration: two full-resolution RGBA textures and an extra full-screen present
pass are gone. The recommended next step is to measure this version at the
target fullscreen resolution and 280 Hz. If it remains GPU-bound, implement the
wgpu renderer behind the existing preview abstraction and keep Glow as a launch
fallback until Vulkan has been tested on both displays.

Relevant APIs:

- <https://docs.rs/eframe/0.36.1/eframe/enum.Renderer.html>
- <https://docs.rs/egui-wgpu/0.36.1/egui_wgpu/trait.CallbackTrait.html>
- <https://docs.rs/wgpu/latest/wgpu/struct.Backends.html>
