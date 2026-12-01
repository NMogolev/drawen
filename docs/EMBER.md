# Ember

Ember is Drawen's lean Vulkan layer: a small, honest alternative to `wgpu` for
programs that want a thin, predictable path to the GPU. It is inspired by the
C++ AUI philosophy — abstractions should cost almost nothing and memory should
be predictable — and by the wider trend of keeping graphics expressive without
keeping them hungry.

Ember is **experimental (0.x)**. It does not try to match wgpu's maturity or
browser-grade validation; it trades those guarantees for a much smaller
footprint. Styling is unaffected: in Drawen, DSS, widgets, and the display list
stay exactly as they are — ember only replaces the execution layer.

## Positioning

| wgpu | ember |
| --- | --- |
| WGSL + naga, translated to four backends | Precompiled SPIR-V, Vulkan only |
| hal abstraction over Vulkan/DX12/Metal/GL | One implementation, no internal backend trait |
| Browser-grade validation of every call | Trust the developer; validation layers in dev builds |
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

## Roadmap

- **M0 — audit and baseline.** This document. Done.
- **M1 — core.** Instance, device/queue selection, swapchain, two frames in
  flight, binary-semaphore sync, dev validation toggle, raw escape hatches,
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
- **M4 — text and images.** Glyph atlas and `TextLayout`/`RasterImage`
  integration inside the budgets.
- **M5 — interop and media.** dmabuf import reusing `drawen-servo-linux` work;
  Paleo video frames without copies.
- **M6 — polish and publication.** Disk pipeline cache, best-effort device-loss
  recovery, docs, examples, before/after benchmarks.

CubeX stays off the road until it matures; its backend-neutral `DrawScene`
contract is the natural entry point when ember is ready for meshes and depth.

### Frugal defaults (M2)

- Allocator blocks start at 4 MiB and grow on demand to 64 MiB (device) /
  16 MiB (host); nothing is reserved before the first allocation.
- The staging ring is one persistently mapped 4 MiB buffer; command buffers
  and fences recycle, and oversized uploads use a dedicated staging buffer
  freed on completion.
- The sampler cache holds at most 64 entries (LRU eviction); the pipeline
  cache serializes to bytes for later disk persistence.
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

### Parity posture (M3)

The shape shader and CPU vertex generation are byte-for-byte the wgpu
executor's, so the two GPU executors agree by construction. The software
executor is a deterministic reference but rasterizes **hard edges** (pixel
center containment, no antialiasing) and blends in sRGB byte space, while the
GPU antialiases every boundary and blends in linear light. Golden tests
therefore demand near-exact equality on fully covered pixels and, on edges, a
coverage tolerance plus a local-gamut check (a blended color must stay within
the range of its reference neighbors). This catches color, transform, clip,
and damage regressions without pretending the two rasterizers antialias alike.

## Stability posture

Validation layers are on by default in dev builds (override with
`EMBER_VALIDATION=0/1` or `ContextBuilder::validation`). Golden-image tests
against the wgpu and software executors are the real safety net. Corner-case
hardening (device-loss recovery, disk pipeline cache) lands as pain appears,
not as a gate on M1. The docs say plainly what is supported and what is not.
