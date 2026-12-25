<p align="center">
  <img src="pic/Drawenico.png" width="160" alt="The Drawen logo: a red angular arrow emblem on a dark rounded square">
</p>

# Drawen

[![CI](https://github.com/NMogolev/drawen/actions/workflows/ci.yml/badge.svg)](https://github.com/NMogolev/drawen/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/drawen.svg)](https://crates.io/crates/drawen)
[![docs.rs](https://img.shields.io/docsrs/drawen.svg)](https://docs.rs/drawen)

**Drawen** is a Rust UI toolkit for native desktop applications. It combines a
retained widget tree, backend-neutral display lists, CSS-inspired stylesheets,
docking and workspaces, accessibility, and optional media, browser, and 3D
surfaces in one workspace.

The toolkit is designed around composition: widgets implement traits, describe
layout and paint work, and remain independent of the renderer and windowing
system. The same tree can run headlessly in tests, render deterministically to a
pixel buffer, or be presented through `wgpu` in a native `winit` window.

<p align="center">
  <img src="pic/style_lab.png" width="1000" alt="The Drawen Style Lab overview: feature summary, badges, and a live theme palette">
</p>

*The bundled Style Lab example: a single native window exercising the widget gallery, vector graphics, theming, docking, and the optional media surfaces.*

## Contents

- [Quick start](#quick-start)
- [Features](#features)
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

## Quick start

### Headless: build, lay out, paint, write a PNG

Add the facade crate:

```text
cargo add drawen
```

Create a widget tree, lay it out, paint it, and write the result to a PNG:

```rust
use drawen::{
    Box as DrawenBox, Button, Color, Constraints, Size, Text, UiRuntime,
    render::{DisplayList, FontdueTextShaper, PaintContext, TextStyle},
    software::{PixelBuffer, SoftwareRenderer},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let label = Text::new(FontdueTextShaper::ubuntu_light().layout(
        "Hello, Drawen",
        &TextStyle::new(16.0, Color::BLACK),
        None,
    ));

    let mut root = DrawenBox::new();
    root.set_background(Some(Color::WHITE));

    let mut runtime = UiRuntime::new(root);
    let button = runtime.append_child(runtime.root(), Button::new())?;
    runtime.append_child(button, label)?;
    runtime.layout(Constraints::tight(Size::new(320.0, 180.0)?)?)?;

    let mut display_list = DisplayList::new();
    runtime.paint(&mut PaintContext::new(&mut display_list))?;

    let mut pixels = PixelBuffer::new(320, 180)?;
    SoftwareRenderer.render(&display_list, &mut pixels)?;
    pixels.write_png("target/drawen.png")?;
    Ok(())
}
```

Run the complete example from a workspace checkout:

```text
cargo run -p drawen --example headless_tutorial
```

The headless path needs no display server, GPU, or audio device. That is why it
is the first example: it makes the retained tree and display list visible
without hiding them behind platform setup.

### Native window: the same tree in one event loop

Native applications use the same widget tree and pass it to a platform adapter.
Add the `winit` adapter as well:

```text
cargo add drawen drawen-platform-winit
```

A complete window with a button and the canonical event loop. The runnable
`minimal_window` example is the same code with comments and a small resize
helper:

```rust
use drawen::{
    Box as DrawenBox, Button, Color, Constraints, Size, Subscription, Text, UiRuntime,
    platform::{WindowAction, WindowApplication, WindowEvent, WindowOptions},
    render::{DisplayList, PaintContext, TextStyle},
};

struct App { ui: UiRuntime, size: Size, _clicks: Subscription }

impl WindowApplication for App {
    fn window_options(&self) -> WindowOptions { WindowOptions::new("Drawen", self.size) }
    fn window_event(&mut self, event: WindowEvent) -> WindowAction {
        match event {
            WindowEvent::CloseRequested => WindowAction::Exit,
            WindowEvent::Resized(size) => {
                self.size = size;
                if let Ok(c) = Constraints::tight(size) { let _ = self.ui.layout(c); }
                WindowAction::RequestRedraw
            }
            WindowEvent::Input(event) => {
                let _ = self.ui.dispatch_event(&event);
                if self.ui.take_redraw_request() {
                    WindowAction::RequestRedraw
                } else {
                    WindowAction::None
                }
            }
            _ => WindowAction::None,
        }
    }
    fn redraw(&mut self) -> DisplayList {
        let mut list = DisplayList::new();
        let _ = self.ui.paint(&mut PaintContext::new(&mut list));
        list
    }
}

fn main() -> Result<(), drawen_platform_winit::RunError> {
    let size = Size::new(480.0, 280.0).expect("valid size");
    let mut root = DrawenBox::new();
    root.set_background(Some(Color::WHITE));
    let mut ui = UiRuntime::new(root);
    let button = Button::new();
    let clicks = button.activated().subscribe(|()| println!("Clicked"));
    let button = ui.append_child(ui.root(), button).expect("root exists");
    ui.append_child(button, Text::styled("Click me", TextStyle::new(16.0, Color::BLACK)))
        .expect("button exists");
    ui.layout(Constraints::tight(size).expect("valid constraints")).expect("layout");
    drawen_platform_winit::run(App { ui, size, _clicks: clicks })
}
```

```text
cargo run -p drawen --example minimal_window
```

This is the single correct event-loop shape: resize means **layout**, input
means **dispatch**, a widget request means **request redraw**, and `redraw`
means **paint**. Widgets never create a second window, event loop, timer thread,
or platform handle. `hello_drawen` extends this shape with lifecycle events and
timing; `stateful_app` adds application state.

## Features

- **Retained widget tree.** Stable widget nodes own layout, paint, focus, and
  invalidation state. Damage and dirty state are tracked per node.
- **Capture, target, and bubble events.** Pointer capture, focus, keyboard
  navigation, and local widget signals behave consistently across backends.
- **Typed signals.** Widgets emit typed, UI-thread-local signals with drop-based
  subscriptions instead of a global dynamic event bus.
- **Property bindings.** `Property<T>` value cells with change signals and thin
  one-way `UiRuntime::bind` copies drive widget state; bound and watched
  properties wake redraws without a manual dirty flag.
- **Backend-neutral painting.** Widgets record a `DisplayList`; the deterministic
  software renderer and the `wgpu` renderer execute the same commands.
- **Background work.** A fixed task pool with cooperative cancellation,
  progress, and a wakeable UI dispatcher keeps decoding and parsing off the UI
  thread without touching widgets from a worker.
- **SQL data access.** A driver-neutral database layer with prepared
  statements, named and positional binding, schema and key inspection,
  transactions, and bounded `QueryModel` snapshots for data-driven tables.
- **Production text.** HarfRust shaping, bidirectional layout, grapheme-aware
  fallback, system font discovery, wrapping, caret hit testing, and selection
  geometry.
- **DSS stylesheets.** A small CSS-compatible cascade with type, id, class, and
  state selectors resolves into typed style values.
- **Application building blocks.** Buttons, text fields, editors, lists, virtual
  tables, menus, toolbars, tabs, splitters, scrolling, cards, alerts, progress
  controls, and more.
- **Analytics, tooling, and navigation.** Plots and charts, tree tables, property
  grids, log and diff viewers, markdown and code views, plus overlays, command
  palettes, toasts, sidebars, breadcrumbs, wizards, and pagination.
- **Docking and workspaces.** A serializable layout model with split panels,
  tabs, floating windows, MDI documents, and versioned JSON persistence.
- **Accessibility.** Semantic roles, states, actions, and an AccessKit bridge.
- **Media, browser, and 3D surfaces.** In-process Paleo playback for H.264, HEVC,
  VP9, AV1, and audio, an optional FFmpeg command-line backend, Servo
  shared-texture embedding, and the pure-Rust CubeX 3D layer with CPU and GPU
  backends.

## Screenshots

All screenshots are real frames from the bundled **Style Lab** example
(`style_showcase`), a single native window that exercises the component
gallery, theming, and the optional media and agent surfaces.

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

Run the gallery yourself:

```text
cargo run -p drawen --example style_showcase
```

## Common recipes

The canonical snippets live in
[`docs/RECIPES.md`](https://github.com/NMogolev/drawen/blob/main/docs/RECIPES.md).
Start there instead of inventing a second architecture:

- **Button with text** — `Button` is a single-child surface; append a `Text`.
- **Form and `TextField`** — hold the submitted value in application state and
  subscribe to `changed()`.
- **Application state and signals** — plain Rust state, one signal subscription,
  one paint invalidation. See `stateful_app`.
- **Stylesheet** — `UiEnvironment::from_dss`, `Styled`, and runtime-owned
  `:hover`/`:focus`.
- **Scrolling and virtual lists** — `ScrollView`, `ListView`, `VirtualList`.
- **Docking workspace** — `WorkspaceLayout` plus `DockArea`.
- **Video and audio** — `Video` / `VideoPlayer` with a YouTube-style overlay and
  `AudioPlayer` with cover art, transport, shuffle, and repeat. Both share
  `PlayerTheme`, `PlayerBehavior`, and plain control sets; `Video::open_paleo`,
  `open_paleo_audio`, and the FFmpeg command-line path select the backend.
- **3D scene** — `CubeXView` presents a `cubex::Scene` from a `cubex::Camera`.
  Build the scene from `primitives::cube`, `plane`, or `sphere`, or from an
  indexed `Mesh`; pointer drags orbit and the wheel zooms. The default path
  caches a CPU-rendered image; `with_gpu(true)` records a backend-neutral
  `DrawScene` so the `wgpu` backend rasterizes it on the GPU.

### Why `Button::new()` takes no text

`Button` is a clickable surface with exactly one runtime-owned child. It accepts
any content, not only a label. The canonical form is:

```rust
let button = runtime.append_child(runtime.root(), Button::new())?;
runtime.append_child(button, Text::styled("Save", TextStyle::new(14.0, Color::BLACK)))?;
```

This is why there is no `Button::new("Save")`: a button can contain a `Text`, a
`Row` with an icon, a spinner, or a composed custom widget. Appearance belongs to
the button; content belongs to its child.

## Workspace

Applications normally depend on the `drawen` facade crate. The lower-level crates
remain available for headless tests, custom backends, and smaller binaries.

| Crate | Purpose |
| --- | --- |
| [`drawen`](https://crates.io/crates/drawen) | Public facade: runtime, widgets, renderers, platform contracts |
| [`drawen-core`](https://crates.io/crates/drawen-core) | Geometry, constraints, colors, input data, and IDs |
| [`drawen-render`](https://crates.io/crates/drawen-render) | Display lists, paint contracts, fonts, and text shaping |
| [`drawen-signals`](https://crates.io/crates/drawen-signals) | UI-thread signals, subscriptions, and `Property<T>` value cells |
| [`drawen-ui`](https://crates.io/crates/drawen-ui) | Retained tree, layout lifecycle, event routing, themes, DSS |
| [`drawen-widgets`](https://crates.io/crates/drawen-widgets) | Standard layout and control widgets |
| [`drawen-custom-widget`](https://crates.io/crates/drawen-custom-widget) | Safe custom-widget abstractions, `PressTracker`, and typed stratagem components (`drawen::custom_widget`) |
| [`drawen-software`](https://crates.io/crates/drawen-software) | Deterministic software renderer and test support |
| [`drawen-tasks`](https://crates.io/crates/drawen-tasks) | Worker pool, cancellation, progress, and the UI-thread dispatcher |
| [`drawen-sql`](https://crates.io/crates/drawen-sql) | Driver-neutral SQL values, records, queries, and table snapshots |
| [`drawen-sql-gluesql`](https://crates.io/crates/drawen-sql-gluesql) | Pure-Rust in-memory GlueSQL backend for `drawen-sql` |
| [`drawen-agent`](https://crates.io/crates/drawen-agent) | Graphics-free observation and control of the UI for LLM agents |
| [`drawen-wgpu`](https://crates.io/crates/drawen-wgpu) | GPU display-list renderer |
| [`drawen-vulkan`](https://crates.io/crates/drawen-vulkan) | Experimental Vulkan display-list renderer built on ember |
| [`drawen-ember`](https://crates.io/crates/drawen-ember) | Lean experimental Vulkan context, swapchain, and frame lifecycle; imports as `ember` |
| [`cubex`](https://crates.io/crates/cubex) | Pure-Rust 3D math, meshes, cameras, and deterministic software rasterizer |
| [`drawen-platform`](https://crates.io/crates/drawen-platform) | Platform-independent window and event contracts |
| [`drawen-platform-winit`](https://crates.io/crates/drawen-platform-winit) | Native `winit` window adapter |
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
| [`paleo-video`](https://crates.io/crates/paleo-video) | Codec selection across the video backends |
| [`paleo-player`](https://crates.io/crates/paleo-player) | One-object player: demux, decode, audio output, and clock |
| [`paleo-audio`](https://crates.io/crates/paleo-audio) | Audio output, PCM conversion, and playback clock |

## Optional features

The facade separates the headless core from the GPU, browser, media, and 3D
stacks:

| Feature | Default | Enables |
| --- | --- | --- |
| `gpu` | yes | `drawen::gpu` and the `wgpu` renderer |
| `gpu-vulkan` | no | `drawen::vulkan` and the experimental ember Vulkan renderer; does not imply `gpu`, so `--no-default-features --features gpu-vulkan` builds without wgpu |
| `browser` | yes | `drawen::browser` and Servo shared-texture surfaces; implies `gpu` |
| `cubex` | yes | `drawen::cubex` and `CubeXView`, the CPU/GPU 3D scene surface |
| `media` | yes | `Video`, `AudioPlayer`, `AnimatedImage`, `PaleoSession`, and the media contracts |
| `audio` | no | `AudioPaleoSession` and the `cpal` output device; implies `media` |
| `director` | no | `MediaDirector` playback policy; implies `media` |
| `agent` | no | `drawen::agent`, the LLM agent bridge over the semantic tree |
| `agent-serve` | no | The bridge's loopback JSON-lines TCP endpoint; implies `agent` |

A headless application can drop the GPU, Servo, Paleo, and CubeX widget
features:

```text
cargo add drawen --no-default-features
```

Add opt-in playback policy and audio on top of the defaults:

```text
cargo add drawen --features audio,director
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
| `Video::open_paleo_audio` | `audio` | H.264, HEVC, VP9, AV1 when present | AAC-LC, ALAC, FLAC, MP1/MP2/MP3, Vorbis, Opus, PCM, ADPCM | A default output device through `cpal` | Audio is the master clock; rates other than 1x suspend audio; no hot-plug failover |
| `Video::open` | `media` | Whatever the local `ffmpeg` decodes | none | `ffmpeg` and `ffprobe` on `PATH` or in `FfmpegConfig` | Out-of-process, raw RGBA frames, 1280 px default cap, CFR timestamps, no audio |
| `AudioPlayer::open` | `audio` | none | Same as `Video::open_paleo_audio` | A default output device through `cpal` | Music-player surface: cover art, transport, shuffle, repeat |
| `Video::with_session` | depends on session | Custom `MediaSession` | depends on session | Application-supplied | The widget only presents frames and forwards transport intent |

`paleo-player` is the same engine without the widget: `Player::open`,
`play`/`pause`/`seek`/`set_rate`, and `update(now)` returning the current picture
and clock. Paleo still leaves VP8, MPEG-4 Part 2, and Motion JPEG without a
decoder, and audio decoding does not include HE-AAC/HE-AACv2. See
[MEDIA.md](https://github.com/NMogolev/drawen/blob/main/docs/MEDIA.md) and
[PALEO.md](https://github.com/NMogolev/drawen/blob/main/docs/PALEO.md) for the
contract and backend details.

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

- DSS is a deliberately small typed subset: type, id, class, and state
  selectors, descendant and child combinators, structural pseudo-classes,
  `var()`, `calc()`, and `!important`. There are no sibling combinators, media
  queries, keyframes, animations, or full browser-CSS compatibility. Surface
  properties do not inherit.
- There is no HTML/CSS DOM or browser layout engine. `drawen-browser` is a
  shared-texture surface and hand-off contract; the actual Servo adapter is
  supplied by the application.
- Widgets are retained and single-threaded. They do not call platform APIs
  directly and do not own timers or worker threads.

**Media**

- Paleo video decodes H.264, HEVC, VP9, and AV1 in pure Rust. VP8, MPEG-4 Part 2,
  and Motion JPEG still need decoder backends.
- Paleo audio does not decode HE-AAC or HE-AACv2.
- Paleo playback runs at `1x` with audio. Other rates suspend audio and follow the
  wall clock; decoding happens on the calling thread, and `AudioPaleoSession`
  needs an output device. Device loss is reported as an error instead of
  switching outputs automatically.
- The FFmpeg path needs external executables, has no audio track, no hardware
  decode, no zero-copy external textures, and no network or adaptive streaming.
- Multiple tracks, subtitles, chapters, adaptive bitrate, and encoding are not
  implemented.

**Data**

- `drawen-sql` defines the driver contract, value model, query cursor, and
  bounded snapshots; `drawen-sql-gluesql` is the bundled pure-Rust backend.
- The GlueSQL backend is in-memory only. It has no file-backed storage,
  transactions, named placeholders, or generated row ids.
- There is no async API, connection pooling, notifications, or batch execution.
  Run blocking queries on a `drawen-tasks` worker.

**3D**

- CubeX renders opaque triangles with a depth buffer, near/far clipping,
  back-face culling, and Lambert directional lighting. The software backend
  rasterizes on the CPU; the `wgpu` backend uses a depth-tested 3D pipeline when
  a view opts in with `with_gpu(true)`. Textures, transparency, shadows,
  skeletal animation, and a hierarchical scene graph are not implemented.
- The software rasterizer targets correctness and small interactive scenes, not
  large scenes or high frame rates. CPU-mode `CubeXView` renders at a fixed
  offscreen resolution and scales the cached image into its bounds; GPU mode
  renders at the destination's live size.
- The 3D layer is still an early experiment in quality: flat Lambert shading
  without antialiasing and none of the polish of the 2D stack. Treat CubeX as a
  deterministic preview and test surface, not a production renderer.

**Platforms**

- Windows and Linux are the primary tested targets. macOS compiles through the
  same contracts but receives less day-to-day testing.
- Native windows need `winit`; GPU presentation needs `wgpu`; audio needs
  `cpal`; browser surfaces need the matching platform-specific Servo interop
  crate.
- The headless runtime, software renderer, widgets, and text stack remain
  portable and platform-independent.

## Examples

Run the bundled examples from a workspace checkout:

```text
cargo run -p drawen --example headless_tutorial
cargo run -p drawen --example minimal_window
cargo run -p drawen --example stateful_app
cargo run -p drawen --example hello_drawen
cargo run -p drawen --example style_showcase
cargo run -p drawen --example style_showcase --features audio
cargo run -p drawen --example workspace
cargo run -p drawen --example calculator
cargo run -p drawen --example custom_titlebar
cargo run -p drawen --example cubex_showcase
```

`headless_tutorial` renders without opening a window. Running
`cargo run -p drawen --example style_showcase -- --snapshot` writes the gallery
pages to `target/showcase` with no display server. The native `winit` examples
are `minimal_window`, `stateful_app`, `hello_drawen`, `style_showcase`,
`calculator`, `custom_titlebar`, and `cubex_showcase`. `workspace` demonstrates
docking, tabs, floating panels, and persisted layout data.

The `audio` invocation enables the Style Lab's local video-with-audio and audio
file import controls.

## Documentation

- [Common recipes](https://github.com/NMogolev/drawen/blob/main/docs/RECIPES.md)
- [Stratagems: reusable widget recipes](https://github.com/NMogolev/drawen/blob/main/docs/STRATAGEM.md)
  for copyable patterns: buttons, forms, state, stylesheets, lists, docking, and
  media.
- [Custom widgets and typed stratagem components](https://github.com/NMogolev/drawen/blob/main/docs/CUSTOM_WIDGET.md)
  (`drawen-custom-widget` / `drawen::custom_widget`): safe `CustomWidget` trait,
  `PressTracker`, and `ComponentBuilder`/`BindingBag` lifetime management.
- [Tutorial: build, lay out, paint, and test a Drawen UI](https://github.com/NMogolev/drawen/blob/main/docs/TUTORIAL.md)
- [From Qt thinking to Drawen thinking](https://github.com/NMogolev/drawen/blob/main/docs/QT_TO_DRAWEN.md)
- [Fonts and text shaping](https://github.com/NMogolev/drawen/blob/main/docs/FONTS.md)
- [Drawen Style Sheets (DSS)](https://github.com/NMogolev/drawen/blob/main/docs/DSS.md)
- [The visual system: tokens, depth, and motion](https://github.com/NMogolev/drawen/blob/main/docs/VISUAL_SYSTEM.md)
- [Docking, MDI, and persisted workspaces](https://github.com/NMogolev/drawen/blob/main/docs/DOCKING.md)
- [Custom window chrome](https://github.com/NMogolev/drawen/blob/main/docs/WINDOW_CHROME.md)
- [Platform capabilities, input, drag-and-drop, vector drawing, and reactivity](https://github.com/NMogolev/drawen/blob/main/docs/PLATFORM_AND_INPUT.md)
- [Media pipeline and backends](https://github.com/NMogolev/drawen/blob/main/docs/MEDIA.md)
- [Paleo media layer](https://github.com/NMogolev/drawen/blob/main/docs/PALEO.md)
- [Hardware video decoding](https://github.com/NMogolev/drawen/blob/main/docs/HW_DECODE.md)
- [SQL data access](https://github.com/NMogolev/drawen/blob/main/docs/SQL.md)
- [CubeX 3D layer](https://github.com/NMogolev/drawen/blob/main/docs/CUBEX.md)
- [Performance and frame diagnostics](https://github.com/NMogolev/drawen/blob/main/docs/PERFORMANCE.md)
- [Agent bridge for LLM agents](https://github.com/NMogolev/drawen/blob/main/docs/AGENT.md)
- [Background work and threading](https://github.com/NMogolev/drawen/blob/main/docs/THREADING.md)
- [Versioning and release policy](https://github.com/NMogolev/drawen/blob/main/docs/RELEASING.md)
- [Using an AI assistant with Drawen](https://github.com/NMogolev/drawen/blob/main/docs/AI_GUIDE.md)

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
  signals, `EventContext` redraw/layout requests, `Widget::advance_animation`,
  and `UiRuntime::next_frame_in`.
- Copy the event-loop shape from `minimal_window` or `stateful_app`. Do not
  invent a second event loop, a React-style hook system, or a virtual DOM.
- `Button::new()` takes no label; append a `Text` child. DSS has no sibling
  combinators or animations.

The full checklist and a prompt template are in
[`docs/AI_GUIDE.md`](https://github.com/NMogolev/drawen/blob/main/docs/AI_GUIDE.md).
Repository agents also have a short pointer in
[`AGENTS.md`](https://github.com/NMogolev/drawen/blob/main/AGENTS.md).

## Platform support

The headless runtime, software renderer, widgets, and text stack are portable
Rust and have no platform dependency. Native windows, GPU rendering, audio
output, and browser surfaces are provided by adapters:

| Platform | Native windows | GPU | Audio | Browser surfaces |
| --- | --- | --- | --- | --- |
| Windows | `winit` | `wgpu` (DX12/Vulkan) | `cpal` | DXGI shared textures |
| Linux | `winit` (X11/Wayland) | `wgpu` (Vulkan) | `cpal` | Vulkan dmabuf/EGL |
| macOS | `winit` | `wgpu` (Metal) | `cpal` | IOSurface/Metal |

Windows and Linux are the primary tested targets. macOS support is compiled
through the same contracts but receives less day-to-day testing.

## Requirements

- Rust 1.89 or newer (edition 2024).
- A C toolchain is not required for the core workspace. Platform audio and GPU
  backends follow their system libraries' requirements.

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
