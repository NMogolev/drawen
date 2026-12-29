# CubeX

CubeX is Drawen's pure-Rust 3D layer. It is not a game engine and not a GPU
abstraction: it is the 3D counterpart to [Paleo](PALEO.md), a small deterministic
rendering core that Drawen widgets can present, that tests can render headlessly,
and that a later GPU or scene-graph backend can replace without changing
application code.

The core renders indexed triangle meshes on the CPU, and the display list lets
a GPU backend rasterize the same scenes:

```text
math       Vec2 / Vec3 / Vec4 / Mat3 / Mat4 / Quat / Transform
   |
mesh       Vertex, Mesh, Bounds, cube / plane / sphere / cylinder /
           cone / torus / capsule / grid primitives
   |
texture    Texture (RGBA8 sRGB/linear), Sampler (wrap + filter)
   |
scene      Color, Material (Lambert / PBR / AlphaMode), lights, Fog,
           Instance, InstanceId, Node, LineList / LineSegment, Scene,
           Camera (perspective / orthographic), Ray / RayHit
   |
render     cubex::Renderer -> Frame (sRGBA, clipped, depth-tested, lit,
           shadowed, fogged, alpha-cutout, sorted transparent, lines,
           optionally supersampled)
   |
widget     CubeXView -> DrawScene { Arc<Scene>, Camera, destination }
   |
backend    software: cubex::Renderer (CPU fallback)
           wgpu:     depth-tested 3D pipeline + pooled MSAA render target
```

CubeX lives in `crates/cubex` and has no dependencies. The facade re-exports it
as `drawen::cubex` and re-exports `CubeXView` behind the `cubex` feature, which
is part of the default feature set.

## Quick start

Rendering does not need a window, a GPU, or a driver:

```rust
use drawen::cubex::{
    Camera, Color, Material, Renderer, Scene, Transform, Vec3, primitives,
};

let mut scene = Scene::new();
scene.add(
    primitives::cube(1.0),
    Transform::IDENTITY,
    Material::new(Color::from_srgb8(224, 122, 48, 255)),
);

let camera = Camera::new(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO);
let mut renderer = Renderer::new(640, 360)?;
renderer.render(&scene, &camera);

// sRGBA, row-major, four bytes per pixel.
let pixels = renderer.frame().pixels();
# Ok::<(), drawen::cubex::RenderError>(())
```

To show the same scene in a window, put a `CubeXView` in a normal widget tree:

```rust
use drawen::{
    Box as DrawenBox, CubeXView, Size, UiRuntime,
    cubex::{Camera, Color as SceneColor, Material, Scene, Transform, Vec3, primitives},
};

let mut scene = Scene::new()
    .with_background(SceneColor::from_srgb8(16, 18, 24, 255));
scene.add(
    primitives::cube(1.4),
    Transform::IDENTITY,
    Material::new(SceneColor::from_srgb8(230, 126, 48, 255)),
);

let view = CubeXView::new(
    scene,
    Camera::new(Vec3::new(3.0, 2.0, 5.0), Vec3::ZERO),
)
.with_resolution(960, 540)
.with_auto_rotate(0.35)
.with_label("Rotating 3D scene");

let mut runtime = UiRuntime::new(DrawenBox::new());
runtime.append_child(runtime.root(), view)?;
runtime.layout(drawen::Constraints::tight(
    Size::new(960.0, 540.0)?,
)?)?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

The complete native example is
`crates/drawen/examples/cubex_showcase.rs`; the headless PPM example is
`crates/cubex/examples/spinning_cube.rs`.

## Backends

CubeX is backend neutral. The display list carries a scene as data:

```rust
DisplayCommand::DrawScene {
    scene: Arc<cubex::Scene>,
    camera: cubex::Camera,
    destination: Rect,
}
```

`CubeXView::with_gpu(true)` records that command instead of drawing a cached
image. A backend that can rasterize 3D consumes it directly; a backend that
cannot, including the software renderer, renders the scene with `cubex::Renderer`
at the destination's physical size and composites the result as an ordinary
image. Application code does not branch on the backend.

The `wgpu` backend:

- renders each scene into a pooled `Rgba8UnormSrgb` color target with a
  `Depth32Float` depth buffer, sized to the destination and clamped to the
  device texture limit; when the adapter supports it, geometry renders at 4x
  MSAA and resolves into the single-sample composite texture;
- shares one camera/light uniform buffer and one instance storage buffer across
  every scene in a frame, using dynamic uniform offsets;
- performs automatic view-frustum culling (`Scene::with_frustum_culling`, on by
  default), batches opaque and alpha-cutout instances sharing the same
  `Arc<Mesh>` and texture/texture-array into single instanced `draw_indexed`
  calls, run-length batches consecutive back-to-front sorted transparent
  instances and billboards, and uses a direct full-window rendering path
  (`GpuRenderer::set_direct_scene_present`, on by default) that bypasses the
  intermediate composite pass (and `blit_retained` when no 2D HUD follows);
- exposes `GpuRenderer::set_scene_cache_budgets(SceneCacheBudgets)`,
  `GpuRenderer::scene_frame_stats() -> SceneFrameStats` (culled/drawn counts,
  opaque/transparent/shadow draw calls, triangles, `direct_present`), and
  cumulative mesh/texture upload & eviction counters in `GpuCacheStats`;
- caches mesh vertex and index buffers by `Arc<cubex::Mesh>` identity (uploading
  24-byte `CompactVertex` meshes directly with zero CPU unpacking via dedicated
  compact opaque/transparent/shadow pipelines), material textures /
  `TextureArray`s (with full mipmap chains) by `Arc` identity, and skybox
  `Cubemap`s by `Arc` identity, each with its own LRU byte budget;
- renders directional shadows into a shared `1024×1024` `texture_depth_2d_array`
  (1 map by default, or 2–4 texel-snapped cascades via `ShadowConfig::cascaded`)
  before the main pass samples it with 2×2 PCF, honoring per-material and
  per-instance `cast_shadows` / `receive_shadows` flags;
- composites the finished target into the retained frame with premultiplied
  linear blending, so scenes obey the same clip, damage, and transform rules as
  every other draw command;
- mirrors CPU shading term-for-term: per-vertex RGBA colors (`Vertex::color`)
  and texture-array layers (`Vertex::texture_layer`), cubemap skyboxes
  (`Scene::with_skybox`), ambient plus up to 8 directional, 128 point, and 32
  spot lights, four `ShadingMode`s (`Lambert`, Cook-Torrance GGX `Pbr`, `Unlit`,
  and `Baked` for voxel chunks with precomputed vertex light + optional
  directional shadows + fog), distance fog, and double-sided normal flipping
  with back-face discard.

CPU rendering remains the default and the deterministic reference. `cubex` keeps
no GPU types, and the display list keeps no backend types.

## Conventions

- Coordinates are right-handed and Y-up. A camera looks down its local negative
  Z axis.
- Clip-space depth is `0.0` at the near plane and `1.0` at the far plane, which
  matches the `wgpu` convention.
- Front faces wind counter-clockwise when viewed from outside. Back faces are
  culled unless a material is double-sided.
- `Color` stores linear RGB. `Color::from_srgb8` and `Color::to_srgb8` are the
  boundary for 8-bit sRGB values; shading happens in linear space.
- `Texture` pixels are row-major RGBA8 with the origin at the top-left
  (`uv = (0, 0)`). `Rgba8Srgb` texels convert to linear light before filtering;
  `Rgba8Linear` texels are already linear.
- `Frame` pixels are unpremultiplied sRGBA, row-major, top-left origin.
- Matrices are column-major and multiply vectors on the right (`matrix * vector`).
- The shadow map is `SHADOW_MAP_SIZE` (1024) texels square with clip depth in
  `0.0..=1.0`; receivers subtract `SHADOW_DEPTH_BIAS` (0.0025) before a 2×2
  percentage-closer comparison. Both constants are shared by every backend.

## Scene model

A `Scene` is a flat list of `Instance`s plus a background, ambient color,
directional, point, and spot lights, optional fog, and a shadow flag.

- `Instance` owns an `Arc<Mesh>`, a `Transform`, a `Material`, and an optional
  stable `InstanceId` (`with_id`). Use `Scene::add` for a mesh value,
  `Scene::add_shared` to place one mesh many times without copying vertices, or
  `Scene::add_instance` for an instance with an explicit id.
- `Node` provides a lightweight hierarchical scene graph (`Node::group`,
  `Node::mesh`, `Node::shared_mesh`, `with_transform`, `with_visible`,
  `with_child`). `Scene::add_node` / `Scene::with_node` flatten visible subtrees
  into world-space `Instance`s, so backends keep consuming the same flat list.
- `Material` has a base color, an optional `Arc<Texture>` or `Arc<TextureArray>`
  multiplied with it (`with_base_color_texture`, `with_base_color_texture_array`),
  an `AlphaMode` (`Opaque`, `Mask { cutoff }` via `with_alpha_cutoff`, or `Blend`
  — automatically selected when `base_color.alpha < 1.0`), a `ShadingMode`
  (`with_shading_mode`: `Lambert`, `Pbr`, `Unlit` via `with_unlit(true)`, or
  `Baked` via `Material::baked` for voxel chunks with precomputed sky/torch
  light and AO in `Vertex::color`, skipping dynamic light loops while keeping
  fog and optional directional shadows), `with_double_sided(true)` (flips the
  interpolated normal on back faces), and per-material shadow controls
  `with_cast_shadows(bool)` / `with_receive_shadows(bool)` (also overridable per
  `Instance` and `Node`; transparent `AlphaMode::Blend` materials never cast
  opaque shadows). Transparent instances render in a separate back-to-front
  sorted pass after opaque and alpha-cutout geometry, with depth testing on and
  depth writes off.
- `Material` also supports deterministic shaderless animation driven by
  `Scene::with_time` / `Scene::set_time`: `with_uv_offset`, `with_uv_scale`,
  `with_uv_scroll` (flowing water, lava, portals), and `with_sway(amplitude,
  frequency)` (wind-swaying foliage, grass, crops, and synchronized shadow
  sway), mirrored identically on CPU and GPU.
- `Billboard` (`BillboardMode::Spherical` and `BillboardMode::CylindricalY`) and
  `ParticleSystem` (`Particle`, `ParticleEmitter`, `Scene::add_particles`)
  render camera-facing depth-tested sprites (smoke, debris, rain) as instanced
  draws of a shared unit quad on the GPU and deterministic quads on the CPU.
- Background chunk/asset loading: `Mesh`, `CompactVertex`, `Texture`,
  `TextureArray`, `Cubemap`, and `Scene` are all `Send + Sync` plain data. Build
  chunk meshes or decode textures on `drawen::tasks::TaskPool`, deliver the
  `Arc<Mesh>` to the UI thread via `UiDispatcher`, and swap it in place with
  `CubeXView::replace_instance_mesh` / `upsert_instance`; `Renderer::last_stats`
  and `GpuRenderer::scene_frame_stats` / `cache_stats` report culling, draw
  calls, VRAM usage, and cache churn.
- `LineSegment` and `LineList` (`LineList::axes`, `LineList::grid`,
  `LineList::bounds`, `LineList::wireframe`) add unlit, depth-tested 3D line
  segments to a scene (`Scene::add_line`, `Scene::add_lines`, `Scene::with_lines`)
  for coordinate grids, axes, bounding boxes, and selection overlays on both CPU
  and GPU.
- `Material` also carries `metallic` (default `0.0`), `roughness` (default
  `1.0`), and `emissive` (default black). The defaults keep the cheap Lambert
  path byte-identical to the classic diffuse look; any non-default value opts
  into Cook-Torrance GGX specular with Smith visibility and Schlick fresnel.
  Factors clamp to `0.0..=1.0`, and shading floors roughness at `0.05`. A
  roughness-attenuated ambient specular (`F0 * ambient * (1 - roughness)`)
  stands in for an environment map so metals keep a base-tinted sheen.
- `DirectionalLight::new(direction, color)` points from the surface toward the
  light. Intensity defaults to `1.0`.
- `PointLight::new(position, color)` radiates in every direction with a
  windowed inverse-square falloff that reaches zero at `range` (default `10`).
- `SpotLight::new(position, direction, color)` aims a cone along `direction`;
  `with_cone(inner, outer)` sets the half-angles in radians (default `0.3` to
  `0.5`), fully bright inside `inner` and smooth to zero at `outer`.
- `Fog::linear(color, start, end)` and `Fog::exponential(color, density)` blend
  every shaded surface toward the fog color in linear space, unlit materials
  included. `Scene::with_fog` attaches one.
- `Scene::with_background_gradient(sky, horizon)` replaces the solid background
  with a vertical linear-space gradient, `sky` at the top and `horizon` at the
  bottom.
- `Scene::with_shadows(true)` enables one shadow map from the first directional
  light. `Scene::shadow_view_projection()` returns the orthographic light
  matrix framing every instance bounds, or `None` when no pass is needed; both
  backends derive their shadow pass from it. Shadows are off by default.
- `Camera` is built from a position and target (`Camera::new`), with
  `Camera::orbiting` around a target, or with `Camera::orthographic` /
  `with_orthographic(vertical_size)` for orthographic CAD/isometric views. It
  exposes the active `Projection`, vertical field of view, near and far planes,
  view/projection matrices, and `ray_from_viewport(uv, aspect)` for picking.
- `Ray` (`intersect_bounds`, `intersect_triangle`), `Scene::raycast`, and
  `Scene::pick` perform bounds-culled, triangle-accurate picking returning a
  `RayHit` with distance, world point, normal, triangle index, and `InstanceId`.

Meshes are validated on construction: indices must be in bounds and the index
count must be a multiple of three. `Mesh::compute_normals` derives smooth
per-vertex normals for procedurally generated geometry. For large voxel worlds
and dense chunk meshes, `Mesh::from_compact` / `Mesh::to_compact` store 24-byte
`CompactVertex` values (`[f32; 3]` position, `f16x2` UV, `sRGB8` RGBA color,
octahedral `i8x2` normal + `u16` texture layer) instead of 52-byte `Vertex`
values, cutting CPU RAM, GPU VRAM, and vertex-fetch bandwidth by more than half
while keeping all 6 cardinal voxel normals bit-exact. Textures are validated
the same way: non-zero dimensions and exactly `width * height * 4` bytes.

## Renderer

`Renderer` owns a reusable color buffer and a depth buffer. `Renderer::render`
clears both, so a frame never depends on earlier frames.

For each triangle the renderer:

1. transforms positions and normals into view space with the instance transform
   and the camera view matrix;
2. clips against the near and far planes, generating a polygon when needed;
3. culls back faces unless the material is double-sided;
4. projects and rasterizes with a depth test;
5. interpolates normals, UVs, and (when needed) view positions and shadow
   coordinates with perspective correction;
6. samples the base-color texture, then applies ambient light plus directional,
   point, and spot contributions — Lambert for default materials, Cook-Torrance
   for PBR ones — attenuated by the shadow map for the key light;
7. blends the result toward the fog color by distance.

When shadows are enabled, a depth-only pass first rasterizes every instance
into the 1024×1024 shadow map from the light's orthographic frustum; lit pixels
then compare against it with 2×2 PCF. The shadow buffer is allocated on the
first shadowed frame and reused afterwards.

`Renderer::with_supersampling(factor)` rasterizes at `factor` times the
resolution on each axis and box-downsamples in linear light, antialiasing
silhouette edges. The default `1` keeps the direct path; the logical frame size
never changes.

`Renderer::with_threads(n)` (and `CubeXView::with_threads(n)`) enables
deterministic multi-threaded CPU rasterization using `std::thread::scope` with
zero external dependencies (`0` auto-detects available parallelism, `1` stays
single-threaded). Shadow cascades, skybox clearing, opaque and transparent
triangles (via disjoint scanline bands), and supersample downsampling all run
in parallel and produce bit-identical frames to single-threaded rendering.

The renderer is deterministic: the same `Scene` and `Camera` produce the same
frame on the same platform, regardless of thread count. There is no sampling
jitter or hidden state.

## The `CubeXView` widget

By default `CubeXView` renders the scene into an offscreen frame at a fixed
resolution and caches the result as a `RasterImage`. Painting records one image
draw, so the software rasterizer only runs when the scene, camera, or resolution
changes.

- `CubeXView::new(scene, camera)` renders at 640 by 360 by default.
- `with_resolution`, `with_fit`, `with_background`, `with_label`,
  `with_auto_rotate`, `with_supersampling`, `with_gpu`, `with_camera_mode`,
  `with_first_person`, `with_fixed_step`, and `with_max_fixed_substeps` are
  chainable builders. `with_supersampling(2)` antialiases the cached CPU frame
  at four times the render cost; GPU mode ignores it because the backend
  applies its own MSAA.
- `with_gpu(true)` records a `DrawScene` at the widget's own bounds, so a 3D
  backend renders at the live size and camera aspect. The cached `image()`
  remains the last CPU frame and is not updated while GPU mode is on.
- `update(|scene, camera| ...)` mutates both values and refreshes the CPU cache
  in one step. For incremental chunk/entity updates without touching unrelated
  `Arc<Mesh>` GPU cache entries, use `replace_instance_mesh(id, mesh)`,
  `upsert_instance(instance)`, `remove_instance(id)`, or `update_camera(...)`
  (which avoids cloning the `Arc<Scene>`).
- `CameraMode::Orbit` (default): pointer drags orbit the camera around its
  target, and the wheel zooms (moving the camera distance in perspective mode
  or scaling `vertical_size` in orthographic mode) between 0.5 and 50 world
  units. Auto-rotation pauses while dragging.
- `CameraMode::FirstPerson(FirstPersonConfig)`: clicking acquires native pointer
  lock (`WindowCommand::SetPointerLock(true)` -> `WindowAction::SetPointerLock`
  in `winit`), relative mouse deltas arrive as `InputEvent::PointerMotion` to
  steer yaw/pitch, WASD + Space/Shift move the camera, and Escape or focus loss
  releases the lock (emitting `pointer_lock_changed()`).
- `with_fixed_step(step)` runs a clamped fixed-timestep accumulator inside
  `advance_animation` and emits `fixed_tick() -> Signal<FixedTick>` at frame
  boundaries via `deliver_deferred`.
- `CubeXView::pick(position)` runs triangle-accurate picking under widget-local
  coordinates, and the user-only signals `hovered() -> Signal<Option<InstanceId>>`
  and `clicked() -> Signal<InstanceId>` report hover transitions and non-drag
  clicks on instances with stable ids.
- `advance_animation` drives auto-rotation through the normal runtime animation
  path, so hidden windows and reduced-motion handling behave like every other
  visual animation.

The widget never opens a window, spawns a thread, or calls a platform API. It is
UI-thread-only, like every other retained widget.

## Scope and limits

CubeX renders opaque, alpha-cutout, and back-to-front sorted transparent
triangles plus unlit depth-tested 3D lines with textures, Lambert and
Cook-Torrance PBR shading, directional/point/spot lights, one directional shadow
map, distance fog, gradient backgrounds, perspective and orthographic cameras,
triangle-accurate raycasting/picking, a flattening `Node` hierarchy, and
antialiasing (4x MSAA on the GPU, opt-in supersampling on the CPU). It still has
no skeletal animation, GPU instancing fast path, or environment maps. The
software rasterizer is tuned for correctness and small interactive scenes, not
for large scenes or high frame rates.

The GPU backend removes CPU rasterization from the frame path for
`with_gpu(true)` views and mirrors the CPU shading term-for-term, so the same
scene reads the same on either backend. Metals rely on a roughness-attenuated
ambient specular instead of a real environment map; shadow mapping covers one
directional light with a constant bias, so grazing angles can still show acne
or peter-panning. Use it for small deterministic previews, tools, and tests,
not production rendering.

Those are layer boundaries, not game-engine decisions. A game can be built on
top of CubeX, but the crate deliberately does not provide a game loop, an entity
system, input mapping, physics, or asset loading. Later layers can add
transparency and a scene graph without changing the application-facing
contract: a scene yields instances with a mesh, a transform, and a material.

## Testing

- `cargo test -p cubex` covers math, meshes, primitives, cameras, textures, and
  the rasterizer, including depth ordering, culling, clipping, lighting, PBR
  specular, point/spot falloff, shadow casting, fog, gradient backgrounds,
  supersampling, and determinism.
- `cargo test -p drawen-widgets --features cubex` covers `CubeXView` layout,
  painting, resolution changes, supersampling, animation, and GPU-mode
  recording.
- `cargo test -p drawen-software` covers the CPU `DrawScene` fallback.
- `cargo test -p drawen-wgpu` includes headless scene-pipeline tests that read
  back lit, emissive, point-lit, shadowed, fogged, gradient, and MSAA-resolved
  frames, plus texture-cache eviction; they skip themselves when no adapter is
  available.
- `cargo run -p cubex --example spinning_cube` writes a PPM sequence to
  `target/cubex-cube/` without extra dependencies.
- `cargo run -p drawen --example cubex_showcase` opens the native window with
  the full shading stack: PBR metal and plastic, a textured cube, an emissive
  orb, point and spot lights, shadows, fog, and a gradient sky.
