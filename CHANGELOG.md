# Changelog

Drawen follows [Semantic Versioning](https://semver.org/). Calendar dates appear
in the headings because the version itself must stay valid semver; see
[`docs/RELEASING.md`](docs/RELEASING.md) for the full policy.

## 1.0.0 - 2026-12-29

### 1.0 API stabilization, facade layout, window runner, and headless TestHarness

- **Single-crate native window entry point (`drawen::run`)**:
  - `drawen`'s default feature set is now lean: `default = ["window"]`, enabling
    `drawen::run`, `drawen::run_multi`, `drawen::run_with`, `drawen::run_multi_with`,
    `RunError`, `RunErrorKind`, and `GpuBackend` backed by `drawen-platform-winit`
    without leaking `winit`, `wgpu`, or `ember` types into `drawen`'s public API.
  - Heavy optional subsystems (`media`, `audio`, `hardware`, `director`, `cubex`,
    `sql`, `sql-gluesql`, `ipc`, `os`, `agent`, bundled font packs) are opt-in
    features; `--no-default-features` yields a pure headless core.
  - Direct GPU renderer APIs (`drawen-wgpu`, `drawen-vulkan`) and Servo interop
    (`drawen-browser`) remain standalone adapter crates so major upgrades to
    `wgpu` or `ember` never break `drawen` 1.x SemVer.
- **Thematic facade modules**:
  - Organized `drawen` into focused modules (`layout`, `widgets`, `charts`,
    `overlays`, `theme`, `dss`, `stratagem`, `workspace`, `accessibility`,
    `media`, `sql`, `custom_widget`, `platform`, `render`, `software`,
    `testing`, `tasks`, `ipc`, `os`, `agent`, `cubex`) alongside a compact
    `drawen::prelude::*`.
  - Added opt-in `sql` and `sql-gluesql` features exposing `drawen::sql`.
- **Headless testing (`drawen::testing`)**:
  - Added `TestHarness`, `SnapshotDiff`, and `diff_buffers` for driving widget
    trees headlessly (click by coordinate, `WidgetId`, or visible label; type
    text; press keys; advance animations; render and diff RGBA frames).
- **SemVer hardening & ergonomics**:
  - Marked extensible public enums, errors, event structs, and style/options
    structs `#[non_exhaustive]` across `drawen-core`, `drawen-render`,
    `drawen-platform`, `drawen-platform-winit`, `drawen-ui`, and `drawen-widgets`.
  - Made `RunError` opaque with `RunErrorKind` and `Error::source()`; added
    `StratagemError::source()`.
  - Added shared `Capabilities` handle on `RuntimeApp` for OS services and
    forwarded OS file drop events (`HoveredFile`, `DroppedFile`,
    `HoveredFileCancelled`) from `RuntimeApp` to `UiRuntime`.
  - Unified `Size` constructors to infallible `Size::new` (clamping) and
    fallible `Size::try_new`; unified `RangeSlider` builders; added
    `Button::labeled` / `Button::with_label`; made `Text::text()` return
    `Property<String>` directly and `set_text` infallible; expanded
    `ValueControl` coverage across ~40 controls.
  - Documented the `Widget` 1.0 stability contract vs `CustomWidget` and
    forwarded `deliver_deferred` in `Box<W>`.

### Safe custom widgets, local IPC, and desktop OS services

- **`drawen-custom-widget`** (re-exported as `drawen::custom_widget`):
  - Added `CustomWidget` + `CustomWidgetHost` (`into_widget`), `PressTracker`,
    `PaintTokens`, liquid-glass helpers, and typed `ComponentBuilder` /
    `Component` / `PlacedComponent` / `BindingBag` over `Stratagem`.
- **`drawen-ipc`** (opt-in `ipc` / `ipc-json` features, `drawen::ipc`):
  - Added cross-platform local IPC (`IpcEndpoint` over Unix domain sockets /
    Windows named pipes / `InMemoryBus`), bounded length-prefixed framing,
    `IpcServer`/`IpcClient`, `RpcClient`/`RpcRouter`, `PubSubBroker`,
    `SingleInstance` handoff, and `IpcBridge` over `UiDispatcher`.
- **`drawen-os`** (opt-in `os` + per-service features `os-open`, `os-watch`,
  `os-trash`, `os-secrets`, `os-autostart`, `os-power`, `os-system-info`,
  `os-all`, `drawen::os`):
  - Added `AppPaths`, streaming `ProcessRunner`, `SystemEnv`, opener/reveal,
    debounced `FsWatcher`, trash, system secrets, login autostart, RAII sleep
    inhibition / power status, and system info snapshots, each with `Memory*`
    test doubles.

### Liquid glass, extended DSS, and bundled font packs

- **Liquid glass & translucent windows**:
  - Added `GlassSpec`, `GlassTheme`, `paint_glass_surface`, backdrop refraction,
    chromatic dispersion, Fresnel highlights, and backdrop `saturate()` /
    `brightness()` filters across software, `wgpu`, and Vulkan renderers.
  - Added `WindowOptions::transparent` and opt-in OS-level `WindowBackdrop`
    (`Blur`, `Mica`, `TabbedMica`, `Acrylic`).
- **Extended DSS**:
  - Added scoped inheritable `--*` custom properties with `var()` / `calc()`,
    `@media` queries (`prefers-color-scheme`, `prefers-reduced-motion`,
    `min-width`, `max-width`), gradients, per-side borders, squircle corners,
    analytic inset and multi-layer `box-shadow`, `backdrop-filter` chains,
    `margin`, typography properties, `transform` / `transform-origin`,
    `@keyframes` / `animation`, and property transitions for `opacity`,
    `elevation`, `backdrop-blur`, and `transform`.
- **Bundled font packs**:
  - Added opt-in static TrueType font packs (`fonts-sans`, `fonts-serif`,
    `fonts-mono`, `fonts-display`, `fonts-all`) and `bundled_font_catalog()`.

### Platform capabilities, input, drag-and-drop, and vector primitives

- Added multi-window support (`WindowManager`, `run_multi`/`run_multi_with`),
  native `FileDialog`, `TrayIcon` / `AppMenu`, extended `Clipboard` (images,
  files, MIME queries), OS file drag-and-drop, internal widget drag-and-drop
  (`DragPayload`, `DragPreview`), `Pinch` / `Rotation` gestures, `PointerType` /
  `pressure` / `click_count`, `ModifiersChanged`, `KeyChord` parser/formatter,
  extended `NamedKey` (`F1`–`F24`, media/lock keys), and `EmbeddedHost` /
  `SharedUiContext` for winit-free embedding.
- Added vector drawing primitives (`Path`, `StrokeStyle`, `FillRule`,
  `ImageFilter`, lines, circles, ellipses, arcs, rounded/path clips, image
  crop/filter) and reactivity helpers (`batch`, `Signal::subscribe_once`,
  `Property::{update, map, combine, unwatch}`, `UiRuntime::ensure_visible`).

### New widgets

- Added `Knob`, `DropZone`, `GradientEditor`, `PinInput`, `PasswordField`,
  `KeybindInput`, `ReorderableList`, `Accordion`, `Masonry`, `Kbd`,
  `CopyButton`, `Meter`, `Timeline`, `Calendar`, `QrCode`, `Waveform`,
  `JsonView`, `MiniMap`, `NodeGraph`, `Terminal`, `Visibility`, and `Switcher`,
  plus inline editing and auto-indent in `CodeView`.

### CubeX 3D engine upgrades

- Added PBR metallic/roughness/emissive materials, RGBA8 textures with mipmaps
  and texture arrays, point/spot lights, directional CSM shadows, fog, cubemap
  skyboxes, orthographic projection, hierarchical `Node` scene graph, raycasting
  and mesh picking, 3D line/wireframe rendering, sorted transparency, billboards,
  deterministic `ParticleSystem`, 24-byte `CompactVertex`, `ShadingMode::Baked`,
  UV animation and vertex sway, FPS camera with pointer lock, multi-threaded
  CPU scanline rasterization, GPU instancing, frustum culling, and direct
  full-window GPU scene rendering.

### Performance, rendering, and `drawen-ember` 0.2.0

- Added incremental `DisplayList` patching, per-node layout caching, multi-region
  `FrameDamage`, dirty-tracked DSS resolution, instanced quad/text/gradient
  rendering with R8Unorm glyph atlas and cached path tessellation, and
  allocation cuts across `drawen-signals`, `drawen-ui`, `drawen-render`,
  `drawen-software`, and `drawen-wgpu`.
- Bumped `drawen-ember` to `0.2.0` (2-slot frame ring, batched inline
  `StagingRing`, persistent descriptors, direct-to-swapchain rendering, GPU
  timestamps, `RenderTarget`, Linux DMA-BUF import/export and DRM modifier
  negotiation, explicit sync semaphores, `VK_EXT_global_priority`,
  `VK_KHR_present_wait`, and 10-bit/FP16 HDR swapchain support).

### Breaking changes

Enumerated with `cargo semver-checks --baseline-rev v0.7.0 --release-type patch`
across the workspace:

- **`drawen` facade**:
  - Removed the `gpu`, `gpu-vulkan`, and `browser` features and the `drawen::gpu`,
    `drawen::vulkan`, and `drawen::browser` modules so major upgrades to `wgpu`,
    `ember`, or Servo never break `drawen` 1.x SemVer. Depend on `drawen-wgpu`,
    `drawen-vulkan`, or `drawen-browser` directly when lower-level GPU/browser
    handles are needed; for native windows, use `drawen::run` / `drawen::run_with`
    under the `window` / `window-vulkan` features.
  - Changed default features from `["gpu", "browser", "media", "cubex"]` to
    `["window"]`; `media` and `cubex` are now opt-in.
  - Reorganized flat root widget/theme/DSS/overlay/chart/workspace re-exports
    into thematic modules (`layout`, `widgets`, `charts`, `overlays`, `theme`,
    `dss`, `stratagem`, `workspace`, `accessibility`, `media`, `sql`).
    `drawen::prelude::*` remains the compact entry point.
- **`drawen-core`**:
  - `Size::new(width, height)` is now infallible (clamping negative and `NaN`
    extents to `0.0`, `#[must_use]`); the fallible constructor is now
    `Size::try_new(width, height) -> Result<Size, SizeError>`.
  - `PointerEvent` gains `pointer_type`, `pressure`, and `click_count` fields;
    struct-literal constructors must supply them.
  - `NamedKey` gains `Insert`, `CapsLock`, `NumLock`, `ScrollLock`,
    `ContextMenu`, `PrintScreen`, `Pause`, `F1`–`F24`, and media/volume keys;
    `InputEvent` gains `PointerMotion`, `Pinch`, `Rotation`, `ModifiersChanged`,
    `HoveredFile`, `DroppedFile`, and `HoveredFileCancelled`.
  - Removed `impl Not for PointerButtons`.
  - Marked `SystemPalette` and the enums `ColorSchemePreference`,
    `ConstraintError`, `CursorIcon`, `DiagnosticSeverity`, `InputEvent`, `Key`,
    `KeyCode`, `NamedKey`, `NotificationEvent`, `PointerButton`, `SizeError`,
    and `WheelDelta` `#[non_exhaustive]`.
- **`drawen-render`**:
  - `DisplayCommand` gains `InsetShadow`, `PushRoundedClip`, `PushPathClip`,
    `DrawImageRegion`, `DrawLine`, `FillPath`, `StrokePath`, `FillCircle`,
    `StrokeCircle`, `FillEllipse`, `StrokeEllipse`, and `StrokeArc`;
    `DisplayCommand::BackdropBlur` gains `refraction`, `chromatic`,
    `saturation`, and `brightness`; `DisplayCommand::DrawTexture` gains
    `source`, `opacity`, `transform`, `opaque`, and `filter`.
  - `FrameDamage` gains `Regions(DamageRegion)`, and `DisplayListStats` gains
    `primitives` and `paths`.
  - Marked `DisplayCommand`, `GradientKind`, `GradientSpace`,
    `RasterImageError`, `TextAlign`, and `TextOverflow` `#[non_exhaustive]`.
- **`drawen-platform` and `drawen-platform-winit`**:
  - `WindowEvent` gains `ScaleFactorChanged`, `Moved`, `Tray`, `HoveredFile`,
    `DroppedFile`, and `HoveredFileCancelled`; `WindowAction` gains
    `SetPointerLock`, `Focus`, `SetResizable`, and `RequestUserAttention`.
  - `drawen_platform_winit::RunError` changed from an enum exposing `winit` /
    `wgpu` / `ember` variants to an opaque struct with `RunError::kind() -> RunErrorKind`
    and `Error::source()`.
  - Marked `WindowOptions`, `WindowEvent`, `WindowAction`,
    `WindowResizeDirection`, and `GpuBackend` `#[non_exhaustive]`.
- **`drawen-ui`**:
  - `UiRuntime::bind_two_way` and `bind_two_way_layout` now return a single
    merged `Binding` instead of `(Binding, Binding)`.
  - `SurfaceStyle` gains `backdrop_blur`; `WindowCommand` gains
    `SetPointerLock`.
  - `UiRuntime::frame_damage`, `FrameDiagnostics::last_damage`, and
    `UiEnvironment::set_animations_enabled` are no longer `const`.
  - Marked `DssStyle`, `OverlayOptions`, `DismissPolicy`, `FocusStyle`,
    `OverlayAlign`, `OverlaySide`, `ResizeEdge`, `StratagemError`,
    `SystemAppearance`, `UiRuntimeError`, and `WindowCommand`
    `#[non_exhaustive]`.
- **`drawen-widgets`**:
  - Removed the deprecated `Box` alias for `Container` and duplicate widget
    synonym aliases (`ComboBox`, `ConsoleView`, `CustomPaint`, `Inspector`,
    `TextInput`, `VideoPlayer`) in favor of canonical names with
    `#[doc(alias)]`.
  - `RangeSlider::new()` now takes 0 parameters (defaulting to `0.0..=1.0`,
    configured with `.with_range(min, max).with_value(low, high)`) instead of
    `(min, max)`.
  - `Text::wrapping(text, max_width)` now takes 2 parameters (using the active
    theme style, customizable via `with_*` builders) instead of 3; `Text::text()`
    now returns `Property<String>` directly instead of
    `Option<Property<String>>`, and `Text::set_text` is infallible.
  - `CubeXView` is no longer `Send`/`Sync` (it now holds UI-thread `Signal`s
    for hover/click picking, matching every other widget).
  - Marked `ButtonStyle`, `CardStyle`, `TitleBarStyle`, and 26 widget enums
    (`AlertTone`, `AudioPlayerLayout`, `AvatarStatus`, `BadgeTone`,
    `CodeLanguage`, `DiffKind`, `DiffMode`, `DividerAxis`, `DockAreaError`,
    `DockChange`, `DockTarget`, `DrawerEdge`, `IconName`, `ImageFit`,
    `LogLevel`, `PatternKind`, `PlayerTimeDisplay`, `PopoverTrigger`,
    `RepeatMode`, `SelectionMode`, `SortDirection`, `SplitAxis`,
    `StepperOrientation`, `ToastCorner`, `ToastTone`, `WindowControl`)
    `#[non_exhaustive]`.
- **`cubex`**:
  - `Vertex` gains `color` and `texture_layer` fields; struct-literal
    constructors must supply them (or use `Vertex::new` + builders).
  - `Material` no longer derives `Copy` (it now owns texture/shading metadata
    and uses `Clone`).
  - `Instance::with_material`, `Instance::set_material`,
    `Material::with_unlit`, `Material::with_double_sided`, and
    `Material::is_unlit` are no longer `const`.
- **`drawen-wgpu`, `drawen-vulkan`, and `drawen-ember` 0.2.0**:
  - `drawen_wgpu::GpuCacheStats` gains `scene_mesh_uploads`,
    `scene_mesh_evictions`, `scene_texture_entries`, `scene_texture_bytes`,
    `scene_texture_uploads`, `scene_texture_evictions`, and
    `scene_shadow_bytes`.
  - `drawen_vulkan::RendererStats` gains `last_cpu_prepare_ns`,
    `last_cpu_encode_ns`, and `last_gpu_ns`.
  - `drawen_ember::ContextBuilder` no longer implements `Clone`, `Copy`,
    `Send`, `Sync`, `UnwindSafe`, or `RefUnwindSafe`; `Format` gains
    `Rgbx8Unorm`, `Bgrx8Unorm`, `Rgb10a2Unorm`, `Rgbx10a2Unorm`,
    `Bgr10a2Unorm`, `Bgrx10a2Unorm`, `Rgba16Float`, and `Rgbx16Float`;
    `Error` gains `UnsupportedExtension` and `InvalidDmaBuf`.

### Semantic Text, compositional NodeScope, derived properties, extensible RuntimeApp, and dynamic subtrees

- **`drawen-widgets`**:
  - Added `TextRole` (`Body`, `Label`, `Heading`, `Caption`, `Muted`) and
    theme-aware semantic constructors on `Text` (`Text::themed`, `Text::body`,
    `Text::label`, `Text::heading`, `Text::caption`, `Text::muted`, plus
    `Text::role`), resolving color, font size, and weight against the active
    `Theme` during layout and paint and following live theme switches without
    reshaping when font metrics match. Added ergonomic builder overrides
    (`with_theme_color`, `with_color`, `with_font_size`, `with_weight`,
    `with_align`, `with_overflow`, `with_max_lines`). `Text::styled` remains
    unchanged for explicit `TextStyle` control.
  - Added `Visibility` (aliased as `Show`) and `Switcher` for property-driven
    conditional visibility and multi-view switching without recreating widgets
    (hidden children collapse to `Size::ZERO` and are skipped by paint,
    hit-test, and keyboard focus).
  - Implemented `ValueControl<T>` for 20 standard value controls (`Checkbox`,
    `Switch`, `Chip`, `Slider`, `Knob`, `Rating`, `RangeSlider`, `NumberInput`,
    `TextField`, `TextEdit`, `PasswordField`, `SearchField`, `PinInput`,
    `MultiSelect`, `DatePicker`, `KeybindInput`, `Sidebar`, `NavigationRail`,
    `TreeView`, `TreeTable`).
  - Promoted `Container` to the primary struct name and deprecated `Box` (alias
    for `Container`) so `std::boxed::Box` is no longer shadowed.
- **`drawen-ui`**:
  - `UiRuntime::layout` now drains `property_damage` at entry so direct
    `prop.set(...); runtime.layout(constraints)` calls in headless tests and
    scripts always observe pending property changes without requiring an
    intervening `take_redraw_request()` or `paint()`.
  - Added `UiRuntime::build`, `UiRuntime::build_with_environment`, and
    `UiRuntime::root_scope` for root-level composition without manual `root`
    handles or `.expect("root exists")`.
  - Expanded `NodeScope` with infallible child mounting (`add`, `add_with`,
    `child`), signal & state-sync shortcuts (`on`, `forward`, `sync_prop`,
    `sync_layout_prop`, `sync`, `sync_layout` via `ValueControl<T>`), derived
    property helpers (`map`, `combine`, `bind_mapped`, `bind_layout_mapped`),
    Stratagem placement (`place`), and keyed child reconciliation
    (`sync_children`).
  - Added `UiRuntime::map` and `UiRuntime::combine` (wrapping `Property::map` /
    `Property::combine` with automatic `retain`), plus `UiRuntime::sync_children`
    and `ChildBuilder` for keyed child reconciliation (`remove_subtree` for
    vanished keys, in-place reuse/reorder via `move_child`, `ChildBuilder`
    mounting for new keys).
  - Integrated `NodeScope` into `GemContext` (`mount`, `mount_at`, `append_with`,
    `append_to_with`).
- **`drawen-tasks`**:
  - Added `UiDispatcher::unbound()` and `UiDispatcher::attach_wake(...)` so
    worker senders can be constructed before `WindowApplication::attach_waker`
    runs.
- **`drawen` facade & examples**:
  - Extended `RuntimeApp` with `with_dispatcher` (automatic waker attachment and
    message draining in `window_event`/`tick`), `drain_dispatchers`, and
    capability/lifecycle hooks (`with_color_scheme_handler`, `with_waker_handler`,
    `with_notifier_handler`, `with_file_dialog_handler`, `with_tray_icon_handler`,
    `with_window_id_handler`, `with_window_manager_handler`).
  - Added `AppHost` and `HostedApp<H>` in `drawen::platform` and
    `drawen::prelude` so custom application structs can delegate standard
    `WindowApplication` boilerplate to `RuntimeApp` and override only specific
    callbacks.
  - Re-exported `TextRole`, `ThemeColor`, `ValueControl`, `ChildBuilder`,
    `Visibility`, `Show`, `Switcher`, `AppHost`, and `HostedApp` in
    `drawen::prelude`.
  - Simplified `system_scheme`, `minimal_window`, `bound_app`, `stratagem_app`,
    and `background_tasks` examples to use these abstractions.

### API ergonomics and localized property damage

- **`drawen-signals`**:
  - `Binding::merge(other)` combines two bindings into one RAII handle, and
    `From<Binding> for Subscription` lets bindings live anywhere subscriptions
    are stored.
  - `SubscriptionGroup` collects `Subscription`s and `Binding`s into a single
    group (`push`, `clear`, `len`, `is_empty`, `Extend`, `FromIterator`,
    `From<SubscriptionGroup> for Subscription`).
  - `Signal::forward_to(&property)`, `Signal::forward_map(&property, f)`, and
    `Signal::map(f) -> (Signal<U>, Subscription)` eliminate repetitive
    forwarding closures.
  - `PropertyDamage` gains targeted damage queues (`mark_paint_target`,
    `mark_layout_target`, `take_paint_targets`, `take_layout_targets`) and
    `Property` gains `watch_target` / `watch_fallback` while keeping
    `drawen-signals` dependency-free.
- **`drawen-core`**:
  - `Size::new_clamped(width, height)` floors negative and `NaN` extents to
    `0.0`.
  - `Constraints::available_size()` returns the largest finite size permitted by
    the constraints.
- **`drawen-ui`**:
  - `UiRuntime::bind_two_way` and `bind_two_way_layout` now return a single
    merged `Binding` instead of `(Binding, Binding)`.
  - `UiRuntime::retain(handle)` keeps subscriptions/bindings alive for the
    runtime's lifetime; `UiRuntime::retain_for(node, handle)` ties them to a
    `WidgetId` so they disconnect automatically on `remove_subtree` while
    surviving `move_child`.
  - `Widget::register_properties` now records the mounted node's `WidgetId` in
    `PropertyDamage`, so `drain_property_damage` routes registered paint
    properties through `invalidate_paint_for(id)` and registered layout
    properties through `invalidate_layout_for(id)` (including through
    `UiRuntime::bind` / `bind_layout`) instead of invalidating the full frame.
  - `UiRuntime::resize(size)` and `UiRuntime::paint_display_list()` remove
    window resize and redraw boilerplate.
  - `UiRuntime::mount` and `UiRuntime::append_with` introduce `NodeScope<'_, W>`
    for inline widget configuration (`widget`, `widget_mut`, `append`,
    `bind`/`bind_prop`/`bind_layout_prop`, `retain`/`retain_with`,
    `add_class`/`set_style_id`/`set_state`) with automatic `retain_for` scoping.
- **`drawen` facade & examples**:
  - Added `drawen::prelude::*` (omitting `drawen::Box` to avoid shadowing
    `std::boxed::Box`).
  - Added `drawen::platform::RuntimeApp` (also in `drawen::prelude`), a default
    `WindowApplication` adapter over `UiRuntime` with optional
    `with_system_theme` and `with_event_handler` hooks.
  - Simplified `minimal_window`, `bound_app`, and `stateful_app` examples to use
    the new helpers.

## 0.7.0 - 2026-12-19

### The desktop color scheme as a capability

- `drawen-core` gains `SystemColorScheme`, `ColorSchemePreference`
  (`NoPreference` — the default — `Dark`, `Light`), and `SystemPalette`, a
  plain-data bag of `Option<Color>` roles in the `Theme` trait's vocabulary:
  `background`, `surface`, `raised_surface`, `foreground`, `accent`,
  `accent_foreground`, `border`, `control_background`, `selection`,
  `muted_foreground`, `disabled_foreground`, `success`, `warning`, `danger`,
  and `title_bar_background`. Every `None` keeps the built-in palette's value
  or its derivation, so a partial palette still themes the whole application.
  All three types are re-exported from the facade.
- `WindowApplication` gains `color_scheme_changed(scheme)`, a default no-op
  callback beside `motion_preference_changed`. With the winit adapter's
  opt-in `system-scheme` feature it delivers the desktop's light/dark
  preference, accent, and — when the desktop ships a full theme — a
  `SystemPalette`, once after the window is created and before the first
  layout, again on every observed desktop change, and re-read on focus
  regain. There is no polling and no timer; without the feature nothing is
  read and the callback never fires.
- On Linux the adapter reads the XDG Settings portal
  (`org.freedesktop.appearance`, keys `color-scheme` and `accent-color`)
  synchronously at startup and watches `SettingChanged` on one dedicated
  `drawen-color-scheme` thread driven by `zbus::block_on` — subscribe first,
  then re-read once so a change landing between the startup read and the
  subscription is not lost, and deliver only observed differences. Each read
  also picks up the first available environment palette, in precedence order
  Omarchy → Qt → KDE: Omarchy's `colors.toml` (the current theme under
  `~/.local/state/omarchy`, with the `theme.name` slug fallbacks into
  `~/.config/omarchy/themes` and `$OMARCHY_PATH/themes`), Qt color schemes
  named by qtengine's `config.json` (`/theme/colorScheme`) or by qt6ct/qt5ct's
  `color_scheme_path`, and KDE's `kdeglobals` `[Colors:Role]` groups. A
  palette's own mode defines the appearance; the portal accent stays the
  fallback accent. A missing session bus or portal degrades to
  `NoPreference` and the watcher exits quietly.
- On macOS the adapter resolves the dynamic system colors
  (`windowBackgroundColor`, `labelColor`, `controlAccentColor`,
  `selectedContentBackgroundColor`, the status colors, and the rest of the
  role map) inside the application's `effectiveAppearance` through
  `performAsCurrentDrawingAppearance`, on the main thread, converting every
  color to sRGB. On Windows it reads `AppsUseLightTheme` from the
  `Themes\Personalize` registry key and the DWM `AccentColor` (ABGR),
  falling back to `ColorizationColor` (ARGB), through the safe
  `windows-registry` wrapper; the OS exposes no full UI palette there, so
  the built-in palettes supply the remaining roles. Both platforms re-read
  on focus regain. Other platforms report `NoPreference`.
- `SystemTheme::from_scheme(&scheme)` installs the scheme as a theme;
  `with_accent`, `with_palette`, `set_accent`, and `palette()` expose the
  same knobs directly. Reported palette roles override the built-in
  light/dark palettes; the accent precedence is palette accent, then scheme
  accent, then the built-in one. The accent re-derives the interaction
  tokens with the `Theme` default formulas — `selection()` at 24% alpha,
  `focus_ring()` at 70% of the accent's alpha, the dock hover and drop
  preview — and `accent_foreground()` picks whichever of white and the dark
  palette ink has the better WCAG `contrast_ratio` against the accent
  (at least 4.5). Hover and pressed control states re-derive from the
  effective tokens exactly like the trait defaults. Without an accent or
  palette every token delegates to `LightTheme`/`DarkTheme` byte-identically;
  `NoPreference` keeps Drawen's default dark appearance.
- Installing the theme through `UiRuntime::environment_mut().set_theme(...)`
  restyles the mounted tree in place — no widget is rebuilt. The new
  `system_scheme` example follows the desktop live and pins the contract to
  rendered pixels: a test applies an environment palette and asserts a
  corner pixel of the software-rendered frame carries the palette's
  background, not the built-in dark one. `style_showcase` gains a "Follow
  system" switch on the Appearance page that maps the delivered scheme onto
  the showcase palette while density, typography, radius, and motion stay
  manual; toggling it off restores the manual preset. See
  `docs/VISUAL_SYSTEM.md` and the AI guide's "Follow the desktop color
  scheme" recipe.

### Hardware video decode: paleo-hw and the opt-in hardware path

- The new `paleo-hw` crate implements platform hardware decoding behind the
  unchanged `paleo::VideoDecoder` contract — synchronous calls in, RGBA
  pictures out; platform asynchrony stays inside the crate. Its public
  surface is three items: `backend_name()` (`"media-foundation"`,
  `"va-api"`, `"video-toolbox"`, or `"none"`), `probe(codec)` — the
  per-machine driver question — and `open(info)`, which returns a decoder
  in the awaiting-keyframe state like the software backends. It is the one
  crate that opts out of the workspace `unsafe_code = "forbid"` lint,
  owning every native `unsafe` in the media stack.
- On Windows, Media Foundation hardware MFTs are enumerated with
  `MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_ASYNCMFT` and unlocked
  (`MF_TRANSFORM_ASYNC_UNLOCK`) before activation; a D3D11 device with
  video support feeds the MFT through a DXGI device manager, output is
  forced to NV12, and an `IMFAsyncCallback` bridge with exactly one
  outstanding `BeginGetEvent` and a 10 s stall guard drives the async
  contract. Pictures read back through one reused staging texture
  (`CopySubresourceRegion` + `Map`). H.264 and HEVC are supported.
- On macOS, a `VTDecompressionSession` is created with the
  hardware-accelerated decoder specification and limited-range NV12
  (`420v`) output; decode waits for asynchronous frames and collects the
  retained `CVPixelBuffer`s. VideoToolbox exposes no flush entry point, so
  `reset()` settles in-flight callbacks, invalidates and releases the
  session, and the next keyframe lazily rebuilds it. H.264 and HEVC are
  supported.
- On Linux, VA-API is loaded at runtime (`libva.so.2`/`libva.so` plus
  `libva-drm`) — a build never links it, and a machine without it probes
  unavailable. The first working `/dev/dri/renderD*` node initializes a
  headless display; H.264 decode submits FFmpeg-style picture/slice/weight/
  IQ-matrix buffers (the bookkeeping mirrors the software decoder
  picture-for-picture and is unit-tested on every host), reads NV12 back
  zero-copy through `vaDeriveImage` with a `vaGetImage` fallback, and
  resets by recreating the context while the surface pool survives.
  Streams outside the VA-API subset (POC type 1, field coding,
  transform-bypass, frame-number gaps, and the software parser's existing
  refusals) are rejected at open so the session falls back instead of
  misdecoding. H.264 only; HEVC/VP9/AV1 fall back to software.
- Selection is opt-in at every layer and no default feature set includes
  it: `paleo-video` gains `DecoderOptions::with_hardware(true)` and
  `open_decoder_with(info, &options) -> SelectedDecoder`
  (`is_hardware()`, `into_decoder()`); `paleo-player` gains
  `PlayerOptions::with_hardware_acceleration(true)` and
  `PlayerInfo::is_hardware_video()`; `drawen-widgets` gains
  `Video::open_paleo_hardware` / `open_paleo_audio_hardware`,
  `PaleoSession::open_hardware` / `open_audio_hardware` /
  `is_hardware_video()`, and `AudioPaleoSession::open_hardware`, all behind
  the `hardware` feature (the widget and facade features imply `media`).
  Any probe failure or open error falls through to the software decoder —
  the option never turns a playable file into an error — and a build
  without the feature behaves byte-for-byte as before. A hardware decoder
  that fails while decoding the opening pictures falls back to software and
  retries the opening seek, so a driver that cannot handle the stream still
  plays it. Selection happens once at open; a driver that dies later
  mid-playback reports an ordinary decode error until the file is reopened. The shared NV12→RGBA converter uses
  the same integer BT.601/BT.709 math as `paleo-h264`, so hardware and
  software pictures agree.
- The Windows path is tested against a mock async MFT implementing the
  real `IMFTransform` + event contract with DXGI-backed NV12 samples; the
  production decoder runs against it unmodified, falling back from
  `D3D11_BIND_DECODER` to plainer bindings so GPU-less runners still run
  the readback tests (or skip honestly). Selection and restart tests are
  ffmpeg-gated. See `docs/HW_DECODE.md` for the design, the codec matrix,
  and the zero-copy roadmap; `docs/MEDIA.md` documents the widget surface.

### Focus system: retargeting, roving tabindex, and event delivery

- `EventContext::focus_widget(id)` requests keyboard focus for another
  widget from inside an event handler — the composite-control pattern
  behind arrow navigation. The runtime validates the handle after the
  handler returns: a stale or non-focusable target clears focus instead of
  moving it. `LayoutContext` gains `widget_id()` (the node being laid out)
  and `layout_pass()` (a monotonic counter advancing once per full layout
  pass), so group registries can detect members removed or skipped by
  hidden containers.
- Tab order reads `Widget::tab_index()` live instead of a layout-time
  snapshot: a roving tabindex (the selected member at `Some(0)`, the rest
  at `Some(-1)`) takes effect after a paint-only property write, without a
  layout pass. Positive indices still sort first; equal indices keep tree
  order. A `FocusChanged` handler that requests layout now actually
  invalidates it, so a control closing its floating list on focus loss
  repaints correctly.
- `InputEvent::FocusChanged` now bubbles: after Target delivery to the
  gaining/losing widget it reaches every ancestor at `EventPhase::Bubble`
  (`target()` stays the widget that changed focus), unless
  `stop_propagation()` suppresses it. This is what lets a `Tooltip` wrapper
  observe its anchor's focus.
- Tab and Shift+Tab reach the focused widget first, through the full
  capture/target/bubble routing; a handler that calls `stop_propagation()`
  consumes the key, otherwise the runtime advances sequential focus after
  routing. Previously Tab was intercepted before widget dispatch and never
  delivered. With nothing focused, Tab still lands on the first/last stop.
- `Widget` gains two defaulted paint/hit-test hooks:
  `paint_above_children(context, environment, bounds)` paints indicators
  after the node's descendants inside the same clip and group-opacity
  layer — above content, below later siblings, overlays, and the focus
  ring — and `hit_test_floating(position)` lets a floating painter opt into
  window-space hit testing, consulted topmost-first before overlay and tree
  hit testing, so a zero-sized node like a viewport-anchored toast host can
  own the pointer. Both default to the previous behavior.

### Keyboard navigation across the widget families

- `RadioGroup` becomes a single roving tab stop with arrow navigation:
  Left/Up step back, Right/Down forward, wrapping at the ends, selection
  and focus moving together; every member reports the group's new
  `with_label` as its accessible description and its `pos_in_set`.
  `Slider` gains `with_label`, page steps of 1/10 of the range (arrows step
  1/100), and honored arrow auto-repeat. `TabBar` navigates with arrows
  (clamped at the edges), Home, and End, selection following focus.
  `MenuBar` gains a heading cursor: Left/Right wrap, Home/End jump,
  Enter/Space/ArrowDown activate, the cursor resets on focus gain and
  clears on focus loss.
- `Splitter` and `NavigationSplitView` dividers become focus stops and
  resize with the keyboard: arrows step the ratio by 0.01 (the split view's
  master width by 1%), PageUp/PageDown by 0.1 (10%), Home/End jump to the
  ends; `resized()` now fires on every user resize — pointer drag,
  keyboard, or accessibility — not only drags.
- Scrolling surfaces navigate with the keyboard: an overflowing
  `ScrollView` or `ListView` is a tab stop, arrows step one wheel notch
  (40 px) or one row, PageUp/PageDown step a viewport, Home/End jump to the
  ends, and a key scroll is consumed only when the offset moved, so a view
  at its bound lets an ancestor take over. `VirtualTable`, `TreeTable`,
  `PropertyGrid`, and `TreeView` page by a viewport
  (`floor(viewport / row_height)` rows); `DiffView` pages its selection.
  `TreeTable` and `PropertyGrid` select only on keys they handle — typed
  characters leave the selection untouched and unconsumed. `TreeView`
  Space activates a leaf instead of doing nothing. `NavigationRail` scrolls
  overflowing items with the wheel and keeps the keyboard cursor visible;
  `Breadcrumbs` collapses two-item trails and leaves idle keys to
  ancestors.
- Arrow auto-repeat is honored in `SegmentedControl`, `TreeView`,
  `DatePicker`, `DateRangePicker`, and `Menu`, while activation keys
  (Enter/Space) everywhere ignore repeat — a held Enter must not
  re-activate a row, a held Space must not toggle a selection back.
- `Slider`, `NumberInput`, `DatePicker`, `DateRangePicker`, `TreeView`,
  `TabBar`, and `SegmentedControl` gain the bindable `enabled()` property
  (joining `Button`, `Checkbox`, `Switch`, `TextField`, and `Dropdown`):
  disabled widgets ignore input, skip sequential focus, report
  `DISABLED`, match `:disabled` in DSS, and paint muted; a `TreeView`
  keeps wheel-scrolling while disabled, and the date pickers re-shape
  their muted day labels (a layout property).
- `VirtualList`, `VirtualTable`, `TreeView`, `TreeTable`, and `LogView`
  gain the user-only `context_menu_requested(point)` signal: a secondary
  press selects the row under the pointer (keeping an existing
  multi-selection when the pressed row is already selected), requests
  focus, and emits the widget-local press position while still bubbling,
  so a `ContextMenu` wrapper opens its menu with no extra wiring.

### Dropdown floats its list

- `Dropdown` renders its options through the runtime overlay layer: the
  new `DropdownPopup` widget, obtained from `Dropdown::popup()` and
  appended as the dropdown's single child, floats below the field, flips
  above when the viewport is too small, scrolls past eight rows, and
  closes on outside click. A dropdown without its popup child shows no
  list — the construction contract changed.
- An open list navigates without committing: arrows move the highlight
  (auto-repeat honored), PageUp/PageDown step eight, Home/End highlight the
  ends, and Enter, Space, or a click commits and closes; Escape, outside
  click, and focus loss close without changing the selection. Arrows on a
  closed list open it. Type-ahead jumps to the matching option —
  highlighting while open, committing directly while closed, like a native
  select — with a 1 s buffer on the animation clock. Previously arrows
  committed the selection immediately.
- `Dropdown` gains the `enabled()` property; accessibility reports
  `ComboBox` with `EXPANDED` state and Expand/Collapse/Increment/Decrement
  actions. `MultiSelect` stays inline. See `docs/RECIPES.md` recipe 33.

### Accessibility: named controls and synthetic item children

- `Widget::accessible_text()` (defaulted to `None`) names unlabeled
  focusable controls from their text children: the runtime concatenates
  the visible, non-focusable descendants' text in tree order, and `Text`
  implements the hook — so `Button`, `Checkbox`, and `RadioButton` gain
  accessible names from their labels with no API change on those widgets.
- `Widget::accessibility_children()` and `accessibility_child_action()`
  (both defaulted) expose widget-painted items as named semantic children
  without materializing widgets: `Menu` and `MenuBar` entries,
  `Autocomplete` suggestions, `Sidebar`/`NavigationRail` items, `Stepper`
  steps, `TabBar` tabs, `TreeView`/`TreeTable` rows, and the visible window
  of `VirtualList`/`VirtualTable`. Children carry widget-local `bounds`
  (the new `Accessibility::with_bounds`), states (`SELECTED`, `DISABLED`,
  `EXPANDED`/`COLLAPSED`), and Select/Expand/Click actions; they never join
  the tab order, and a Focus action on a child focuses the owner. A Click
  the widget declines is retried as Select when the widget declares it.
  `Accessibility` gains the public fields `pos_in_set`, `set_size`, and
  `bounds`; `AccessibilityRole` gains `RadioGroup`;
  `AccessibilityState` gains `COLLAPSED`.
- Selection through assistive technology announces itself:
  `VirtualList`/`VirtualTable` Select emits `selection_changed()`,
  `Sidebar`/`NavigationRail` Select emits the user-only `changed()` and
  scrolls the cursor into view; same-row repeats are silent no-ops.
  `Menu` hover skips disabled rows and separators, and its accessible
  value names the highlighted row.
- `Tooltip` shows on hover or anchor keyboard focus and stays while either
  remains, and its text becomes the anchor's accessible description even
  while the bubble is hidden: a hidden semantic wrapper keeps its
  described children in the tree, re-parented under the wrapper's parent,
  and a `Tooltip`-role node passes its label down as a description hint.

### One overlay scrollbar for every scrolling surface

- `drawen-ui` gains the shared `Scrollbar` mechanism — plain interaction
  state, not a widget — with `ScrollbarAxis`, `ScrollbarMetrics`
  (`from_theme`), `ScrollbarGeometry` (viewport/offset/content math,
  `None` when nothing overflows), and `ScrollbarPress` (thumb grab or
  track page), all re-exported from the facade. `ScrollView`, `ListView`,
  `TextEdit`, `TreeView`, `VirtualList`, `CodeView`, and `MarkdownView`
  share it: an overlay bar along the trailing edge when content overflows,
  no layout space reserved, painted through `paint_above_children`,
  presses intercepted before content so a bar press never selects a row
  or activates a link; thumb drag scrolls, track click pages. `TextEdit`
  keeps its layout-reserving bar through custom metrics.
- `Theme` gains the scrollbar token family: `scrollbar_thickness()`
  (6 px), `scrollbar_inset()` (thickness/3), `scrollbar_min_thumb()`
  (4 × thickness), `scrollbar_track()` (`overlay(0.06)`),
  `scrollbar_thumb()` (`overlay(0.32)`), and the hover/active thumb tints
  (1.4×/1.9× alpha). See `docs/VISUAL_SYSTEM.md`.

### Text input: selection, caret, and undo

- `TextField` and `TextEdit` selection is now expressed in Unicode scalar
  indices, matching `cursor()`: `selection()` returns a char-index range and
  `select(anchor, focus)` takes char indices, where both previously used
  UTF-8 byte offsets. The signatures are unchanged; code that passes byte
  offsets for non-ASCII text selects different ranges. Selectable `Text`
  labels keep their byte-range API.
- Triple-click selects the pressed logical line in `TextEdit` and the whole
  value in `TextField` (double-click still selects a word; the click window
  is 400 ms and ±4 px). The caret blinks in 530 ms half-cycles while focused,
  resets to solid on every handled event, and stays solid under reduced
  motion; blink and autoscroll repaints stay inside the widget's bounds
  (`local_animation_damage`).
- Consecutive typing and deletes coalesce into single undo entries: edits
  of the same kind within 500 ms at adjacent positions group together, a
  typed whitespace character joins the preceding word's entry and closes
  the group, and pastes, IME commits, word deletes, and selection
  replacements stay standalone. Caret moves, selection writes, `set_text`,
  and undo/redo break the group. The 256-entry / 4 MiB undo budgets are
  unchanged; one Ctrl+Z now undoes a whole typed run.
- `TextEdit` gains a scrollbar (10 px wide, 24 px minimum thumb) that
  appears only on overflow, reserves its width with a single rewrap, and
  supports thumb drag and track-click paging; PageUp/PageDown move the
  caret one viewport keeping its column (Shift extends, Ctrl/Cmd jumps to
  the document ends); and drag-selecting past the viewport edge autoscrolls
  at 40–600 px/s proportional to the distance, extending the selection each
  tick and stopping at the scroll end. In an unbounded parent `TextEdit`
  now caps at its 120 px default viewport and scrolls internally instead of
  stretching to the whole document; bounded parents are unchanged.
- The text display and shape are cached once per layout: without an IME
  preedit, caret moves and paints read the editor buffer directly instead
  of cloning the document, and `TextEdit` shapes once instead of twice.
- `TextLayout` caret resolution is corrected at hard breaks and empty
  lines: a byte just before a newline, on an empty middle line, or after a
  trailing newline now resolves to its own line, and the caret x is
  searched only among that line's clusters, so line and x can never
  disagree. Soft-wrap boundaries keep their previous behavior. See the
  regression tests beside `drawen-render`'s text module.
- Selectable `Text` labels extend their selection with arrow keys, Home,
  and End: Shift extends from a fixed anchor, a plain arrow first collapses
  an existing selection to the edge it points at, auto-repeat is honored
  for navigation while Ctrl+C/Ctrl+A/Escape stay one-shot, and steps never
  split a UTF-8 character.

### Text input: placeholder, read-only mode, and context menus

- `TextField` and `TextEdit` gain the bindable `placeholder()` property
  (layout; painted in `theme.muted_foreground()` only while the value is
  empty and no preedit is active, never affecting the control's size) and
  `read_only()` (paint), with `with_*` builders and `&mut` setters.
  Read-only is distinct from disabled: the control stays focusable and
  selectable — caret movement, selection, and copy keep working — while
  typing, deletion, paste, cut, undo/redo, and IME preedit are blocked and
  accessibility `SetValue` is refused. DSS matches `text-field:read-only`
  and `text-edit:read-only`; accessibility reports `READ_ONLY`. Turning
  read-only on ends any active IME composition; programmatic `set_text` and
  binding copies still work.
- A secondary press requests focus, moves the caret to the press unless it
  lands inside the existing selection, and emits the user-only
  `context_menu_requested(point)` signal in widget-local coordinates —
  while still bubbling, so a `ContextMenu` wrapper opens its menu with no
  extra wiring. Use the wrapper or the signal, not both.
- The public editing API `selected_text()`, `select_all()`,
  `insert_text(text)`, and `delete_selection()` supports application-owned
  Cut/Copy/Paste/Select All menu items; `insert_text` and `delete_selection`
  emit `changed()` like user edits and no-op while read-only.
  `UiRuntime::read_clipboard()` and `write_clipboard(text)` expose the same
  clipboard instance the editable widgets use, so application-driven
  clipboard work stays consistent with Ctrl+C/Ctrl+V without an
  `EventContext`. See the AI guide's text-input context-menu recipe and
  `docs/RECIPES.md` recipe 25.

### NumberInput: structural validation and stepping

- `NumberInput` filters typing and paste structurally: at most one leading
  sign and one decimal point, digits never landing before an existing sign,
  and a paste keeps its valid prefix (`"1.2.3"` becomes `"1.23"`, `"--5"`
  becomes `"-5"`).
- Committing unparseable text (Enter or focus loss) no longer silently
  reverts to the last committed number: the text stays visible,
  `is_valid()` reports false, the border defaults to `theme.danger()`, DSS
  matches `number-input:invalid`, and accessibility reports `INVALID`,
  while `value()` and `changed()` stay untouched. Escape reverts; a
  successful commit, step, or property write clears the flag.
- PageUp/PageDown step by ten times `step`, and the wheel steps one `step`
  per event while focused (consuming the scroll); unfocused, the wheel
  falls through to text scrolling or ancestors. Arrow stepping and the
  clamp to `[minimum, maximum]` are unchanged.

### Toasts: hover pause, click dismiss, and an action button

- `Toast` gains `with_action(label)` (and `action()`), rendering an
  accent-filled button beside the message; the message wrap width reserves
  the button's width. `ToastHost` and `ToastHandle` gain the user-only
  signals `dismissed(id)` — emitted when the user closes a toast by clicking
  its body — and `action_clicked(id)` — emitted when the user clicks the
  action button, which also closes the toast. Programmatic
  `handle.dismiss(id)` emits neither.
- A hovered card pauses its expiry countdown and resumes it on pointer
  leave; other queued toasts keep expiring. Hover and press tint the card
  through `theme.overlay`, and the pointer cursor becomes a hand over a
  card. A body click captures the pointer and dismisses only on release over
  the same card; release outside, pointer cancel, and clicks outside all
  cards leave the queue alone. The accessibility Click action closes the
  newest toast like a body click.
- Toasts are no longer hit-test transparent: the host consumes pointer
  events over its painted cards through `hit_test_floating`, sharing one
  geometry routine between paint, hit test, and pointer handling.
  Applications that relied on clicks passing through a toast to the widgets
  beneath will see different behavior. The guidance is now "status reports
  and at most one short action" — see the AI guide and `docs/RECIPES.md`
  recipe 11.

### Motion contract: discrete animations sleep until their next change

- `Widget` gains `next_animation_change_in() -> Option<Duration>`, defaulted
  to `None`. `None` means the widget animates continuously and needs the
  standard frame cadence; `Some(wait)` means its pixels change only at
  discrete moments — a blinking caret, a pending debounce — and `wait` is
  the time until the next change, measured from the state
  `advance_animation` last left behind. `UiRuntime::next_frame_in` now
  aggregates the minimum wait over all animating widgets instead of always
  returning the 16 ms animation interval, shortening it only when another
  animation needs frames sooner. The report is only consulted while
  `is_animating()` is true and the widget is visible, and it forwards
  through `Styled` wrappers.
- `TextField` and `TextEdit` report the wait until the next caret flip
  (530 ms half-cycles), so a focused, resting caret schedules one frame per
  blink instead of a continuous frame loop; `TextEdit` falls back to the
  continuous cadence while a drag autoscroll is armed. `SearchField` reports
  the remaining debounce quiet period, then one immediate frame to flush the
  deferred delivery. `ToastHost` sleeps through a toast's full-alpha hold
  and schedules one frame exactly when the fade-out begins (or at expiry
  under reduced motion); a hovered card keeps the standard cadence because
  its countdown may resume the instant the pointer leaves.
- The contract is additive — the trait method is defaulted and
  `next_frame_in` keeps its signature — but adapters that assumed a fixed
  cadence set must now honor arbitrary waits, and an application that
  piggybacked work on the caret's frame loop must schedule its own
  animation. See `docs/PERFORMANCE.md` and `docs/AI_GUIDE.md`.

### Layout audit: the paint-only contract, verified

- `UiRuntime` gains a sanitizer-style layout audit
  (`set_layout_audit(bool)` / `layout_audit()`), on by default in debug
  builds and off in release. A frame that re-records paint over a retained
  layout after a paint-only invalidation claims nothing read during
  `Widget::layout` changed; the audit verifies that claim by re-running
  layout and recording a second display list. A mismatch emits an error
  `Diagnostic` naming the widget whose bounds, visibility, or paint order
  changed — or a stale layout-derived cache when geometry is equal — covers
  both recordings with damage, and paints the fresh output, healing the
  frame. A clean frame keeps its original recording. The audit never runs on
  idle or layout-damaged frames and never schedules frames; release behavior
  is byte-identical. Tests asserting exact pass or widget-call counts across
  a paint-only invalidation can opt out. See `docs/AI_GUIDE.md` and
  `docs/PERFORMANCE.md`.

### Motion: easing curves, springs, and styled transitions

- `drawen-render` gains a motion module that is plain data with no clocks,
  frames, or scheduling, so callers stay in charge of when values move.
  `Easing` remaps linear progress onto a timing curve: `Linear`, `Smooth`
  (smoothstep, the default), and `CubicBezier` built with
  `Easing::cubic_bezier(x1, y1, x2, y2)`, solved with Newton iterations and a
  bisection fallback, so curves that start or end flat still resolve. The
  presets are `LINEAR`, `SMOOTH`, the CSS curves `EASE`, `EASE_IN`, `EASE_OUT`,
  and `EASE_IN_OUT`, and the `MICRO`, `ENTER`, and `EXIT` roles. `Spring`
  (public `stiffness`, `damping`, and `mass`; presets `SOFT`, `STANDARD`, and
  `BOUNCY`, plus `Spring::critically_damped`) drives a `SpringMotion` with
  semi-implicit Euler in substeps of at most 1/240 s. A new target keeps the
  current velocity, so retargeting mid-flight is continuous. `Progress`
  advances a bounded value toward its target in fixed steps and reads it back
  through `eased(curve)`. All four types are re-exported from `drawen::render`.
- `PaintTransition::with_curve` gives hover, press, and focus transitions a
  curve. The transition now stores linear progress and eases it when a widget
  reads `hover()`, `press()`, or `focus()`; the default curve reproduces the
  smoothstep the runtime applied before, so painted output is unchanged.
  `Theme::motion_curve()` supplies the default curve (`Easing::MICRO`), and
  `TransitionStyle { duration, curve }` carries a node's own timing.
- `Tooltip` and `Toast` fade in for the theme's animation duration along the
  theme's motion curve instead of a fixed linear ramp. Both clamp an overshooting
  curve to `0.0..=1.0`.
- DSS gains three node properties. `transition` sets the length and curve of
  the node's own hover, press, and focus change, for example
  `transition: 80ms ease-out` or `transition: 160ms cubic-bezier(0.2, 0, 0, 1)`.
  `elevation` paints a drop shadow behind the node, blurred by its height,
  offset below it, and tinted with the `:root` `shadow-color` token, which
  `Theme::shadow_color()` exposes. `opacity` fades the node and its
  descendants as one group, multiplying with the opacity of their ancestors.
  See `docs/DSS.md`.

### Color science: linear light, OKLab, and dithered gradients

- `Color` gains color-space helpers in `drawen-core`:
  `to_linear`/`from_linear` convert the sRGB channels to and from linear light
  through the same transfer curve every renderer uses, `mix_linear`
  interpolates in linear light, `to_oklab` and `mix_oklab` convert to and
  interpolate in the perceptually uniform OKLab space, and
  `relative_luminance` and `contrast_ratio` compute WCAG contrast for text
  and background colors. `Oklab`, `srgb_to_linear`, and `linear_to_srgb` are
  public for scalar use. Interpolating in OKLab keeps hue and lightness even,
  so a blue fading to white stays blue instead of passing through violet.
- `Gradient::with_space(GradientSpace::Oklab)` interpolates the stops in
  OKLab instead of the stored sRGB values (`GradientSpace::Srgb`, the
  default). `Background::with_space` exposes the choice on the widget and
  keeps it when the stops are replaced. The interpolation space changes only
  the values of the ramp every renderer already samples, so no shader or
  widget cache changes.
- Gradients are dithered with a 4×4 ordered Bayer matrix in the wgpu and Vulkan
  gradient shaders and in the software renderer. The dither adds at most half
  of one 8-bit level before linearization, breaks up the visible bands of
  slow ramps, and costs no memory. Solid fills and images are not dithered.

### Software renderer parity with the GPU

- `drawen-software` follows the GPU executors' raster model instead of
  approximating it. It evaluates the same signed distance as the shape
  shaders, derives the antialiased edge width from the same 2×2 pixel block,
  and blends every draw in linear light, including glyphs. Fills and shadows
  skip the per-pixel distance work where the distance function guarantees full
  coverage, so interior pixels are written directly.
- Gradients sample the same 256-texel ramp as the GPU, interpolating between
  neighboring texels with the same coordinates the shader uses. Text is
  composed once into a bitmap through the new `drawen_render::compose_text_bitmap`,
  shared with the Vulkan executor, and nearest-sampled. Images are sampled
  bilinearly with clamp-to-edge, matching the GPU sampler.
- Clips are integer scissor rectangles that intersect down the clip stack, and
  damage repaints start from an exact scissor of the dirty rectangle.
- The golden tests in `drawen-vulkan` now demand at most one byte level
  inside shapes and three on antialiased edges, with a mean edge difference
  below one half of a level. The previous tolerances allowed up to 160 levels
  on edges, because the software renderer drew hard, unantialiased edges there.
  The suite also covers gradients at scale factors 1.0, 1.5, and 2.0, and
  `drawen-software` compares 1000 randomized scenes against a per-pixel
  transcription of the shaders. Rendered output therefore changes on shape and
  glyph edges: applications that compare their own golden images against the
  software renderer need new references.

### Motion contract: self-animating indicators

- `Spinner` and `Skeleton` advance their own phase through
  `Widget::advance_animation`, so an indeterminate spinner spins and a
  skeleton shimmers without the application driving a clock. Both report
  `local_animation_damage`, keeping repaints inside their bounds plus the
  effect margin, and freeze while hidden or offscreen like every purely
  visual animation. The spinner turns once per second; the skeleton band
  sweeps in 1.6 s. A determinate spinner (`progress` is `Some`) never
  animates.
- Both indicators honor the reduced-motion switch: with
  `UiEnvironment::set_animations_enabled(false)` the phase freezes at its
  current value and `UiRuntime::next_frame_in` returns `None`, so a static
  ring or block costs no frames. The new `with_animated(false)` builder (and
  `set_animated`) opts out of self-animation entirely for a subdued static
  placeholder or manual `advance_phase` control; the manual phase API is
  unchanged.

### Motion contract: the OS reduced-motion preference

- `WindowApplication` gains `motion_preference_changed(reduced_motion)`, a
  default no-op callback beside `presentation_changed`. The winit adapter
  queries the OS preference once after the window is created — before the
  first layout, so applications can disable animations from the very first
  frame — and re-queries it whenever the window regains focus, delivering
  only observed changes. There is no polling and no timer: focus regain is
  the event-driven moment to notice a preference toggled while the window
  was sidelined.
- Windows reads the persisted "animation effects" accessibility setting
  (Settings > Accessibility > Visual effects) from the `UserPreferencesMask`
  binary under `Control Panel\Desktop`: byte 4, bit `0x02`, the same layout
  Wine's win32u uses for `SPI_GETCLIENTAREAANIMATION`. The read goes through
  the safe `windows-registry` wrapper, keeping the adapter free of unsafe
  FFI; the crate is now a non-optional Windows dependency shared with the
  notification registrar. A missing or short value keeps animations on
  rather than guessing. macOS queries
  `NSWorkspace.accessibilityDisplayShouldReduceMotion` through `objc2-app-kit`
  on the main thread. Other platforms report `false`, leaving the preference
  to the application.
- The canonical examples forward the preference to
  `UiEnvironment::set_animations_enabled(!reduced_motion)` and call
  `UiRuntime::settle_animations()`, so in-flight transitions snap to their
  targets and decorative loops stop scheduling frames. `docs/AI_GUIDE.md`
  gains a "Respect the OS reduced-motion preference" recipe.

### Motion contract: animated expansion and smooth scrolling

- `Expander` animates its height between the header alone and the header plus
  the body over the theme's `animation_duration`, eased by its `motion_curve`.
  The body keeps its natural size and the section clips it while the height
  travels, so the content never reflows mid-glide; each animation tick marks
  layout damage, because the growing section pushes its siblings. The first
  layout presents the configured state without animating from it, reduced
  motion or a zero theme duration snaps every change, and a settled expander
  schedules no frames. `expanded()` and `toggled()` keep their semantics: the
  property and the user signal report the target state immediately, the glide
  is internal animation state.
- `ScrollView` gains opt-in smooth wheel scrolling through
  `with_smooth_scrolling(true)` (and `set_smooth_scrolling`, which snaps an
  in-flight glide when disabled). The default stays byte-identical: the wheel
  writes the offset directly. Enabled, the wheel retargets an exponential
  approach — 120 ms time constant, snapping to the target within half a pixel
  — that writes the same `offset` property each frame, so bindings and
  `changed` subscriptions follow the motion. Successive wheel ticks
  accumulate against the glide's target rather than restarting from the
  current offset. A programmatic `set_offset` or a bound write jumps
  immediately and retargets the glide; the view detects writes it did not
  make through a mirror of its last written value. Reduced motion scrolls
  directly. Repaints stay inside the clipped viewport
  (`local_animation_damage`), and a settled view schedules no frames.

### Depth: the elevation shadow table and surface tint

- `drawen-render` gains an elevation shadow table (`elevation_layers`,
  `elevation_reach`, `ShadowLayer`) and `PaintContext::draw_elevation`. A
  raised surface now casts one shadow made of three analytic layers — a
  broad ambient halo, a penumbra, and a tight umbra core that rests below
  the surface — the way physical light produces an umbra, penumbra, and
  ambient occlusion. The geometry is plain data: knots at the familiar
  material heights (1, 2, 3, 4, 6, 8, 12, 16, 24 px) interpolated linearly,
  scaled above the tallest knot so a 64 px DSS elevation still reads taller
  than 24 px. Every layer is the same cheap analytic `Shadow` command every
  backend already renders, so no backend change is needed; only the command
  count grows. `draw_shadow` stays for single-layer contact shadows (slider
  and switch thumbs, the focus halo).
- `Theme` gains `elevation_tint(elevation)`, a surface overlay that grows
  with height. `DarkTheme` brightens raised surfaces from 5% foreground tint
  at 1 px to 16% at 24 px so depth reads even where a shadow falls on
  nothing; `LightTheme` and the trait default stay transparent, so light
  palettes paint byte-identical surfaces. `tint_surface(background, tint)`
  composites the overlay in sRGB while keeping the surface's own alpha
  coverage. `SystemTheme` and `DssTheme` forward to the fallback theme.
- `Card` and `Dialog` paint the three-layer shadow and tint their raised
  surface; `Tooltip`, `Menu`, `Toast`, `CommandPalette`, `FloatingHost`,
  `DockArea`'s overflow menu, and the `Video` badge switch to the layered
  shadow. DSS `elevation` uses the same table, and its damage reach now
  follows the widest layer (`elevation_reach`) instead of a flat
  `2 × elevation`, so a raised hover repaints exactly the shadow it casts.

### Shape: per-corner radii and squircle corners

- `drawen-core` gains `CornerRadii` (four independent radii in CSS order —
  top-left, top-right, bottom-right, bottom-left — with `all`, `clamped`,
  `expanded`, `scaled`, `floored`, and `quadrant` helpers) and `ShapeCorners`, which
  pairs the radii with a squircle exponent. `ShapeCorners::uniform(r)` is the
  familiar circular corner; `with_squircle(n)` reshapes every arc onto the
  Lp ball of exponent `n` (clamped to `2.0..=8.0`), the superellipse family
  that reads as a continuous-curvature "squircle" at `n = 4` and approaches
  the plain rectangle as `n` grows. Both types are re-exported from the
  facade.
- The rounded display commands — `FillRoundedRect`, `StrokeRoundedRect`,
  `Shadow`, and `FillGradient` — carry `corners: ShapeCorners` instead of a
  single `radius`, and the `PaintContext` helpers accept
  `impl Into<ShapeCorners>`, so every existing call site that passes an
  `f32` compiles and paints unchanged. `draw_elevation` spreads the three
  shadow layers over the surface's own corners.
- All three backends render the general path. The wgpu and Vulkan shape and
  gradient shaders select the corner radius by quadrant and evaluate the Lp
  norm only when the exponent exceeds 2 and both legs are positive; the
  software renderer mirrors the same field, keeps its 1-Lipschitz interior
  spans (an Lp norm with exponent ≥ 2 is 1-Lipschitz in the Euclidean
  metric), and falls back to a conservative plain-rect interior inset by the
  largest radius. Uniform circular corners take the previous code path
  verbatim in every backend, so default output stays byte-identical; the
  randomized software↔shader-reference parity test now mixes per-corner
  radii and squircle exponents into its 1 000 scenes. Non-finite or negative
  radii and exponents below 2 are rejected as `NonFiniteGeometry` before
  any pixel is touched.

### Shape: per-corner `border-radius` in DSS

- DSS `border-radius` accepts the CSS shorthand of one to four lengths:
  `8px` rounds every corner, `8px 2px` pairs the diagonals, `8px 2px 4px`
  copies the horizontal pair, and `8px 0 0 8px` rounds each corner on its
  own. Each part is a full length, so `calc()` with inner spaces works.
  `DssStyle::corner_radius` is now `Option<CornerRadii>` and
  `corner_radius_or(fallback)` returns `CornerRadii`, so the shorthand flows
  through every styled widget: surfaces, borders, elevation shadows, and
  the keyboard focus ring all follow the node's own four corners. Uniform
  values keep the previous circular fast path, so existing sheets paint
  byte-identical output.
- Widgets adopt the per-corner radii where their geometry allows it: slider
  and range-slider thumbs scale all four corners with the hover/press grow
  while their circular placement math follows the largest corner, menu and
  command-palette row highlights scale the surface corners proportionally,
  and the tooltip nib clamps away from the largest corner. A per-corner
  `:root` radius collapses to its largest corner for the scalar
  `Theme::corner_radius` token; widgets that consume DSS directly keep all
  four. See `docs/DSS.md`.

### Depth: rounded clips and true group opacity

- `drawen-render` gains `DisplayCommand::PushLayer { bounds, corners, opacity }`
  and `PopLayer`, with `PaintContext::push_layer`, `pop_layer`, and the scoped
  `with_layer`. A layer isolates state like `Save`: transforms, clips, and
  opacity recorded inside cannot leak into the commands that follow, and layers
  nest. The opacity is clamped to `0.0..=1.0` and a non-finite value is rejected
  as `NonFiniteGeometry`; an opacity of at least one with square corners is a
  plain rectangular clip that costs no offscreen target. `DisplayListStats`
  gains a `layers` counter.
- All three backends composite a layer once. The software renderer draws the
  subtree into a pooled offscreen buffer and blends it through the rounded-box
  coverage; the wgpu and Vulkan executors retarget recording into a pooled
  offscreen texture and composite it through a rounded-box signed-distance
  shader that samples the layer texture, so the group fade and the rounded clip
  apply to the composed result rather than to each draw. Layer content records
  in full into its own cleared pixel grid, and only the composite meets the
  frame's damage region, so a retained repaint never blends a translucent group
  twice. Offscreen targets reuse by exact size with least-recently-used trimming
  over a 32 MiB budget and keep the last target resident; a layer larger than the
  device's maximum texture dimension is rejected as `LayerTooLarge`, and an
  unbalanced stream as `UnmatchedLayerPush`/`UnmatchedLayerPop`. Where a layer's
  rounded edge coincides with a content edge the two antialiased coverages
  multiply, identically in every backend.
- `drawen-ui` paints a faded subtree — a widget's `subtree_opacity` times the
  node's DSS `opacity`, below one — as one group layer instead of a per-draw
  opacity push, so overlapping children blend with each other first and the fade
  applies once. The layer bounds reach past the subtree's widest elevation shadow
  (`shadow_reach`) plus the standard effect margin, so shadows and focus rings
  fade with the group instead of being clipped. A widget that clips its children
  rounds that clip to an explicit DSS `border-radius` through a full-opacity
  layer; the theme's default radius shapes only the widget's own surface, so a
  clipping widget without a declared radius keeps the plain rectangular clip and
  its offscreen-free, byte-identical path. An unaffected node (`opacity: 1`, no
  declared clip radius) records no layer at all.

### Typography: tracking tokens, cap-height centering, and the 4-point grid

- `drawen-render` gains `Tracking`, an em-relative letter-spacing table with
  three tokens: `Tight` (−2%), `Normal` (0%), and `Wide` (+5%) of the shaped
  font size. `TextStyle::with_tracking` resolves the token against the label's
  own size after DPI and point conversion, so the same style keeps its
  proportions at every size, and the resolved gap adds to any explicit
  `with_letter_spacing`. The tokens mirror the theme's
  `letter_spacing_tight/normal/wide` values but scale with the text rather than
  the theme's base size.
- `TextStyle::with_cap_height_centering` raises the baseline by
  `(ascent − cap_height) / 2` so uppercase-only labels center on their ink
  instead of leaving the font's accent space above the caps. The cap height is
  the primary face's OS/2 `sCapHeight`, exposed through the new
  `FontFace::cap_height(size)`; the line box height is unchanged and both
  natural and explicit line heights are centered. A face without a cap height
  (OS/2 before version 2) keeps the historical baseline, so the option degrades
  gracefully. Parsing is zero-copy and only runs when a caller asks.
- `TextStyle::with_grid_snap` rounds every positive line box to the nearest
  multiple of 4 logical pixels — the 4-point grid — ties away from zero and
  never below 4, while a zero height stays zero. It applies to natural and
  explicit line heights alike, keeping multi-line text on a uniform vertical
  rhythm and pairing with cap-height centering for grid-aligned labels.
- All three are opt-in and disabled by default, so the historical measurement
  stays byte-for-byte identical. Like the rest of the typography they are baked
  into glyph positions and line metrics during shaping, add no per-glyph
  storage, and join the layout cache key, so restyling never serves stale
  geometry. The `Text` widget carries them through its reshape fingerprint and
  the DSS font merge. See `docs/FONTS.md`.

### Icons: a named vector glyph set

- `drawen-widgets` gains `Icon`, a decorative widget that paints one named
  procedural glyph into a square box, and `IconName`, the glyph set: `Check`,
  `Close`, `Plus`, `Minus`, the four chevrons, the four arrows, `Search`,
  `Menu`, `Info`, `Warning`, `Error`, and `Dot`, with `IconName::ALL` for
  galleries. Every glyph is a handful of rotated capsules, rings, and dots —
  the same display-list primitives the checkbox tick and dropdown arrow use —
  so icons stay crisp at any size and DPI on every backend without font
  glyphs, raster assets, or a cache. `Check` and `ChevronDown` reuse the
  control glyphs byte-for-byte; rotated variants compute their capsule centers
  and angles in world space so each capsule records a single composed
  transform, matching the engine's transform convention.
- The icon lays out as a square of `with_size` logical pixels (default 16),
  constrained like any fixed-size widget. The color resolves from the explicit
  `with_color`, then the DSS `color` declaration, then the theme foreground;
  the stroke defaults to 12% of the box (at least one pixel), overrides through
  `with_stroke`, and never paints wider than half the box. Non-positive and
  non-finite sizes and strokes normalize away on every write, builders and
  setters alike. Icons are hit-test transparent and carry no signals —
  interactivity comes from a parent `Button` — and post-mount changes go
  through `UiRuntime::widget_mut_as::<Icon>(id)`. The style target is `icon`.
  See `docs/RECIPES.md` recipe 43.

### Optics: a Kawase backdrop blur for modal overlays

- `drawen-render` gains a self-contained backdrop effect.
  `DisplayCommand::BackdropBlur { bounds, corners, radius }` samples the pixels
  already painted beneath its bounds, blurs them, and composites the result back
  through a rounded distance field — it isolates no state, so nothing is saved
  or restored. `PaintContext::backdrop_blur(bounds, corners, radius)` records it
  only for a positive radius (a NaN radius still reaches the executor, which
  reports it as `NonFiniteGeometry`). The shared pass rule
  `drawen_render::backdrop_passes(radius, scale_factor, width, height)` runs one
  Kawase iteration per doubling of the physical radius, clamped to
  `BACKDROP_MAX_PASSES` (8) and capped so no mip collapses to zero;
  `DisplayList::backdrop_damage_bounds()` reports the transform-aware union of
  every frame-level blur (blurs inside offscreen layers are excluded, since the
  layer buffer repaints in full).
- `drawen-software` implements the reference Kawase chain in
  `renderer/backdrop.rs`: a one-to-one capture, a down chain (center ×4 plus four
  half-texel diagonals /8) and an up chain (the eight-tap /12 kernel), bilinear
  clamp-to-edge sampling in premultiplied linear light, and a composite through
  the same rounded coverage the layer path uses. The up chain overwrites the down
  chain's consumed buffers, so a blur holds only `passes + 1` targets.
- `drawen-wgpu` and `drawen-vulkan` mirror the chain with one shared WGSL shader
  (`blit`/`down`/`up` fragment entries over a position + uv + texel-size vertex).
  Every pass overwrites its whole target, so blending is off and the sRGB
  attachment stores premultiplied linear light exactly as the software reference
  round-trips it; the composite rides the layer pipeline with the current opacity
  as its fade, the rounded corners, and the damage scissor. Chain targets come
  from the shared layer pool in record order (layers first, then backdrops), so
  nested effects never alias one buffer. The Vulkan executor's retained frame
  target now carries `SAMPLED` image usage so the capture can read it back; its
  first-write passes clear from an undefined layout like a layer push, and the up
  chain loads the finished buffers.
- Backends union `backdrop_damage_bounds()` into a `FrameDamage::Region` before
  clearing and culling: outside the region the retained target holds the previous
  frame's finished blur, and sampling that would accumulate feedback. An
  `Unchanged` frame still skips rasterization entirely.
- `Theme::backdrop_blur()` (default `0.0`) is the application knob. At the modal
  scrim site the runtime records the blur over the viewport before the scrim fill
  when the radius is positive and the overlay's fade is non-zero, wrapping it in
  the overlay opacity so enter and exit transitions frost in and out with the
  scrim; the DSS theme delegates the knob to its fallback. The default records no
  command, so an ordinary modal paints byte-identically to before. See
  `docs/RECIPES.md` recipe 44 and the pool note in `docs/PERFORMANCE.md`.

### Widget state animation: opacity, pressed scale, and overlay fades

- `drawen-render` gains `DisplayCommand::PushOpacity`/`PopOpacity` and
  `PaintContext::push_opacity`, `pop_opacity`, and the scoped
  `with_opacity`. Opacity multiplies the alpha of every subsequent draw,
  scopes nest multiplicatively, and `Save`/`Restore` snapshot it alongside
  clip and transform. An opacity of at least one records no state commands;
  zero or non-finite paints nothing. Every backend implements the stack:
  the software renderer scales source alpha per draw, and the wgpu and
  Vulkan executors carry a per-vertex opacity attribute through the text,
  texture, image, gradient, and scene pipelines.
- `Widget` gains `subtree_opacity()` (default 1.0) and
  `subtree_transform(bounds)` (default identity), both visual-only: layout,
  hit testing, and focus keep unmodified bounds. The runtime wraps a node's
  painting in the transform and group fade, applies overlay-host effects to
  the floating panel rather than the in-tree anchor, and multiplies the
  modal scrim alpha by the host opacity so scrim and panel fade together.
  An unaffected node records no extra state commands, so idle paint stays
  byte-identical.
- Widgets animate their states over the theme's `animation_duration`,
  snapped by reduced motion, zero duration, and `settle_animations`:
  `Button` scales its whole subtree by 1% while pressed, `Checkbox` fades
  and scales its tick in, `Switch` slides the knob and cross-fades the
  track. `Modal`, `Popover`, `Drawer`, and `BottomSheet` fade and shift
  their panels in and out (6 px travel, toward the drawer's edge), keeping
  content mounted through the exit fade and unmounting it through a
  property-damage layout request once the fade settles — a close is now
  deferred by one animation duration instead of unmounting immediately.
  An initially-open surface seeds its progress at one and does not fade in.
  `PropertyRegistration::damage()` exposes the runtime damage handle so
  `advance_animation` can request that layout.
- The focus ring softens: `Theme::focus_ring()` now defaults to the accent
  at 70% of its alpha (the built-in palette overrides are removed, so both
  palettes derive the ring from their accents), and the Ring style paints a
  four-pass shadow halo strictly outside the ring band, clipped so the
  filled core never tints the control.

### Focus styles: ring, bar, underline, and border

- `FocusStyle` (`Ring` — the default — `Bar`, `Underline`, `Border`,
  `None`) chooses the keyboard-focus indicator, resolved through a four-step
  cascade: a `UiRuntime` override (`set_focus_style`, `clear_focus_style`,
  `focus_style`), the node's DSS `focus-style` declaration, the widget's own
  `Widget::focus_style()` opinion (defaulted to `None`, meaning "leave the
  choice to the theme"), and `Theme::focus_style()` fed by `:root`. The
  runtime paints one indicator above the whole tree, re-applying ancestor
  clips, faded along the node's eased focus transition in
  `theme.focus_ring()`. The Ring geometry is byte-identical to the previous
  ring; Bar is a leading-edge capsule, Underline grows from the center
  along the bottom, and Border hugs the focused panel's bounds from the
  inside, following its corner radius.
- Row-based widgets (`VirtualList`, `VirtualTable`, `TreeTable`, `CodeView`,
  `DiffView`, `LogView`, `PropertyGrid`) replace their 1 px keyboard-cursor
  outlines with a focus tint (`theme.selection()` at 60% alpha, weaker than
  selection) plus a leading accent bar for the focused row, and report
  `FocusStyle::Border` so an accent border shows keyboard focus on the
  panel even with no focused row (an empty list, for example).
  Border-tinting inputs (`TextField`, `Dropdown`, `MultiSelect`,
  `NumberInput`, `SearchField`, `TagInput`, `TextEdit`, `TimePicker`,
  `Chip`) opt out with `FocusStyle::None`, so a focused field no longer
  doubles its border with a ring. The new `focus_styles` example
  demonstrates the cascade. See `docs/DSS.md`.

### Visual tokens: derived scales and full :root forwarding

- `Theme` gains derived token scales, one base value per family:
  `spacing_xs..xl` (0.5/1/1.5/2/3 × `spacing()`), `font_size_sm..xxl`
  (base −2/+0/+2/+6/+10 px), `letter_spacing_tight/normal/wide` (−2%/0/+5%
  of the base size), `corner_radius_sm..xl` (0.5/1/1.5/2 × the base) plus
  `corner_radius_pill()`, `motion_fast/normal/slow` (0.5/1/2 ×
  `animation_duration()`), `shadow_subtle()`/`shadow_strong()` (the shadow
  color at half and 1.5× alpha), and `overlay(alpha)` — the foreground at a
  clamped alpha, the interaction-state building block that brightens dark
  palettes and darkens light ones. Overriding one base value in `:root`
  rescales the whole family.
- DSS gains seventeen `:root` token properties — `surface-color`,
  `raised-color`, `shadow-color`, `scrim-color`, `selection-color`,
  `muted-color`, `disabled-color`, `accent-foreground-color`,
  `focus-ring-color`, `control-color`, `control-hover-color`,
  `control-pressed-color`, `success-color`, `warning-color`, `danger-color`,
  `control-padding`, and `animation-duration` — carried in the new
  `DssTokens` struct behind `DssStyle::tokens`, allocated on demand so
  token-free styles stay as small as before. Tokens merge field-wise and
  never inherit. `DssTheme` forwards every token with the precedence
  explicit token → derived value → fallback theme, and now forwards
  `scrim`, `success`, `warning`, and `danger` to the fallback instead of
  the trait defaults. See `docs/DSS.md`.

### Theme defaults, disabled states, and row hover

- The trait defaults for control states become visible:
  `control_hover_background()` composites an 8% `overlay` over the control
  background (previously identical to it) and
  `control_pressed_background()` a 12% overlay (previously the raw accent).
  The built-in palettes override both, so they are unaffected; custom
  themes relying on the old defaults change appearance. `DarkTheme`'s
  shadow turns blue-tinted (`rgba8(4, 8, 20, 128)`) and `LightTheme`'s
  surface off-white (`rgba8(251, 252, 254)`) so pure-white raised cards
  read as elevated.
- `Checkbox`, `Switch`, and `TextField` gain the bindable `enabled()`
  property with `with_enabled`/`set_enabled`/`is_enabled`. A disabled
  widget ignores pointer, keyboard, and text input, skips sequential focus,
  reports `AccessibilityState::DISABLED`, refuses accessibility actions,
  and matches `:disabled` in DSS; its colors mix toward
  `theme.disabled_foreground()`. Disabling cancels an in-flight press or
  drag without toggling or editing.
- Row selection tints become theme-driven: the hardcoded `accent` at 22%
  alpha in `AutocompletePopup`, `CodeView`, `DiffView`, `LogView`,
  `PropertyGrid`, `TreeTable`, `VirtualList`, and `VirtualTable` is replaced
  by `theme.selection()`. `TreeTable`, `VirtualList`, and `VirtualTable`
  track a hovered row and fill unselected hovered rows with
  `theme.control_hover_background()`. An enabled `TextField` without an
  explicit DSS border strengthens its idle border toward the foreground on
  hover; the `Switch` knob defaults to `theme.accent_foreground()` instead
  of white.

### Glyphs and row metrics from the theme

- `Theme` gains `row_height()` (28 px), `row_height_compact()` (22 px), and
  `header_height()` (30 px). `Menu`, `AutocompletePopup`, `CommandPalette`,
  `PropertyGrid`, `TreeTable`, and `VirtualTable` read the row height,
  `CodeView`/`DiffView`/`LogView` the compact height, and the table headers
  the header height on every layout — scroll math, hit testing, and wheel
  deltas follow the metric. The defaults match the old constants except
  `Menu` items (30 → 28 px) and `CommandPalette` rows (32 → 28 px).
- The checkbox mark becomes a real two-capsule tick and the
  dropdown/multi-select arrow a chevron that flips upward when open — both
  procedural, no font glyphs or rasters. `Menu`, `CommandPalette`,
  `ToastHost`, and `Tooltip` replace their offset-rectangle shadow fakes
  with analytic `draw_shadow` blurs (6, 8, 6, and 4 px).

### Typography: the Ubuntu family

- `drawen-render` bundles Ubuntu Regular, Medium, and Bold beside the
  legacy Light face, all under the `"Ubuntu"` family, and Regular becomes
  the default face: `FontDatabase::bundled()` registers it first, and
  `UiEnvironment` installs the new `FontdueTextShaper::bundled()` shaper by
  default. Default application text therefore shapes in Regular (400)
  instead of Light (300) — a deliberate visual default change.
  `FontFace::ubuntu_regular()`, `ubuntu_medium()`, and `ubuntu_bold()`
  expose the faces individually.
- `FontDatabase::resolve()` re-matches the default face's family against
  the requested weight and style when no requested family matched, so an
  unqualified bold request selects Bold instead of silently shaping in the
  default weight (SEMI_BOLD resolves to Medium, BLACK to Bold).
  `FontdueTextShaper::ubuntu_light()` stays available as an explicitly
  single-weight Light shaper with unchanged pixels, and `multilingual()`
  inherits the full family. See `docs/FONTS.md`.

### Documentation: the visual system

- `docs/VISUAL_SYSTEM.md` is the single reference for the vocabulary the recent
  renderer and widget work added: the token scales and their base values,
  semantic color roles plus `overlay`/`elevation_tint`, linear-light and OKLab
  interpolation, typography defaults (bundled faces, tracking, cap-height
  centering, the 4-point grid), the elevation ladder and the heights surfaces
  use, per-corner radii and squircle corners, offscreen layers for clips and
  group opacity, the scrim and backdrop-blur material, the motion contract
  (durations, `Easing`, springs, `PaintTransition`, self-animating widgets,
  reduced motion), focus styles, and procedural icons. It closes with a
  ten-point review rubric for new widgets and an index into the deeper guides.
- `AGENTS.md` gains the same contract as non-negotiables: token scales over
  literals, `draw_elevation` over offset rectangles, budgeted layers with an
  opt-in backdrop blur, linear-light color helpers, the typography options, the
  motion contract with reduced motion, and procedural icons. The DSS bullet now
  lists `transition`, `elevation`, `opacity`, and per-corner `border-radius`
  instead of claiming DSS has no animation.
- The AI guide gains a corrected fact-table row, new "wrong guess" rows for
  tokens, depth, motion, gradients, icons, and frosting, and five Q&A entries:
  animating hover and press, making a card float, putting an icon on a button,
  frosting a modal backdrop, and rescaling the design system from one token.
  Its prompt template now states the token and depth rules instead of implying
  DSS has no styling vocabulary.
- The README documentation list links the new guide.

### Documentation: coming from Qt

- `docs/QT_TO_DRAWEN.md` explains the mental model for developers moving from
  Qt Widgets or QML: the ownership inversion (the application owns state and
  connections, `UiRuntime` owns the retained tree, a widget is a value in it),
  twelve shifts covering mounted widgets and `WidgetId`, composition and
  `Stratagem`, `Property` versus user-intent `Signal`, the layout protocol,
  `DisplayList` recording, explicit invalidation and damage, event phases,
  typed DSS and theme tokens, overlays in place of nested modal loops,
  data-driven collections, thread and animation boundaries, and the platform
  adapter; a Qt-to-Drawen phrasebook; what Drawen deliberately lacks; a
  symptom-cause-fix migration table; a porting checklist; and a reading map
  with links to the canonical examples and guides.
- The README documentation list links the guide.

### Showcase: the visual foundations page

- `style_showcase` gains a twentieth page, "Visuals", that demonstrates the
  vocabulary the guide documents. It shows the live spacing, radius, and type
  token scales; the elevation ladder at 0, 2, 4, 8, 16, and 24 px painted with
  `draw_elevation` and `elevation_tint`; uniform, per-corner, squircle, and pill
  `ShapeCorners`; every `IconName`; sampled `Easing` and spring curves drawn as
  static dots so the page settles; typography tracking, the bundled regular,
  medium, and bold faces, cap-height centering, ellipsis, and 4-point grid snap;
  and a frosted material sample that calls `backdrop_blur` directly. The samples
  read the theme during layout and paint, so changing density, type size, radius,
  or palette on "Theme" moves them.
- The showcase theme now opts into frosting: `Theme::backdrop_blur()` returns
  12 px by default, so modal scrims blur what is behind them, and the
  "Appearance" page gains a "Backdrop blur" slider from 0 to 24 px to compare
  against the plain dim. The sample cards also paint their own elevation through
  `draw_elevation` and `elevation_tint` instead of the legacy `draw_shadow`
  call.
- A scoped DSS rule sets the twenty-tab navigation to 12 px, because equal-width
  tabs at the body size would clip "Widgets" and "Runtime" at this window width.

### Showcase: the studio workspace and the Style Lab gallery

- The new `studio_showcase` example is a product-style app shell — title
  bar, sidebar, and four pages (overview dashboard, team messenger, code
  workspace, component gallery) under live dark/light theming with six
  accent hues. It exercises `Stratagem` recipes over typed `SlotKey`s, a
  Ctrl+K `CommandPalette`, chat replies generated on a `TaskPool` worker
  and delivered through `UiDispatcher`, and a code page combining
  `TreeView`, `CodeView`, `TextEdit`, `MarkdownView`, `DiffView`, and a
  task-fed `LogView` build console. `--snapshot` renders eight gallery PNGs
  headlessly through the software renderer.
- The README gains a Screenshots section with five real `style_showcase`
  frames (analytics, overlays, media, trees, agent) and a contents TOC, and
  corrects the example's description: `style_showcase` is a native winit
  example whose `--snapshot` mode writes the gallery headlessly. The Style
  Lab media previews grow from 210 to 420 px so the square procedural frame
  fills its box instead of leaving side bands.

### Fixed

- The software renderer no longer lets one shape draw answer for another's
  distance stamps. The scratch buffer that shares 2×2-block edge widths
  between an even row and the odd row below is reused by every shape of a
  pass, and two shapes can draw the same row: a stamp now carries the draw's
  epoch beside its row, so a column an earlier shape measured outside the
  current shape's quad is re-measured instead of trusted. Overlapping shapes
  under a group opacity could shade an edge pixel with the wrong coverage —
  up to six bytes off on a transparent destination. The failing scene is
  pinned as a regression test beside the randomized parity test, which now
  passes all 1 000 cases again.
- Restarting a finished clip or seeking backward keeps presenting video.
  The player's staleness gate compared new pictures against the placeholder
  frame kept visible across the seek, whose pts belongs to the old
  position, so every picture of the new decode epoch was dropped; it now
  compares against a presented-pts baseline reset on seek. The widget's
  frame scheduler is seeked when `play()` rewinds the clock, dropping
  frames queued for the old position instead of judging new-epoch frames
  expired. Pinned by player restart/backward-seek tests and an audio-session
  restart test.
- A closed `Popover` no longer hides its anchor. The settled zero fade used
  to wrap the in-tree anchor through `subtree_opacity`, making the anchor
  button invisible whenever the popover was closed — including
  closed-from-start. The fade and the enter/exit transform now apply only
  while the panel content is mounted; the anchor stays fully visible
  whether the popover is open, closed, or mid-transition.
- `CodeView` PageUp/PageDown scroll a full viewport without snapping back
  to the cursor row: the page keys are handled before the unconditional
  cursor re-selection that used to undo every page scroll, and they no
  longer touch the selection. `MarkdownView`'s paging is pinned by tests.
- `SizedBox` measures its child against the box's own declared dimensions
  instead of the incoming constraints, so a declared axis is tight and the
  child can no longer overflow the box. `SegmentedControl`'s intrinsic
  width accounts for every segment's equal share (widest label × segment
  count) instead of the widest single label, so multi-segment controls no
  longer clip. `CalendarHeatmap` reserves room for the last month label in
  its intrinsic width and clamps label positions into the bounds.
- Shaping multi-line text with an empty line no longer panics: a blank
  line skips the bidi visual-run pass (its level vector is empty) and keeps
  its line box, so `"a\n\nb"` shapes three lines of the expected height.
  Non-empty lines shape byte-identically.
- A paused seek between two picture timestamps shows the covering picture
  as the scrubber preview. The trim gate dropped every picture before the
  seek target, so a target off the picture grid (500 ms between the 480 ms
  and 520 ms pictures) presented nothing: the first picture after the target
  starts in the future, the frame version never bumped, and the widget kept
  the old placeholder. The gate now holds the newest picture before the
  target and queues it as the covering preview while paused — including a
  target in the last GOP — while playing seeks keep joining audio at the
  first picture after the target. Pinned by a player regression test beside
  the restart tests and by the ffmpeg-gated session test.
- `TreeView` restores its keyboard cursor by stable id after rebuilds and
  selection writes (the selected node's new row, then the previous
  cursor's node, then the nearest visible ancestor); `VirtualTable` ends
  a column resize on pointer cancel or button release instead of sticking
  to the drag; `Pagination` fits its slots to a narrow container —
  compact and minimal page windows, then tighter padding — instead of
  clipping them; `Popover` toggles on Enter/Space only when it holds focus
  itself, not when a child does.

### Breaking changes

- `drawen-ui`: `DssStyle::corner_radius` is now `Option<CornerRadii>` instead
  of `Option<f32>`, and `DssStyle::corner_radius_or` returns `CornerRadii`.
  Code that reads a uniform radius uses `.top_left` (or `.max()`); code that
  passes the result to a `PaintContext` helper compiles unchanged.
- `drawen-ui`: `DssStyle` gains the public fields `transition`, `opacity`,
  `elevation`, `tokens`, and `focus_style`. Code that builds a `DssStyle`
  with a struct literal must add the fields or use `..Default::default()`.
- `drawen-ui`: `Accessibility` gains the public fields `pos_in_set`,
  `set_size`, and `bounds`. Struct-literal constructors must add them or
  use `..Default::default()`; `Accessibility::new` plus builders is the
  canonical path.
- `drawen-render`: the `FillRoundedRect`, `StrokeRoundedRect`, `Shadow`, and
  `FillGradient` display commands replace their `radius: f32` field with
  `corners: ShapeCorners`. Code that pattern-matches these commands reads
  `corners.radii.top_left` for the former uniform radius; code that only
  calls the `PaintContext` helpers is unaffected because they accept
  `impl Into<ShapeCorners>`.
- `drawen-render`: `DisplayCommand` gains the `PushOpacity`, `PopOpacity`,
  `PushLayer`, `PopLayer`, and `BackdropBlur` variants, and
  `DisplayListStats` gains the `layers` and `backdrops` fields. Exhaustive
  matches on `DisplayCommand` must handle the new variants; struct-literal
  `DisplayListStats` constructors must add the fields. `Save`/`Restore` now
  also snapshot opacity.
- `drawen-render`: `PaintTransition::hover`, `press`, and `focus` are no
  longer `const` (`inherent_method_const_removed`), because they now apply the
  transition's curve to the linear progress they store.
- `drawen-software`: `RenderError` gains `UnmatchedOpacityPop`,
  `UnmatchedLayerPop`, `UnmatchedLayerPush`, and `LayerTooLarge`. Exhaustive
  matches must handle them. `SoftwareRenderer::layer_cache_stats()` exposes
  the offscreen pool's counters.
- `drawen-wgpu`: `GpuRendererError` gains `UnmatchedOpacityPop`,
  `UnmatchedLayerPop`, `UnmatchedLayerPush`, and `LayerTooLarge`, and
  `GpuCacheStats` gains `layer_target_bytes`. Exhaustive matches and
  struct-literal constructors must handle the additions.
- `drawen-vulkan`: `Error` gains `UnmatchedOpacityPop`, `UnmatchedLayerPop`,
  `UnmatchedLayerPush`, and `LayerTooLarge`, and `RendererStats` gains
  `layer_buffer_bytes` and `layer_target_bytes`. Exhaustive matches and
  struct-literal constructors must handle the additions.
- The new error and role variants were inserted mid-enum, shifting the
  discriminants of the variants after them in `AccessibilityRole`,
  `drawen-software`'s `RenderError`, and `drawen-wgpu`'s `GpuRendererError`.
  Code that casts these enums to integers (`as isize`) sees different
  values; match on the variants instead.
- Event delivery: `FocusChanged` now bubbles to ancestors after Target
  delivery, and Tab/Shift+Tab reach the focused widget before sequential
  traversal (consumable via `stop_propagation()`). Handlers that assumed
  Target-only focus events or never seeing Tab observe new deliveries.
- `drawen-widgets`: a `Dropdown` now requires its `popup()` child to show a
  list, and arrow keys highlight without committing — Enter, Space, or a
  click commits. `TabBar::set_selected` no longer panics on an out-of-range
  index; it normalizes to no selection like a bind copy.
- `drawen-widgets`: `ScrollAxis` is now a re-export of `drawen-ui`'s
  `ScrollbarAxis`, the shared scrollbar's axis type. The name, variants,
  and derives are unchanged, so ordinary imports and matches compile as
  before, but the type's identity moved to `drawen-ui` (semver-checks
  reports the old enum as missing).
- `drawen-widgets`: `TextField`/`TextEdit` `selection()` and `select()`
  switch from UTF-8 byte offsets to Unicode scalar indices, matching
  `cursor()`; the signatures are unchanged, but code passing byte offsets
  for non-ASCII text selects different ranges.
- `Sidebar`, `NavigationRail`, `TreeView`, and `TreeTable` selection
  properties are registered as layout properties and reconcile the keyboard
  cursor on every write path; bind them with `bind_layout` (previously
  `bind`). `Splitter`/`NavigationSplitView` `resized()` fires on keyboard
  and accessibility resizes too, not only pointer drags.
- Default text shapes in Ubuntu Regular instead of Light:
  `FontDatabase::bundled()`'s default face weight changes from LIGHT to
  NORMAL, `UiEnvironment` installs `FontdueTextShaper::bundled()`, and
  unqualified weight requests re-match the default family.
- Visual default changes: the `Theme::control_hover_background` and
  `control_pressed_background` trait defaults become overlay composites,
  `Theme::focus_ring` derives from the accent at 70% alpha (the built-in
  overrides are removed), `DarkTheme::shadow` turns blue-tinted,
  `LightTheme::surface` off-white, row selection tints use
  `theme.selection()`, row cursor outlines become a tint plus accent bar
  with a `FocusStyle::Border` panel indicator, `Menu` items and
  `CommandPalette` rows pitch 28 px, the checkbox mark becomes a tick, and
  the dropdown arrow a chevron. Applications comparing golden images need
  new references.
- Behavior contracts: `NumberInput` keeps invalid text visible on commit
  instead of reverting; `TextEdit` in unbounded parents caps at the 120 px
  default viewport; undo groups consecutive typing and deletes into single
  entries; `Modal`/`Popover`/`Drawer`/`BottomSheet` unmount after the exit
  fade settles instead of immediately; toasts consume pointer events over
  their cards instead of letting clicks pass through.
- Group opacity now composites a faded subtree once instead of fading each draw
  separately, so overlapping translucent children under a fade blend differently
  than before. Applications that compare golden images of faded overlapping
  subtrees need new references; an unaffected node paints byte-identical output.

## 0.6.0 - 2026-12-10

### Interactive docking, floating windows, and workspace history

- `DockArea` becomes a full drag-to-dock surface. Tabs drag with a 4px
  threshold and preview their drop through `paint_floating`: the strip under
  the pointer previews a tab join with an insertion caret (dragging within the
  own strip reorders), the outer quarters of a panel region preview a split,
  and anywhere else previews a floating drop. Release applies exactly one
  workspace transaction, Escape cancels without touching the model, and
  document drags reorder within the document area or float. User intent is
  reported through the user-only `changed()` signal (`DockChange`:
  `TabActivated`, `SplitterResized`, `PanelDropped`, `PanelClosed`,
  `DocumentClosed`); `failed()` reports transaction errors without mutating the
  layout, `restore_requested()` asks the application to construct a missing
  panel factory, and programmatic operations stay silent. Splitters resize
  live, show a 1px center line with grip dots over a wide hit zone, highlight
  with the accent on hover/drag, and reset to an even split on double click.
  Tabs clamp to a 90–220px width range with proportional shrink, ellipsis,
  rounded active corners, inactive separators, and hover backgrounds; overflow
  collapses to a chevron menu plus wheel scrolling. Right-clicking a tab opens
  Float/Hide/Close/Split Left/Split Right; Ctrl+Tab / Ctrl+Shift+Tab, arrows,
  and Ctrl+W work from the keyboard, and the area exposes the same
  accessibility role and actions as `TabBar`. Closeable tabs show a close
  button on hover and `mark_dirty` paints a dot until hovered. Unregistered
  IDs render a danger-tinted "Panel … missing" placeholder with a Restore
  button, and an empty dock paints a "Drag a panel here" hint. Five new theme
  tokens (`dock_splitter`, `dock_splitter_hover`, `dock_tab_hover`,
  `dock_drop_preview`, `dock_missing`) default to existing semantics.
- New `FloatingHost` presents the floating side of the same `WorkspaceLayout`
  as retained child windows with real z-order through the new
  `ChildLayout::with_paint_order` (paint ascending, hit-test descending; all
  zero keeps the historical tree order byte-for-byte). The host is a
  transparent overlay appended after the `DockArea` with the same bounds:
  headers drag, edges and corners resize, pressing a window raises it,
  double-clicking a header redocks, the close button hides the panel or closes
  the document, and Escape restores the pre-drag bounds. Every user edit emits
  `FloatingChange` through the host's own user-only `changed()`. When a
  document region uses `DocumentPresentation::Freeform`, its docked documents
  cascade as windows and dragging one persists it as free-form.
- The workspace model gains `register_panel_with(id, PanelMeta { title, icon,
  closeable, min_size })` (`register_panel` stays sugar), `move_to_tabs_at`,
  `reorder_tab`, `reorder_document`, `redock_panel`,
  `WorkspaceError::InvalidTabIndex`, bounded undo/redo through
  `WorkspaceHistory` (cheap `Arc`-shared snapshots), and the
  `WorkspaceLayout::default_ide()` preset.
- Cursor changes travel end-to-end: `CursorIcon` (drawen-core) →
  `WindowCommand::SetCursor` → `EventContext::request_cursor` →
  `WindowAction::SetCursor` → the winit mapper, and
  `EventContext::request_redraw_in` damages only the hovered region. Shaped
  tab labels are cached in a shared private `tab_strip` module (also used by
  `TabBar`) behind a 64KiB byte budget with FIFO eviction and a
  `tab_text_cache_stats()` accessor. Adds 19 dock-area tests (one golden
  display-list case, drag→one transaction, Escape cancel, programmatic
  silence, cache budget), 7 floating-host tests, and 8 workspace model tests;
  the workspace example auto-persists through `changed()` and showcases
  Undo/Redo and floating windows, and DOCKING.md documents the implemented
  behavior.

### Flex layout contract for Row and Column

- `Row` and `Column` gain opt-in flex layout behind one shared free-space
  distribution contract (`drawen-ui/src/flex.rs`), so the semantics are defined
  once instead of per container. A child declares `FlexParams`
  (grow/shrink/basis) through the new `Widget::flex_params` hook (default
  `NONE`, forwarded by `Box` and `Styled`), and the container reads it with the
  new `LayoutContext::child_flex(index)` — no downcast, no node-level layout
  fields. The `Flexible` single-child wrapper is the ergonomic slot
  (`grow`/`shrink`/`basis` builders, `Flexible::expanded()` for `grow = 1`,
  `set_*` setters for `widget_mut_as` after mounting), and `Spacer::expanded()`
  declares the same grow so a spacer finally stretches inside a bounded
  Row/Column. On a bounded main axis, positive free space is shared
  proportionally to grow weights and flexed children are re-measured tight
  (text reflows); overflow is absorbed proportionally to `shrink * basis`,
  clamped at zero — **shrink defaults to 0** (opt-in), not the CSS 1, so an
  overflowing container keeps natural child sizes and clamps itself exactly as
  before. `with_justify` (`JustifyContent`: Start/Center/End/SpaceBetween/
  SpaceAround/SpaceEvenly) places leftover space no grow consumed, `with_align`
  (`AlignItems`: Start/Center/End/Stretch) positions children on the cross axis
  with Stretch re-measuring tight at the bounded cross extent, and `with_gap`
  adds fixed gaps that DSS `spacing` overrides and that count into the
  free-space sum. A container with grow/shrink or non-Start justify fills the
  bounded main extent; an unbounded main axis ignores grow/shrink (an explicit
  basis still fixes the slot's main size). With no
  parameters, gap, justify, or align the measurement and result are
  byte-for-byte the pre-flex natural sum/max layout. Adds the `FlexParams`,
  `JustifyContent`, `AlignItems`, and `Flexible` facade exports, 21 contract
  and widget tests (proportional grow, weighted shrink, default-shrink
  overflow, justify/align/gap, unbounded silence, basis override, Column
  parity, post-mount `set_grow` relayout, expanded spacer), and documents the
  contract in the AI guide, recipe 21, and AGENTS.md.

### Inline icons in rich text

- Rich text gains inline icons. `TextIcon` pairs a U+FFFC object-replacement
  placeholder byte with an `Arc`-shared `RasterImage` and a logical size;
  `FontdueTextShaper::layout_rich_with_icons` (and the `TextShaper` trait method)
  reserves the icon's advance for the placeholder and paints no glyph there, while
  the label blits the image into the reserved slot through `draw_image`, so both
  executors render icons with no executor changes. With no spans and no icons the
  result is byte-for-byte the plain cached layout; an unregistered U+FFFC still
  shapes an ordinary glyph. Icon advance participates in wrapping and measurement,
  the placeholder keeps a cluster carrying the slot geometry, and the content-hash
  identity hashes icon byte/size (not pixels) so renderer bitmap caches stay stable.
  On the widget, `with_icons` / `set_icons` attach icons to `styled`/`wrapping`
  labels (an equal write is silent, clearing restores plain shaping), and painting
  centers each image vertically on its line. Adds the `TextIcon` type exported
  through drawen-render and the drawen facade, render tests for reserved advance,
  no-glyph painting, plain byte-identity, unregistered-placeholder fallback, and
  wrapping, widget tests for image blitting, reserved width, and reshape-on-set,
  and documents the API in FONTS.md, the AI guide, recipe 14, and AGENTS.md.

### Rich text spans and links on Text

- `Text` gains rich-text spans and clickable links. `with_spans` / `set_spans`
  attach `TextSpan` font/color overrides that the label applies when it reshapes
  (styled and wrapping labels); an equal span write is silent, and clearing the
  spans restores the plain single-color layout. Spans are widget state, not a
  bound property, so after mounting the application writes them through
  `runtime.widget_mut_as::<Text>(id)`. `with_link` / `with_links` / `set_links`
  attach `TextLink` ranges (byte range plus URL); the label underlines each range
  in its base color, becomes hit-testable even when not selectable, and emits the
  user-only `link_activated()` signal with the URL on click — the application owns
  navigation. A click on a link activates it instead of starting a selection, and
  links do not affect shaping. Adds the `TextLink` type, widget tests for span
  recoloring, reshape-on-set, link activation with and without a selectable label,
  click-outside silence, underline painting, and link replacement, and documents
  the API in the AI guide, recipe 14, and FONTS.md.

### Rich text shaping and per-run color

- `drawen-render` gains `TextSpan` (a byte range with an optional font and/or
  color override) and `FontdueTextShaper::layout_rich` / `TextShaper::layout_rich`
  for shaping spanned text. Spans are an opt-in overlay: with no spans the result
  is byte-for-byte the plain layout and shares the layout cache. A span font
  varies family, weight, and style (the pixel size stays the style's size) and is
  resolved once per distinct font, with coverage fallback still applying; a span
  color paints its bytes. Overlapping spans resolve later-wins, and ranges clamp
  to whole UTF-8 characters. `TextLayout` gains `run_colors()` — per-run paint
  colors parallel to `glyph_runs`, `None` for plain text — and runs split at color
  boundaries as well as font boundaries. Both executors honor per-run color: the
  software renderer builds a glyph source per run and the Vulkan compositor
  sources each run's coverage into its own color, so spanned text paints
  identically on CPU and GPU. Rich layouts are shaped fresh and not retained in
  the shared cache (span fonts may be system fallbacks and would bloat the key);
  a content-hash identity keeps renderer bitmap caches stable across repaints.
  Typography, wrapping, and measurement all consult the span fonts, and the
  default plain path is unchanged. Adds render tests for span resolution,
  run splitting, clamping, and identity stability, plus software and Vulkan
  tests asserting per-run pixels.

### Programmatic text selection

- `Text` gains public `select(range)`, `clear_selection()`, and `selected_text()`
  so the application can drive the read-only selection programmatically (for
  example to highlight a search match), not only through pointer and keyboard
  interaction. `select` clamps the byte range to the text, snaps it to whole
  UTF-8 characters (a start inside a multi-byte character floors, an end ceils),
  normalizes a reversed range, and moves the anchor to the range start so a
  later Shift-click extends from there; it returns whether the selection changed
  and an equal write is silent. `clear_selection` returns whether there was a
  selection, and `selected_text` returns the selected substring or `None`. The
  highlight still paints only for a `.selectable()` label, the selection remains
  widget state (not a bound property), and an external text change clears it.
  After mounting, call through `runtime.widget_mut_as::<Text>(id)` so the change
  repaints. Adds widget tests for highlight painting and copying, character
  clamping, reversed-range normalization, equal-write silence, clearing, and
  decorative labels, and documents the API in the AI guide and recipe 14.

### Locale-aware text shaping

- The application locale now reaches the text shaper. `FontdueTextShaper`
  gains `set_locale` / `with_locale` / `locale`: the tag becomes the HarfRust
  buffer language (locale-specific OpenType substitution) and selects the Han
  unification flavor — `zh` prefers Chinese faces, `ja` Japanese, `ko` Korean —
  when ranking system fallback candidates for uncovered Han characters. Every
  other script ignores the hint. Setting a different tag bumps the shaper's
  layout generation so cached geometry shaped under the previous locale is
  never served again; equal writes are silent, and `None`/empty/`und` restores
  locale-free shaping. `FontDatabase` gains `fallback_face_with_locale` and
  `resolve_for_text_with_locale`; the lazy coverage memo is keyed by the Han
  preference so a character resolved for one locale never serves another,
  while non-Han characters share one entry across locales. The `TextShaper`
  trait gains a default no-op `set_locale`, and `UiEnvironment::set_locale`
  forwards the tag to the installed shaper and bumps the shaper generation so
  widgets reshape; replacement shapers inherit the current locale. The locale
  is one string per shaper — no per-layout or per-glyph storage growth and no
  layout-cache key growth (the generation bump invalidates instead). FONTS.md
  documents locale-aware shaping and the AI guide gains a CJK locale recipe.

### Text typography and the measurement contract

- `TextStyle` gains typography fields with builders and getters:
  `with_align(TextAlign::{Left, Center, Right, Justify})`,
  `with_line_height(px)` / `with_line_height_factor(f)` (`LineHeight::Normal`
  keeps font metrics; an explicit box centers the baseline with half-leading,
  the CSS model), `with_letter_spacing(px)` (a gap after every grapheme
  cluster, included in measurement and wrapping, marks never split),
  `with_overflow(TextOverflow::{Wrap, Clip, Ellipsis})`, and
  `with_max_lines(n)` (zero clears). The measurement contract is now explicit
  and additive: defaults reproduce the historical geometry byte-for-byte;
  with a wrap width, non-`Left` alignment or non-`Wrap` overflow makes
  `TextLayout::size().width()` the wrap width, and an explicit line height
  changes the height. `Clip` and `Ellipsis` stop wrapping (one line per
  paragraph); combined with `max_lines`, wrapping stays on and only the final
  kept line is truncated — the "n lines and an ellipsis" label. Ellipsis keeps
  the full original text for copy and caret mapping, its cluster collapses
  onto the cut point, and the marker is shaped in the same font and fits the
  box. Justify widens whitespace gaps in visual order, never stretching a
  paragraph's last line or a truncated line. All typography is baked into
  existing glyph positions and line metrics during shaping — zero per-glyph
  storage growth — and participates in the layout cache key; the 4 MiB budget
  and LRU policy are unchanged. `Text` preserves typography through the DSS
  font merge and memoizes it in its reshape request. FONTS.md documents the
  contract, the AI guide gains an "Align, truncate, or space a label" recipe,
  recipe 14 and the agent non-negotiables cover typography.

### Runtime style setters: state-driven styling

- `UiRuntime` gains additive style metadata setters for mounted nodes, so
  "state → class" no longer requires recreating a widget or writing a custom
  one: `add_class` / `remove_class` / `set_classes` manage runtime classes
  matched by `.class` selectors, `set_style_id` overrides the `#id`,
  `set_state` toggles any pseudo-class (including `PseudoClass::custom`
  states such as `:invalid`), and `set_style_target` applies bulk metadata.
  Overrides live on the node behind a lazily allocated record, merge over the
  widget's own `Styled` target (singular fields replace, classes and states
  add), survive `move_child`, and disappear with `remove_subtree`; child
  position and ancestry stay runtime-owned, so structural selectors keep
  matching the real tree. Every setter returns `Ok(false)` for an equal
  write with no invalidation and `Ok(true)` plus a layout invalidation for a
  real change, because DSS rules may size widgets; stale handles report
  `InvalidWidgetId`. Empty override records are pruned back to no allocation.
  DSS.md, recipe 4, a new AI guide "Style a widget from application state"
  recipe, and the agent non-negotiables document the channel.

### Custom DSS pseudo-classes

- `PseudoClass` gains `Custom(String)` and `#[non_exhaustive]`, with a
  `PseudoClass::custom(name)` constructor that normalizes to lowercase;
  `name()` now borrows (`&self -> &str`) because custom names are owned. The
  selector parser reads any unrecognized simple pseudo-class name as a custom
  state, so application selectors like `field:invalid` or `button:dirty`
  parse and match targets carrying `PseudoClass::custom("invalid")` — custom
  names are case-insensitive, count as class-level specificity, and work
  inside `:not()`/`:is()`. `:root`, `:not`, `:is`, and `:nth-child` stay
  reserved (a bare use is still a parse error) and unknown functional forms
  are still rejected. `PseudoClass` is no longer `Copy`; all workspace
  callers pass it by value and compile unchanged. DSS.md, recipe 4, the AI
  guide, and the agent non-negotiables document the open state vocabulary.

### Two-way binding sugar

- `UiRuntime::bind_two_way(a, b)` and `bind_two_way_layout(a, b)` keep two
  properties equal in both directions, returning the two `Binding`s to keep
  alive. They are pure sugar for two opposite one-way binds — `b`'s current
  value wins at setup — with no new machinery underneath: equal writes stay
  silent, so the cycle converges instead of looping, a normalizing widget
  property pulls application state to the normalized value, and user edits of
  a text property keep the caret because the equal copy back is deduplicated.
  The layout form invalidates the retained layout on every copied change in
  either direction. The AI guide, recipe 13, the text-field recipe, the
  `TextField`/`TextEdit` docs, and the agent non-negotiables now present the
  sugar instead of hand-rolled opposite binds; the existing caret-preservation
  test exercises it end to end.

### Stable tree edits: insert and move

- `UiRuntime::insert_child(parent, index, widget)` inserts a new widget at a
  clamped child position (`usize::MAX` appends), and
  `UiRuntime::move_child(node, new_parent, index)` reparents or reorders a
  whole subtree while preserving every `WidgetId` inside it, keyboard focus
  on moved widgets, and live bindings and watches — they address properties,
  not tree positions. The node is detached before insertion, so `index` names
  the position in the final child list and same-parent moves reorder. Both
  parents' surviving children keep their handles and get refreshed style
  positions; a new `UiRuntimeError::InvalidMove` reports cycles (moving a
  node into itself or its descendant) and attempts to move a runtime-managed
  overlay root, while stale handles and the root report `InvalidWidgetId`.
  The AI guide documents the operations in the architecture contract and a
  new "Move a widget to another container" recipe.

### Typed widget access

- `Widget` now requires `as_any`/`as_any_mut` (implementations return `self`;
  `Styled` and `Box<W>` forward to the inner widget), and the runtime exposes
  typed accessors over a `WidgetId`: `UiRuntime::widget_as::<T>(id)` reads a
  live node's concrete widget without invalidating, and
  `UiRuntime::widget_mut_as::<T>(id)` invalidates the retained layout like
  `widget_mut` and hands back `Option<&mut T>` — `None` for a stale handle or
  a type mismatch. Applications no longer need their own side maps from ids
  to concrete widgets to call `&mut` setters after mounting. Every widget in
  the workspace implements the new methods; the generic virtual sources gain
  the `'static` bound the downcast requires. The AI guide's new-widget
  contract and recipe 13 document the typed forms.

### Self-watching widget properties

- New `Widget::register_properties` hook: when a widget enters the tree —
  `append_child`, gem placement, or an overlay mount — the runtime calls it
  with a `PropertyRegistration`, and the widget declares each bindable
  property as `paint` (appearance-only) or `layout` (read or reconciled during
  layout). Registered properties install the same damage watch as
  `UiRuntime::watch`, so a direct `set` on a mounted widget's property
  invalidates by itself; no explicit `watch` or `bind` is needed, equal writes
  stay silent, and registration is idempotent with later `watch`/`bind` calls.
  `Styled` and `Box<W>` forward the hook to the inner widget. Application
  state no widget declares stays explicit: watch it, bind it, or invalidate.
- Every standard widget with public properties now declares them: paint-only
  for appearance values such as `Button::enabled`, `Checkbox::checked`, and
  `Slider::value`; layout for values read or reconciled during layout such as
  `Text` content, editable text, offsets, `Expander::expanded`, and the chart
  selections pruned in relayout. A `RadioButton` registers its shared group's
  selection, so one write wakes every button in the group through a single
  watcher.
- The AI guide's "State, intent, and builders" contract, recipe 13, and the
  agent non-negotiables declare the new semantics: mounted widget properties
  watch themselves; unwatched application state is silent by design.

### Stratagems: reusable widget recipes

- Added the stratagem mechanism in `drawen-ui`, re-exported by the facade:
  a `Stratagem` declares a composed widget once as a recipe closure over
  named slots; a `Gem` is a cheap cloneable value holding the recipe plus
  per-instance `fork` overrides; `UiRuntime::place(parent, gem)` is the
  framework calling the gem, expanding it into ordinary widgets through the
  same arena as `append_child`. After placement nothing stratagem-specific is
  retained per frame — no second widget tree, no live re-templating.
- Slots are declared through `Slots::add`, which returns a typed `SlotKey<T>`:
  recipe reads (`context.slot(&key)`) and forks (`gem.fork(&key, value)`)
  through keys are checked at compile time. String names remain a dynamic
  escape hatch validated eagerly at placement (name and exact type), and
  `Stratagem::key::<T>` extracts a typed key from an existing declaration.
  Slots live in a flat vector sized to the typical two-to-five-slot profile.
- `GemContext::slot_rc` reads a slot as a shared `Rc<T>` with no `Clone` bound
  and no copy, so heavy slot data costs one pointer per placement; `slot`
  keeps the owned-clone read for small values. A `Property` slot is a binding
  source read at expansion: the widget follows it only when the recipe binds
  it and keeps the `Binding` alive, documented as an explicit warning.
- Recipes expose per-instance handles through `GemContext::set_output`, read
  back typed with `PlacedGem::output::<T>()`, so placed instances never share
  intent signals. Nested gems expand through `GemContext::place`/`place_at`,
  bounded by `MAX_EXPANSION_DEPTH` (32) against recipe cycles; the depth
  counter recovers after a failed expansion.
- Declarations are inspectable: `Stratagem::slots()` iterates name/type pairs,
  `has_slot` probes names, and the stratagem types implement `Debug`.
- Documented in `docs/STRATAGEM.md` (including why typed keys instead of a
  derive macro), mirrored in the AI guide and the agent non-negotiables, with
  the canonical `stratagem_app` example (one icon-button stratagem, forked
  toolbar gems, per-instance signals, a bound readout) and facade integration
  tests exercising real clicks and property slots.

### Property-driven text

- `Text::styled` and `Text::wrapping` now expose their string as a bindable
  `text() -> Option<Property<String>>`, and `set_text` writes the same
  property. The label reconciles the property at layout through the existing
  memoized shaping request: a changed string reshapes and clears any
  read-only selection, equal writes keep the cached layout. Bind application
  state with `runtime.bind_layout` — text changes the label's size. A label
  built from a pre-shaped `TextLayout` (`Text::new`) stays fixed: it has no
  property, and `set_text` panics.
- The style showcase's live readouts (task status, frame diagnostics, agent
  report) are shared `Property<String>` values watched with `watch_layout`
  instead of `Rc<RefCell<String>>` cells with a manual cache and
  `invalidate_paint_for` bookkeeping; equal samples are silent and changed
  reports invalidate through the watch. The bound-form example derives its
  submissions counter into a string property and binds it into a `Text`
  label, replacing the painted counter.
- The AI guide declares the uniform state contract — state is a `Property`,
  user intent is a user-only `Signal`, builders are `with_*`, and `&mut`
  setters write the same property — together with the invalidation semantics
  (watched/bound properties wake redraws themselves; a direct `set` on an
  unwatched property is silent; `widget_mut` invalidates layout). Recipe 13
  and the agent non-negotiables mirror it.

### SQL data access

- Added the `drawen-sql` crate: a driver-neutral SQL layer shaped after Qt's
  SQL module. `Value` and `DataType` model the five SQL storage classes with
  exact accessors; `Field`, `Record`, and `Index` carry column metadata and
  rows; and `Error` keeps the driver, database, and native texts apart.
- `Driver`, `Connection`, and `Statement` form the backend contract.
  `Database` opens a connection and copies the driver name and `Features`;
  `Query` owns a prepared statement with zero-based positional and named
  binding, cursor iteration, and one-shot execution results.
- `QueryModel` reads at most a caller-chosen number of rows into owned
  `Record`s and reports when the limit was reached, so a worker can hand a
  snapshot to `VirtualTable` without materializing a whole result set.
- The core crate has no dependencies and bundles no engine: a concrete driver
  stays a separate crate, keeping the core workspace free of a C toolchain.
  Tests exercise the contract through an in-file fake driver.
- Added `drawen-sql-gluesql`, a pure-Rust in-memory backend built on GlueSQL.
  It implements the driver contract, rewrites `?` placeholders to GlueSQL's
  numbered form, and advertises only prepared queries, positional placeholders,
  and blobs. File storage, transactions, named placeholders, and generated row
  ids are not supported by the in-memory store and are left unset.

### Text rendering

- Glyphs are rasterized at their subpixel position instead of being resampled
  onto the pixel grid. Shaping keeps the true fractional bearing (the logical
  floor is gone, fixing bearing drift at fractional scale factors) and
  `PositionedGlyph::pen()` exposes the pen/baseline; each executor quantizes
  the fractional physical pen to a quarter pixel and bakes that phase into the
  coverage through `FontFace::rasterize_cached_subpixel`, then blits the bitmap
  1:1 on the integer grid. This removes the pixel-area resampling pass, which
  antialiased already-antialiased edges a second time and left text slightly
  blurred at fractional physical positions (most visible on HiDPI). Motion
  stays smooth — no snapping — because the phase moves in quarter-pixel steps
  and the coverage is the exact area coverage at the placed position.
- Subpixel rasterization goes through `ab_glyph` for both backends (fontdue's
  public API cannot shift an outline); registered faces parse a borrowed
  `ab_glyph` face over their already-retained bytes on a cache miss, so no
  extra font memory is retained. The software executor now samples coverage in
  bitmap space with a one-texel sample area (the previous area shrank with the
  scale factor), so untransformed text matches the GPU pixel-for-pixel.
- Memory budgets are unchanged: the glyph raster cache keeps its 2 MiB
  coverage budget (entry cap raised 512 → 2048 to hold the 16 phase variants),
  and the composed-bitmap LRU and GPU atlas are untouched. Composition is
  cheaper: one source-over write per coverage texel instead of up to four.

### Native gradient paint

- Added first-class gradients to the render layer: `Gradient` (linear angle or
  radial center/radius, alpha-aware `GradientStop` lists normalized on
  construction), `GradientKind`, and `GradientSampler` in `drawen-render`,
  recorded as `DisplayCommand::FillGradient { rect, radius, gradient }` through
  `PaintContext::fill_gradient` / `fill_rounded_gradient`. Gradients honor the
  corner radius and are counted in `DisplayListStats::gradients`.
- The software renderer shades gradients analytically per pixel (no cache);
  the wgpu and Vulkan executors compute the gradient coordinate per fragment
  and sample a 256×1 stop-list ramp texture, reusing the existing raster-image
  texture caches and pools. GPU ramp caches are bounded LRU (64 KiB) keyed by
  `Arc<Gradient>` identity and reported through the GPU cache stats.
- `Background` gradients now record native `FillGradient` commands instead of
  a capped raster: they stay sharp at any size and honor the DSS/theme corner
  radius. Patterns keep the single budgeted cached raster; `cache_stats()`
  now covers patterns only. `GradientStop` moved to `drawen-render` and stays
  re-exported through the widgets crate and the facade, which also re-exports
  `Gradient`, `GradientKind`, and `GradientSampler` under `drawen::render`.
- The player widgets' vertical fades (video top/bottom scrims, audio buffering
  tint) dropped their 48-strip approximation for native `FillGradient` paint.
  The smoothstep curve is baked into a 17-stop list once per color pair and
  shared as an `Arc<Gradient>` through a single-entry replacement cache
  (`VerticalFade`), so repaints reuse the backend ramp textures; the fade is
  smooth at any height instead of banded.

### Selection, input, and decoration widgets

- Added `MultiSelect`: a compact dropdown whose options carry checkboxes and
  several may be selected. Like `Dropdown`, the list expands inline in normal
  layout, not as a floating overlay. `selected()` is a `Property<Vec<usize>>`
  normalized on every write (sorted, deduplicated, out-of-range pruned);
  `changed()` fires on user toggles only. Enter/Space toggle the active option,
  arrows move it, Home/End jump, Escape closes.
- Added `Chip` (a pill token: `with_selectable` makes it a filter toggle with a
  bindable `selected()` and `toggled()`, `with_removable` adds a × emitting
  `removed()`) and `TagInput` (a single-line editor that commits tokens on Enter
  or comma, removes the last tag on Backspace, and scrolls horizontally on
  overflow). `tags()` is a `Property<Vec<String>>` trimmed and deduplicated on
  every write, bound with `bind_layout` because tag changes alter the size.
- Added `TimePicker` (an `HH:MM` spinner with an active hour/minute column,
  stacked arrows, wheel, and typed-digit entry; `with_minute_step` clamps 1..59)
  and `DateRangePicker` (a month calendar completing an inclusive range on the
  second pick, swapping ends when needed; Escape cancels a pending anchor).
  `Time` is a plain value type — neither widget reads the platform clock.
  `time()` and `range()` are normalized on every write; `changed()` fires on
  user interaction only.
- Added `ColorPicker` (saturation/value square, hue and alpha strips, an
  `RRGGBB`/`RRGGBBAA` hex field committing on Enter or blur and reverting on
  Escape, and a clickable palette) and `ColorSwatch` (a decorative preview over
  a checkerboard so alpha stays visible). `color()` is a `Property<Color>` with
  components clamped on every write; HSV conversion preserves the hue of grays.
  The square is a single-entry raster cache keyed by hue with a 64 KiB byte
  budget; `cache_stats()` reports hits, misses, and bytes.
- Added `Rating`: a row of stars from zero to `with_max` (clamped 1..10) with
  optional half steps. `value()` is clamped and quantized on every write;
  clicking a star's left half sets the half value, arrows step, Home/End jump.
  The embedded font has no star glyphs, so stars are procedural rasters cached
  per color pair with a 32 KiB byte budget and `cache_stats()`.
- Added `SearchField`: a dedicated search input (not a `TextField` variant) with
  a procedural magnifier, a clear button, and a debounce timer. `query()` is a
  `Property<String>` stripping line breaks; `changed()` fires per keystroke,
  `debounced()` after the query stays quiet (`with_debounce`, default 300 ms),
  `submitted()` on Enter, `cleared()` on × or Escape with the previous text.
  Submitting, clearing, or an external write cancels a pending debounce.
- Added `Widget::deliver_deferred` to `drawen-ui`: animation ticks must not emit
  application signals, so a widget queues a time-driven delivery in
  `advance_animation` and the runtime flushes it at frame boundaries (paint
  entry before recording, and after `tick`/`settle_animations`), never during
  display-list recording. Deliveries keep arriving while the window is hidden
  via `advances_while_hidden`, and an idle widget schedules no frames.
- Added `Background`: one decorative widget for linear gradients (angle in
  degrees), radial gradients (normalized center/radius), and tiled patterns
  (dots, stripes, checkerboard, grid) sampled from alpha-aware `GradientStop`s
  (`GradientStop::even` distributes colors). Gradients are native paint (see
  above); patterns render into a single cached raster capped at 256 pixels per
  side (256 KiB budget, replacement eviction, `cache_stats()`); solid colors
  paint directly. Sizing follows `CustomPaint`, the child paints on top, and
  the widget is hit-test transparent.
- Fixed `TagInput` chip labels: the vertical centering used the editor's
  text-layout height instead of the shaped tag label, so the lower half of every
  tag was clipped by the widget bounds.
- Everything is re-exported through the facade. Recipes 33–40 in
  `docs/RECIPES.md` and new facts plus selection, time/range, color/rating,
  search, and background Q&As in `docs/AI_GUIDE.md` document the patterns.

### Navigation, progress, and overlay widgets

- Added `Sidebar`, `NavigationRail`, and `NavigationSplitView`: data-driven
  navigation surfaces addressed by stable ids (`NavigationItem::new(id, label)`,
  `section` headers, `with_glyph`, `with_enabled`). `selected()` is a
  `Property<Option<String>>` pruned when items change; `changed()` fires on user
  picks only. The rail hides labels with `with_labels(false)`. The split view
  lays out master first and detail second with a pointer-draggable divider:
  `sidebar_width()` is a clamped `Property<f32>` bound with `bind_layout`,
  `resized()` fires only on drag, and zero width collapses the master.
- Added `Breadcrumbs`: a horizontal path trail of `BreadcrumbItem` segments.
  Ancestors are links emitting `navigated(id)`; the last item is the current
  page and never clickable. Overwide trails collapse to first + ellipsis +
  current (or ellipsis + current), and the ellipsis emits `overflow()` for an
  application-owned menu. Arrow/Home/End move a cursor, Enter/Space activates.
- Added `Stepper` (horizontal or vertical step progress with completed, current,
  and upcoming states) and `Wizard` (a paged container showing one page child
  at a time). `Stepper::current()` is a bindable `Property<usize>`;
  `step_clicked()` emits navigation intent without advancing, so the application
  validates first. A cloneable `WizardHandle` drives `next`/`back`/`go_to`,
  emits `step_changed()` on real moves and `finished()` on next at the last
  step; bind `Wizard::current()` with `bind_layout`.
- Added `Pagination`: previous/next buttons around a window of at most seven
  page numbers with decorative ellipses, for non-virtualized tables and lists.
  Configured by `with_total_items`/`with_page_size` (or `set_counts`);
  `current()` is a zero-based `Property<usize>` clamped on layout, user
  navigation emits `page_changed()` and requests a layout pass because the
  visible window can shift. Edge buttons disable at the bounds; accessibility
  exposes "Page X of Y" with increment/decrement.
- Added `StatusBar`: a bottom status line whose first child is the left group
  and second the right group (further children hidden). It fills the available
  width, grows to fit the taller group with a 20px minimum content height,
  paints the theme surface with a top hairline, and stays hit-test transparent.
- Added `Drawer` and `BottomSheet`: one-child hosts presenting an edge-anchored
  modal panel (left/right span the viewport height, top/bottom the full width).
  `DrawerHandle` mirrors `ModalHandle` with `opened`/`closed` signals and light
  dismissal; the child owns its surface. `LayoutContext::layout_child_modal_at`
  pins a modal overlay to an absolute origin via a placement closure while
  keeping the scrim, input blocking, focus trap, and focus restore.
- Everything is re-exported through the facade. Recipes 27–32 in
  `docs/RECIPES.md` and new facts plus navigation, wizard, and drawer Q&As in
  `docs/AI_GUIDE.md` document the patterns.

### Layout, painting, forms, and table widgets

- Added layout primitives `Grid` (uniform columns), `Wrap` (flowed runs with
  shared `Alignment`), `Center`, `AspectRatio` (Flutter-style width/height
  derivation), and `Spacer` (fills bounded space, fixed gaps with
  `horizontal`/`vertical`). They are plain containers; long data stays in
  `VirtualList`/`VirtualTable`.
- Added `Canvas` (alias `CustomPaint`): a painter closure
  `Fn(&mut PaintContext, Rect, &UiEnvironment)` runs during paint behind an
  optional child, with `with_size`/`with_width`/`with_height` overrides.
  Canvases are transparent to pointer hit-testing.
- Added `EmptyState` and `ErrorState`: centered glyph, bold title, muted
  message, and one optional action child that keeps its input.
- Added `Form` (vertical rhythm, DSS `gap` override) and `FormField` (bold
  label, danger `*` required marker, error-or-hint line). Validation stays in
  application state: `error()` is a `Property<Option<String>>` bound with
  `bind_layout`; required/invalid accessibility states are reported.
- Added `ContextMenu`: a right-click wrapper composing a `Popover` with the
  secondary trigger and light dismissal; the first child is the target region,
  the second the floating `Menu` content.
- Extended `VirtualTable` into a data grid: sortable headers cycle
  ascending/descending/unsorted (`sort_changed()` emits `Option<TableSort>`),
  dragging a header boundary freezes widths and enables horizontal scrolling
  (bindable `horizontal_offset()`, Shift+wheel), `TableColumn::with_pinned`
  keeps columns fixed at the left edge, `with_editable` opens an inline cell
  editor on double-click/Enter (Enter commits, Escape cancels, `cell_edited()`
  emits the text for application write-back), and `with_row_actions` paints a
  hover action strip emitting `row_action()`. The table owns no row order.
- Added `TreeTable`: a virtualized table whose first column is an expandable
  tree. Rows are plain `TreeTableRow` data (stable id, optional parent id, one
  cell text per column) in application-owned display order; only visible rows
  are shaped and painted, the header stays pinned, and columns scale
  proportionally. The first column indents by depth and paints a disclosure
  twisty; clicking it toggles the branch, clicking elsewhere selects.
  `selected()` is a `Property<Option<String>>` addressed by row id, with
  user-only `changed()`, `activated()` (double-click/Enter), and `toggled()`
  signals; arrows walk the tree (Right expands or steps in, Left collapses or
  steps to the parent), Space toggles, Home/End jump, and the wheel scrolls a
  bindable `offset()`. A cloneable `TreeTableHandle` replaces rows, pruning
  vanished expansion ids and selections at layout while a selection hidden by
  collapse keeps its id. Sort cycling, column resize, inline editing, and row
  actions are deliberately omitted — tree order belongs to the application.
- Added `PropertyGrid` (alias `Inspector`): a two-column property inspector
  with typed inline editors, sized to dock inside a `DockArea` item or any
  layout. Entries are plain `PropertyEntry` data (stable id, label,
  `PropertyValue`, read-only flag); values normalize on every write including
  handle copies (`Number` rejects non-finite input, `Choice` clamps its
  index). `Bool` toggles on click or Space, `Choice` cycles on click (Shift
  reverses), Space, or Left/Right, and `Text`/`Number` open an inline editor
  on double-click or Enter — Enter commits, Escape cancels, unparseable
  numbers revert, and read-only entries refuse every edit. User edits apply
  to the grid's own entries and emit user-only `changed()` with
  `(id, PropertyValue)` for application write-back; the selection is a
  `Property<Option<String>>` with user-only `selection_changed()`. The body
  virtualizes like `VirtualTable` (bounded key-reuse cache, bindable
  `offset()`), and a cloneable `PropertyGridHandle` replaces entries or single
  values, pruning vanished selections and discarding stale edits at layout.
- Added `LogView` (alias `ConsoleView`): a virtualized log console with level
  tags (`LogLevel` Trace through Error, theme-colored), application-formatted
  timestamps (the widget never reads the platform clock), and messages.
  Entries append through a cloneable `LogViewHandle` (`push`/`extend`/`clear`)
  with a bounded capacity (default 10 000) trimming the oldest; only the
  visible window is shaped into a bounded key-reuse cache. Two bindable
  properties filter at layout — `min_level()` and a case-insensitive
  substring `query()` — composed with application controls like
  `SegmentedControl` and `SearchField`. `follow()` (default on) scrolls to
  the newest entry on every data change; wheel or keyboard scrolling up
  pauses it and reaching the bottom resumes it. The selection indexes the
  filtered rows with user-only `selection_changed()`, Ctrl/Cmd+C copies the
  selected message, and Up/Down/Home/End/PageUp/PageDown plus a bindable
  `offset()` navigate the body.
- Added `DiffView`: a virtualized diff viewer over two texts with bindable
  `DiffMode::Unified` and `DiffMode::SideBySide` presentations (switching
  modes clears the selection because row indices differ). The line diff is
  a Myers edit script computed once per text replacement, bounded to 4 000
  total lines and 1 024 edits — larger or farther-apart inputs fall back to
  a whole-file replace block. Unified rows carry `DiffKind` and both line
  numbers; side-by-side pairs delete/insert runs into change rows with
  success/danger tints and native gutters. Texts replace through a cloneable
  `DiffViewHandle`, `stats()` reports added/removed/unchanged counts, and
  the selection emits user-only `selection_changed()` with Ctrl/Cmd+C
  copying the selected row. Only the visible window is shaped into a
  bounded key-reuse cache.
- Added `MarkdownView`: a read-only rendered Markdown document over a modest
  subset — ATX headings, paragraphs with soft breaks, fenced code blocks,
  bullet/numbered lists, block quotes, horizontal rules, and inline bold,
  italic, code, and links with backslash escapes (no tables, nested lists,
  images, or HTML). Source replaces through a cloneable `MarkdownViewHandle`;
  block heights measure once per source or width change, only the visible
  window paints, and shaped blocks live in a bounded cache with
  `cache_stats()` that evicts down to the visible window. Code blocks use a
  monospace family request with fallback and clip horizontally, quotes paint
  a native bar, and links paint accent-colored with an underline and emit
  user-only `link_activated()` on click — the application owns navigation.
  The wheel scrolls a bindable `offset()`, PageUp/PageDown/Home/End navigate,
  and Ctrl/Cmd+C copies the raw source; there is no text selection.
- Added `CodeView`: a read-only code viewer with syntax highlighting and
  line numbers. A modest line-based tokenizer covers `CodeLanguage` presets
  (Rust with char literals and macros, Python, JavaScript, JSON, TOML, and
  plain): keywords, strings, numbers, comments (block comments carry across
  lines), and capitalized type names; multi-line strings are not tracked.
  The language is a bindable property read at layout. Rows are fixed-height
  and virtualized like `VirtualTable` with a bounded key-reuse cache, a
  right-aligned muted gutter sized to the digit count, and a monospace
  family request with fallback; long lines clip horizontally. Source
  replaces through a cloneable `CodeViewHandle`, pruning vanished selections;
  the selection emits user-only `selection_changed()`, Ctrl/Cmd+C copies the
  selected line, and Up/Down/Home/End/PageUp/PageDown plus a bindable
  `offset()` navigate the body.
- Everything is re-exported through the facade (`SortDirection`, `TableSort`
  included). Recipes 21–26 in `docs/RECIPES.md` and new facts plus a table Q&A
  in `docs/AI_GUIDE.md` document the patterns.

### Analytics widgets

- Added `Plot`: an interactive XY chart with typed `PlotSeries` (sampled points
  or live functions), nice 1/2/5 tick axes with a budgeted label cache, grid,
  drag-pan, pointer-anchored wheel zoom (Shift zooms x only, Control y only),
  keyboard pan/zoom/reset, and a crosshair that emits `cursor_moved()` data
  coordinates for an application-owned readout. The visible window is a
  normalized `Property<PlotView>` bound with `bind_layout`; `view_changed()`
  fires on user interaction only. Large point series decimate to the minimum
  and maximum per pixel column, function series re-sample per pixel column,
  and non-finite values break the line. Curves paint as rotated rounded rects
  (the spinner's backend-neutral technique); no new render primitives.
- Added `Sparkline` (compact inline trend with optional area fill and endpoint
  dot), `BarChart` (categorical bars with a value axis, negative values below
  zero, overlapping-label decimation, single selection), and `Histogram`
  (equal-width bins from raw values or pre-aggregated `HistogramBin`s, count
  axis, single selection). Selections are `Property<Option<usize>>` bindings;
  a selection beyond the data count resolves to `None` at layout.
- Retained data updates follow the `VirtualListHandle` pattern: cloneable
  UI-thread `PlotHandle`, `SparklineHandle`, `BarChartHandle`, and
  `HistogramHandle` share the widget's data behind a revision counter; write,
  then `runtime.invalidate_layout()` once per batch.
- All four widgets are re-exported through the facade. New canonical example
  `analytics.rs` (slider-driven model curve, bound selections, crosshair
  readout) and recipe 20 in `docs/RECIPES.md`; `docs/AI_GUIDE.md` documents the
  patterns.
- Added `PieChart`: a pie and donut chart with single selection. Slices start at
  twelve o'clock and run clockwise by share of the total; `PieChart::donut`
  presets a 0.6 hole and `with_inner_radius` tunes it. Clicking a slice selects
  it, arrow keys wrap around the circle, and `Home`/`End` jump to the ends.
  `with_percentages` prints each share as native text inside its slice (tiny
  slices skip the label). The circle renders into one procedural `RasterImage`
  capped at 256 pixels per side (a 256 KiB byte budget) with replacement
  eviction keyed by the quantized slices, colors, hole, size, selection, and
  hover; `cache_stats()` reports hits, misses, and bytes. Negative values clamp
  to zero and an empty total paints a placeholder ring. Data updates go through
  a cloneable `PieChartHandle`.
- Added `Legend`: a reusable companion for any chart. Each `LegendItem` shows a
  color swatch and label, defaulting to the shared series palette so it matches
  a `Plot`, `BarChart`, or `PieChart` placed beside it. Entries wrap within the
  offered width or stack in one column with `with_vertical`; clicking selects,
  arrow keys move, and `Home`/`End` jump. The selection is a
  `Property<Option<usize>>` to mirror onto a chart's own selection, `changed()`
  fires on user interaction only, and a cloneable `LegendHandle` replaces items.
  Both are re-exported through the facade and shown in `analytics.rs`.
- Added `RadialProgress`: a circular progress ring with a faint full track and
  an accent arc from twelve o'clock clockwise. The value is a normalized
  `Property<Option<f32>>` — `Some` clamps to `0.0..=1.0` on every write
  including bind copies, `None` is indeterminate: a rotating arc driven by
  `advance_animation` that freezes while hidden and schedules no frames once
  determinate. `with_percentage` prints the rounded share in the center
  (shaped in layout, so bind with `bind_layout`), `with_thickness` tunes the
  ring, and `cache_stats()` reports the raster cache.
- Added `Gauge`: a passive radial gauge over a finite `min..=max` range with a
  270° swept arc (gap centered at the bottom, `with_sweep` clamps to
  60°..=360°), tick marks including both ends (`with_ticks`, 0..=24), a needle
  and hub (`with_needle`), and a centered value readout with optional
  `with_units` suffix. The value is a clamped `Property<f64>` normalized into
  the range on every write; the readout is shaped in layout, so bind with
  `bind_layout`.
- Both share a private arc-raster module: track and value arcs composite in
  straight sRGBA into one procedural `RasterImage` capped at 256 pixels per
  side (a 256 KiB byte budget) with replacement eviction keyed by quantized
  geometry and colors; ticks and needles stay native rotated rects. Both are
  re-exported through the facade.
- Added `Heatmap`: a tabular cell grid with row and column labels and
  single-cell selection. Each cell colors between a low and a high color by
  its value's position in the range — auto-derived from the finite values or
  fixed with `with_range`; `NaN` and missing cells paint as empty. Clicking
  selects, arrow keys move, `Home`/`End` jump to the corners, and the selection
  is a `Property<Option<(usize, usize)>>` with a user-only `changed()`.
  `with_values` prints each value when it fits its cell. Cells are native
  rounded rects (one command per cell, no raster), so the grid is not
  virtualized; a cloneable `HeatmapHandle` replaces values or the whole
  labeled grid.
- Added `CalendarHeatmap`: GitHub-style day cells over an explicit inclusive
  date range, weeks as Monday-first columns. Month names label the columns
  where the month changes, Mon/Wed/Fri label the rows, and days outside the
  range paint nothing. Clicking selects a day, left/right move a day, up/down
  a week, `Home`/`End` jump to the range ends (all clamped); the selection is
  a `Property<Option<Date>>` with a user-only `changed()`. The widget never
  reads the platform clock. Day cells are native rounded rects; a cloneable
  `CalendarHeatmapHandle` replaces day values. Both share the tabular
  heatmap's color-scale helpers and are re-exported through the facade.
- Extended `PlotSeries` beyond lines with three new kinds, all sharing the
  plot's pan/zoom, crosshair, legend, and view binding: `scatter` paints one
  marker per finite point without decimation (`with_radius`, default 3);
  `area` and `area_function` fill one native strip per pixel column between
  the curve and `with_baseline` (default 0, clamped to the area edge) at
  `with_fill_alpha` strength (default 0.25) and stroke the curve on top, with
  NaN gaps; `bubble` takes `(x, y, weight)` triples and scales each radius
  between `with_radius_range` endpoints (default 3..=14) by the square root of
  the normalized weight so bubble area tracks the value, painting translucent
  fills with solid rims. Scatter and bubble keep every point, so keep them to
  a few thousand markers.

### System notifications

- Added OS-level system notifications following the clipboard capability
  pattern: `drawen-core` gains the plain-data `SystemNotification` (title,
  body, correlation id, optional image path, optional Windows
  `System.AppUserModel.ID`), the normalized `NotificationEvent`
  (`Activated`/`Closed` with the id), and the `Notifier` trait with
  `NoopNotifier` and `MemoryNotifier` for headless use; all are re-exported
  through the facade.
- `WindowApplication` gains `attach_notifier` and `WindowEvent::Notification`.
  `drawen-platform-winit` installs a `notify-rust`-backed `NativeNotifier`
  (WinRT toasts on Windows, `NSUserNotificationCenter` on macOS, XDG D-Bus on
  Linux/BSD) under the new default `notifications` feature. Showing is cheap
  on the UI thread: one short-lived worker thread per notification performs
  the blocking platform call and waits for the response, then delivers the
  event through the event loop. Clicking a notification restores and focuses
  the window before the application routes the correlation id.
- On Windows, toasts are attributed to the application without any setup:
  the notifier registers an `AppUserModelID` derived from the executable
  under `HKCU\SOFTWARE\Classes\AppUserModelId` with the window title as
  `DisplayName` (the unpackaged-app mechanism Qt uses), through the safe
  `windows-registry` crate. `SystemNotification::with_app_id` overrides the
  id per notification; if the registry is unavailable the toast falls back
  to the generic host instead of failing.
- New canonical example `system_notifications.rs` (the messenger pattern) and
  recipe 19 in `docs/RECIPES.md`; `docs/AI_GUIDE.md` documents the capability.
- MSRV rises from 1.88 to 1.89, required by `notify-rust` 4.19.

### Examples

- `style_showcase` grows from fourteen to nineteen pages so every widget in
  this release is exercised in the component laboratory: **Charts** composes
  Plot (points, area functions, and scatter with pan, zoom, and a cursor
  readout), Sparkline, BarChart, Histogram, PieChart with a one-way bound
  Legend, Gauge, a determinate RadialProgress, Heatmap, and CalendarHeatmap
  over application-supplied dates; **Tools** covers CodeView, side-by-side
  DiffView, MarkdownView link intent, TreeTable, the Inspector's typed
  editors, and LogView filtered through `bind_layout`; **Nav** demonstrates
  Sidebar/NavigationRail, NavigationSplitView resize intent, Breadcrumbs
  navigation and overflow, a shared `Property<usize>` driving both Stepper
  and the WizardHandle, and Pagination; **Inputs** shows all four
  SearchField signals, MultiSelect, Chip toggles and TagInput, TimePicker
  and DateRangePicker without platform-clock reads, ColorPicker with two
  bound ColorSwatch previews, and Rating; **Extras** paints Background
  gradients and patterns, EmptyState/ErrorState with action children, a
  ContextMenu target, Drawer and BottomSheet behind cloneable handles, and
  rich text with links, span recolors, an inline icon, and programmatic
  selection. The new pages mount lazily and participate in the idle probe,
  and the tab strip switches to short names to fit nineteen tabs.
- New canonical examples: `analytics.rs` (slider-driven model curve, bound
  selections, crosshair readout), `stratagem_app.rs` (one icon-button
  stratagem, forked toolbar gems, per-instance signals, a bound readout),
  and `system_notifications.rs` (the messenger pattern with click routing).
  The `workspace` example auto-persists through `DockArea::changed()` and
  showcases Undo/Redo and floating windows.

### Documentation

- Added `docs/STRATAGEM.md`: typed slots, forks, the expand-once contract,
  and why typed keys instead of a derive macro. Added `docs/SQL.md`: the
  value model, driver contract, queries, bounded snapshots, the GlueSQL
  backend's limits, and the worker-thread pattern.
- `docs/DOCKING.md` documents the implemented drag-to-dock behavior,
  floating windows, and workspace history; `docs/FONTS.md` covers the
  typography and measurement contract, locale-aware shaping, rich-text
  spans, links, and inline icons, and programmatic selection; `docs/DSS.md`
  covers custom pseudo-classes and the runtime style setters.
- `RECIPES.md` grows to forty-two patterns: system notifications, analytics,
  layout primitives with the flex contract, Canvas, empty/error states,
  forms, context menus, data tables, navigation, breadcrumbs, stepper and
  wizard, pagination, status bar, drawers, multi-select, chips and tags,
  time and range pickers, color, rating, search, backgrounds, pie/gauge/
  heatmap companions, and the tooling surfaces join the earlier eighteen.
- `AI_GUIDE.md` declares the state, intent, and builder contract and gains
  recipes and Q&As for every new widget family; the ready-made model prompt
  now names Drawen 0.6. `AGENTS.md` mirrors the new non-negotiables.

### Packaging

- Two new crates join the published set: `drawen-sql` (the driver-neutral
  core with no dependencies) and `drawen-sql-gluesql` (the pure-Rust
  in-memory GlueSQL backend).
- `drawen-platform-winit` gains the `notifications` feature, enabled by
  default: `notify-rust` on every platform plus `windows-registry` on
  Windows for the per-user AppUserModelID registration.
- `drawen-ember` stays on its own experimental 0.1 line and is unchanged in
  this release.

### Breaking changes

Verified with `cargo semver-checks check-release --baseline-rev v0.5.0
--all-features --release-type patch` against every crate published in 0.5.0
(`drawen-sql` and `drawen-sql-gluesql` are first published in 0.6.0 and have
no baseline; `drawen-ember` is unchanged on its own 0.1 line):

- `drawen-ui`: `Widget` requires the new `as_any`/`as_any_mut` methods
  (`trait_method_added`); implementations return `self`, and `Styled` and
  `Box<W>` forward to the inner widget. Custom widgets must add the two
  methods to keep compiling.
- `drawen-ui`: `PseudoClass` is no longer `Copy` (`derive_trait_impl_removed`),
  is marked `#[non_exhaustive]` (`enum_marked_non_exhaustive`), and gains the
  `Custom(String)` variant, so its discriminants are no longer defined
  (`enum_discriminants_undefined_non_unit_variant`). `PseudoClass::name` is no
  longer `const` and borrows `&self` (`inherent_method_const_removed`). Pass
  the value by value and add a wildcard arm to exhaustive matches.
- `drawen-ui`: `Row` and `Column` changed from unit structs to braced structs
  (`unit_struct_changed_kind`) to carry the flex parameters; construct them
  with `Row::new()` / `Column::new()` instead of the unit literal.
- `drawen-ui`: `WindowCommand` gained the `SetCursor` variant and
  `UiRuntimeError` gained `InvalidMove` (`enum_variant_added`), so exhaustive
  matches must add the new arms.
- `drawen-render`: `DisplayCommand` gained the `FillGradient` variant
  (`enum_variant_added`); the enum is not `#[non_exhaustive]`, so exhaustive
  matches must add the new arm. The following variants' discriminants shift
  (`enum_no_repr_variant_discriminant_changed`), so code casting variants to
  numbers must not rely on the old values.
- `drawen-render`: `DisplayListStats` gained the public `gradients` field
  (`constructible_struct_adds_field`), so exhaustive struct literals must add
  it or switch to `Default` plus field assignment.
- `drawen-widgets`: `Text` is no longer `Send` / `Sync`
  (`auto_trait_impl_removed`) because its bindable text property lives in an
  `Rc`; widgets are UI-thread-only, so keep them on the thread that builds
  the tree. `Text::new` is no longer `const`
  (`inherent_method_const_removed`).
- `drawen-wgpu`: `GpuCacheStats` gained the public `gradient_ramp_entries` and
  `gradient_ramp_bytes` fields (`constructible_struct_adds_field`).
- `drawen-vulkan`: `RendererStats` gained the public `gradient_buffer_bytes`
  and `gradient_ramp_entries` fields (`constructible_struct_adds_field`).
- `drawen-workspace`: `WorkspaceError` gained the `InvalidTabIndex` variant
  (`enum_variant_added`).
- `drawen-platform`: `WindowEvent` gained the `Notification` variant and
  `WindowAction` gained `SetCursor` (`enum_variant_added`).

## 0.5.0 - 2026-12-01

### Ember and the Vulkan renderer

- Added `ember` (published as `drawen-ember` because the `ember` name is taken
  on crates.io; the import name stays `ember`), a lean Vulkan-only layer on
  its own experimental 0.1 line rather than the Drawen family version:
  instance and device
  selection, a swapchain with two frames in flight, a lazily created
  suballocator, host-visible buffers, a fenced staging ring, texture
  upload/readback with content-preserving sub-region uploads, a budgeted LRU
  sampler cache, shader modules from precompiled SPIR-V, and a serializable
  pipeline cache. Validation is opt-in (`EMBER_VALIDATION=1`), every cache has
  a budget, eviction, and a stats accessor, and raw escape hatches are
  documented.
- Added `drawen-vulkan`, a display-list executor on ember. The shape SDF
  shader is ported byte-for-byte from `drawen-wgpu` and precompiled to SPIR-V
  with naga; shapes, text, raster images, and registered external textures
  execute in display-list order into a retained offscreen target with
  damage-limited repaints, and presentation copies that frame straight into
  the swapchain image. Golden-image tests prove parity against the software
  reference for shapes, text, images, clips, transforms, scale factors,
  damage repaints, video-frame churn, and the hidden-window first present.
  Machines without a usable Vulkan driver skip instead of failing, including
  loaders that report `VK_ERROR_INCOMPATIBLE_DRIVER`.
- Text composes on the CPU into a 16 MiB bitmap LRU keyed by layout identity,
  color, and scale, and packs into a persistent glyph atlas that starts at
  512×512 and doubles to 2048×2048 with shelf + free-list allocation and
  frame-protected LRU eviction. Raster images use a 64 MiB LRU keyed by the
  shared `Arc<RasterImage>` plus one oversized slot; evicted textures recycle
  through a 32 MiB pool that becomes reusable at the frame boundary.
- External textures are registered views, not copies: `register_texture`
  accepts an ember texture and `register_raw_texture` a shader-readable view
  created on the same device — the pattern `drawen-servo-linux` uses for
  dmabuf producers. Paleo video needs no new path: frames arrive as shared
  `RasterImage`s and the cache uploads each fresh frame once.
- `WindowRenderer` binds the executor to a native window through
  `raw-window-handle` traits only (winit-free). The retained target is created
  in the swapchain's format, so the first present shows rendered pixels
  instead of one cleared black frame; a later format switch retargets and
  reports `PresentStatus::OutOfDate`. Zero-sized windows suspend
  rasterization.
- The pipeline cache persists to disk: `PipelineCache::from_data` re-seeds
  from a serialized blob, `VulkanRenderer::with_cache_data` falls back to an
  empty cache on foreign or corrupt data, and `WindowRenderer` loads and
  atomically writes the blob when `with_pipeline_cache_path` or
  `EMBER_PIPELINE_CACHE` names a file.
- Device loss is recoverable once: `is_device_lost` classifies
  `VK_ERROR_DEVICE_LOST` on both error types, and `WindowRenderer` rebuilds
  the context, swapchain, and renderer against the stored window handles,
  repaints in full, and counts recoveries through `device_recoveries()`.
  External texture registrations die with the old device and must be
  re-registered.
- The facade gains the opt-in `gpu-vulkan` feature exposing `drawen::vulkan`
  (and `drawen::vulkan::ember`); `drawen-platform-winit` gains a `gpu-vulkan`
  feature and `run_with(app, GpuBackend::Ember)` beside the default `run`,
  which keeps wgpu. An ember-only build
  (`--no-default-features --features gpu-vulkan`) drops wgpu from the
  dependency graph entirely.
- Measured on the reference stand (Windows, Radeon RX 9060 XT, release
  builds): the minimal-window binary is 3.1x smaller (3.16 MB vs 9.96 MB),
  idle private bytes drop from 488.5 MB to 194.9 MB, cold start is equal
  (157 ms, 135 ms with the disk cache), and the headless 1080p grid repaints
  in 360 us versus 21952 us software (~61x), one damaged region in 95.8 us,
  and an unchanged frame in 0 us. `docs/EMBER.md` records the audit,
  milestones, frugal defaults, parity posture, and benchmarks.

### CubeX

- `CubeXView::with_gpu(true)` records the backend-neutral
  `DisplayCommand::DrawScene` instead of a cached `RasterImage`: the wgpu
  executor rasterizes the scene with a depth-tested 3D pipeline while the
  software executor renders the same scene on the CPU. CPU mode stays the
  default. `drawen-vulkan` reports the command as unsupported until ember
  matures.
- `cubex` is now an optional feature across the render chain
  (`drawen-render`, `drawen-software`, `drawen-wgpu`, `drawen-vulkan`,
  `drawen-widgets`), so a build without 3D content never links the scene
  engine. The facade's default `cubex` feature forwards it through weak
  (`?/`) dependencies and stays enabled by default.

### Text rendering

- Glyphs no longer bounce on the pixel grid. Shaping keeps the true
  fractional bearing, and all three executors resample glyph coverage by
  pixel-area overlap instead of snapping to integer pixels or double-counting
  the rasterizer's subpixel fraction. At scale 1 the result is an exact 1:1
  copy of the rasterizer's subpixel antialiasing; at fractional scales the
  area weights spread smoothly. The GPU compose paths fold the fractional
  destination origin into the bitmap and place the text quad on the integer
  grid, so the composed bitmap is sampled 1:1 instead of antialiased twice.
- System fallback faces rasterize lazily through `ab_glyph` instead of
  fontdue's eager outline parsing, which pinned 50-150 MB per CJK face. The
  fallback face cache keeps a 32 MiB byte budget with LRU eviction; layouts
  that reference fallback faces bypass the text layout cache but keep a
  content-hash identity so renderer bitmap caches still hit. Registered
  faces keep fontdue, so the golden images are unchanged.

### Performance

- The GPU renderer reuses persistent vertex buffers across frames instead of
  allocating a fresh buffer per batch, and its glyph atlas starts at 512×512
  (1 MiB) and doubles on demand up to 2048×2048 rather than allocating 16 MiB
  up front.
- Evicted GPU image textures are recycled through a bounded 32 MiB pool, so
  dynamic content such as `CubeXView` and video re-uploads into the same
  allocation instead of creating and destroying a texture every frame.
  Textures retired mid-frame are only reused after the next frame boundary.
- `GpuRenderer::set_cache_budgets` makes the raster image, text bitmap, and
  texture pool byte budgets configurable; `GpuRenderer::cache_stats` reports
  cache occupancy and the current atlas size.
- `Image` and `ImageViewer` accept `impl Into<Arc<RasterImage>>`, so many
  widgets can display one shared pixel allocation and the GPU backend uploads
  a single texture for all of them.
- Cloning a `TextLayout` shares the shaped geometry behind `Arc`, making cache
  hits and recoloring allocation-free. The layout cache is bounded by 256
  entries and a 4 MiB byte budget; each font face's glyph raster cache by 512
  glyph-size pairs and a 2 MiB budget. `TextLayoutCacheStats::retained_bytes`
  and `FontFace::raster_cache_stats` expose the cost.
- System font fallback is fully lazy: `discover_system_fallbacks` defers even
  the installed-font scan until the first uncovered character, and coverage
  probes borrow font data instead of copying multi-megabyte faces.
  `SystemFallbackStats` reports indexed and loaded faces and retained bytes.
- The environment's resolved-style memo is capped at 1024 targets, so churning
  widget ids cannot grow it without limit.
- `style_showcase` mounts pages lazily on first activation and its media
  animation plays once, so an idle showcase schedules no frames; a regression
  test asserts every page goes idle without input.
- The UI runtime resolves styles by stored child index without cloning
  targets or child lists, shares resolved styles and style-target ancestor
  chains behind `Arc`, evicts the style cache by recency, and resolves cache
  misses under a single mutable borrow. Hover resolves through the reverse
  node index with an indexed hovered-node set, hit testing runs once per
  pointer event over a reused dispatch route buffer, and modality resolves
  once per animation pass instead of per node.
- Layout application and subtree moves no longer clone child lists, subtree
  deallocation sweeps the interaction indexes once, the sequential focus
  order is cached until the tree changes, and semantic snapshots are cached
  and published only to active assistive technology. Animation frames are
  scheduled and ticked from a maintained animating-widget set instead of the
  whole arena.
- Display lists accumulate bounds and stats incrementally on push, frozen
  lists are shared instead of copied per frame, saved render states share
  clip stacks, and deferred text layouts share static empty arrays. Text
  cache hits resolve by hash without copying the query, and the layout cache
  evicts least-recently-used entries.
- The wgpu executor reuses one prepared frame across rasterized frames and
  keeps text atlas placements resident, uploading only new bitmaps.
- Virtual lists share row layouts when colors match, write row text into a
  reusable buffer, sync variable row heights incrementally instead of
  rebuilding, and bound the measured-height map; virtual tables cache header
  layouts across paints. Editor undo history is stored as bounded interval
  edits, and virtual selections are announced by borrowing the live row set.
- The docking workspace shares unchanged dock subtrees across transactions.

### Fixed

- Overlay placement re-resolves after the layout tree settles.
- The autocomplete field floors at a full line height.
- Virtual list rows clip to the widget bounds.
- Consumed wheel events no longer bubble to ancestor scrollers.
- Collapsed wrap widths are treated as unconstrained text.

### Examples

- Added `ember_style_showcase`: the component laboratory minus the CubeX and
  Servo pages (twelve pages), presented through ember; `--page N` captures a
  single page for visual A/B comparison. Added `ember_minimal_window`, the
  wgpu-free counterpart of `minimal_window`, and a headless `drawen-vulkan`
  `frame_benchmark` mirroring the software harness.
- The style showcase shows a looping `AnimatedImage` beside the plays-once
  demo, unmounts inactive pages unless pinned keep-alive, memoizes text
  layouts against unchanged geometry, shares one texture across pages, and
  reports font-fallback telemetry.

### Documentation

- Added `docs/EMBER.md`: positioning against wgpu, the executor audit,
  milestones M0-M6, frugal defaults, the parity posture, the disk pipeline
  cache, device-loss recovery, and the before/after benchmarks.
- `docs/PERFORMANCE.md` codifies the frugal-by-default rules for new
  mechanisms, and `AGENTS.md` repeats them.
- The ready-made model prompt in `AI_GUIDE.md` now names Drawen 0.5.

### Packaging

- Two new crates join the published set: `drawen-vulkan` at the family
  version and `drawen-ember` (import name `ember`) on its own experimental
  0.1 line.
- The facade and the winit adapter gain the opt-in `gpu-vulkan` feature;
  `cubex` becomes optional across the render chain while staying a facade
  default.

### Breaking changes

Verified with `cargo semver-checks check-release --baseline-rev v0.4.0
--all-features --release-type patch` against every crate published in 0.4.0
(`drawen-vulkan` and `drawen-ember` are first published in 0.5.0 and have no
baseline):

- `drawen-render`: `DisplayCommand` gained the `DrawScene` variant
  (`enum_variant_added`); the enum is not `#[non_exhaustive]`, so exhaustive
  matches must add the new arm. Executors that do not rasterize scenes report
  the command as unsupported.
- `drawen-render`: `DisplayListStats` gained the public `scenes` field and
  `TextLayoutCacheStats` gained `retained_bytes`
  (`constructible_struct_adds_field`), so exhaustive struct literals must add
  them or switch to `Default` plus field assignment.
- `drawen-ui`: `UiRuntime::dirty_flags` and the `DirtyFlags` struct were
  removed (`inherent_method_missing`, `struct_missing`) together with the
  unread per-node dirty flags. Paint damage is tracked through
  `invalidate_paint_for`, `invalidate_rect`, and `frame_damage` instead.
- `drawen-widgets`: `VirtualDataSource::row_text` now takes
  `(&self, row: usize, buffer: &mut String)` and returns `()` instead of
  returning a `String` (`trait_method_parameter_count_changed`,
  `trait_method_now_returns_unit`). The control clears and reuses one buffer
  across rows and frames; implementations should overwrite it (`clone_from`,
  `push_str`, `write!`) instead of allocating a new string.
- `drawen-widgets`: `CubeXView::scene` is no longer `const`
  (`inherent_method_const_removed`).
- `drawen-wgpu`: `GpuRendererError` gained the `SceneTooLarge` and
  `UnsupportedScene` variants (`enum_variant_added`), so exhaustive matches
  must add the new arms.
- `drawen-software`: `RenderError` gained the `SceneTooLarge` and
  `UnsupportedScene` variants (`enum_variant_added`).
- `drawen-platform-winit`: `RunError` gained the `Render` and `Ember` variants
  (`enum_variant_added`).

## 0.4.0 - 2026-11-28

### Performance

- Frames are now event-driven end to end. Input events invalidate paint only
  when they change something (handled events, redraw requests, hover/press/
  focus/overlay state), equal property writes record no damage, and state
  changes within one event turn coalesce into a single repaint.
- `UiRuntime::invalidate_paint_for(widget_id)` and `invalidate_rect(rect)`
  record local damage: the union of old and new bounds plus a 24px effect
  margin for shadows, focus rings, and strokes. Bounded animations opt in via
  `Widget::local_animation_damage` (`AnimatedImage`, `AudioPlayer`,
  `CubeXView`, `Video`); floating surfaces keep full-frame damage.
- New `FrameDamage` (`Full` / `Region` / `Unchanged`) in `drawen-render`,
  reported by `UiRuntime::frame_damage()` and the new
  `WindowApplication::frame_damage` hook (default `Full`). The winit adapter
  forwards it to the backend, and the canonical examples override the hook.
- The GPU renderer rasterizes into a retained offscreen texture: damaged
  regions load the previous pixels, reset to transparency, and repaint only
  commands whose conservative bounds intersect the region; unchanged frames
  skip rasterization and blit the retained frame. Resize forces one full
  frame. `DisplayCommand::conservative_bounds` provides transform-aware,
  effect-inclusive bounds for culling.
- `SoftwareRenderer::render_with_damage` repaints only the reported region
  under a pixel-aligned damage clip, giving headless tests and benchmarks the
  same partial-repaint semantics.
- `frame_benchmark` gained damage sections: on the reference machine a single
  damaged region rasterizes ~160x faster than a full software repaint, and the
  end-to-end `invalidate_rect` path ~75x faster. Methodology and diagnostics
  are documented in the new `docs/PERFORMANCE.md`.
- The GPU renderer caches CPU-composed text bitmaps in a 16 MiB LRU keyed by
  `TextLayout::identity`, color, and scale. Unchanged labels no longer
  re-rasterize and source-over every glyph on each rasterized frame; a cache
  hit shares the pixels with the prepared frame allocation-free.
- `TextLayout` carries a process-unique identity that survives cloning and
  recoloring, so renderers can cache derived resources for unchanged text.
- The floating paint pass visits only widgets that opt in through the new
  `Widget::paints_floating` hook (kept in a registry) instead of walking every
  node and calling a no-op hook each painted frame. `Tooltip` and `ToastHost`
  opt in.
- Animation advancement works over an active set instead of the whole arena:
  interaction transitions track only the nodes whose hover/press/focus target
  changed, and ancestor visibility is resolved lazily for animating nodes only.
  A large mostly-static tree no longer pays a clip walk per widget each frame;
  the new `frame_benchmark` animation section advances 2000 static widgets plus
  one live loop ~10x faster on the reference machine.
- The software stroke path rasterizes rounded-rect rings as two scanline spans
  per row (the outer convex span minus the inner hole) instead of testing every
  pixel of the expanded bounding box, and builds the outer/inner geometry once
  per command. A randomized differential test matches the per-pixel reference;
  the full software repaint of the 2592-command benchmark drops ~2.8x.

### Fixed

- The focus ring is clipped to the focused widget's scrolling ancestors, so a
  control scrolled under a sticky header no longer draws its ring over that
  header, and a fully offscreen focused control draws no ring at all.

### Signals and property bindings

- Added the `drawen-signals` crate: `Signal` and `Subscription` move out of
  `drawen-ui` into a standalone crate. `drawen-ui` and the facade re-export
  them, so existing import paths keep resolving.
- Added `Property<T>`, a shared value cell with a synchronous change signal.
  Clones share one value; `set` emits `changed()` only when the value actually
  differs, so chains and cycles of bindings converge instead of looping.
  `Property::normalized` passes every write, including binding copies, through
  a normalizer, so widget state stays inside its valid domain (a slider clamps
  to its range). `with` reads by borrow without cloning.
- `UiRuntime::bind(&target, &source)` is a thin one-way copy: it synchronizes
  the current value once, watches the target for paint damage, and follows the
  source until the returned `Binding` is dropped. `watch`, `watch_layout`, and
  `bind_layout` cover state a widget reads at paint or layout time; layout
  damage implies paint damage. There is no dependency graph, no queued
  delivery, and no two-way magic: the reverse direction stays an explicit
  subscription that writes the state property.
- Widget state converts to properties: `Button::enabled()`, `Checkbox` and
  `Switch` checked, `Expander` expanded, `Slider` value, `ProgressBar` and
  `Spinner` progress, `TabBar` / `SegmentedControl` / `Dropdown` selection,
  `RadioGroup` selection, `ImageViewer` zoom, `Splitter` ratio, `TextField` and
  `TextEdit` text, `Autocomplete` and `CommandPalette` query, and `ScrollView`,
  `ListView`, `VirtualList`, and `VirtualTable` scroll offset are now
  `Property` handles. Programmatic setters emit the property's `changed()` on a
  real change; the user-interaction signals keep their 0.3 semantics. A
  disabled button ignores activation, skips focus, and matches
  `button:disabled` in DSS. Two-way text bindings converge and keep the caret.
- Bound and watched properties wake the runtime themselves: the change drains
  into `take_redraw_request`, `tick`, and `paint`, so an event loop whose
  painted state is all properties can drop the manual dirty flag.

### Widgets

- `Text::selectable()` opts a label into read-only selection: drag to select a
  range, double-click a word, Shift-click to extend, Ctrl+C to copy, Ctrl+A to
  select everything, and Escape to clear. The selection paints with the theme
  selection color and the text is never edited. Plain `Text` stays decorative
  and ignores pointer input and focus.
- Added `NumberInput`, a single-line numeric entry control with stacked
  increment/decrement steppers. It edits through the shared grapheme-aware
  editor, accepts only numeric characters, and commits a parsed number clamped
  to `[minimum, maximum]`. The value is a `Property<f64>` for binding;
  `changed()` fires on user edits, steps, and commits. ArrowUp/ArrowDown and the
  stepper buttons step by `step`; Enter commits, Escape reverts, and losing
  focus commits. Invalid text reverts to the last committed number.
- Native windows now receive the operating system clipboard through the new
  `WindowApplication::attach_clipboard` hook: the winit adapter delivers an
  `ArboardClipboard` once before the first event, and applications forward it to
  `UiRuntime::set_clipboard`. Cut, copy, and paste in `TextField`, `TextEdit`,
  `NumberInput`, and selectable `Text` now reach the OS clipboard in the demos
  instead of staying in the runtime's in-memory clipboard. `Box<dyn Clipboard>`
  implements `Clipboard` so the hook value can be passed straight through.
- Added `RangeSlider`, a two-thumb interval selector on a single track. The
  interval is one `Property<(f32, f32)>` whose normalizer clamps both ends to
  the range and keeps `lower <= upper` (reversed pairs are swapped), so binding
  copies cannot invert it. The pointer grabs the nearest thumb and stops it at
  the other; ArrowDown/ArrowUp select a thumb, ArrowLeft/ArrowRight step it, and
  Home/End send it to the range ends. `changed()` fires on user interaction
  only.
- Added `TreeView` and `TreeNode`, a hierarchical list with expandable branches
  and single selection addressed by stable node id. `selected()` is a
  `Property<Option<String>>` for binding; `changed()`, `activated()`
  (double-click or Enter), and `toggled()` (user expand/collapse) report user
  intent. Arrow keys navigate, expand, and collapse; the wheel scrolls content
  taller than the control. The workspace demo's Project panel now hosts a live
  tree.
- Added `DatePicker` and `Date`, a Monday-first month calendar for picking a
  single civil date. `Date` validates leap years, computes weekdays, and adds
  days across month boundaries without a clock dependency; the widget never
  reads platform time. `selected()` is a `Property<Option<Date>>` and the
  displayed page a `Property<(i32, u8)>`; header arrows and PageUp/PageDown page
  months, arrow keys walk the cursor, Enter/Space select. The workspace demo's
  Inspector panel now hosts a calendar.
- The facade re-exports `VirtualTable`'s column metadata as `TableColumn`, so
  applications can build tables without importing `drawen-widgets`; `Column`
  remains the vertical layout container.

### Examples

- `style_showcase` is now a complete fourteen-page laboratory for the whole
  library: components and selectable text, numeric entry (`NumberInput`,
  `RangeSlider`, `Autocomplete`, `DatePicker`) with live one-way bindings,
  virtualized data (`TreeView`, `VirtualList` over 10,000 rows, `VirtualTable`
  over 5,000 rows, `ListView`, `ImageViewer`), layout primitives (`Row`,
  `Column`, `Stack`, `Align`, `Padding`, `SizedBox`, horizontal `ScrollView`),
  docking, media (`AnimatedImage`, `Video`, `AudioPlayer`), software 3D
  (`CubeXView`), the live appearance lab, DSS, overlays with all four toast
  tones and corners, background tasks (`TaskPool` + `UiDispatcher`) with live
  frame-damage diagnostics, the agent inspector, and Servo interop. Headless
  `--snapshot` mode renders every page plus light-palette and tall variants.
- Added `bound_app`: property cells, `UiRuntime::bind`, watched state, and no
  manual dirty flag — the canonical property-binding example.

### Agent bridge

- Added `drawen-agent`: graphics-free observation and control of a Drawen UI
  for LLM agents. `Agent` renders the runtime's `SemanticTree` as a compact
  text outline or JSON and applies typed commands — click, toggle, focus,
  select, set value, increment, decrement, expand, collapse, scroll, key
  press, text input, and coordinate clicks — through the same accessibility
  and input paths a human uses. Every reply carries a fresh snapshot, so one
  round trip is a complete observe-act-observe step.
- Targets resolve by arena index, accessible-name substring, or role/label
  query. Exact names win, ambiguous queries fail with the candidate list, and
  stale indices fail instead of hitting recycled slots. Name matching uses
  Unicode lowercasing; `press_key` accepts any single Unicode scalar value.
- Observations are bounded: snapshots keep at most `DEFAULT_MAX_NODES` (200)
  nodes and report `total` and `truncated`. `observe` accepts a target subtree
  and a `max_nodes` budget, so a large application never floods the agent's
  context; ids stay global across subtree views.
- `advance` steps the animation clock deterministically in 60 Hz frames and
  `wait_until_idle` advances until no frames remain scheduled, reporting a
  timeout for live loops. Agents read settled state instead of mid-transition
  frames.
- `perform_accessibility_action(Focus)` now reports whether focus actually
  landed on the target, so disabled and non-focusable widgets decline focus
  consistently with every other refused action.
- The `serve` feature adds `AgentServer`, a loopback JSON-lines TCP endpoint.
  Socket work runs on a `TaskPool`; commands cross to the UI thread through a
  `UiDispatcher` the application drains once per event-loop turn. The facade
  exposes the crate as `drawen::agent` behind the `agent` and `agent-serve`
  features.
- `UiRuntime::ensure_layout` re-runs layout with the last constraints after
  invalidation, so semantic bounds are current without recording a paint pass.
  The facade now re-exports `SemanticTree` and `SemanticNode`.

### CubeX

- Added the `cubex` crate, a dependency-free pure-Rust 3D layer: column-major
  `Vec2`/`Vec3`/`Vec4`/`Mat3`/`Mat4`/`Quat`/`Transform` math, validated indexed
  meshes with cube, plane, and sphere primitives, a perspective camera, and a
  flat scene of lit instances.
- The deterministic software rasterizer clips against the near and far planes,
  culls back faces, interpolates normals with perspective correction,
  depth-tests against a reusable buffer, and shades with ambient light plus any
  number of directional lights. `Renderer::render` clears both buffers, so a
  frame never depends on earlier frames.
- Added `CubeXView` to `drawen-widgets`: it renders a scene at a fixed offscreen
  resolution, caches the result as a `RasterImage`, orbits on pointer drag,
  zooms on the wheel, and auto-rotates through the runtime animation path. The
  facade exposes it as `drawen::cubex` behind the default `cubex` feature.
- `docs/CUBEX.md` documents the conventions, scene model, renderer, widget, and
  limits; `cubex_showcase` opens a native window and `spinning_cube` writes a
  headless PPM sequence.
- The 3D layer is still an early experiment in quality: opaque CPU triangles
  with flat Lambert shading, no textures, transparency, shadows, or
  antialiasing, and no speed for large scenes. Visually and performance-wise
  it is far behind the rest of the library; treat it as a deterministic
  preview and test surface, not a production renderer.

### Documentation

- `RECIPES.md` grows to eighteen patterns: property bindings with a
  migrating-from-0.3 accessor table, copyable text, number input, range slider,
  tree view, and date picker join the twelve.
- `AGENT.md` documents the agent bridge: the snapshot formats, the JSON
  protocol, target resolution, the threading contract, a ready-made model
  prompt, and the headless and native-window examples.
- Added `docs/PERFORMANCE.md`: the event-driven frame pipeline, damage
  diagnostics, backend behavior, and the reproducible frame benchmark.
- `AI_GUIDE.md` and `AGENTS.md` cover property bindings, local damage, the
  agent bridge, and CubeX; the ready-made model prompt now names Drawen 0.4.

### Packaging

- Three new crates join the published set: `drawen-signals`, `drawen-agent`,
  and `cubex`.
- The facade gains the opt-in `agent` and `agent-serve` features re-exporting
  `drawen::agent`, and the default `cubex` feature re-exporting `drawen::cubex`
  and `CubeXView`.
- `drawen-ui` depends on `drawen-signals` and re-exports `Signal`,
  `Subscription`, `Property`, `PropertyDamage`, and `Binding`; the facade
  re-exports the same set.

### Breaking changes

Verified with `cargo semver-checks check-release --baseline-rev v0.3.0
--all-features --release-type patch` against every crate published in 0.3.0
(`cubex`, `drawen-signals`, and `drawen-agent` are first published in 0.4.0 and
have no baseline):

- `drawen-ui`: `Signal` and `Subscription` are now re-exports of
  `drawen-signals` instead of locally defined types (`struct_missing`). The
  import paths keep resolving, but the types are foreign to `drawen-ui` now,
  so orphan-rule trait impls on them must move to `drawen-signals`.
- `drawen-widgets`: `ListView`, `Spinner`, `ProgressBar`, and `ScrollView` are
  no longer `Send` / `Sync` / `UnwindSafe` / `RefUnwindSafe`
  (`auto_trait_impl_removed`); their state lives in `Rc`-backed properties.
  Widgets are UI-thread-only, so keep them on the thread that builds the tree.
- `drawen-widgets`: the state accessors are no longer `const`
  (`inherent_method_const_removed`): `Checkbox::is_checked`,
  `Switch::is_checked`, `Expander::is_expanded`, `Expander::with_expanded`,
  `Slider::value`, `ProgressBar::new`, `ProgressBar::progress`,
  `Spinner::progress`, `TabBar::selected`, `SegmentedControl::selected`,
  `Dropdown::selected`, `ImageViewer::zoom`, `Splitter::ratio`,
  `ScrollView::new`, `ScrollView::vertical`, `ScrollView::horizontal`,
  `ScrollView::offset`, `ListView::offset`, and `VirtualList::offset`.
- `drawen-widgets`: the value accessors return `Property<T>` handles instead
  of scalars: `Slider::value`, `ProgressBar::progress`, `ImageViewer::zoom`,
  `Splitter::ratio`, `ScrollView::offset`, `ListView::offset`, and
  `VirtualList::offset` return `Property<f32>`; `Spinner::progress` returns
  `Property<Option<f32>>`; `TabBar::selected`, `SegmentedControl::selected`,
  and `Dropdown::selected` return `Property<Option<usize>>`;
  `RadioGroup::selected` returns `Property<Option<T>>`; `TextField::text`,
  `TextEdit::text`, `Autocomplete::query`, and `CommandPalette::query` return
  `Property<String>` instead of `&str`. Read the scalar with `.get()`.
  Setter signatures are unchanged, but programmatic setters now emit the
  property's `changed()` on a real change where they were silent; the
  user-interaction signals keep their 0.3 semantics. The accessor-by-accessor
  migration table lives in `RECIPES.md` recipe 13, "Migrating from 0.3".

### Next milestone

- The next development direction is memory optimization: shrinking the
  retained footprint of the widget tree, display lists, and renderer caches.
  `docs/PERFORMANCE.md` records the direction next to the CPU-side damage
  work.

## 0.3.0 - 2026-11-25

### Overlays

- `UiRuntime` now owns a floating overlay layer. Widgets request an overlay
  child through `LayoutContext::layout_child_overlay`, and the runtime measures
  it only while visible, flips it to the opposite side when it would leave the
  viewport, clamps it inside a configurable margin, paints it above the rest of
  the tree, and hit tests it first. Overlay children stay normal retained nodes,
  so bubbling, focus, and accessibility are unchanged. Open overlays stack LIFO
  by open time across relayouts, so a surface opened later paints and hit tests
  above earlier ones regardless of tree order, and closing an overlay restores
  focus to the widget that held it when the overlay opened.
- Added `OverlaySide`, `OverlayAlign`, `OverlayPlacement`, `OverlayOptions`,
  `DismissPolicy`, and `place_overlay` for anchor-relative placement. The flip
  decision checks only the axis the requested side extends along, so
  cross-axis overflow is clamped instead of vetoing the flip and covering the
  anchor. Light dismissal closes an overlay on an outside primary click,
  Escape, or window focus loss; a click on a modal scrim dismisses the modal
  even when a still-open surface behind it covers that position.
- Added `Widget::paint_floating`, a post-pass for non-interactive floating
  paint such as tooltip bubbles.
- Added `Popover`, a two-child anchor/content container with
  `PopoverTrigger::{Manual, Primary, Secondary}`, `DismissPolicy`, `opened()` and
  `closed()` signals, and pointer-anchored opening for context menus.
- Added `Tooltip`, a one-child anchor wrapper with a delayed fade, placement,
  reduced-motion handling, and a bubble that is painted above siblings and
  skipped by hit testing.
- Added `Menu` and `MenuEntry`, a data-driven vertical action list with
  separators, shortcuts, disabled rows, pointer and keyboard navigation, and a
  `selected(index)` signal. Place it in a `Popover` content slot for dropdowns
  and pointer-anchored context menus.
- Added `EventContext::request_overlay_dismiss`, so an action inside a menu or
  dialog can close the surrounding overlay without a second pointer event.
- Added `LayoutContext::layout_child_modal`. The runtime centers the child in the
  viewport, paints a themed scrim behind it, blocks pointer input to the tree
  behind it, and confines sequential focus traversal to the modal subtree. A
  modal without light dismissal owns Escape instead of letting it close a
  surface behind it.
- `Theme::scrim()` returns the backdrop color painted behind a modal. The default
  is a 40% black tint; returning a transparent color keeps input blocking and the
  focus trap without dimming.
- Added `Modal`, a zero-size one-child host with a shared `ModalHandle` and
  `opened()` / `closed()` signals, and `Dialog`, a padded, rounded, shadowed
  panel that reports the `Dialog` accessibility role with the modal state.
- Added `CommandPalette` and `PaletteCommand`, a modal search palette with a
  built-in query editor, case-insensitive filtering, up to eight visible rows
  with scrolling, pointer and keyboard navigation, and an `executed(index)`
  signal that dismisses the surrounding modal. Place it as the single child of
  a `Modal` and focus it after opening.
- Added `ToastHost`, `ToastHandle`, `Toast`, `ToastTone`, and `ToastCorner`:
  transient non-interactive notifications stacked in a window corner. The
  zero-size host paints cards through the floating paint pass, fades them in
  and out, and removes them when their duration elapses via
  `Widget::advance_animation`. Durations keep elapsing while the window is
  hidden, so stale toasts expire in the background instead of appearing on
  restore. The queue caps at five toasts; `show`, `dismiss`, and `clear` manage
  it through the shared handle.
- Added `SplitButton`, a primary action joined to a dropdown arrow. The left
  segment emits `activated()`; the arrow toggles a floating `Menu` supplied as
  the widget's single child, anchored below the button through the overlay
  layer with light dismissal. `opened()` / `closed()` report menu transitions,
  Enter and Space activate the primary segment, and `ArrowDown` opens the menu.
- Closing an overlay now cascades to the overlays opened from inside its
  subtree. The runtime records the nearest ancestor overlay root that owns each
  open root, so a popover opened inside a modal closes with the modal instead of
  lingering as a state orphan that reappears on reopen. The cascade runs both on
  the dismissal paths and after a layout that drops a surface closed through its
  own handle, syncing the owner widgets' open flags.
- Focus restore on close now validates the remembered opener. When that widget
  was removed or hidden while the overlay was open, focus falls back to the root
  (if it accepts focus) instead of being cleared or pointed at a dead handle.
- `place_overlay` returns a `ResolvedOverlay` with the placement `origin`, the
  resolved `side` after flipping, and the `available` size that fits on that
  side. When neither side fits, the side with more room wins. The runtime
  re-measures an oversized overlay child with constraints capped to `available`,
  so long content shrinks and scrolls instead of covering its anchor.
- `Menu` scrolls when its height is capped: the wheel and keyboard navigation
  keep the active row visible, and hit testing and paint account for the scroll
  offset. `Tooltip` paints an anchor-facing nib that follows the resolved side
  after a flip, and shrinks its bubble to the available space.

### Fonts

- `FontDatabase::discover_system_fallbacks()` keeps a lazy index of installed
  fonts. When a registered face lacks a character, the shaper parses candidates
  on demand, ranked by script group (Han, kana, Hangul, Arabic, Hebrew, Indic,
  Thai, emoji, or the generic Latin stack) and then by style and weight. At most
  24 lazily parsed faces and one coverage answer per character are retained.
- Added `FontdueTextShaper::multilingual()`, which combines Drawen's bundled
  Ubuntu Light face with that system fallback. Latin, Greek, and Cyrillic keep
  the deterministic bundled typography; other scripts resolve from the platform.
- `UiEnvironment::use_system_fallback_fonts()` installs that shaper on an
  existing runtime. The default environment stays bundled-only so headless tests
  do not depend on installed fonts.
- Faces inside font collections (`.ttc`) are now addressable through
  `FontFace::index()`, `FontFace::from_bytes_with_index()`, and
  `FontDatabase::add_font_with_index()`. Shaping and rasterization pass the
  collection index through instead of assuming face zero.
- Grapheme fallback now requires a face to cover the whole cluster, not just its
  first character, so combining marks and emoji sequences are not split across
  fonts. Controls, variation selectors, and other default-ignorable characters
  are excluded from the coverage check.
- Fixed RTL run placement: HarfRust returns glyphs in visual order for both
  directions, so a reversed run now advances left to right from the current pen
  and right-to-left text lands at the correct position inside a mixed-direction
  line.

### Drawen Style Sheets

- DSS selectors now form a complex chain: descendant and child combinators,
  `:first-child`, `:last-child`, `:only-child`, `:nth-child(An+B)`, `:not(...)`,
  and `:is(...)`. The runtime records nearest-first ancestors and child positions
  during the style pass to match them.
- Accessibility flags mirror into selectors: `disabled`, `checked`/`mixed`, and
  `selected` resolve as `:disabled`, `:checked`, and `:selected`.
- Custom properties (`--token`) and `var()` bring nested fallbacks and cycle
  detection. `calc()` evaluates `px` lengths and unitless numbers.
- Colors accept the CSS Color Level 4 name table plus `hsl()`/`hsla()` and the
  modern space-separated `rgb()`/`hsl()` syntax with `/ alpha`.
- `!important` declarations form a second cascade layer applied after all normal
  declarations.
- `width`, `height`, `min-*`, and `max-*` bound a node by clamping the
  constraints its parent offers. Minimums win over maximums.

### Window presentation

- Added `WindowPresentation`, a normalized snapshot of the visible, focused,
  minimized, and occluded flags, plus the `WindowApplication::presentation_changed`
  hook. Adapters now tell an application when the whole presentation state
  changes instead of only forwarding individual events.
- Hidden windows no longer present frames on the 16 ms animation cadence. The
  winit adapter caps them at the 100 ms background interval and calls
  `WindowApplication::tick` directly when the platform stops delivering redraws,
  so audio and media clocks keep running. Restoring requests one full frame.
- Visible but unfocused windows fall back to a 30 fps cap. Applications can opt
  out with `WindowApplication::inactive_frame_interval`. Windows does not report
  full occlusion through `winit`, so focus loss is the practical signal there.
- `UiRuntime::set_presented` freezes interaction transitions and purely visual
  widget animation while hidden; `UiRuntime::tick` advances the runtime without
  building a display list. `Video` and `AudioPlayer` opt into background ticks,
  and `ToastHost` keeps expiring queued toasts, while `AnimatedImage` and other
  visual widgets freeze.
- Freezing now extends from the window to the widget tree. On every tick the
  runtime computes per-node visibility: a widget scrolled out of the viewport,
  clipped away by a scrolling ancestor, inside a collapsed subtree, or covered
  by the topmost modal's scrim stops advancing purely visual animation and stops
  scheduling frames through `UiRuntime::next_frame_in`, even while the window is
  presented. Overlay roots float free of ancestor clips, and surfaces opened
  above a modal animate over its scrim. Widgets that opt in through
  `Widget::advances_while_hidden` (media clocks, toast queue lifetimes) keep
  ticking regardless, and `settle_animations` still completes everything for
  tests and screenshots.
- `MediaDirector` now includes `WindowAction::RequestRedraw` in the window action
  when a window is restored, so the documented single-director snippet repaints
  the first visible frame without checking the separate `redraw` flag.
- The winit adapter enables IME on the window, so composition (CJK input,
  dead-key preedit) reaches editable widgets through `InputEvent::TextPreedit`
  and `InputEvent::TextInput` instead of being silently disabled.
- The IME candidate window now opens at the caret: `Widget::ime_cursor_area`
  reports a local caret rectangle, `UiRuntime::ime_cursor_area` offsets it by
  the focused node's bounds, and the winit adapter forwards it to
  `Window::set_ime_cursor_area` in physical pixels after every redraw.
  `TextField`, `TextEdit`, `CommandPalette`, and `Autocomplete` report it.

### Widgets

- `VirtualList::with_variable_heights` switches the list to measured, wrapped
  rows: the construction height becomes the estimate for unshaped rows, a
  Fenwick tree keeps prefix offsets in `f64`, and measured heights are retained
  by stable row key across scrolling and data changes. Re-measuring a row above
  the viewport adjusts the scroll offset so the visible content stays put. The
  uniform path is unchanged.
- Added `VirtualListHandle` for scroll commands issued outside event handling:
  `anchor_prepended(count)` keeps the reading position when history is inserted
  above (shifting selection indices with the data), `set_offset`, and
  `scroll_to_bottom`. `VirtualList` also gained the same methods directly for
  use before the widget moves into a runtime.
- Added `Autocomplete` and `AutocompletePopup`, an editable combobox whose
  typing filters options into a floating suggestion list. It supports IME
  preedit, selection and clipboard editing, `ArrowUp`/`ArrowDown` navigation,
  `Enter` and pointer commits, `Escape` and light dismissal, a custom
  `with_filter` predicate, `with_placeholder`, `with_caret_anchor` for
  mention-style completion, and `query_changed` / `selected` signals. Append
  the popup returned by `Autocomplete::popup` as the field's single child.

### Player widgets

- `Video` is now a configurable YouTube-style player: overlay title and subtitle,
  center play badge while paused, hover time preview on the seek bar, play/pause,
  back and forward seek, elapsed/remaining/both time labels, volume and mute,
  rate cycling, fullscreen and loop requests, and auto-hiding controls. Existing
  constructors and transport methods keep working. `VideoPlayer` is an alias.
- Added `AudioPlayer`, a music-player widget with cover art, title and subtitle,
  seek bar, transport, volume and mute, rate, repeat, shuffle, and
  previous/next signals. `AudioPlayerLayout::Inline` and `Compact` cover full and
  single-row surfaces.
- Both players share `PlayerTheme`, `PlayerBehavior`, `PlayerTimeDisplay`,
  `VideoControls`, `AudioControls`, and `RepeatMode`, re-exported by `drawen`.
  Players emit typed signals and never spawn threads, timers, or platform calls.
- `MediaSession` gained default volume and mute methods; `PaleoSession` and
  `AudioPaleoSession` implement them.

### Paleo

- Added `paleo-player`, a one-object playback engine. `Player::open` owns the
  container reader, the codec-selected decoder, the audio device, the bounded
  picture queue, and the master clock, so applications no longer assemble
  `Media` plus a decoder plus `AudioOutput`. `PlayerOptions` covers audio/video
  enable, autoplay, looping, rate, volume, mute, device, and latency;
  `PlayerInfo` reports tracks and per-stream codec gaps; `update(now)` performs
  one bounded demux/decode step on the calling thread and reports position,
  state, and frame transitions; `frame()` borrows the current RGBA picture
  without copying. The player never spawns threads or calls platform APIs.
- Added the pure-Rust `paleo-hevc`, `paleo-vp9`, and `paleo-av1` decoding
  backends and the `paleo-video` codec selector. Video decoding is pluggable
  through the `paleo::VideoDecoder` contract with a shared `paleo::VideoFrame`
  (tightly packed RGBA) and a deterministic `paleo::yuv` conversion module;
  `paleo-h264` moves onto that contract and re-exports the frame type.
  `Video::open_paleo` and the audio-mastered session now play H.264, HEVC,
  VP9, and AV1 instead of H.264 only.
- A track whose codec has no backend is no longer fatal: the player skips it,
  records the reason in `PlayerInfo::video_error` / `PlayerInfo::audio_error`,
  and still plays the other track. With audio disabled the file opens
  video-only, so an unsupported audio codec does not block a silent view.
- Opus in Ogg, Matroska, and MP4 now decodes through the pure-Rust
  `symphonia-opus` backend behind the default `paleo` `opus` feature,
  registered so Symphonia's own decoders keep their normal tier.
- `PaleoSession` is rebuilt on `Player` and gained `open_audio` and a
  recoverable `warning()` report; `AudioPaleoSession` is now a delegating
  wrapper over the shared session. Rate changes suspend audio and resync with
  a seek when returning to `1x`.
- Fixed video seek synchronization: video decodes from the keyframe at or
  before the target and drops pictures before the target, so stale pre-seek
  pictures cannot fill the bounded queue while audio starts at the requested
  position. The last presented frame stays visible until the seek target is
  ready, including after a backward seek.
- Audio queue tails are preserved: a converted PCM block that does not fit the
  device ring keeps its unqueued tail for a later update instead of being
  dropped, so no audio is lost at ring boundaries.

### Tasks

- `UiDispatcher` wake-ups are coalesced: a burst of sends invokes the wake
  callback once instead of once per value, and receiving re-arms the wake so
  values sent during a drain are never stranded without a wake-up.

### Documentation

- `RECIPES.md` grows to twelve patterns: tooltips, popovers, and floating
  menus; modal dialogs; the command palette; toast notifications; and the
  split button join the original seven. The virtual-list recipe now covers
  chat-style variable-height rows, autocomplete, and IME caret positioning.
- `AI_GUIDE.md` and `AGENTS.md` cover the overlay widgets, presentation-aware
  background ticking, and the multicodec Paleo backends. `DSS.md` documents
  the extended language; `MEDIA.md` and `PALEO.md` document the player, the
  backends, and the seek policy.
- The style showcase demonstrates the media players, a DSS sample, and
  multilingual system-font fallback, and still builds without the media
  features.

### Packaging

- Five new crates join the published set: `paleo-video`, `paleo-player`,
  `paleo-hevc`, `paleo-vp9`, and `paleo-av1`.
- `drawen-widgets` now depends only on `paleo-player`: its `media` feature
  links the player with the pure-Rust backends instead of `paleo` plus
  `paleo-h264` directly, and `audio` enables `paleo-player/device`.

### Breaking changes

Verified with `cargo semver-checks check-release --baseline-rev v0.2.0
--all-features --release-type patch` against every crate published in 0.2.0:

- `drawen-render`: `FontdueTextShaper` and `FontDatabase` are no longer
  `UnwindSafe` / `RefUnwindSafe` (`auto_trait_impl_removed`); the lazy system
  fallback index introduced interior mutability.
- `drawen-ui`: `DssStyle` gained the public `width`, `height`, `min_width`,
  `min_height`, `max_width`, and `max_height` fields
  (`constructible_struct_adds_field`), so exhaustive struct literals must add
  them or switch to `Default` plus field assignment. `PseudoClass` gained the
  `Checked` and `Selected` variants (`enum_variant_added`); the enum is not
  `#[non_exhaustive]`, so exhaustive matches must add the new arms.
- `drawen-widgets`: `PaleoSession` and `AudioPaleoSession` are no longer
  `Send` (`auto_trait_impl_removed`) because the shared player owns
  non-`Send` device state; keep sessions on the thread that opens them.
  `Text` is no longer `UnwindSafe` / `RefUnwindSafe` through its prepared
  layout. `Video::is_looping`, `Video::with_looping`, and
  `Video::with_controls` are no longer `const`
  (`inherent_method_const_removed`); they delegate to the shared player core.
- `paleo-h264`: `VideoFrame` is now a re-export of `paleo::VideoFrame`
  instead of a locally defined type (`struct_missing`). The import path keeps
  resolving, but the type is foreign to `paleo-h264` now, so orphan-rule
  trait impls on it must move to `paleo`.
- Default presentation behavior changed: visible but unfocused windows are
  capped at 30 fps (override `WindowApplication::inactive_frame_interval` to
  opt out), hidden windows tick at the 100 ms background interval instead of
  presenting frames, and purely visual animation freezes while a widget is
  hidden, offscreen, or under a modal scrim. Media clocks and toast lifetimes
  keep running through `Widget::advances_while_hidden`.

## 0.2.0 - 2026-11-17

### GPU renderer

- Paint commands now execute in display-list order. Shapes, text, raster images,
  and external textures are recorded into one ordered operation stream, and the
  render pass switches pipeline and bindings in that order. Adjacent shapes with
  the same scissor still merge into one draw.
- Adjacent text commands with the same scissor merge into one draw within an
  uninterrupted text run. A shape, image, or external texture is an ordering
  barrier and starts a new run.
- Raster images no longer share the glyph atlas. Each image owns a
  linear-filtered `Rgba8Unorm` texture and is cached by its immutable
  `Arc<RasterImage>` pointer in a 64 MiB LRU. Images above the budget use a
  single retained oversized slot instead of being re-uploaded every frame.
- Raster images use a dedicated straight-alpha shader. Translucent images are no
  longer brightened by the premultiplied browser-surface shader.
- Images larger than `max_texture_dimension_2d` are skipped instead of tripping
  a wgpu validation error, so one oversized asset cannot fail the frame.
- The render pass caches the active pipeline, vertex buffer, bind group, and
  scissor, and skips redundant state changes.
- Overlapping glyph coverage in the CPU atlas composites with source-over alpha
  instead of `max(alpha)`.

### Software renderer

- The fill path uses scanline spans with analytic clip intervals and an
  opaque-destination integer blend, while keeping bit-identical float
  source-over for translucent destinations.
- Deterministic randomized differential tests compare the fast path against a
  per-pixel reference across 500 scenes; they caught a non-monotonic binary
  search that is now fixed.
- Fills now resolve the clip row interval before looking for the shape edges,
  and a row that the shape covers from clip edge to clip edge is filled without
  any search. A clipped row no longer runs the seed and both binary searches
  across the full shape bounds, so the search cost follows the visible span.
- Added `examples/fill_benchmark.rs` and `BASELINE.md` with the benchmark
  machine, method, median, and p99.

### Widgets

- `Styled<W>` now forwards every `Widget` hook, including `accessibility`,
  `accessibility_action`, `tab_index`, `advance_animation`, and `is_animating`.
  Wrapping a button or animated media widget no longer drops its semantics,
  assistive-technology actions, tab order, or animation scheduling.
- Added `styled_forwards_every_widget_hook` to prevent regressions in the
  wrapper's transparent forwarding.

### Tasks

- Added the `drawen-tasks` crate with the sanctioned boundary for off-thread
  work: a fixed-size `TaskPool`, cancellable `TaskHandle`s, `TaskContext`
  progress reporting and cooperative cancellation, and a `UiDispatcher` that
  moves owned results back to the UI thread and wakes the event loop.
- `drawen::tasks` re-exports the pool, handles, cancellation token, dispatcher,
  and error types, so applications do not depend on the crate directly.

### Documentation

- Added the onboarding path in `docs/AI_GUIDE.md`, `docs/TUTORIAL.md`,
  `docs/RECIPES.md`, and `docs/THREADING.md`, with canonical
  `minimal_window` and `stateful_app` examples.
- Expanded `README.md` with the crate map, application boundaries, and the
  threading rules.

### Packaging

- `drawen` now exposes `gpu`, `browser`, and `media` as separate features.
  `drawen-browser` and `drawen-wgpu` are optional, so
  `--no-default-features` produces a headless build without `wgpu`, DXGI/D3D12,
  Servo interop, or Paleo. The defaults keep `gpu`, `browser`, and `media`
  enabled; `audio` and `director` remain opt-in.
- `drawen-widgets` gates `Video`, `AnimatedImage`, `PaleoSession`, and the media
  contracts behind its own `media` feature instead of compiling Paleo and
  Symphonia unconditionally. The `audio` feature implies `media`.
- `drawen` re-exports its `wgpu` version as `drawen::gpu::wgpu` and
  `drawen::browser::wgpu` so applications can name device and texture types
  without a mismatched direct dependency.
- Continuous integration (`.github/workflows/ci.yml`) now builds every feature
  combination of the facade with `cargo hack --feature-powerset`, checks that
  the examples still compile without default features, and runs the test suite
  on Linux, Windows, and macOS.
- `crates/drawen/tests/feature_gates.rs` turns the packaging rules into tests:
  `--no-default-features` may not pull `wgpu`, Servo, Symphonia, Paleo, `image`,
  or `cpal`; the defaults must enable the renderers and media while leaving
  audio and the director opt-in; the GPU and media stacks stay independent; and
  the workspace must resolve a single `wgpu` version.

### Dependencies

- Updated `wgpu` from 29.0.4 to 30.0.2. All internal crates now use caret
  ranges instead of the exact `=29.0.4` pin, and the Servo interop crates pass
  the explicit initial texture state required by wgpu 30.

### Breaking changes

- `drawen_wgpu::GpuRenderer::render` now takes `&mut self`.
- `drawen_widgets::Image::new`, `Image::source`, and the animated-image accessors
  are no longer `const`; `AnimationFrame::image` returns an `Arc`-backed
  reference.
- Raster image payloads in display lists are shared as `Arc<RasterImage>`.
- `drawen-widgets` no longer enables media widgets by default. Direct users of
  `Video`, `AnimatedImage`, or `PaleoSession` must enable the `media` feature;
  the `drawen` facade enables it from its default feature set.
- Browser surfaces now require wgpu 30. The public signatures are unchanged,
  but applications with a direct `wgpu` dependency must use version 30.

## 0.1.0 - 2026-11-14

Initial published crate set: core geometry, render contracts, retained UI,
widgets, software and GPU renderers, task pool, platform abstraction, winit
adapter, docking workspace, media director, Servo browser integration, and the
Paleo media stack.
