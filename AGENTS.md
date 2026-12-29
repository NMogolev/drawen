# Drawen agent notes

Before generating Drawen application code, read
[`docs/AI_GUIDE.md`](docs/AI_GUIDE.md) and copy one of the canonical examples.

Non-negotiables:

- Application code uses the `drawen` facade (`use drawen::prelude::*;` covers
  common types without shadowing `std::boxed::Box`); add `drawen-platform-winit`
  for a native window, and use `RuntimeApp` for standard `WindowApplication`
  lifecycle forwarding (`with_dispatcher` attaches `WindowWaker` and drains
  `UiDispatcher::unbound()` queues in `window_event`/`tick`; `with_*_handler`
  hooks and `AppHost` + `HostedApp` let custom app structs override just 1–2
  callbacks without rewriting `WindowApplication`). Build trees from the root
  with `UiRuntime::build` / `build_with_environment` / `root_scope` and
  infallible `NodeScope` helpers (`add`, `add_with`, `child`, `on`, `forward`,
  `sync`/`sync_prop` via `ValueControl<T>`, `map`/`combine`/`bind_mapped`,
  `place`, `sync_children`). Do not import `drawen-ui`, `drawen-widgets`,
  `drawen-core`, or `drawen-render` in ordinary app code.
- The widget tree, `Signal`, `Subscription`, and `UiRuntime` are UI-thread-only.
  Never move them to a worker thread.
- Widgets do not spawn threads or timers and do not call platform APIs. Use
  typed signals, `EventContext` redraw/layout requests,
  `Widget::advance_animation`, and `UiRuntime::next_frame_in`.
- `Button::labeled("Submit")` / `Button::new().with_label("Submit")` render a
  plain text label directly; use `Button::new()` with a child widget when you
  need rich or composed content (icon + text, custom `Text` role). For `Text`
  widgets, prefer semantic theme-aware constructors (`Text::body`,
  `Text::label`, `Text::heading`, `Text::caption`, `Text::muted`, or
  `Text::themed(text, TextRole::…)`) so text resolves color, size, and weight
  from the active `Theme` and follows live light/dark/`SystemTheme` switches
  without DSS overrides; use `with_theme_color`/`with_color`/`with_font_size`/
  `with_weight`/`with_align`/`with_overflow`/`with_max_lines` for targeted
  tweaks and `Text::styled` for full manual `TextStyle` control.
- Conditional visibility and keyed dynamic lists without a VDOM: wrap a
  conditional child in `Visibility` driven by `Property<bool>`,
  or switch between N mounted children with `Switcher` (`Property<usize>`) —
  hidden children collapse to `Size::ZERO` and are skipped by paint, hit-test,
  and focus without recreating widgets. Reconcile small dynamic lists (5–30
  cards/tags/tabs) with `UiRuntime::sync_children` / `NodeScope::sync_children`
  by stable key (removes vanished subtrees via `remove_subtree`, reuses and
  reorders existing nodes in place, mounts new keys via `ChildBuilder`).
- `Text::styled`/`Text::wrapping` expose a bindable `text()` property — bind it
  with `bind_layout` (text changes the label's size); `set_text` writes the
  same property. Pre-shaped `Text::new(layout)` is fixed and has no property.
  Typography lives on `TextStyle` (`with_align`, `with_line_height[_factor]`,
  `with_letter_spacing`, `with_overflow`, `with_max_lines`): defaults measure
  byte-for-byte as before; with a wrap width, non-left alignment or
  clip/ellipsis makes `TextLayout::size().width()` the wrap width. Typography
  is baked into glyph positions — no per-glyph storage — and joins the layout
  cache key. Rich text: `with_spans`/`set_spans` apply `TextSpan` font/color
  overrides on reshape (plain stays byte-identical, `run_colors` is `None`), and
  `with_link`/`set_links` underline a range and emit user-only `link_activated`
  on click (the application navigates). `with_icons`/`set_icons` fill U+FFFC
  placeholders with `TextIcon` images (shaping reserves the advance, the label
  blits the image). Selection is drivable programmatically
  via `select`/`clear_selection`/`selected_text`. See `docs/FONTS.md`.
- Custom widgets and typed stratagem components live in `drawen-custom-widget`
  (re-exported as `drawen::custom_widget`). Implement `CustomWidget` and mount
  with `into_widget()` (`CustomWidgetHost<W>`) to enforce safe layout sizing,
  property registration, balanced `PointerUp`/`PointerCancel` capture cleanup,
  `AnimationCtx::defer` -> `deliver_deferred` signal flushing, complete hook
  forwarding (`paint_floating`, `paints_floating`, `hit_test_floating`,
  `ime_cursor_area`, `accessibility_children`, `accessibility_child_action`),
  and resolved DSS style in `paint_above` (`paint_above_children_styled`).
  `PressTracker` keeps focus opt-in (`with_focusable(true)` only when
  `accepts_focus()` is true), guards multitouch captures, tracks `PointerMove`
  while captured, and releases capture in `reset_with(ctx)`. Use
  `ComponentBuilder`/`Component`/`PlacedComponent`/`BindingBag` over `Stratagem`
  so bindings stay alive with each placed instance. See `docs/CUSTOM_WIDGET.md`.
- Repeated compositions are `Stratagem` recipes over `Slots`: `Slots::add`
  returns a typed `SlotKey<T>`, so recipe reads and `gem.fork(&key, value)`
  are compile-time checked (string names stay a dynamic escape hatch
  validated at placement). A `Gem` is a cheap placeable value;
  `UiRuntime::place(parent, gem)` expands the recipe once into ordinary
  widgets. Read heavy slot data with `context.slot_rc` (shared, no clone); a
  `Property` slot is read at expansion and is reactive only if the recipe
  binds it and keeps the `Binding` alive. Recipes expose per-instance signals
  via `context.set_output` / `placed.output::<T>()`; `stratagem.slots()`
  introspects names and types. No live re-templating, no second widget tree.
  See `docs/STRATAGEM.md`.
- State is plain Rust. On a state change, invalidate paint and return
  `WindowAction::RequestRedraw`; invalidate layout only when geometry changes.
  Prefer `invalidate_paint_for(id)` / `invalidate_rect(rect)` for local changes
  and forward `UiRuntime::frame_damage` from `WindowApplication::frame_damage`
  so backends repaint only the damaged region.
- State is a `Property<T>`, user intent is a user-only `Signal<T>`, builders
  are `with_*`, and `&mut` setters write the same property (normalized like a
  binding copy, never the user-only signal). `UiRuntime::bind(&target,
  &source)` is a thin one-way copy that wakes redraws; keep the `Binding`
  alive (or store it in a `SubscriptionGroup`, `UiRuntime::retain`, or
  `UiRuntime::retain_for(node, ...)` to tie it to `remove_subtree`). Mounted
  widget properties watch themselves: declare every public property in
  `Widget::register_properties` (`paint` vs `layout`), so a direct `set` on a
  mounted widget's property invalidates. Application state nobody watches or
  binds is silent — watch, bind, or invalidate explicitly. For setters after
  mounting use `UiRuntime::widget_mut_as::<T>(id)` (typed, invalidates layout;
  widgets implement `as_any`/`as_any_mut` returning `self`).
  `bind_two_way`/`bind_two_way_layout` return a single merged `Binding` for two
  opposite one-way binds (cycles converge via equal-write dedup). No dependency
  graph, no two-way magic. See the AI guide's "State, intent, and builders"
  section.
- DSS is a typed subset: type/id/class/state selectors, descendant and child
  combinators, structural pseudo-classes, custom application states
  (`PseudoClass::custom`, any unrecognized `:name`), scoped & inheritable `--*`
  custom properties with `var()`/`calc()`, `@media` (`prefers-color-scheme`,
  `prefers-reduced-motion`, `min-width`, `max-width`), `!important`,
  `linear-gradient(...)`/`radial-gradient(...)` (with `in srgb` / `in oklab`)
  in `background`/`background-image`, per-corner `border-radius` and
  `border-squircle` (`2.0..=8.0`), per-side borders
  (`border-top/right/bottom/left`), `margin`/`margin-top|right|bottom|left`,
  extended typography (`line-height`, `letter-spacing`, `tracking`,
  `cap-height-centering`, `grid-snap`), multi-layer and `inset` `box-shadow`,
  chained `backdrop-filter` (`blur()`, `saturate()`, `brightness()`), liquid
  glass `backdrop-refraction`/`backdrop-chromatic`, `transform`/`transform-origin`,
  `@keyframes`/`animation`, and the node properties `transition` (animating
  `:hover`/`:pressed`/`:focus` plus `opacity`, `elevation`, `backdrop-blur`,
  and `transform` across any state/class change), `elevation`, and `opacity`.
  No sibling combinators or full browser CSS. State-driven styling uses runtime setters
  (`add_class`/`remove_class`/`set_classes`, `set_style_id`, `set_state`,
  `set_style_target`) — additive over `Styled`, silent on equal writes, never
  node recreation.
- Visual defaults are theme tokens, not literals. One base value per family
  derives the rest (`spacing_xs..xl`, `font_size_sm..xxl`,
  `corner_radius_sm..xl`/`pill`, `letter_spacing_tight..wide`,
  `motion_fast..slow`, `shadow_subtle`/`shadow_strong`), and
  `overlay(alpha)`/`elevation_tint(elevation)`/`selection()` cover interaction
  and depth tints. A widget that needs a new number adds a token step, not a
  constant. See `docs/VISUAL_SYSTEM.md`.
- Depth is three analytic shadow layers: `draw_elevation` (DSS `elevation`)
  paints ambient, penumbra, and umbra from `elevation_layers`, tinted by
  `shadow_color()`, and a raised surface adds `elevation_tint` through
  `tint_surface`. Never fake depth with an offset rectangle. `ShapeCorners`
  carries per-corner `CornerRadii` plus a squircle exponent (`with_squircle`,
  clamped to `2.0..=8.0`); shadows and focus rings follow the same corners.
- Group opacity and rounded clips composite through offscreen layers from a
  byte-budgeted, LRU-evicted pool (the software renderer reports
  `layer_cache_stats()`, the GPU renderers report layer byte counters); a node
  at opacity 1, or a clip without a declared radius, records no layer. Modal
  frosting is opt-in: `Theme::backdrop_blur()` (default `0.0`) runs a Kawase
  blur through the same pool before the `scrim()` tint. See
  `docs/PERFORMANCE.md`.
- Color compositing is linear light in every backend. `Color::mix` stays sRGB
  (the historical default); `mix_linear`/`mix_oklab` interpolate in linear
  light and OKLab, and `Gradient::with_space(GradientSpace::Oklab)` applies
  OKLab to gradient stops. `relative_luminance`/`contrast_ratio` answer WCAG
  contrast. Do not hand-roll gamma math or interpolate gradients per pixel.
- Typography ships the Ubuntu family: Regular (the default), Medium, Bold, and
  the legacy Light face — no synthetic bold or oblique.
  `TextStyle::with_tracking(Tracking::…)` is the size-relative tracking scale,
  `with_cap_height_centering(true)` centers uppercase ink in a fixed line box,
  and `with_grid_snap(true)` rounds line boxes to the 4-point grid. All three
  are opt-in and keep the default measurement byte-identical. See
  `docs/FONTS.md`.
- Motion is plain data plus one contract: `Easing` (`SMOOTH`/`MICRO` default,
  the CSS presets, `cubic_bezier`), `Spring`/`SpringMotion` (`SOFT`,
  `STANDARD`, `BOUNCY`), `Progress`, and `PaintTransition::with_curve` for
  hover/press/focus colors. `Theme::motion_curve()` and `motion_fast..slow`
  come from the theme; a node may override them with DSS `transition`.
  Geometry only the widget can drive advances in `advance_animation(delta,
  settle)`, never in `paint`, and `is_animating()` reports it only while it
  moves, so a settled widget schedules no frames. A widget that changes only at
  discrete moments (a blinking caret, a pending debounce) reports the wait until
  its next change through `next_animation_change_in()`, so `next_frame_in()`
  sleeps until then instead of running a full frame loop. Turning animations off
  through `set_animations_enabled(false)` and settling with
  `settle_animations()` — fed by `motion_preference_changed` — snaps
  transitions and stops decorative loops, so respect the OS preference.
- Icons are procedural: `Icon::new(IconName::…)` paints a named glyph from
  capsules, rings, and dots with no font, raster, or cache; color cascades from
  `with_color`, DSS `color`, then the theme foreground. Do not ship an icon
  font for UI glyphs or draw one as a filled rectangle; a glyph inline in a
  sentence is a `TextIcon` at a U+FFFC placeholder. See `docs/RECIPES.md`
  recipe 43.
- Media backends are explicit: `Video::open_paleo` (pure Rust: H.264, HEVC,
  VP9, AV1; no audio), `Video::open_paleo_audio` (feature `audio`),
  `Video::open` (external FFmpeg, no audio). `Video::open_paleo_hardware` /
  `open_paleo_audio_hardware` (feature `hardware`) request the platform decoder
  with software fallback. Background playback after the last window closes
  requires `MediaDirector::with_background_playback(true)`.
- 3D content goes through `drawen::cubex`: build a `Scene` from indexed meshes
  and a `Camera`, then present it with `CubeXView`. By default the view caches a
  `RasterImage`; `.with_gpu(true)` records a backend-neutral `DrawScene` instead,
  which the wgpu backend rasterizes and software still renders on the CPU. The
  scene model, signals, and widget stay on the UI thread. Do not add a game loop
  or a second scene model inside a widget.
- Forward `WindowPresentation` to `UiRuntime::set_presented` from
  `presentation_changed` and implement `tick` with `UiRuntime::tick`, so a
  hidden window advances media clocks without painting. Purely visual
  animation freezes while hidden or offscreen; do not force frames for it.
- Floating surfaces (`Tooltip`, `Popover`, `Menu`, `Modal`, `ToastHost`,
  `ContextMenu`, `Drawer`, `BottomSheet`) use the runtime's overlay layer. Do
  not expand them inside their parent or paint them by hand above siblings.
- OS-level notifications are a capability, not a widget: store the `Notifier`
  from `WindowApplication::attach_notifier`, show `SystemNotification` values
  from the UI thread, and route clicks from `WindowEvent::Notification`.
  `ToastHost` stays the in-window channel.
- The desktop color scheme is a capability too: with the winit adapter's
  opt-in `system-scheme` feature, `WindowApplication::color_scheme_changed`
  delivers a `SystemColorScheme` (light/dark preference, optional accent, and
  a full `SystemPalette` when the desktop ships one) once before the first
  layout and on every desktop change, re-read on focus regain, never polled.
  Sources: the XDG Settings portal watched on one thread plus Omarchy
  `colors.toml`, Qt color schemes (qtengine, qt6ct/qt5ct), and KDE `kdeglobals`
  on Linux; appearance, accent, and system colors on macOS; the registry
  preference and DWM accent on Windows. Install
  `SystemTheme::from_scheme(&scheme)` through `environment_mut().set_theme`;
  the tree restyles without rebuilding, palette roles override the built-in
  palettes, and the accent re-derives selection, focus, and highlight tokens.
  `NoPreference` keeps the default dark appearance; without the feature
  nothing is read.
- Analytics widgets (`Plot`, `Sparkline`, `BarChart`, `Histogram`) own plain
  data updated through cloneable UI-thread handles (`PlotHandle::set_series`,
  then `runtime.invalidate_layout()`). Bind `Plot::view()` with `bind_layout`
  because tick labels are shaped in layout, and present crosshair values from
  `cursor_moved()` in application text, not inside the plot. `PlotSeries` also
  paints `scatter`, `area`/`area_function`, and `bubble` kinds; scatter and
  bubble keep every point, so keep them modest.
- Chart companions (`PieChart`, `Legend`, `Gauge`, `RadialProgress`, `Heatmap`,
  `CalendarHeatmap`) normalize value properties on every write including bind
  copies. Pie slices and gauge/ring arcs render into budgeted procedural
  rasters with `cache_stats()`; heatmap cells are native rects and not
  virtualized. Center labels and readouts are shaped in layout — bind them
  with `bind_layout`. `RadialProgress::new()` is indeterminate and animates
  only while visible; the calendar never reads the platform clock.
- Layout primitives (`Grid`, `Wrap`, `Center`, `AspectRatio`, `Spacer`) are
  plain containers, not virtualized. `Row`/`Column` measure children naturally
  (unbounded main axis) by default; flex is opt-in through `Widget::flex_params`
  — the `Flexible` wrapper (`grow`/`shrink`/`basis`, `Flexible::expanded()`) or
  `Spacer::expanded()` — plus `with_justify`/`with_align`/`with_gap`. One shared
  contract distributes free space: grow shares the remainder proportionally,
  shrink (default 0, opt-in) absorbs overflow weighted by basis, justify places
  what no grow consumed; without opt-in the layout is byte-identical. Use
  `Spacer::horizontal` / `Spacer::vertical` for fixed gaps. `Canvas` runs a
  painter closure behind an optional child and stays
  hit-test transparent.
- `Form`/`FormField` keep validation in application state: bind
  `FormField::error()` with `bind_layout`. `EmptyState`/`ErrorState` are
  decorative surfaces with one optional action child. `VirtualTable` reports
  sort, resize, edit, and row-action intent through signals — the application
  owns row order and writes committed edits back into its source.
- Tooling surfaces (`TreeTable`, `PropertyGrid`,
  `LogView`, `DiffView`, `MarkdownView`, `CodeView`) are retained
  widgets over plain data with cloneable handles and bounded caches.
  `TreeTable` rows are flat values with stable ids and `with_parent`;
  `PropertyGrid` edits typed `PropertyValue`s and `changed()` fires on user
  edits only — the application owns the model. `LogView` filters through
  bindable `min_level()`/`query()` and never reads the platform clock;
  timestamps are application-formatted strings. `DiffView` runs a bounded
  Myers line diff with a replace-block fallback; `MarkdownView` links emit
  user-only `link_activated(url)` — the application navigates; `CodeView`
  highlights per bindable `CodeLanguage` with a line-number gutter. Their
  scrollable bodies expose a bindable `offset()` — bind it with `bind_layout`.
- Navigation surfaces (`Sidebar`, `NavigationRail`, `NavigationSplitView`) are
  data-driven by stable ids: `selected()` is `Property<Option<String>>`,
  `changed()` fires on user picks only, and every write path — `set_items`,
  `set_selected`, or a `bind_layout` copy — prunes a vanished id and follows
  the selection with the keyboard cursor. Bind the split view's
  `sidebar_width()` with `bind_layout`;
  `resized()` fires only on user resizes (pointer drag, keyboard, or
  accessibility). `Breadcrumbs` treats the last item as
  the current page (never clickable) and reports `navigated(id)`/`overflow()`
  intent — the application owns the trail and the overflow menu.
- `Stepper::step_clicked()` is intent only: bind `current()` and validate in
  application state. `Wizard` lays out one page child at a time; drive it with
  a cloneable `WizardHandle` (`next`/`back`, then `invalidate_layout`) and bind
  `current()` with `bind_layout`. `Pagination` moves `current` itself on user
  navigation and emits user-only `page_changed()`; bind it with `bind_layout`
  because out-of-range values clamp on layout.
- `StatusBar`: the first child is the left group, the second the right group,
  further children are hidden; it fills the width and stays hit-test
  transparent. `Drawer`/`BottomSheet` are edge-anchored modal overlays driven
  by a cloneable `DrawerHandle` (open/close, then `invalidate_layout`); the
  child owns its surface, and light dismissal closes on scrim click, Escape,
  or window focus loss.
- `MultiSelect` expands its checkbox list inline like `Dropdown`, not as an
  overlay. `Chip`/`TagInput`, `TimePicker`, and `DateRangePicker` normalize
  their properties on every write including bind copies (indices sorted and
  deduplicated, tags trimmed, ranges ordered); `changed()` fires on user
  interaction only. Time and date widgets never read the platform clock. Bind
  `TagInput::tags()` with `bind_layout` because tags change the size.
- `ColorPicker`/`ColorSwatch`/`Rating` clamp and quantize on every write.
  Their procedural raster caches (the SV square keyed by hue, star sprites —
  the embedded font has no star glyphs) have byte budgets, replacement
  eviction, and `cache_stats()`.
- `SearchField` is a dedicated widget, not a `TextField` variant: `debounced()`
  fires after the query stays quiet, `submitted()` on Enter, `cleared()` on ×
  or Escape. `advance_animation` must not emit application signals — queue the
  delivery and flush it from `Widget::deliver_deferred` at a frame boundary;
  the debounce keeps elapsing while hidden and schedules no frames when idle.
- `Background` paints gradients (`GradientStop` lists; linear angle, radial
  center/radius) and patterns (`PatternKind`: dots, stripes, checkerboard,
  grid) behind one child with `CustomPaint` sizing. It is hit-test transparent.
  Gradients are native `FillGradient` paint shaded at full resolution by every
  backend (no widget raster, corner radius honored); patterns render into a
  single budgeted cached raster; solid colors paint directly.
- Off-thread work goes through `drawen::tasks` (`TaskPool` + `UiDispatcher`).
  Workers own plain data and never capture widgets, signals, or subscriptions;
  the UI thread drains delivered values in `window_event`.
- Local IPC goes through `drawen-ipc` (opt-in facade feature `ipc` /
  `ipc-json`, module `drawen::ipc`): `IpcEndpoint` (Unix domain sockets /
  Windows named pipes / `InMemoryBus` for headless tests), bounded
  length-prefixed `framing` (`max_frame_bytes` checked before allocation),
  `IpcServer`/`IpcClient`, `RpcClient`/`RpcRouter`, bounded `PubSubBroker`,
  `SingleInstance` handoff, and `IpcBridge` over `UiDispatcher` (no async
  runtime). See `docs/IPC.md`.
- Desktop OS services outside the window loop go through `drawen-os` (opt-in
  facade feature `os` + per-service flags `os-open`, `os-watch`, `os-trash`,
  `os-secrets`, `os-autostart`, `os-power`, `os-system-info`, `os-all`, module
  `drawen::os`): base layer (`AppPaths`, streaming `ProcessRunner`, `SystemEnv`)
  has zero heavy deps; every contract ships a `Memory*` test double, and
  blocking work / `FsWatcher` / child processes run off-thread and deliver
  plain data via `UiDispatcher`. See `docs/OS.md`.
- SQL access goes through `drawen-sql` plus a driver crate. `drawen-sql-gluesql`
  is the bundled pure-Rust backend and is in-memory only (`:memory:`); do not
  assume file storage, transactions, named placeholders, or generated row ids.
  Connections and statements block and are `Send` but not `Sync`: keep one on a
  worker, deliver `QueryModel` snapshots to the UI thread, and never query from
  `paint`.
- Mechanisms are frugal by default: allocate lazily and size to demand, give
  every cache a byte budget, eviction, and a stats accessor, share heavy
  immutable data behind `Arc`, keep GPU buffers persistent or recycled, and
  schedule no frames while idle. Defaults must work untuned — frugality never
  costs API convenience. See `docs/PERFORMANCE.md` ("Frugal by default").
- Native capabilities follow the `attach_*` contract (`attach_clipboard` with
  text/image/files/MIME queries, `attach_notifier`, `attach_file_dialog`,
  `attach_tray_icon`, `attach_window_id`/`attach_window_manager`). Do not call
  `rfd` directly from app code. Multi-window loops use
  `drawen_platform_winit::run_multi`/`run_multi_with`.
- Input & drag-and-drop: OS file drops arrive as `WindowEvent`/`InputEvent`
  `HoveredFile`/`DroppedFile`/`HoveredFileCancelled` (`DropZone` consumes them).
  Internal widget drag-and-drop uses `DragPayload`, `DragPreview`,
  `EventContext::start_drag[_with_preview]`, and `Widget::on_drag_over`/
  `on_drag_leave`/`on_drop`/`on_drag_end`. `PointerEvent` carries `pointer_type`,
  `pressure`, and `click_count`; gestures arrive as `Pinch`/`Rotation`;
  `KeyChord::parse`/`format` handle shortcuts.
- Vector primitives (`Path`, `StrokeStyle`, `FillRule`, `ImageFilter`,
  `DisplayCommand::{DrawLine, FillPath, StrokePath, FillCircle, StrokeCircle,
  FillEllipse, StrokeEllipse, StrokeArc, DrawImageRegion, PushRoundedClip,
  PushPathClip}`) and reactivity helpers (`batch`, `Signal::subscribe_once`,
  `Property::{update, map, combine, unwatch}`, `KeyboardCommand` enable/scope,
  `UiRuntime::{unregister_command, clear_commands, unwatch, local_to_window,
  window_to_local, is_visible, ensure_visible}`) are documented in
  `docs/PLATFORM_AND_INPUT.md`.

Canonical files:

- `crates/drawen/examples/minimal_window.rs`
- `crates/drawen/examples/stateful_app.rs`
- `crates/drawen/examples/bound_app.rs`
- `crates/drawen/examples/stratagem_app.rs`
- `crates/drawen/examples/analytics.rs`
- `crates/drawen/examples/cubex_showcase.rs`
- `crates/drawen/examples/system_scheme.rs`
- `docs/RECIPES.md`
- `docs/VISUAL_SYSTEM.md`
- `docs/STRATAGEM.md`
- `docs/CUSTOM_WIDGET.md`
- `docs/MEDIA.md`
- `docs/CUBEX.md`
- `docs/SQL.md`
- `docs/IPC.md`
- `docs/OS.md`
- `docs/THREADING.md`
- `docs/PERFORMANCE.md`
- `docs/PLATFORM_AND_INPUT.md`
