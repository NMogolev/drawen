# Ember

Ember is Drawen's lean Vulkan layer: a small, honest alternative to `wgpu` for
programs that want a thin, predictable path to the GPU. It is inspired by the
C++ AUI philosophy — abstractions should cost almost nothing and memory should
be predictable — and by the wider trend of keeping graphics expressive without
keeping them hungry.

Ember is on its **0.2.x** line — no longer an experimental prototype, now a
proven Vulkan-only execution layer evolving toward its own 1.0. It does not try
to match wgpu's cross-backend breadth or browser-grade validation; it trades
those guarantees for a much smaller footprint. Styling is unaffected: in Drawen,
DSS, widgets, and the display list stay exactly as they are — ember only
replaces the execution layer.

The crate publishes as `drawen-ember` — the `ember` package name is taken on
crates.io by an unrelated project — and keeps the `ember` library import name,
so `use ember::...` and `drawen::vulkan::ember` are unchanged.

## Positioning

| wgpu | ember |
| --- | --- |
| WGSL + naga, translated to four backends | Precompiled SPIR-V, Vulkan only |
| hal abstraction over Vulkan/DX12/Metal/GL | One implementation, no internal backend trait |
| Browser-grade validation of every call | Trust the developer; opt-in validation layers (`EMBER_VALIDATION=1`) |
| Universal render graph | A fixed set of passes for the task at hand |

Non-goals for the first line: compute shaders, WGSL, multiple backends,
thread-safe device sharing, and the whole Vulkan API surface. DX12 and Metal
are future work; the seam for them is ember's public API vocabulary (device,
buffer, texture, sampler, pipeline, pass, submit), not an internal hal. No ash
types leak from the safe API except through documented raw escape hatches.

Ember grows inside the Drawen family like every other neutral crate
(`drawen-render`, `drawen-software`, …) and moves to its own home once it is
grown up. The `ash` version is pinned to the one `drawen-servo-linux` uses so
both can share a loader and, later, instance/device handles for dmabuf interop.

## M0 audit: what the wgpu executor actually uses

Audit of `drawen-wgpu` (the reference executor) before writing ember:

- **Pipelines.** Six WGSL programs: `shape` (SDF rounded rects — fill, stroke,
  shadow — with premultiplied alpha blending, plus a no-blend variant used to
  clear damage regions), `text` (glyph atlas sample), `image` (straight sRGBA
  `RasterImage` → premultiplied linear), `texture` (premultiplied sRGB browser
  surfaces → premultiplied linear), `blit` (retained offscreen → swapchain,
  verbatim), and `scene`/`scene_composite` (CubeX — out of ember's scope until
  CubeX matures).
- **Color pipeline.** Shaders convert sRGB → linear and output premultiplied
  linear; the sRGB surface format re-encodes on write. Ember must keep the same
  convention to reach pixel parity.
- **Retained frame.** Swapchain images rotate, so partial damage cannot rely on
  the previous surface contents. The wgpu executor rasterizes into a retained
  offscreen texture and blits it to the current swapchain image every frame.
  Ember's executor will need the same arrangement for `FrameDamage::Region`.
- **Frugality already in place.** Persistent vertex buffers grown on demand;
  prepared-frame Vec capacities kept across frames; text atlas 512→2048 with
  LRU placements (4096-entry cap); raster image LRU 64 MiB; recycled texture
  pool 32 MiB; text bitmap cache 16 MiB. Ember matches or beats these budgets
  and exposes the same budget/stats surface.
- **Display-list contract.** `Save`/`Restore`, `Transform`, `PushClip`/`PopClip`,
  `FillRect`, `FillRoundedRect`, `StrokeRect`, `StrokeRoundedRect`, `Shadow`,
  `DrawText`, `DrawImage`, `DrawTexture`, `DrawScene`. `FrameDamage` is `Full`,
  `Region(Rect)`, or `Unchanged`; backends may conservatively treat everything
  as `Full`. Ember v1 targets everything except `DrawScene`.

### Baseline (to beat)

- `minimal_window.exe` (debug, default features incl. wgpu): 21,040,640 bytes.
- `minimal_window.exe` (release, default features incl. wgpu): 9,681,408 bytes.
- RSS, cold start, and frame time are collected with the native-surface
  benchmark described in `docs/PERFORMANCE.md` when ember's executor lands
  (M6 comparison). The headless `frame_benchmark` intentionally excludes GPU
  rasterization.

Measured M6 pair on one tree (same application code, `ember_minimal_window`
is a copy of `minimal_window` switched to `GpuBackend::Ember`):

| binary | debug | release |
| --- | --- | --- |
| `minimal_window.exe` (wgpu) | 21,855,232 | 9,956,352 |
| `ember_minimal_window.exe` (ember-only build) | 7,433,728 | 3,164,672 |

The ember column is built with `--no-default-features --features gpu-vulkan`,
so wgpu is not in its dependency graph at all.

## Roadmap

- **M0 — audit and baseline.** This document. Done.
- **M1 — core.** Instance, device/queue selection, swapchain, two frames in
  flight, binary-semaphore sync, opt-in validation toggle, raw escape hatches,
  cleared-window example, headless test. Done.
- **M2 — memory and resources.** Suballocation (gpu-allocator, Vulkan-only),
  host-visible buffers, a fenced staging ring with bump allocation and
  recycling, texture upload/readback, budgeted LRU sampler cache, shader
  modules from precompiled SPIR-V, and a serializable pipeline cache. Every
  cache has a budget, eviction, and a stats accessor. Done.
- **M3 — display-list executor (`drawen-vulkan`).** The shape SDF shader is
  ported verbatim from `drawen-wgpu` and precompiled to SPIR-V with naga (the
  `compile_shaders` example regenerates the committed blob). Executes fills,
  rounded fills, strokes, shadows, clips, transforms, and save/restore into a
  retained offscreen frame with damage-limited repaints; presentation copies
  that frame straight into the swapchain image (no blit shader). Headless
  readback drives golden-image parity against the software executor. Text,
  images, textures, and scenes return `UnsupportedCommand` until M4/M5. Done.
- **M4 — text and images (`drawen-vulkan`).** Raster images and `TextLayout`
  runs draw through one shared textured-quad pipeline (the wgpu `TEXT_SHADER`
  and `IMAGE_SHADER` are identical apart from a transparent early-out): the
  fragment linearizes the sampled sRGB color and premultiplies by alpha, then
  blends source-over into the sRGB target. Images use a budgeted LRU texture
  cache with a recycled pool; text composes glyph bitmaps on the CPU (cached by
  layout identity, color, and scale) and packs them into a persistent glyph
  atlas with shelf + free-list allocation, frame-protected LRU eviction, and
  grow/compact retry. Atlas sub-regions upload through ember's content-preserving
  `upload_image_region`. Shapes, text, and images interleave in display-list
  order. Scenes still return `UnsupportedCommand` until ember matures. Done.
- **M5 — interop and media (`drawen-vulkan`).** Registered external textures
  draw through a second quad pipeline whose fragment un-premultiplies browser
  compositor output (the wgpu `TEXTURE_SHADER`): `register_texture` accepts an
  ember texture, and a documented raw seam (`register_raw_texture`) accepts a
  shader-readable view created on the same device — exactly the pattern
  `drawen-servo-linux` uses, since its dmabuf producer creates the shared image
  on the consumer device. The seam is platform-neutral; the Linux EGL/dmabuf
  producer itself stays in `drawen-servo-linux` until a Linux test stand is
  available. Media needs no new path: Paleo frames already arrive as shared
  `RasterImage`s through `draw_image`, and the M4 cache uploads each fresh
  frame once, evicts under budget, and reuses retired textures; golden tests
  prove the churn, the oversized slot, and pool reuse. Done.
- **M6 — polish and publication.** Facade wiring is done: `drawen-vulkan`
  exposes a `WindowRenderer` (ember swapchain + retained renderer) shaped like
  `drawen-wgpu`'s `GpuRenderer`; `drawen-platform-winit` gains a `gpu-vulkan`
  feature and `run_with(app, GpuBackend::Ember)` alongside the default `run`
  (wgpu stays the default); the `drawen` facade adds a `gpu-vulkan` feature and
  a `vulkan` module. `ember_style_showcase` is a copy of `style_showcase` with
  the CubeX and Servo pages removed (12 pages), running the same styling,
  widgets, and display lists through ember — the end-to-end styling test.
  The disk pipeline cache, best-effort device-loss recovery, and the
  before/after benchmarks below are done. Done.

CubeX stays off the road until it matures; its backend-neutral `DrawScene`
contract is the natural entry point when ember is ready for meshes and depth.

### Window presentation (M6)

`drawen_vulkan::WindowRenderer` binds the executor to a native window: it owns
an ember `Swapchain` and the retained `VulkanRenderer`, and mirrors the
surface-facing calls of `GpuRenderer` (`new` from window handles, `resize`,
`render_with_damage`). It depends only on `raw-window-handle` traits, so it
stays winit-free. Zero-sized windows suspend rasterization and report
`PresentStatus::Skipped`, matching the wgpu executor's throttling.

The retained target is created **in the swapchain's format**, so the first
present is a plain copy. Surfaces do not all prefer the same format (this
Windows stand's surface offers `R8G8B8A8_SRGB` first while the headless
default prefers `B8G8R8A8_SRGB`); a mismatch used to retarget mid-present and
show one cleared black frame, which an idle application never repainted. If
the surface format ever changes later, `present` rebuilds the target and
returns `PresentStatus::OutOfDate` without showing anything — the caller
repaints in full and presents again, exactly as it does for an out-of-date
swapchain.

`drawen-platform-winit` selects the executor per window:

```rust,ignore
// wgpu — the default, unchanged:
drawen_platform_winit::run(app)?;
// ember — experimental, Vulkan only (adapter built with `gpu-vulkan`):
drawen_platform_winit::run_with(app, drawen_platform_winit::GpuBackend::Ember)?;
```

Both backends can coexist in one build; `run` keeps wgpu. The end-to-end
styling test is the full component laboratory minus the CubeX and Servo
pages, presented by ember. To keep wgpu out of its dependency graph entirely,
build it ember-only:

```text
cargo run -p drawen --example ember_style_showcase --no-default-features --features gpu-vulkan
```

The wgpu examples declare `required-features = ["gpu"]`, so they are skipped
in that mode; the facade's `gpu` feature forwards `drawen-platform-winit/gpu`
for default builds.

### Frugal defaults (M2)

- Allocator blocks start at 4 MiB and grow on demand to 64 MiB (device) /
  16 MiB (host); nothing is reserved before the first allocation.
- The staging ring is one persistently mapped 4 MiB buffer; command buffers
  and fences recycle, and oversized uploads use a dedicated staging buffer
  freed on completion.
- The sampler cache holds at most 64 entries (LRU eviction); the pipeline
  cache serializes to bytes and re-seeds from them (`from_data`), which
  `WindowRenderer` persists to disk (M6).
- `StagingStats` and `SamplerStats` expose occupancy, hits/misses, evictions,
  wraps, and stalls so budgets can be tuned from measurements.

### Frugal defaults (M3)

- One retained offscreen target, rebuilt only on resize; the two render passes
  (clear / load) and both shape pipelines are created once and survive resizes.
- A single persistent host-visible vertex buffer, doubled on demand, is written
  directly each frame — no per-frame staging for shapes. A readback buffer is
  allocated lazily on the first `read_pixels` and then reused.
- One command buffer and one fence recycle across frames; the previous submit
  is waited before its recorder and vertex buffer are reused.
- `FrameDamage::Unchanged` skips rasterization entirely and presents the
  retained frame; `Region` culls commands outside the damage, clips every draw
  to it, and resets only that region before repainting.
- `RendererStats` reports rasterized/skipped frames, vertex and readback buffer
  occupancy, and the last frame's vertex/draw counts.

### Frugal defaults (M4)

- The textured-quad pipeline, its descriptor set layout, and both samplers
  (linear for images, nearest for the atlas) are created once. The descriptor
  pool resets each frame and grows only when a frame needs more sets.
- A second persistent host-visible vertex buffer holds textured-quad vertices,
  doubled on demand; shapes keep their own buffer. Each draw references an
  explicit vertex range, so buffer order need not match draw order.
- Raster-image textures live in a 64 MiB LRU keyed by the shared image pointer
  (the `Arc` is held so a freed address is never reused as a different key),
  plus one oversized slot for video-sized frames. Evicted textures retire to a
  32 MiB pool that becomes reusable only at the frame boundary, so a draw
  recorded earlier in the same frame still samples valid pixels.
- Composed text bitmaps live in a 16 MiB CPU LRU; an unchanged run is neither
  recomposed nor re-uploaded. The glyph atlas starts at 512² and doubles to at
  most 2048², tracking up to 4096 placements and 512 free rectangles; the GPU
  texture is allocated lazily on the first text frame. A quiet frame uploads
  nothing.
- `RendererStats` adds quad-buffer occupancy, image-cache/pool/oversized bytes,
  text-bitmap bytes/entries, and atlas bytes/entries/uploads/hits/evictions.

### Frugal defaults (M5)

- External textures are registered views, not copies: the renderer never
  uploads or owns their pixels. One descriptor set per distinct identifier is
  allocated from the same per-frame pool as images and the atlas; an idle
  registration costs a map entry.
- The external quad pipeline shares the quad vertex buffer, vertex input, and
  descriptor set layout with text and images; only the fragment module differs.
- `RendererStats` adds the registration count and raster-image
  uploads/evictions/pool-reuses, so video churn is observable without tracing.

### Parity posture (M3)

The shape shader and CPU vertex generation are byte-for-byte the wgpu
executor's, so the two GPU executors agree by construction. The software
executor reproduces that model on the CPU instead of approximating it: for
every pixel it evaluates the same signed distance and derives the edge width
from the same 2×2 pixel block, so its coverage follows the shader's
`smoothstep`; it blends in linear light and encodes once; and it samples the
same 256-texel ramp with the same 4×4 Bayer dither for gradients. Fills and
shadows skip the per-pixel distance work where the distance function
guarantees full coverage. The two executors therefore differ only by
floating-point rounding.

Golden tests demand at most one byte level inside shapes, three levels on
antialiased edges, where GPU precision for `pow`, texture filtering, and
`fwidth` varies between vendors, and a mean edge difference far below one
level, plus a local-gamut check (a blended color must stay within the range of
its reference neighbors). An edge shifted by one pixel differs by hundreds of
levels and still fails. On the reference machine every scene measures a
maximum difference of one level. This catches color, transform, clip, and
damage regressions.

### Parity posture (M4)

Images and text reuse the M3 model. Both executors compose glyphs into a
bitmap from their coverage once and nearest-sample that bitmap, so glyph
interiors match exactly and glyph edges carry the same tolerances as shape
edges. The software executor samples images bilinearly with the texel
coordinate clamped to the image before it is split into index and fraction,
which is what the GPU's clamp-to-edge linear sampler does, so an opaque image
drawn 1:1 at integer alignment reads exact texels in both.

### Parity posture (M5)

The software executor cannot resolve external textures, so the golden tests
compare an opaque registered texture against a reference scene that draws the
same pixels as a `RasterImage`: at alpha 255 premultiplied equals straight, and
a 1:1 integer-aligned draw makes the two paths pixel-identical under the M3
tolerances. The premultiplied fragment path itself is checked analytically: a
translucent premultiplied texel over an opaque background must equal the
linear-light blend computed in the test with the same piecewise sRGB curve
(within 2 byte levels). Media parity uses the same model — fresh frames upload
once and match the reference; scaled solid-color frames keep exact interiors,
so eviction and pool reuse are exercised without sampler disagreement.

### Disk pipeline cache (M6)

`ember::PipelineCache::from_data` seeds a cache from a blob serialized by
`PipelineCache::data`; the driver validates the header (vendor, device,
driver version, cache UUID) and rejects foreign data with
`VK_ERROR_INVALID_PIPELINE_CACHE_DATA`. `VulkanRenderer::with_cache_data`
treats any rejection as a cache miss and falls back to an empty cache, and
`VulkanRenderer::pipeline_cache_data` serializes the complete blob — all
pipelines are created up front, so it is ready as soon as the renderer exists.

`WindowRenderer` persists it when a path is configured, explicitly through
`with_pipeline_cache_path` or via the `EMBER_PIPELINE_CACHE` environment
variable (the same opt-in pattern as `EMBER_VALIDATION`). The blob is loaded
at creation and written back once the pipelines exist, atomically: a
pid-suffixed temporary file is renamed over the destination, so a crash never
leaves a half-written cache. Both directions are best-effort — a missing,
unreadable, or foreign-driver blob falls back to an empty cache, and a failed
write never fails the renderer. A driver update invalidates the blob by
design; the next run simply recompiles and rewrites it.

### Device-loss recovery (M6)

`ember::Error::is_device_lost` and `drawen_vulkan::Error::is_device_lost`
classify `VK_ERROR_DEVICE_LOST`. When a window render reports it,
`WindowRenderer` rebuilds the context, swapchain, and renderer once against
the same window (the raw handles are stored at creation) and repaints the
frame in full; `device_recoveries()` counts the rebuilds. The old objects drop
safely on a dead device: fence waits fail immediately and are ignored, and
destroy calls are no-ops per the Vulkan spec. External texture registrations
do not survive — their views belonged to the dead device — so producers must
re-register before drawing them again. One recovery is attempted per call; if
the rebuilt frame also fails, the error propagates to the caller.

### Benchmarks (M6)

Stand: Windows, AMD Radeon RX 9060 XT, release builds. Window numbers are
medians of three cold starts of the identical minimal application (window
found by title, memory sampled after four idle seconds); frame numbers come
from `cargo run --release -p drawen-vulkan --example frame_benchmark`, which
mirrors the software `frame_benchmark` scene and harness (240 measured frames
after warmup, median/p99/worst). Each ember `render` waits the previous
submit, so the times are the sustained CPU+GPU cost of one window redraw;
presentation itself is excluded there and covered by the windowed A/B below.

| metric | wgpu | ember |
| --- | --- | --- |
| cold start, release | 157 ms | 157 ms (135 ms with disk cache) |
| cold start, debug | 202 ms | 202 ms |
| working set, release (idle) | 169.2 MB | 134.1 MB |
| private bytes, release (idle) | 488.5 MB | 194.9 MB |
| working set, debug (idle) | 177.9 MB | 137.2 MB |
| private bytes, debug (idle) | 488.8 MB | 194.9 MB |
| video render mean, 1080p | 1.13 ms | 1.05 ms |
| video render mean, 480p | 1.23 ms | 0.75 ms |

Headless ember frame cost (software reference for the same 1080p grid:
full repaint 21952 us, one region 135 us, unchanged 0 us):

| scene | full repaint | one region | unchanged |
| --- | --- | --- | --- |
| 1080p grid, 2592 commands | 360.0 us (p99 595.0) | 95.8 us (p99 249.6) | 0.0 us |
| 4K grid, 10368 commands | 1132.7 us (p99 1556.9) | 193.0 us (p99 389.6) | 0.0 us |
| 1080p solid fill | 119.6 us (17.34 Gpixel/s) | — | — |
| 4K solid fill | 267.2 us (31.04 Gpixel/s) | — | — |

The full grid repaint is ~61x faster than the software executor and the
damaged region ~1.4x; an unchanged frame costs nothing on both. Renderer
creation at 256x192 measures 721.7 us cold and 689.5 us seeded from the
27,460-byte cache blob: on this machine the driver's own shader cache is
already warm, so the disk cache's win shows at cold start (157 → 135 ms) and
on machines or driver versions without a warm driver cache. The video A/B
rows come from the identical example and clip on both backends; the decode
cost (~33 ms average per 1080p frame in Paleo) is backend-independent and
tracked separately.

## Stability posture

Validation layers are opt-in (`EMBER_VALIDATION=1` or
`ContextBuilder::validation`): the Khronos layer adds hundreds of megabytes of
host memory, so everyday debug runs stay lean. Golden-image tests
against the wgpu and software executors are the real safety net, including a
hidden-window test that reads the retained target back after the first
present. Corner-case hardening landed with M6: the disk pipeline cache and
best-effort device-loss recovery described above. The docs say plainly what
is supported and what is not.
