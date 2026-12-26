# Performance and frame diagnostics

Drawen frames are event-driven: nothing repaints unless an event, a binding,
or an animation actually changes something. This page describes the frame
pipeline, the diagnostics you can read from `UiRuntime`, and the reproducible
benchmark.

## The frame pipeline

```text
event / binding / animation
        │  invalidate only what changed
        ▼
UiRuntime::paint ──▶ retained DisplayList + FrameDamage
        │
        ▼
backend rasterizes only the damage
  GPU: retained offscreen texture, scissored repaint, blit to the surface
  software: region reset + repaint under a damage clip
```

- Input events invalidate paint only when they change something: a handled
  event, a redraw request, or runtime-owned hover/press/focus/overlay state.
  An ignored pointer move reuses the retained display list.
- `runtime.invalidate_paint_for(widget_id)` and `runtime.invalidate_rect(rect)`
  record local damage and patch the retained `DisplayList` incrementally: clean
  subtrees keep their cached styles and command slices instead of re-walking the
  whole tree. When a dirty subtree keeps the same command count and the retained
  buffer is uniquely owned, `UiRuntime::paint` patches the range in place;
  otherwise it splices clean command slices around the re-recorded dirty nodes.
  Hover, focus, registered widget property changes, and local animation
  transitions go through the same partial path: `Widget::register_properties`
  records the widget's `WidgetId` inside `PropertyDamage`, so changing a
  mounted widget's paint property (directly or via `UiRuntime::bind`) drains
  into `invalidate_paint_for(id)` and a layout property drains into
  `invalidate_layout_for(id)` instead of invalidating the full frame. Floating
  painters still fall back to full-frame paint invalidation. The recorded region
  is the union of old and new bounds plus a 24px effect margin (shadows, focus
  rings, strokes), so effects that overhang a widget never leave stale pixels.
- Bounded animations opt into local damage through
  `Widget::local_animation_damage`; floating surfaces (tooltips, toasts,
  menus, modals) keep full-frame damage because they paint above the tree.
- Animation advancement is O(active): interaction transitions visit only nodes
  whose hover/press/focus target changed, and ancestor visibility is resolved
  only for animating nodes. A static widget costs a single `is_animating`
  check, so a large tree with a few live animations does not pay a clip walk
  per node each frame.
- Style resolution is dirty-tracked per subtree (`style_dirty` /
  `subtree_style_dirty`): pure paint invalidations (`invalidate_paint`,
  `invalidate_paint_for`, `invalidate_rect`, and animation ticks) skip DSS
  cascade resolution completely, while hover, focus, class/state, and tree
  edits re-resolve only the affected branch and propagate to descendants only
  when a node's resolved target or inherited style actually changes.
- Layout caches per-node `LayoutResult` values keyed by `(Constraints, dirty)`
  and stops localized invalidations (`invalidate_layout_for`, `widget_mut`,
  `widget_mut_as`, runtime class/state setters) at the nearest relayout boundary
  (any node whose parent offered tight finite constraints), so edits inside a
  fixed-size pane re-lay out and patch only that pane. Child ownership and
  order checks in `apply_layout` are O(1) per child using each node's stored
  `parent` and `child_index`.
- Equal property writes record no damage, and state changes within one event
  turn coalesce into a single repaint.

## The layout audit (debug builds)

The retained pipeline trusts one declaration: a paint-only invalidation
claims nothing read during `Widget::layout` changed. In debug builds the
runtime verifies that claim instead of trusting it. When a frame re-records
paint over a retained layout after paint-only damage, the audit re-runs
layout and records a second display list:

- Identical output: the frame keeps its original recording. The verification
  pass is real work and counts honestly in `layout_passes` / `paint_passes`.
- Different output: an error `Diagnostic` names the widget whose bounds,
  visibility, or paint order changed (or reports a stale layout-derived cache
  when geometry is equal), the damage covers both recordings, and the fresh
  output paints — the frame heals itself.

The audit is `UiRuntime::set_layout_audit(bool)` / `layout_audit()`, on when
`cfg!(debug_assertions)` and off in release, where it costs nothing. It never
runs on idle frames (the retained list is reused untouched) or on frames with
a real layout pass (fresh by construction), and it never schedules frames.
Tests that pin exact pass or widget-call counts across a paint-only
invalidation disable it. Like a sanitizer, it can change the behavior of an
already-buggy widget: the verification pass reconciles layout-read state one
frame early. It cannot catch a widget whose own memo key misses an input —
both passes then produce the same stale output; fix the cache key.

## Reading diagnostics

`runtime.frame_diagnostics()` (alias `stats()`) returns a cheap copy of the
latest frame's counters:

| Field | Meaning |
| --- | --- |
| `layout_passes` / `paint_passes` | Completed passes; cache hits do not count. |
| `last_layout_time` / `last_paint_time` | Duration of the most recent real pass. |
| `last_layout_reused` / `last_paint_reused` | Whether the last request hit the cache. |
| `last_paint_patched` | Whether the last paint pass patched only dirty subtrees instead of rebuilding the whole display list. |
| `last_paint_command_count` | Commands emitted by the last paint. |
| `last_display_stats` | Per-command counters (fills, text runs, images, …). |
| `last_damage` | `Some(rect)` for a rebuilt frame, `None` for a reused one. |
| `last_text_cache` | Text-layout cache hit/miss counters and retained bytes. |

`runtime.frame_damage()` turns the same snapshot into the backend-ready
`FrameDamage` value: `Unchanged` for a reused list, `Region(rect)` for a
single localized rebuild, `Regions(rects)` for up to 8 disjoint damaged
rectangles (preventing simultaneous updates in opposite corners from inflating
to a full-screen union), and `Full` whenever no region is known. Forward it
from `WindowApplication::frame_damage` (the canonical examples do) so the
adapter can pass it to the backend.

## Backends and damage

- **GPU (`drawen-wgpu`)**: swapchain images rotate, so the frame is rasterized
  into a persistent offscreen texture. `Region` loads the retained pixels,
  resets the region to transparency, and repaints only commands whose
  conservative bounds intersect it, with every scissor restricted to the
  region; a fullscreen blit presents the result. `Unchanged` skips
  rasterization and blits the retained frame. Resize drops the retained
  texture, forcing one full frame. Individual glyph coverage masks live in a
  per-glyph alpha atlas keyed by `(font_identity, glyph_id, raster_size,
  quarter_pixel_phase)` — color and opacity multiply in the shader via vertex /
  instance tint, so color animations (hover/fade) trigger zero atlas uploads,
  smooth scrolling quantizes into at most 4 subpixel phases per axis, and large
  text blocks (logs, code editors) share glyphs across the whole window.

  GPU allocations are persistent or recycled, never per-frame: vertex buffers
  grow on demand and are rewritten in place; the glyph atlas starts at 512×512
  and doubles only when a frame's text no longer fits (up to 2048×2048);
  raster images live in a 64 MiB LRU, and evicted textures wait in a 32 MiB
  reuse pool so dynamic content (3D views, video) re-uploads into the same
  allocation instead of recreating a texture every frame. A texture retired
  during a frame is only reused after the next frame boundary, so earlier
  draws in the same frame keep sampling the old pixels.
  `GpuRenderer::set_cache_budgets` tunes the three byte budgets, and
  `GpuRenderer::cache_stats` reports entries, retained bytes, pool occupancy,
  and the current atlas size for profiling.
- **Software (`drawen-software`)**: `render_with_damage` resets the reported
  pixels and repaints them under a clip aligned to the cleared pixel span.
  Commands outside the region are skipped entirely. This is the backend the
  headless benchmark uses, so its numbers isolate rasterization cost.

`DrawScene` stays backend neutral. The GPU backend rasterizes each scene into a
pooled `Rgba8UnormSrgb` target with a depth buffer in a pre-pass, then
composites the finished target into the retained frame, so a 3D view costs one
scene pass plus one 2D draw rather than CPU pixel work. Scene targets are reused
by exact pixel size and resolve 4x MSAA when the adapter supports it (the byte
accounting covers the multisampled color and depth plus the resolve texture),
meshes are cached by `Arc<cubex::Mesh>` identity and material textures by
`Arc<cubex::Texture>` identity, each with a 64 MiB LRU, and camera/light globals
share one dynamic uniform buffer. Shadowed scenes render one shared 1024×1024
depth map per scene before its main pass; the map is created lazily and stays
resident. `cache_stats` reports mesh, texture, shadow, and render-target bytes.

The software backend renders `DrawScene` with `cubex::Renderer` at the
destination's physical size. That CPU path encodes shaded colors through a
4096-entry sRGB table (built once with the exact transfer function) instead of
three `powf` calls per pixel, and normalizes scene lights once per frame
instead of once per pixel. Both changes preserve the previous frame output for
8-bit colors while roughly halving CPU frame time. Default materials stay on
the cheap Lambert loop; PBR, positional lights, fog, and shadow interpolation
are opt-in per scene and per material, and the shadow depth buffer is allocated
only on the first shadowed frame. `Renderer::with_supersampling` trades pixel
cost for antialiased edges and downsamples through a 256-entry decode table.

Command culling is conservative: bounds include stroke width, shadow falloff,
antialiasing slack, glyph overhang proportional to line height, and the active
transform. A command is skipped only when its bounds cannot touch the region.

Rounded or faded layers and backdrop blurs render into offscreen targets drawn
from one shared pool: exact-size reuse, a 32 MiB byte budget with
least-recently-used eviction (the last target always stays resident), and
`cache_stats()` reporting occupancy. A backdrop blur's Kawase chain reuses the
down chain's buffers for the up chain, so a blur of any radius holds only
`passes + 1` targets. Targets are acquired in record order — layers first, then
backdrops — so nested effects never alias one buffer, and a retired target is
reused only after the frame boundary. Because a backdrop samples the pixels
beneath it, backends union its bounds into the repaint region; a damaged frame
that skipped the backdrop would sample the previous frame's finished blur and
accumulate feedback.

Per-frame UI work is kept proportional to what actually changes: the floating
paint pass iterates a registry of widgets that opt in through
`Widget::paints_floating` rather than every node, and unchanged frames reuse
the retained display list without repainting.

## Reproducible benchmark

```sh
cargo run --release -p drawen --example frame_benchmark
```

The harness reports median, p99, and worst of 240 measured frames after
warmup, never just an average. Sections:

- **unchanged retained frame** — paint cost when nothing changed (must reuse
  the retained list and report no damage).
- **software fill** — raw fill rate at 1080p and 4K.
- **software damage** — a dense grid (~2600 commands) repainted fully, with a
  single damaged region, and unchanged.
- **runtime local damage** — the same scene driven end to end:
  `invalidate_paint` + full render versus `invalidate_rect` +
  `frame_damage()` + damage render.
- **virtual list scroll** — one million rows; visible text commands must scale
  with the viewport, not the row count.

Reference numbers (Windows, release build, one developer machine — treat as
directional, not contractual):

```text
software damage 1920x1080 (2592 commands)
  full repaint          median 21952 us
  one damaged region    median   135 us   (~160x faster)
  unchanged frame       median     0 us

runtime local damage (grid scene, 1280x800)
  full invalidate       median 10893 us
  invalidate_rect       median   144 us   (~75x faster)

virtual list scroll (1,000,000 rows)
  median 41 us, 32 visible text commands
```

### Measuring the GPU path

The headless benchmark intentionally excludes GPU rasterization: it needs a
native surface and a present loop. To compare GPU frames, run a windowed
example in release and read `frame_diagnostics()` per frame (paint time and
command count), or capture a frame with your platform's GPU profiler
(RenderDoc, PIX, Xcode). With local damage the paint pass still rebuilds the
display list; the saving is in rasterization and CPU text composition, so
compare frames where only a small region changes (a button hover) against
frames that invalidate everything.

## Choosing the right tool

- Large data sets: use `VirtualList`. It keeps paint work proportional to the
  viewport; no paint cache can do that for you.
- Subtree/layer caches: add them only when diagnostics show a confirmed need.
  The retained display list plus local damage already removes most repaint
  work, and a cache that is rarely hit only adds memory and invalidation bugs.
- Continuous animation: return a frame interval from `next_frame_in` and let
  bounded animations finish; do not force frames for purely visual effects
  while the window is hidden or offscreen.
- Discrete animation (a blinking caret, a pending debounce): report the wait
  until the next change from `Widget::next_animation_change_in` so
  `next_frame_in` sleeps until then instead of scheduling a full frame loop.
  The standard cadence still applies whenever another animation needs frames
  sooner.

## Frugal by default

The 0.5 memory audit found the same failure pattern behind every weakness: a
mechanism allocated for the worst case up front, grew without a budget, or
copied data it could have shared. Treat that as the standing lesson. New
mechanisms — in the library and in applications — must be frugal out of the
box, without asking the user to configure anything:

- **Lazy until first use.** Do not scan, decode, shape, or allocate until an
  event actually needs it: the system font scan waits for the first uncovered
  character, showcase pages mount on first activation. Laziness must not
  become visible lag — do the work at the moment the user asks for the
  content, never on a speculative timer.
- **Size to demand, not to the worst case.** Start small and grow on need:
  the glyph atlas starts at 512×512, vertex buffers grow with headroom.
  Growth may be one-way when shrinking would only churn allocations.
- **Every cache has a budget and a receipt.** A byte budget plus an entry cap
  plus eviction, and a stats accessor reporting retained bytes
  (`TextLayoutCacheStats`, `GlyphRasterCacheStats`, `SystemFallbackStats`,
  `GpuCacheStats`). An unbounded map keyed by user-controlled data is a leak.
- **Share, do not copy.** Immutable heavy data lives behind `Arc` with a
  stable identity (`RasterImage`, `TextLayout`); constructors accept
  `impl Into<Arc<_>>` so sharing is available without being mandatory.
- **GPU resources are persistent or recycled.** Never allocate a buffer or
  texture per frame; reuse a retired allocation only after a frame boundary,
  so earlier draws in the same frame keep their pixels.
- **Idle means zero.** Nothing schedules frames when nothing changes; the
  showcase idle test guards this. A regression that wakes an idle window is
  a bug, not a tuning issue.

Frugality never costs convenience: defaults must work untuned, budgets are an
optimization knob rather than a requirement, and public APIs keep their
ergonomic shapes — `TextShaper::layout` still returns `TextLayout` by value;
the sharing happens inside. Measure first, and do not add a cache that is
rarely hit — it only adds memory and invalidation bugs.
