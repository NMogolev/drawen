<p align="center">
  <img src="pic/Drawenico.png" width="160" alt="The Drawen logo: a red angular arrow emblem on a dark rounded square">
</p>

# Drawen

[![CI](https://github.com/NMogolev/drawen/actions/workflows/ci.yml/badge.svg)](https://github.com/NMogolev/drawen/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/drawen.svg)](https://crates.io/crates/drawen)
[![docs.rs](https://img.shields.io/docsrs/drawen.svg)](https://docs.rs/drawen)

**Drawen** is a Rust UI toolkit for native desktop applications that takes
"draw once, inspect anywhere" literally. It combines a retained widget tree,
backend-neutral display lists, a CSS-flavoured stylesheet language with
opinions, docking and workspaces, accessibility, media and browser surfaces,
and — yes — a real little 3D engine that runs in tests without a GPU.

The whole tree is testable headlessly: the same widgets can render
deterministically to a pixel buffer on a build server, present through `wgpu`
in a native `winit` window, or paint through the experimental Vulkan-only
`ember` executor. No display server, no second event loop, no React hooks in
Rust, no browser engine required.

<p align="center">
  <img src="pic/style_lab.png" width="1000" alt="The Drawen Style Lab overview: feature summary, badges, and a live theme palette">
</p>

*The bundled Style Lab example: one native window showing off the widget
gallery, vector graphics, theming, docking, media, and the 3D toys.*

## Contents

- [Why Drawen?](#why-drawen)
- [Quick start](#quick-start)
- [Features](#features)
- [3D with CubeX](#3d-with-cubex)
- [Screenshots](#screenshots)
- [Common recipes](#common-recipes)
- [Workspace](#workspace)
- [Optional features](#optional-features)
- [Media capabilities](#media-capabilities)
- [Background playback](#background-playback)
- [Current limits](#current-limits)
- [Examples](#examples)
- [Documentation](#documentation)
- [Using an AI assistant](#using-an-ai-assistant)
- [Platform support](#platform-support)
- [Requirements](#requirements)
- [Development](#development)
- [License](#license)

## Why Drawen?

Because desktop apps deserve better than choosing between a 400 MB runtime and
hand-rolling every text field. Drawen is built around one small architecture
and a pile of practical batteries:

```text
application state ──▶ Property<T> / Signal<T>
                             │
                             ▼
                 retained widget tree + DSS styles
                             │
                    layout ──▶ DisplayList
                             │
          ┌──────────────────┼───────────────────┐
          ▼                  ▼                   ▼
   software renderer      wgpu backend      ember (Vulkan)
   pixels / PNG / CI      native window     native window
```

- **Deterministic by default.** Headless snapshots need no X11, Wayland, or
  GPU. If you can run `cargo test`, you can test your UI.
- **Native where it counts.** One widget tree, typed signals, real text shaping,
  keyboard navigation, focus, accessibility, drag-and-drop, and system
  integration.
- **Styled without a browser.** DSS covers selectors, variables, `@media`,
  gradients, transitions, `@keyframes`, transforms, shadows, backdrop blur, and
  liquid glass — as a typed subset, not a CSS interpreter.
- **Batteries included.** Text editors, virtual tables, code/markdown/diff
  views, plots, docking workspaces, a terminal, media playback, SQL, local IPC,
  desktop OS services, an agent bridge, and CubeX 3D.
- **Frugal on purpose.** Localized damage, retained paint lists, bounded caches,
  no idle frame loop, and workers that deliver plain data to the UI thread.

## Quick start

### Build a UI and paint it headless

Add the facade crate:

```text
cargo add drawen
```

Create a tree, lay it out, paint it, and write a PNG — no window required:

```rust
use drawen::{
    prelude::*,
    software::{PixelBuffer, SoftwareRenderer},
};

fn main() -> Result<(), std::boxed::Box<dyn std::error::Error>> {
    let mut runtime = UiRuntime::build(
        Container::new().with_theme_background(ThemeColor::Background),
        |root| {
            root.add_with(Button::new(), |button| {
                button.add(Text::label("Hello, Drawen"));
            });
        },
    );

    runtime.resize(Size::new_clamped(320.0, 180.0))?;
    let display_list = runtime.paint_display_list();

    let mut pixels = PixelBuffer::new(320, 180)?;
    SoftwareRenderer.render(&display_list, &mut pixels)?;
    pixels.write_png("target/drawen.png")?;
    Ok(())
}
```

Run the complete interactive version from a workspace checkout:

```text
cargo run -p drawen --example headless_tutorial
```

`headless_tutorial` also dispatches synthetic pointer events and counts clicks,
so it demonstrates the whole retained pipeline without a display server.

### Put the same tree in a native window

Add the `winit` adapter beside the facade:

```text
cargo add drawen drawen-platform-winit
```

`RuntimeApp` handles resize, input dispatch, redraw, window commands, clipboard,
frame damage, reduced motion, and background ticks. A real application is
usually just this:

```rust
use drawen::prelude::*;

fn main() -> Result<(), drawen_platform_winit::RunError> {
    let runtime = UiRuntime::build(
        Container::new().with_theme_background(ThemeColor::Background),
        |root| {
            root.add_with(Button::new(), |button| {
                button.on(Button::activated, |()| println!("Clicked"));
                button.add(Text::label("Click me"));
            });
        },
    );

    drawen_platform_winit::run(RuntimeApp::new(
        "Drawen",
        Size::new_clamped(480.0, 280.0),
        runtime,
    ))
}
```

```text
cargo run -p drawen --example minimal_window
```

The event loop still has one simple shape if you want to own it directly:
resize means **layout**, input means **dispatch**, a widget request means
**request redraw**, and `redraw` means **paint**. Widgets never create a second
window, event loop, timer thread, or platform handle. Use `RuntimeApp` for the
standard loop, `AppHost` + `HostedApp` to override one or two callbacks, or
`WindowApplication` directly when you want the keys. See `minimal_window`,
`stateful_app`, `system_scheme`, and `background_tasks`.

## Features

### UI model and reactivity

- **Retained widget tree.** Stable widget nodes own layout, paint, focus, and
  invalidation state. `WidgetId`s survive insertions and moves; typed downcasts
  reach concrete widgets without rebuilding the tree.
- **Capture, target, and bubble events.** Pointer capture, keyboard focus and
  roving tabindex, pointer lock, IME, and typed signals behave the same across
  every backend.
- **Typed signals and properties.** `Signal<T>` is user intent,
  `Property<T>` is state, and thin one-way/two-way bindings wake localized
  damage without manual dirty flags. `batch` coalesces bursts; equal writes are
  silent.
- **Composition without a VDOM.** `NodeScope` builds trees inline, `Visibility`
  (`Show`) and `Switcher` toggle views without recreating widgets, and
  `sync_children` reconciles keyed dynamic lists. `Stratagem` recipes and cheap
  `Gem` values reuse widget compositions with compile-time-checked typed slots.
- **Custom widgets made safe.** `drawen-custom-widget` provides `CustomWidget`,
  `PressTracker`, and `ComponentBuilder`/`BindingBag` so hand-written controls
  cannot leak pointer captures, mis-size layout, or break deferred signal
  delivery.
- **Accessibility.** Semantic roles, names, states, actions, text selection, and
  an AccessKit bridge.

### Styling and visual system

- **DSS stylesheets.** Type, id, class, state, and custom pseudo-class
  selectors; descendant and child combinators; structural pseudo-classes;
  `:not()`/`:is()`; scoped custom properties (`--*`); `var()`; `calc()`;
  `!important`; `@media` (`prefers-color-scheme`, `prefers-reduced-motion`,
  `min-width`, `max-width`); and the usual cascade.
- **A richer visual vocabulary.** Per-corner radii and squircle corners,
  per-side borders, margins, gradients in sRGB/OKLab, multi-layer and inset
  shadows, analytic elevation, group opacity, rounded clips, transforms,
  `transition`, `@keyframes`/`animation`, backdrop blur/saturate/brightness, and
  liquid-glass refraction/chromatic dispersion.
- **Themes that follow the desktop.** `LightTheme`, `DarkTheme`, and
  `SystemTheme` resolve semantic tokens; the winit adapter's opt-in
  `system-scheme` feature tracks the XDG portal, Omarchy/Qt/KDE palettes, macOS
  colors, and the Windows preference/accent without polling.
- **Motion that respects people.** Easing curves, springs, style transitions,
  hidden-window freezing, and automatic settlement under reduced motion. An
  idle window records no frames.

### Text and fonts

- **Real text shaping.** HarfRust shaping, bidirectional layout, grapheme-aware
  editing, wrapping, caret hit-testing, selection geometry, and rich text spans,
  links, and inline vector icons.
- **Font handling like Qt.** `Font` requests resolve through `FontDatabase`;
  the Ubuntu family is always bundled, 58 extra families (199 faces total) ship
  as optional feature packs, and system fonts can be discovered lazily with
  locale-aware fallback for Han, Arabic, Indic, Thai, and emoji.
- **Text controls.** `TextField`, `TextEdit`, `PasswordField`, `SearchField`,
  `PinInput`, `NumberInput`, selectable text, undo/redo, placeholders, and
  context menus.

### Widgets, tooling, and data views

- **Controls and layout.** Buttons, toggles, checkboxes, radios, sliders,
  ranges, knobs, dials, ratings, pickers, tags, chips, multi-select, combo
  boxes, autocomplete, date/time pickers, calendars, forms, steppers, wizards,
  accordions, expanders, toolbars, status bars, splitters, and
  `Row`/`Column`/`Grid`/`Wrap`/`Stack`/`Masonry`/`FlowView` layout primitives
  with an opt-in flex contract.
- **Large collections.** `ScrollView`, `ListView`, `VirtualList`, `VirtualTable`,
  `TreeView`, `TreeTable`, `StructuredTree`, `ReorderableList`, and selection
  models over application-owned data.
- **Developer tooling.** `CodeView` with syntax highlighting and line numbers,
  `MarkdownView`, `DiffView` with bounded Myers diff, `LogView`, `ConsoleView`,
  `Terminal`/`PtyView`, `JsonView`, `PropertyGrid`/`Inspector`, `ImageViewer`,
  `MiniMap`, `NodeGraph`, `Timeline`, `QrCode`, `GradientEditor`, and `Canvas`.
- **Analytics.** `Plot` (line, scatter, area, bubble), `Sparkline`, `BarChart`,
  `Histogram`, `PieChart`, `Gauge`, `RadialProgress`, `Heatmap`,
  `CalendarHeatmap`, `Legend`, and `Waveform`.
- **Navigation and overlays.** `Sidebar`, `NavigationRail`,
  `NavigationSplitView`, `Breadcrumbs`, `Pagination`, `TabBar`, `MenuBar`,
  `Menu`, `ContextMenu`, `Tooltip`, `Popover`, `Modal`/`Dialog`,
  `CommandPalette`, `ToastHost`, `Drawer`, `BottomSheet`, `DropZone`, and
  `SplitButton` — all sharing the runtime overlay layer.
- **Docking and workspaces.** A serializable layout model with split panels,
  tabs, floating windows, MDI documents, drag previews, keyboard navigation, and
  versioned JSON persistence. Custom undecorated windows use `WindowFrame` and
  `TitleBar`.

### Desktop integration, IPC, and OS services

- **Platform capabilities.** Clipboard (text, image, files, MIME), native file
  dialogs, OS notifications, tray icons and native menus, multi-window
  management, system theme events, wheel/pinch/rotation/touch input, OS file
  drops, internal drag-and-drop with previews, and custom window chrome.
- **`drawen-os`.** Standard app paths, streaming child processes, filesystem
  watching, OS trash, secret storage, autostart, sleep inhibition/power status,
  and on-demand CPU/RAM/disk snapshots — each behind an opt-in feature and each
  with a deterministic `Memory*` test double.
- **`drawen-ipc`.** Local Unix-socket/named-pipe IPC, bounded length-prefixed
  framing, one-way events, correlated RPC, bounded pub-sub, single-instance
  argument handoff, and a `UiDispatcher` bridge. `InMemoryBus` runs the same
  code headlessly.

### Media, browser, and data

- **Pure-Rust Paleo media.** In-process H.264, HEVC, VP9, AV1 video; AAC-LC,
  ALAC, FLAC, MP1/MP2/MP3, Vorbis, Opus, PCM, and ADPCM audio; optional platform
  hardware decoding with software fallback; and an `ffmpeg` command-line
  backend when you want whatever the local toolchain supports.
- **Media widgets and lifecycle.** `Video`, `AudioPlayer`, `AnimatedImage`, a
  YouTube-style overlay, native transport controls, `MediaDirector` visibility
  policy, and background audio after the last window closes.
- **Browser surfaces.** `drawen-browser` defines shared-texture embedding with
  platform Servo interop crates for Windows, Linux, and macOS.
- **SQL.** `drawen-sql` provides a Qt-shaped contract over values, prepared
  statements, schema/key inspection, transactions, and bounded `QueryModel`
  snapshots; `drawen-sql-gluesql` is a pure-Rust in-memory backend.
- **Background work.** `TaskPool` with cooperative cancellation and progress
  delivers owned plain data back to the UI thread through `UiDispatcher`; the
  UI tree never leaves its thread.
- **LLM agent bridge.** `drawen-agent` exposes the semantic tree as compact
  text/JSON and executes clicks, typing, and focus changes through the real
  accessibility path — over stdio-like headless loops or a loopback TCP server.

## 3D with CubeX

CubeX is Drawen's pure-Rust 3D layer: a small deterministic renderer that lives
in the same widget tree as everything else. It is not a game engine — it is the
3D counterpart to Paleo. Build a scene from meshes and a camera, render it
headlessly in a test, or drop it into a `CubeXView` and let the GPU handle the
live window. The application code does not branch on the backend.

<p align="center">
  <img src="pic/3D1.png" width="1000" alt="A Minecraft-style voxel diorama rendered by CubeX on wgpu: a cabin with a red roof, trees, lanterns, and a pond on a floating grass island">
</p>

<p align="center">
  <img src="pic/3D2.png" width="1000" alt="Another view of the CubeX voxel diorama showing the cabin, tree, and shadowed island from a different camera angle">
</p>

*The Style Lab's 3D page: a Minecraft-style voxel diorama with a texture array,
baked ambient occlusion, shadows, fog, transparent water, and 4x MSAA on
`wgpu` — with automatic CPU fallback.*

Render a scene without a window, GPU, or driver:

```rust
use drawen::cubex::{Camera, Color, Material, Renderer, Scene, Transform, Vec3, primitives};

fn main() -> Result<(), drawen::cubex::RenderError> {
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
    assert_eq!(pixels.len(), 640 * 360 * 4);
    Ok(())
}
```

In a window, `CubeXView::new(scene, camera)` is just another retained widget:

- **Camera modes.** Orbit drag + wheel zoom by default; opt into first-person
  WASD/mouse look with native pointer lock and Escape release.
- **Interaction.** Triangle-accurate `pick()`, plus `hovered()` and `clicked()`
  signals carrying stable `InstanceId`s.
- **Animation.** Auto-rotate runs through the normal runtime animation path;
  `with_fixed_step(...)` emits `fixed_tick()` for simulation code.
- **Incremental updates.** `replace_instance_mesh`, `upsert_instance`,
  `remove_instance`, and `update_camera` avoid rebuilding unrelated GPU cache
  entries while chunks or entities change.
- **CPU or GPU rendering.** The default caches a deterministic CPU frame at a
  fixed resolution (with optional supersampling and deterministic multi-threaded
  scanline bands). `with_gpu(true)` records a backend-neutral `DrawScene`; `wgpu`
  rasterizes it live at the destination size with 4x MSAA when supported, and
  software backends fall back to CubeX on the CPU. Application code does not
  branch.

What is in the box:

- **Geometry.** Indexed `Mesh` with validation and smooth normals; cube, plane,
  sphere, cylinder, cone, torus, capsule, and grid primitives; a flattening
  `Node` hierarchy; and 24-byte `CompactVertex` meshes for large voxel worlds
  (cutting CPU and GPU vertex bandwidth by more than half).
- **Materials and lighting.** Lambert, Cook-Torrance GGX PBR, unlit, and baked
  voxel shading; per-vertex colors; base-color textures, texture arrays with
  mipmaps, and cubemap skyboxes; emissive, metallic, roughness, and
  double-sided surfaces; alpha cutout and sorted transparency; ambient plus up
  to 8 directional, 128 point, and 32 spot lights.
- **Atmosphere and depth.** Linear/exponential fog, gradient backgrounds,
  directionally shadowed scenes (1 map by default, or 2–4 texel-snapped
  cascades), 2×2 PCF sampling, depth testing, near/far clipping, frustum
  culling, and deterministic multi-threaded CPU rasterization.
- **GPU efficiency.** Persistent per-frame uniforms, instanced batching by
  `Arc<Mesh>`/texture identity, cached vertex/index buffers and textures with
  LRU byte budgets, pooled render targets, and premultiplied linear compositing
  into the retained frame.
- **Lines and picking.** Depth-tested 3D line lists for axes, grids, bounds,
  and wireframes; `Camera::ray_from_viewport`, `Scene::raycast`, and `Scene::pick`.

Limits, stated honestly: CubeX is for deterministic previews, tools, and small
interactive scenes, not production rendering. It has no skeletal animation,
environment maps (metals get a roughness-attenuated ambient specular), game
loop, entity system, physics, or asset loader. Shadow maps cover directional
lights and use a constant bias, so extreme grazing angles can still show acne or
peter-panning. The software rasterizer targets correctness and small scenes, not
huge worlds or high frame rates. See [docs/CUBEX.md](https://github.com/NMogolev/drawen/blob/main/docs/CUBEX.md)
for the full contract.

Run the demos:

```text
cargo run -p drawen --example cubex_showcase
cargo run -p drawen --example style_showcase          # 3D page: voxel diorama
cargo run -p cubex --example spinning_cube            # headless PPM frames
```

## Screenshots

All screenshots are real frames from the bundled **Style Lab** and **Studio**
examples. The Style Lab (`style_showcase`) is a laboratory of every page; the
Studio (`studio_showcase`) is a believable little app built from real widgets.

### Text editing and inputs

![The Style Lab text and choice pages: a single-line field, multiline editor, selectable label, checkbox, and switch](pic/text.png)

`TextField` and `TextEdit` share grapheme-aware navigation, selection, undo,
and clipboard behavior, with fallback shaping for missing scripts. Selectable
`Text` copies through the retained tree to the native OS clipboard, and every
choice control reads the same semantic theme.

### Vector graphics

![Vector paths and primitives: a cubic Bézier aurora scene, arcs, caps and dashes, and NonZero versus EvenOdd fill rules](pic/vector.png)

`Path` and the vector display commands cover cubic Béziers, arcs, ellipses,
styled lines with caps and dashes, fill rules, rounded and path clips, and
image filters. The same commands render sharply across the software, `wgpu`,
and Vulkan backends with no raster assets.

### Analytics and trends

![Sparkline, BarChart, and Histogram widgets over plain data](pic/charts.png)

`Plot`, `Sparkline`, `BarChart`, and `Histogram` turn plain data into compact
dashboards. Bars and buckets expose a typed `selected()` property and emit
`changed()` only on user picks; cloneable handles replace series, bars, and
buckets without rebuilding the widget tree.

### Overlays, toasts, and the command palette

![Queued toast notifications, a modal command palette, and a split button](pic/command_palette.png)

`ToastHost` stacks transient notifications in any window corner. `Modal` and
`CommandPalette` share the runtime overlay layer, trap sequential focus, and
dismiss on Escape or a scrim click. `SplitButton` keeps the default action on
the main segment and opens a floating `Menu` from the arrow.

### Media players

![Video playback with native transport controls](pic/player.png)

`Video` and `AudioPlayer` ship configurable native controls: transport,
scrubbable timeline, volume, and playback rate; `Video` also emits a fullscreen
request signal. Both share `PlayerTheme` and `PlayerBehavior`, and the previews
run on local frames and manual clocks, so they need no decoder or external
media file.

### Trees and tooling surfaces

![TreeView with expandable branches and a selected node](pic/treeview.png)

`TreeView` renders expandable branches over plain data. Selection addresses
stable node ids, so it survives expanding, collapsing, and replacing the roots.
`TreeTable`, `PropertyGrid`/`Inspector`, `LogView`, `DiffView`, and `MarkdownView`
follow the same pattern: retained widgets over application-owned data.

![MarkdownView rendering headings, lists, inline emphasis, a quote, and a fenced code block](pic/mdtool.png)

`MarkdownView` shapes a bounded block cache and emits `link_activated(url)` as
user intent — the application owns the document and the navigation.

### Agent and inspection views

![Compact semantic tree report from the drawen-agent bridge](pic/uinspector.png)

The `drawen-agent` bridge prints the laid-out semantic tree as compact text:
ids, roles, focus, states, and bounds. An LLM can capture the tree, address a
node by id, and send input through the same dispatch path as a window, with no
display server involved.

### 3D scenes

The CubeX voxel diorama screenshots live in [3D with CubeX](#3d-with-cubex)
above — one more click away, and worth it.

Run the galleries yourself:

```text
cargo run -p drawen --example style_showcase
cargo run -p drawen --example studio_showcase
```

Both accept `--snapshot` to write their pages to `target/showcase` and
`target/studio` without opening a window.

## Common recipes

The canonical snippets live in
[`docs/RECIPES.md`](https://github.com/NMogolev/drawen/blob/main/docs/RECIPES.md)
— 44 of them, from buttons to frosted modals. Start there instead of inventing
a second architecture:

- **Button with text** — `Button` is a single-child surface; append a `Text`.
- **Form and `TextField`** — hold the submitted value in application state and
  subscribe to `changed()`.
- **Application state and signals** — plain Rust state or `Property` cells, one
  signal subscription, one paint invalidation. See `stateful_app` and
  `bound_app`.
- **Stylesheet** — `UiEnvironment::from_dss`, `Styled`, and runtime-owned
  `:hover`/`:focus`; use runtime class/state setters for state-driven styling.
- **Scrolling and virtual lists** — `ScrollView`, `ListView`, `VirtualList`,
  `VirtualTable`.
- **Docking workspace** — `WorkspaceLayout` plus `DockArea`.
- **Reusable compositions** — `Stratagem` recipes placed as `Gem` values with
  typed slots and per-instance forks.
- **Video and audio** — `Video` / `VideoPlayer` with a YouTube-style overlay and
  `AudioPlayer` with cover art, transport, shuffle, and repeat. Both share
  `PlayerTheme`, `PlayerBehavior`, and plain control sets; `Video::open_paleo`,
  `open_paleo_hardware`, `open_paleo_audio`,
  `open_paleo_audio_hardware`, and the FFmpeg command-line path select the
  backend.
- **3D scene** — `CubeXView` presents a `cubex::Scene` from a `cubex::Camera`.
  Build the scene from `primitives`, indexed `Mesh` values, or a `Node`
  hierarchy; pointer drags orbit and the wheel zooms, or switch to first-person
  mode. The default path caches a deterministic CPU frame;
  `with_gpu(true)` lets the GPU rasterize it live.
- **Desktop services** — `drawen-os` for paths, child processes, filesystem
  watching, trash, secrets, autostart, power, and system info — with `Memory*`
  doubles for tests.
- **Single instance and local IPC** — `drawen-ipc` endpoints, framed messages,
  RPC/pub-sub, and `acquire_single_instance_for_ui` handoff.
- **Follow the desktop theme** — enable the winit adapter's `system-scheme`
  feature and install `SystemTheme::from_scheme` from `color_scheme_changed`.

### Why `Button::new()` takes no text

`Button` is a clickable surface with exactly one runtime-owned child. It accepts
any content, not only a label. The canonical form is:

```rust
let button = runtime.append_child(runtime.root(), Button::new())?;
runtime.append_child(button, Text::label("Save"))?;
```

This is why there is no `Button::new("Save")`: a button can contain a `Text`, a
`Row` with an icon, a spinner, or a composed custom widget. Appearance belongs
to the button; content belongs to its child.

## Workspace

Applications normally depend on the `drawen` facade crate. The lower-level
crates remain available for headless tests, custom backends, and smaller
binaries.

| Crate | Purpose |
| --- | --- |
| [`drawen`](https://crates.io/crates/drawen) | Public facade: runtime, widgets, renderers, platform contracts |
| [`drawen-core`](https://crates.io/crates/drawen-core) | Geometry, constraints, colors, input data, and IDs |
| [`drawen-render`](https://crates.io/crates/drawen-render) | Display lists, paint contracts, fonts, and text shaping |
| [`drawen-signals`](https://crates.io/crates/drawen-signals) | UI-thread signals, subscriptions, and `Property<T>` value cells |
| [`drawen-ui`](https://crates.io/crates/drawen-ui) | Retained tree, layout lifecycle, event routing, themes, DSS |
| [`drawen-widgets`](https://crates.io/crates/drawen-widgets) | Standard layout, control, tooling, and media widgets |
| [`drawen-custom-widget`](https://crates.io/crates/drawen-custom-widget) | Safe custom-widget abstractions, `PressTracker`, and typed stratagem components (`drawen::custom_widget`) |
| [`drawen-software`](https://crates.io/crates/drawen-software) | Deterministic software renderer and test support |
| [`drawen-tasks`](https://crates.io/crates/drawen-tasks) | Worker pool, cancellation, progress, and the UI-thread dispatcher |
| [`drawen-ipc`](https://crates.io/crates/drawen-ipc) | Local IPC endpoints, bounded framing, RPC, pub-sub, single-instance handoff |
| [`drawen-os`](https://crates.io/crates/drawen-os) | Desktop OS services: paths, processes, watching, trash, secrets, autostart, power, system info |
| [`drawen-sql`](https://crates.io/crates/drawen-sql) | Driver-neutral SQL values, records, queries, and table snapshots |
| [`drawen-sql-gluesql`](https://crates.io/crates/drawen-sql-gluesql) | Pure-Rust in-memory GlueSQL backend for `drawen-sql` |
| [`drawen-agent`](https://crates.io/crates/drawen-agent) | Graphics-free observation and control of the UI for LLM agents |
| [`drawen-wgpu`](https://crates.io/crates/drawen-wgpu) | GPU display-list and 3D scene renderer |
| [`drawen-vulkan`](https://crates.io/crates/drawen-vulkan) | Experimental Vulkan display-list renderer built on ember |
| [`drawen-ember`](https://crates.io/crates/drawen-ember) | Lean experimental Vulkan context, swapchain, and frame lifecycle; imports as `ember` |
| [`cubex`](https://crates.io/crates/cubex) | Pure-Rust 3D math, meshes, cameras, materials, shadows, and CPU/GPU-neutral scene rendering |
| [`drawen-platform`](https://crates.io/crates/drawen-platform) | Platform-independent window and event contracts |
| [`drawen-platform-winit`](https://crates.io/crates/drawen-platform-winit) | Native `winit` window adapter, system theme, notifications, dialogs, tray |
| [`drawen-workspace`](https://crates.io/crates/drawen-workspace) | Persistent docking and document layouts |
| [`drawen-director`](https://crates.io/crates/drawen-director) | Optional media lifecycle and presentation policy |
| [`drawen-browser`](https://crates.io/crates/drawen-browser) | Browser surface and Servo integration layer |
| [`drawen-servo`](https://crates.io/crates/drawen-servo) | Platform selection for Servo shared-texture interop |
| [`drawen-servo-windows`](https://crates.io/crates/drawen-servo-windows) | Windows DXGI shared-texture interop |
| [`drawen-servo-linux`](https://crates.io/crates/drawen-servo-linux) | Linux Vulkan dmabuf/EGL shared-texture interop |
| [`drawen-servo-macos`](https://crates.io/crates/drawen-servo-macos) | macOS IOSurface shared-texture interop |
| [`paleo`](https://crates.io/crates/paleo) | Pure-Rust container demuxing, audio decoding, and the video decoder contract |
| [`paleo-h264`](https://crates.io/crates/paleo-h264) | Pure-Rust H.264 decoding backend |
| [`paleo-hevc`](https://crates.io/crates/paleo-hevc) | Pure-Rust HEVC decoding backend |
| [`paleo-vp9`](https://crates.io/crates/paleo-vp9) | Pure-Rust VP9 decoding backend |
| [`paleo-av1`](https://crates.io/crates/paleo-av1) | Pure-Rust AV1 decoding backend |
| [`paleo-hw`](https://crates.io/crates/paleo-hw) | Optional platform hardware decoders (Media Foundation, VA-API, VideoToolbox) |
| [`paleo-video`](https://crates.io/crates/paleo-video) | Codec selection across software and hardware backends |
| [`paleo-player`](https://crates.io/crates/paleo-player) | One-object player: demux, decode, audio output, and clock |
| [`paleo-audio`](https://crates.io/crates/paleo-audio) | Audio output, PCM conversion, and playback clock |

## Optional features

The facade separates the headless core from the GPU, browser, media, OS, and 3D
stacks:

| Feature | Default | Enables |
| --- | --- | --- |
| `gpu` | yes | `drawen::gpu` and the `wgpu` renderer |
| `gpu-vulkan` | no | `drawen::vulkan` and the experimental ember Vulkan renderer; does not imply `gpu`, so `--no-default-features --features gpu-vulkan` builds without wgpu |
| `browser` | yes | `drawen::browser` and Servo shared-texture surfaces; implies `gpu` |
| `cubex` | yes | `drawen::cubex` and `CubeXView`, the CPU/GPU 3D scene surface |
| `media` | yes | `Video`, `AnimatedImage`, `PaleoSession`, and the media contracts |
| `audio` | no | `AudioPaleoSession`, `AudioPlayer`, and the `cpal` output device; implies `media` |
| `hardware` | no | Platform video decoders (`Video::open_paleo_hardware`, `open_paleo_audio_hardware`) with software fallback; implies `media` |
| `director` | no | `MediaDirector` playback policy; implies `media` |
| `ipc` | no | `drawen::ipc`: local IPC, framing, RPC, pub-sub, single-instance handoff, UI bridge |
| `ipc-json` | no | JSON codecs and JSON RPC helpers; implies `ipc` |
| `os` | no | Base `drawen::os` services (`paths`, `process`, `env`) |
| `os-open` | no | Open URLs/files and reveal items in the file manager; implies `os` |
| `os-watch` | no | Native debounced filesystem watching; implies `os` |
| `os-trash` | no | Move files/folders to the OS trash; implies `os` |
| `os-secrets` | no | System credential storage; implies `os` |
| `os-autostart` | no | Login/autostart registration; implies `os` |
| `os-power` | no | Sleep inhibition and on-demand power status; implies `os` |
| `os-system-info` | no | On-demand CPU, memory, and disk snapshots; implies `os` |
| `os-all` | no | Every optional OS service; implies `os` |
| `agent` | no | `drawen::agent`, the LLM agent bridge over the semantic tree |
| `agent-serve` | no | The bridge's loopback JSON-lines TCP endpoint; implies `agent` |
| `fonts-sans` | no | 20 extra sans families (Inter, Roboto, Open Sans, …) |
| `fonts-serif` | no | 13 extra serif families |
| `fonts-mono` | no | 11 extra monospace families |
| `fonts-display` | no | 14 display/decorative families |
| `fonts-all` | no | All 58 extra families (59 families / 199 faces including Ubuntu) |

A headless application can drop the GPU, Servo, Paleo, and CubeX widget
features:

```text
cargo add drawen --no-default-features
```

Add opt-in playback policy, audio, hardware decoding, IPC, or desktop services
on top of the defaults:

```text
cargo add drawen --features audio,director,hardware
cargo add drawen --features ipc,ipc-json,os-all
cargo add drawen --features fonts-all
```

The FFmpeg command-line backend is available through `Video::open` whenever
`media` is enabled; it does not add a separate build feature. It does require
external `ffmpeg` and `ffprobe` executables at run time.

GPU and browser APIs expose `wgpu` device and texture types. Use the re-export
`drawen::gpu::wgpu` (also available as `drawen::browser::wgpu`) instead of adding
a direct `wgpu` dependency, so the types always match the version Drawen uses.

## Media capabilities

There is no single "media player" switch. Pick the path that matches the file,
the platform, and whether audio must be real.

| Entry point | Feature | Video | Audio | External requirements | Important limits |
| --- | --- | --- | --- | --- | --- |
| `Video::open_paleo` | `media` | H.264, HEVC, VP9, AV1 | none | None; pure Rust and in-process | Bounded synchronous decode on the calling thread |
| `Video::open_paleo_hardware` | `hardware` | Same codecs via platform decoder when available, else software | none | Platform decoder (Media Foundation, VA-API, VideoToolbox) | Chosen once at open; mid-stream failure surfaces an error instead of switching |
| `Video::open_paleo_audio` | `audio` | H.264, HEVC, VP9, AV1 when present | AAC-LC, ALAC, FLAC, MP1/MP2/MP3, Vorbis, Opus, PCM, ADPCM | A default output device through `cpal` | Audio is the master clock; rates other than 1x suspend audio; no hot-plug failover |
| `Video::open_paleo_audio_hardware` | `audio` + `hardware` | Hardware request with software fallback | Same as `open_paleo_audio` | `cpal` plus platform decoder | Same hardware selection rules as above |
| `Video::open` | `media` | Whatever the local `ffmpeg` decodes | none | `ffmpeg` and `ffprobe` on `PATH` or in `FfmpegConfig` | Out-of-process, raw RGBA frames, 1280 px default cap, CFR timestamps, no audio |
| `AudioPlayer::open` | `audio` | none | Same as `Video::open_paleo_audio` | A default output device through `cpal` | Music-player surface: cover art, transport, shuffle, repeat |
| `Video::with_session` | depends on session | Custom `MediaSession` | depends on session | Application-supplied | The widget only presents frames and forwards transport intent |

`paleo-player` is the same engine without the widget: `Player::open`,
`play`/`pause`/`seek`/`set_rate`, and `update(now)` returning the current picture
and clock. Paleo still leaves VP8, MPEG-4 Part 2, and Motion JPEG without a
decoder, and audio decoding does not include HE-AAC/HE-AACv2. Hardware decoding
currently covers driver-dependent H.264/HEVC on Windows, H.264 through VA-API on
Linux, and H.264/HEVC through VideoToolbox on macOS; the first version reads
frames back to RGBA, with zero-copy presentation on the roadmap. See
[MEDIA.md](https://github.com/NMogolev/drawen/blob/main/docs/MEDIA.md),
[PALEO.md](https://github.com/NMogolev/drawen/blob/main/docs/PALEO.md), and
[HW_DECODE.md](https://github.com/NMogolev/drawen/blob/main/docs/HW_DECODE.md)
for the contract and backend details.

## Background playback

The default desktop behavior is: minimizing or occluding a window keeps audio
playing and stops video presentation; closing the last window exits. Background
playback after the last window closes is an explicit product decision. The
snippet requires the `director` feature; pair it with `audio` for
`Video::open_paleo_audio`:

```rust
use drawen::{
    MediaDirector, Video, VisibilityPolicy,
    platform::{WindowAction, WindowEvent},
};

let mut director = MediaDirector::new()
    .with_policy(VisibilityPolicy::PauseVideoKeepAudio)
    .with_background_playback(true); // opt in: do not exit on last close

fn handle(
    director: &mut MediaDirector,
    video: &mut Video,
    event: &WindowEvent,
) -> WindowAction {
    let Some(action) = director.window_event(event) else {
        return WindowAction::None;
    };
    director.apply(action, video);
    action.window()
}
```

`PauseVideoKeepAudio` is already the default visibility policy; set it explicitly
when the behavior is part of the product contract. The native adapter does not
present frames while the window is hidden. It calls `WindowApplication::tick` at
a low background cadence instead, so audio keeps running even when the platform
stops delivering redraws. With a `UiRuntime`, forward the presentation snapshot
to `UiRuntime::set_presented` and implement `tick` as `UiRuntime::tick`; purely
visual animations freeze, while `Video` and `AudioPlayer` keep their sessions
alive. See
[MEDIA.md](https://github.com/NMogolev/drawen/blob/main/docs/MEDIA.md#audio-mastered-paleo-backend).

## Current limits

Drawen is usable today, but it is not a browser engine and not a universal media
player. The limits that surprise new applications most often:

**UI and styling**

- DSS is a deliberately small **typed** subset: type, id, class, state, and
  custom selectors; descendant and child combinators; structural and
  `:not()`/`:is()` pseudo-classes; custom properties and `var()`; `calc()`;
  `!important`; `@media` for color scheme, reduced motion, and width; gradients,
  shadows, backdrop filters, transforms, transitions, and `@keyframes`
  animations.
- DSS still has no sibling combinators (`+`, `~`), no percentage/`em`/`vh`
  length units, and no full browser-CSS compatibility. There is no HTML/CSS
  DOM or browser layout engine; `drawen-browser` is a shared-texture surface and
  hand-off contract, and the actual Servo adapter is supplied by the
  application.
- Surface properties do not inherit; inheritance covers text properties and
  `accent-color`. Widgets are retained and single-threaded: they do not call
  platform APIs directly and do not own timers or worker threads.

**Media**

- Paleo video decodes H.264, HEVC, VP9, and AV1 in pure Rust. VP8, MPEG-4
  Part 2, and Motion JPEG still need decoder backends.
- Paleo audio does not decode HE-AAC or HE-AACv2.
- Paleo playback runs at `1x` with audio. Other rates suspend audio and follow
  the wall clock; decoding happens on the calling thread, and
  `AudioPaleoSession` needs an output device. Device loss is reported as an
  error instead of switching outputs automatically.
- Hardware decode is opt-in and driver-dependent. It is selected once when the
  file opens (with software fallback), currently converts frames back to RGBA,
  and reports a mid-stream hardware failure as a decode error.
- The FFmpeg path needs external executables, has no audio track, no hardware
  decode, no zero-copy external textures, and no network or adaptive streaming.
- Multiple tracks, subtitles, chapters, adaptive bitrate, and encoding are not
  implemented.

**Data, IPC, and OS services**

- `drawen-sql` defines the driver contract, value model, query cursor, and
  bounded snapshots; `drawen-sql-gluesql` is the bundled pure-Rust backend.
- The GlueSQL backend is in-memory only. It has no file-backed storage,
  transactions, named placeholders, or generated row ids.
- There is no async SQL API, connection pooling, notifications, or batch
  execution. Run blocking queries on a `drawen-tasks` worker.
- `drawen-ipc` is synchronous and local-only: no network transport, async
  runtime, or cross-host discovery. Frame sizes are capped before allocation.
- `drawen-os` services that touch disk, keyrings, or platform daemons can
  block. Run them on a worker and deliver results through `UiDispatcher`;
  native integrations are platform-conditional, and every contract ships a
  deterministic `Memory*` test double.

**3D**

- CubeX renders opaque, alpha-cutout, and sorted transparent triangles, textured
  and untextured materials, shadowed scenes with Lambert/PBR/unlit/baked
  shading, point/spot/directional lights, fog, gradient backgrounds, skyboxes,
  lines, and a flattening `Node` hierarchy on both CPU and GPU.
- There is no skeletal animation, environment map, particle system, game loop,
  entity system, physics, or asset loader. Metals use a roughness-attenuated
  ambient specular instead of a real environment map.
- Directional shadow maps use a constant bias; grazing angles can still show
  acne or peter-panning. The software rasterizer is tuned for deterministic
  previews and small interactive scenes, not large worlds or high frame rates.
- CPU-mode `CubeXView` renders at a fixed offscreen resolution and scales the
  cached image into its bounds; GPU mode renders at the destination's live size
  and needs a 3D-capable backend plus `with_gpu(true)`.

**Platforms**

- Windows and Linux are the primary tested targets. macOS compiles through the
  same contracts but receives less day-to-day testing.
- Native windows need `winit`; GPU presentation needs `wgpu` (or the
  experimental Vulkan-only `ember`); audio needs `cpal`; browser surfaces need
  the matching platform-specific Servo interop crate.
- The headless runtime, software renderer, widgets, text stack, and CubeX CPU
  renderer remain portable and platform-independent.

## Examples

Run the bundled examples from a workspace checkout:

```text
# Headless — no display server needed
cargo run -p drawen --example headless_tutorial
cargo run -p drawen --example frame_benchmark --release

# Native windows
cargo run -p drawen --example minimal_window
cargo run -p drawen --example stateful_app
cargo run -p drawen --example hello_drawen
cargo run -p drawen --example bound_app
cargo run -p drawen --example stratagem_app
cargo run -p drawen --example background_tasks
cargo run -p drawen --example focus_styles
cargo run -p drawen --example system_scheme
cargo run -p drawen --example system_notifications
cargo run -p drawen --example overlays
cargo run -p drawen --example analytics
cargo run -p drawen --example workspace
cargo run -p drawen --example calculator
cargo run -p drawen --example custom_titlebar

# Showcases and 3D
cargo run -p drawen --example style_showcase
cargo run -p drawen --example style_showcase --features audio
cargo run -p drawen --example studio_showcase
cargo run -p drawen --example cubex_showcase

# Experimental Vulkan-only ember executor (no wgpu in the graph)
cargo run -p drawen --example ember_minimal_window --no-default-features --features gpu-vulkan
cargo run -p drawen --example ember_style_showcase --no-default-features --features gpu-vulkan
```

`headless_tutorial` renders and simulates clicks without opening a window.
`frame_benchmark` measures retained frames, software rasterization, localized
damage, virtual-list scrolling, and animation cost. `--snapshot` on either
`style_showcase` or `studio_showcase` writes the gallery pages to
`target/showcase` or `target/studio` with no display server.

`minimal_window`, `stateful_app`, `hello_drawen`, `bound_app`,
`stratagem_app`, `background_tasks`, `system_scheme`, `system_notifications`,
`focus_styles`, `overlays`, `analytics`, `workspace`, `calculator`,
`custom_titlebar`, `style_showcase`, `studio_showcase`, and `cubex_showcase`
are native `winit` examples. `workspace` demonstrates docking, tabs, floating
panels, and persisted layout data. `cubex_showcase` rotates a full PBR scene with
textures, lights, fog, gradients, and shadows through `wgpu`; the Style Lab's 3D
page is a voxel diorama with 4x MSAA and CPU fallback. The `audio` invocation
enables the Style Lab's local video-with-audio and audio file import controls.

## Documentation

- [Tutorial: build, lay out, paint, and test a Drawen UI](https://github.com/NMogolev/drawen/blob/main/docs/TUTORIAL.md)
- [Common recipes](https://github.com/NMogolev/drawen/blob/main/docs/RECIPES.md)
- [Stratagems: reusable widget recipes](https://github.com/NMogolev/drawen/blob/main/docs/STRATAGEM.md)
- [Custom widgets and typed stratagem components](https://github.com/NMogolev/drawen/blob/main/docs/CUSTOM_WIDGET.md)
- [From Qt thinking to Drawen thinking](https://github.com/NMogolev/drawen/blob/main/docs/QT_TO_DRAWEN.md)
- [Drawen Style Sheets (DSS)](https://github.com/NMogolev/drawen/blob/main/docs/DSS.md)
- [The visual system: tokens, depth, and motion](https://github.com/NMogolev/drawen/blob/main/docs/VISUAL_SYSTEM.md)
- [Fonts and text shaping](https://github.com/NMogolev/drawen/blob/main/docs/FONTS.md)
- [Docking, MDI, and persisted workspaces](https://github.com/NMogolev/drawen/blob/main/docs/DOCKING.md)
- [Custom window chrome](https://github.com/NMogolev/drawen/blob/main/docs/WINDOW_CHROME.md)
- [Platform capabilities, input, drag-and-drop, vector drawing, and reactivity](https://github.com/NMogolev/drawen/blob/main/docs/PLATFORM_AND_INPUT.md)
- [Media pipeline and backends](https://github.com/NMogolev/drawen/blob/main/docs/MEDIA.md)
- [Paleo media layer](https://github.com/NMogolev/drawen/blob/main/docs/PALEO.md)
- [Hardware video decoding](https://github.com/NMogolev/drawen/blob/main/docs/HW_DECODE.md)
- [SQL data access](https://github.com/NMogolev/drawen/blob/main/docs/SQL.md)
- [Local IPC and single-instance handoff](https://github.com/NMogolev/drawen/blob/main/docs/IPC.md)
- [Desktop OS services](https://github.com/NMogolev/drawen/blob/main/docs/OS.md)
- [CubeX 3D layer](https://github.com/NMogolev/drawen/blob/main/docs/CUBEX.md)
- [Ember Vulkan layer](https://github.com/NMogolev/drawen/blob/main/docs/EMBER.md)
- [Performance and frame diagnostics](https://github.com/NMogolev/drawen/blob/main/docs/PERFORMANCE.md)
- [Background work and threading](https://github.com/NMogolev/drawen/blob/main/docs/THREADING.md)
- [Agent bridge for LLM agents](https://github.com/NMogolev/drawen/blob/main/docs/AGENT.md)
- [Versioning and release policy](https://github.com/NMogolev/drawen/blob/main/docs/RELEASING.md)
- [Using an AI assistant with Drawen](https://github.com/NMogolev/drawen/blob/main/docs/AI_GUIDE.md)
- [Changelog](https://github.com/NMogolev/drawen/blob/main/CHANGELOG.md)

API documentation is published on [docs.rs/drawen](https://docs.rs/drawen).

## Using an AI assistant

If you ask a model to generate Drawen code, give it the constraints up front.
The short version:

- Application code depends on `drawen`, plus `drawen-platform-winit` for a
  native window. Do not reach into `drawen-ui` or `drawen-widgets` without a
  concrete lower-level reason.
- The widget tree, signals, and subscriptions are **UI-thread only**. Do not
  move them to another thread or touch them from a worker.
- Widgets do not call platform APIs and do not own timers or threads. Use typed
  signals, `EventContext` requests, `Widget::advance_animation`, and
  `UiRuntime::next_frame_in`.
- Build with `UiRuntime::build` / `root_scope` and `NodeScope` helpers. Use
  `RuntimeApp` for the standard window loop, or `AppHost` + `HostedApp` to
  override individual callbacks.
- Prefer semantic `Text::label`/`Text::body`/`Text::heading` over hand-coded
  `TextStyle` values so themes switch cleanly. `Button::new()` takes no label;
  append a child.
- For conditional UI use `Visibility`/`Show` or `Switcher`; for keyed dynamic
  lists use `sync_children`. For repeated compositions use `Stratagem` recipes.
- DSS supports media queries, custom properties, transitions, and `@keyframes`,
  but not sibling combinators or percentage/em/vh units.

The full checklist and a prompt template are in
[`docs/AI_GUIDE.md`](https://github.com/NMogolev/drawen/blob/main/docs/AI_GUIDE.md).
Repository agents also have a short pointer in
[`AGENTS.md`](https://github.com/NMogolev/drawen/blob/main/AGENTS.md).

## Platform support

The headless runtime, software renderer, widgets, text stack, and CubeX CPU
renderer are portable Rust and have no platform dependency. Native windows, GPU
rendering, audio output, desktop services, and browser surfaces are provided by
adapters:

| Platform | Native windows | GPU | Audio | Browser surfaces |
| --- | --- | --- | --- | --- |
| Windows | `winit` | `wgpu` (DX12/Vulkan); experimental ember Vulkan | `cpal` | DXGI shared textures |
| Linux | `winit` (X11/Wayland) | `wgpu` (Vulkan); experimental ember Vulkan | `cpal` | Vulkan dmabuf/EGL |
| macOS | `winit` | `wgpu` (Metal) | `cpal` | IOSurface/Metal |

Windows and Linux are the primary tested targets. macOS support is compiled
through the same contracts but receives less day-to-day testing.

## Requirements

- Rust 1.89 or newer (edition 2024).
- A C toolchain is not required for the core workspace. Platform audio, GPU
  backends, hardware video decoding, and OS services follow their system
  libraries' requirements (for example, `libdbus-1-dev` for `os-secrets` on
  Linux).

## Development

```text
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo doc --workspace --no-deps
```

Some media tests are opt-in because they need external tools or devices:

- `DRAWEN_FFMPEG` enables tests that generate and compare media fixtures.
- `DRAWEN_AUDIO_DEVICE_TEST` enables output-device smoke tests.

## License

MIT. See [LICENSE](https://github.com/NMogolev/drawen/blob/main/LICENSE).
