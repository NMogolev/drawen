# Platform capabilities, input, drag-and-drop, vector drawing, and reactivity

This layer extends Drawen's core retained-mode runtime with OS-level
capabilities, richer input and drag-and-drop contracts, backend-neutral vector
drawing, and ergonomic reactivity helpers. Every public type is re-exported
through the `drawen` facade (`drawen::*`, `drawen::platform::*`,
`drawen::render::*`).

## 1. Platform capabilities

Platform adapters attach OS-backed capabilities to a `WindowApplication` once
before the first event. Applications keep the default no-op implementations in
headless tests and swap in real backends when running under
`drawen-platform-winit`.

| Capability | Trait / Handle | Headless / test impl | `WindowApplication` hook | Events back |
| --- | --- | --- | --- | --- |
| Clipboard | `Clipboard` | `MemoryClipboard`, `NoopClipboard` | `attach_clipboard` | — |
| Notifications | `Notifier` | `MemoryNotifier`, `NoopNotifier` | `attach_notifier` | `WindowEvent::Notification` |
| File dialogs | `FileDialog` | `MemoryFileDialog`, `NoopFileDialog` | `attach_file_dialog` | — (synchronous return) |
| System tray | `TrayIcon` | `MemoryTrayIcon`, `NoopTrayIcon` | `attach_tray_icon` | `WindowEvent::Tray` |
| Multi-window | `WindowManager` | `WindowManager::noop()` (no separate `Noop*` type) | `attach_window_id`, `attach_window_manager` | `WindowEvent::CloseRequested`, etc. |

### Native file dialogs (`FileDialog`)

`FileDialog` avoids calling `rfd` or OS dialog crates directly from application
code. Enable it in `drawen-platform-winit` with the default `file-dialog`
feature.

```rust
use drawen::{FileDialog, FileDialogOptions};

let options = FileDialogOptions::new()
    .with_title("Open image")
    // Extensions accept values with or without a leading dot; they are
    // normalized by stripping leading '.' and lowercasing.
    .with_filter("Images", [".png", "jpg"]);

if let Some(path) = self.file_dialog.pick_file(&options) {
    // handle selected path
}
```

Available methods: `pick_file`, `pick_files`, `pick_folder`, `save_file`.
In tests, queue deterministic responses with `MemoryFileDialog::push_pick_file`,
`push_pick_files`, `push_pick_folder`, `push_save_file` and inspect captured
options via `requests()`.

### Extended clipboard (`Clipboard`)

`Clipboard` supports more than plain text:

- `read_text` / `write_text`
- `read_image` / `write_image` with `ClipboardImage::from_rgba(rgba, width, height)`
- `read_files` / `write_files` (`&[PathBuf]`)
- `read_mime` / `write_mime` (`&str`, `&[u8]`)
- `available_formats() -> Vec<ClipboardFormat>` and `has_format(&ClipboardFormat)`

`ClipboardFormat` variants: `Text`, `Image`, `Files`, `Mime(String)`.

Backend support:

- `ArboardClipboard` (Linux/macOS/Windows) implements `read_text`/`write_text`
  and `read_image`/`write_image` natively. `read_files` and `write_files` use
  the trait defaults (`read_files` returns `None`, `write_files` is a no-op).
  `read_mime("text/plain")` and `write_mime("text/plain", bytes)` delegate to
  UTF-8 text; other MIME types return `None` / are ignored.
- `MemoryClipboard` implements every format in memory for headless tests.

### System tray and native menus (`TrayIcon`, `AppMenu`)

`TrayIconSpec` describes a tray icon declaratively (`with_title`,
`with_tooltip`, `with_icon`, `with_menu`, `with_visible`). `AppMenu` holds a
tree of `AppMenuItem` entries:

- `AppMenuItem::item(id, label)` with `with_enabled`, `with_checked`, `with_shortcut`
- `AppMenuItem::separator()`
- `AppMenuItem::submenu(label, items)`

Updates go through `TrayIcon::update`, `set_tooltip`, `set_menu`, and
`set_visible`. User interactions arrive as `WindowEvent::Tray(TrayEvent)`:
`Clicked`, `DoubleClicked`, or `MenuItemActivated { id }`.

## 2. Multi-window API and post-creation controls

`drawen-platform-winit` supports multiple windows in a single native event loop:

```rust
pub fn run_multi(applications: Vec<Box<dyn WindowApplication>>) -> Result<(), RunError>;
pub fn run_multi_with(
    applications: Vec<Box<dyn WindowApplication>>,
    backend: GpuBackend,
) -> Result<(), RunError>;
```

`run` and `run_with` delegate to `run_multi_with`. Each window receives:

- its assigned `WindowId` through `attach_window_id`,
- a cloneable `WindowManager` through `attach_window_manager`,
- its own `WindowWaker`, `Clipboard`, `FileDialog`, and `Notifier`.

Closing a window (`WindowAction::Exit`) removes only that window; the event
loop exits when the last window closes.

```rust
use drawen::platform::{UserAttentionLevel, WindowApplication, WindowIcon, WindowId, WindowManager};

fn open_inspector(
    manager: &WindowManager,
    parent: WindowId,
    inspector: impl WindowApplication + 'static,
    min_size: drawen::Size,
    icon_rgba: Vec<u8>,
) -> WindowId {
    let child_id = manager.open_child(parent, inspector);
    manager.set_title(child_id, "Inspector");
    manager.set_min_size(child_id, Some(min_size));
    manager.set_resizable(child_id, true);
    manager.set_icon(child_id, WindowIcon::from_rgba(icon_rgba, 32, 32));
    manager.request_user_attention(child_id, Some(UserAttentionLevel::Informational));
    manager.focus(child_id);
    child_id
}
```

Passing `None` to `request_user_attention(id, None)` (or
`WindowAction::RequestUserAttention(None)`) clears any active attention request
on that window.

### Additional window events and actions

- `WindowEvent::ScaleFactorChanged(f32)` — fired when moving between monitors
  with different DPI.
- `WindowEvent::Moved(Point)` — outer window position in logical desktop
  coordinates.
- `WindowAction::Focus` — restore and focus this window.
- `WindowAction::SetResizable(bool)` — toggle user resizing.
- `WindowAction::RequestUserAttention(Option<UserAttentionLevel>)` —
  `Critical`, `Informational`, or `None` to clear.

## 3. Input events, pointers, gestures, and shortcuts

### OS file drag-and-drop

- `WindowEvent::HoveredFile(PathBuf)` / `InputEvent::HoveredFile(PathBuf)`
- `WindowEvent::DroppedFile(PathBuf)` / `InputEvent::DroppedFile(PathBuf)`
- `WindowEvent::HoveredFileCancelled` / `InputEvent::HoveredFileCancelled`

`drawen-platform-winit` forwards native `winit` file drag events directly.
`DropZone` responds to them automatically by updating `dragging()` and calling
`drop_files`.

### Internal widget-to-widget drag-and-drop

`UiRuntime` manages internal drag sessions without a separate overlay tree:

- **Payload**: `DragPayload::new(kind, value)` stores data behind `Rc<dyn Any>`
  (zero-copy cloning). Drop targets match with `is_kind` and `downcast_ref`.
- **Preview**: `DragPreview::label("Card #42")` (theme-aware pill) or
  `DragPreview::custom(painter)` with `with_offset`. Painted above the tree,
  overlays, and focus ring.
- **Starting / cancelling**: from a source widget's `handle_event`, call
  `context.start_drag(pointer_id, payload)`,
  `context.start_drag_with_preview(pointer_id, payload, preview)`, or
  `context.cancel_drag()`.
- **Target hooks** on `Widget` (forwarded by `Box<W>` and `Styled<W>`):
  - `on_drag_over(&mut self, event: &DragEvent) -> DropEffect`
    (`None`, `Copy`, `Move`, `Link`)
  - `on_drag_leave(&mut self, payload: &DragPayload)`
  - `on_drop(&mut self, event: &DragEvent) -> bool` (returning `true`
    invalidates layout)
  - `on_drag_end(&mut self, result: DragEnd)` (called on the source)
- **`DropEffect` semantics**: `UiRuntime` does not move or copy data itself;
  the target and source own the actual operation. Any value other than
  `DropEffect::None` accepts the drop, highlights `DragPreview::label` with the
  theme accent color, and is forwarded back to the source in `DragEnd::effect`.
- **Cancellation**: `Escape`, `PointerCancel`, `WindowFocusChanged(false)`, or
  `runtime.cancel_drag()`. Inspect the active session via
  `runtime.active_drag() -> Option<DragSnapshot>`.

### Pointer metadata and touch

`PointerEvent` now implements `Default` and includes:

- `pointer_type: PointerType` (`Mouse`, `Touch`, `Stylus`)
- `pressure: f32` (normalized `0.0..=1.0`; `0.0` when unavailable)
- `click_count: u8` (`0` non-click, `1` single, `2` double, `3` triple)

`drawen-platform-winit` tracks multi-clicks with `ClickTracker` (500 ms window,
4 logical px tolerance; resets on button change, distance, timeout, or focus
loss) and forwards `winit` touch events with normalized force pressure.

### Gestures

- `GesturePhase`: `Started`, `Updated`, `Ended`, `Cancelled`
- `InputEvent::Pinch(PinchEvent { position, delta, phase, modifiers })`
- `InputEvent::Rotation(RotationEvent { position, delta, phase, modifiers })`

Both route through hit-testing (like `Wheel`) and translate `position` into
local widget coordinates:

```rust
fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
    match event {
        InputEvent::Pinch(pinch) => {
            if matches!(pinch.phase, GesturePhase::Started | GesturePhase::Updated) {
                self.zoom = (self.zoom * (1.0 + pinch.delta)).clamp(0.25, 8.0);
                context.request_redraw();
            }
            EventStatus::Handled
        }
        InputEvent::Rotation(rotation) => {
            self.angle += rotation.delta;
            context.request_redraw();
            EventStatus::Handled
        }
        _ => EventStatus::Ignored,
    }
}
```

### Keyboard, modifiers, and `KeyChord`

- `Modifiers` adds `is_empty()`, `BitAnd`, `BitAndAssign`, and `Not`
  (implemented for `Modifiers` by value, since it is `Copy`; `Not` masks to the
  four modifier bits `0b1111`).
- `InputEvent::ModifiersChanged(Modifiers)` is forwarded by
  `drawen-platform-winit`.
- `NamedKey` adds `Insert`, `CapsLock`, `NumLock`, `ScrollLock`, `ContextMenu`,
  `PrintScreen`, `Pause`, `F1..=F24`, `MediaPlayPause` (combined toggle key),
  `MediaPlay` / `MediaPause` (dedicated play and pause keys matching `winit`),
  `MediaStop`, `MediaTrackNext`, `MediaTrackPrevious`, `AudioVolumeUp`,
  `AudioVolumeDown`, and `AudioVolumeMute`.
- `KeyChord` supports case-insensitive parsing and canonical formatting using
  `+` as the separator (with literal `"+"` and `"Ctrl++"` supported):
  - `KeyChord::parse("shift+ctrl+k")` / `"Alt+F4".parse::<KeyChord>()`
  - `KeyChord::format()` / `Display` → `"Ctrl+Shift+K"`
  - `KeyChord::key()` and `KeyChord::modifiers()`
  - Recognizes `ctrl`/`control`, `alt`/`option`, `shift`,
    `meta`/`cmd`/`command`/`super`/`win`, all `NamedKey` variants, single
    characters, and literal `+`.

## 4. Vector drawing, clips, transforms, and image regions

`drawen::render` adds backend-neutral vector primitives so shapes, charts, and
clipped content can be drawn without allocating offscreen layers or
widget-owned rasters — keeping memory overhead low and working identically in
the headless software renderer.

- **Styles & enums**: `LineCap` (`Butt`, `Round`, `Square`), `LineJoin`
  (`Miter`, `Round`, `Bevel`), `FillRule` (`NonZero`, `EvenOdd`),
  `ImageFilter` (`Linear`, `Nearest`), and `StrokeStyle` (`width`, `cap`,
  `join`, `miter_limit`, `dash`, `dash_offset`):

  ```rust
  let stroke = StrokeStyle::new(2.0)
      .with_cap(LineCap::Round)
      .with_join(LineJoin::Round)
      .with_dash(vec![6.0, 3.0], 0.0);
  ```

- **Paths**: `Path` provides `move_to`, `line_to`, `quad_to`, `cubic_to`,
  `close`, `rect`, `rounded_rect`, `circle`, `ellipse`, `arc`, `commands`,
  `bounds() -> Option<Rect>` (`None` for an empty path), and
  `flatten(tolerance: f32) -> Vec<(Vec<Point>, bool)>` (where `tolerance` is in
  logical pixels and clamped to at least `0.1`).
- **`DisplayCommand` variants**: `DrawLine`, `FillPath`, `StrokePath`,
  `FillCircle`, `StrokeCircle`, `FillEllipse`, `StrokeEllipse`, `StrokeArc`,
  `DrawImageRegion` (`source: Option<Rect>` where `None` draws the whole image,
  `filter: ImageFilter`), `PushRoundedClip`, `PushPathClip`.
- **`PaintContext` helpers**:
  - Primitives: `draw_line`, `draw_line_styled`, `fill_path`,
    `fill_path_with_rule`, `stroke_path`, `fill_circle`, `stroke_circle`,
    `fill_ellipse`, `stroke_ellipse`, `stroke_arc`.
  - Images: `draw_image_region(image, source, destination, filter)`.
  - Clips: `clip_rounded_rect` / `with_rounded_clip`,
    `clip_path` / `with_path_clip`.
  - Transforms: `scale`, `rotate`, `with_translation`, `with_scale`,
    `with_rotation`.

```rust
use std::sync::Arc;
use drawen::render::{LineCap, Path, StrokeStyle};

let mut shape = Path::new();
shape.circle(Point::new(0.0, 0.0), 18.0);
let shape = Arc::new(shape);
let stroke = StrokeStyle::new(2.5).with_cap(LineCap::Round);

paint.with_rounded_clip(bounds, 12.0, |paint| {
    paint.with_translation(bounds.center(), |paint| {
        paint.with_rotation(angle, |paint| {
            paint.fill_path(Arc::clone(&shape), accent);
            paint.stroke_path(Arc::clone(&shape), stroke, border);
        });
    });
});
```

`drawen-software` rasterizes lines (with caps and dash patterns), scanline
filled paths (`NonZero`/`EvenOdd`), arcs, circles, ellipses, and
`DrawImageRegion` (crop + `Nearest`/`Linear` bilinear sampling).
`drawen-wgpu` and `drawen-vulkan` handle all variants through their SDF shape
and clip pipelines.

## 5. Reactivity and `UiRuntime` helpers

### Signals and properties (`drawen-signals`)

- `Signal::subscribe_once(listener)` fires at most once and auto-disconnects.
- `Signal::forward_to(&property)` and `Signal::forward_map(&property, |v| ...)`
  write emitted values directly into a `Property`.
- `Signal::map(|v| ...)` returns `(Signal<Derived>, Subscription)`.
- `Subscription::merge(other)` and `Binding::merge(other)` combine two handles
  into one (`From<Binding> for Subscription` also lets a `Binding` be stored
  anywhere a `Subscription` is accepted).
- `SubscriptionGroup` collects `Subscription`s and `Binding`s into one RAII
  handle (`push`, `clear`, `len`, `is_empty`, `Extend`, `FromIterator`).
- `Property::update(|v| ...)` mutates in place and notifies only when changed.
- `Property::map(|v| ...)` and `Property::combine(&other, |a, b| ...)` return
  `(Property<Derived>, Subscription)`.
- `Property::unwatch(&damage)` removes an installed damage watcher.
- `batch(|| { ... })` coalesces property notifications and watcher marks so
  each modified property notifies once with its final value when the outermost
  batch exits:

  ```rust
  use drawen::{Property, batch};

  let count = Property::new(0_i32);
  let enabled = Property::new(false);
  let (can_submit, _sub) = count.combine(&enabled, |n, on| *on && *n > 0);

  // Without batch: listeners see count=1, count=5, and enabled=true separately.
  // With batch: listeners and runtime watchers fire once after the closure exits.
  batch(|| {
      count.update(|n| *n += 1);
      count.update(|n| *n += 4);
      enabled.set(true);
  });
  assert!(can_submit.get());
  ```

### Commands, geometry, and scrolling (`drawen-ui`)

- `KeyboardCommand`: `with_enabled`, `is_enabled`, `set_enabled`,
  `with_scope(widget_id)`, `scope()`, `same_command(&other)`.
- `UiRuntime`:
  - `mount(parent, widget) -> Result<NodeScope<'_, W>, UiRuntimeError>` and
    `append_with(parent, widget, |node| ...)` mount and configure a widget
    inline (`widget()`, `widget_mut()`, `append`, `mount`, `append_with`,
    `bind`/`bind_layout`/`bind_two_way`/`bind_two_way_layout`,
    `bind_prop`/`bind_layout_prop`, `retain`/`retain_with`,
    `add_class`/`set_style_id`/`set_state`), tying every handle created through
    the scope to the node's lifetime.
  - `retain(handle)` keeps a `Subscription`, `Binding`, or `SubscriptionGroup`
    alive for the runtime's lifetime; `retain_for(node, handle)` ties it to
    `node` and disconnects it automatically on `remove_subtree` (surviving
    `move_child`).
  - `resize(size)` lays out under tight finite constraints (flooring non-finite
    extents to `0.0`), and `paint_display_list() -> DisplayList` records a fresh
    display list in one call.
  - `unregister_command(&command)` and `clear_commands()`.
  - `unwatch(&property)`.
  - `local_to_window(&self, node: WidgetId, point: Point) -> Option<Point>`.
  - `window_to_local(&self, node: WidgetId, point: Point) -> Option<Point>`.
  - `is_visible(&self, id: WidgetId) -> bool`.
  - `ensure_visible(&mut self, id: WidgetId) -> bool` walks ancestors bottom-up
    and calls `Widget::scroll_into_view(child_bounds, container_bounds)`
    (implemented by `ScrollView` for both vertical and horizontal axes).

### Facade ergonomics (`drawen`, `drawen-core`)

- `drawen::prelude::*` re-exports the common runtime, reactivity, geometry,
  container/control, render, and platform types without shadowing
  `std::boxed::Box` (use `Container` or import `drawen::Box as DrawenBox`).
- `drawen::platform::RuntimeApp` (also in `drawen::prelude`) is a default
  `WindowApplication` adapter over `UiRuntime` handling resize, input, window
  commands, clipboard, presentation, reduced-motion, IME cursor area, frame
  damage, redraw, background tick, and animation scheduling, with optional
  `with_system_theme(true)` and `with_event_handler(...)` hooks.
- `Size::new_clamped(w, h)` floors negative/`NaN` extents to `0.0`, and
  `Constraints::available_size()` returns the largest finite size permitted by
  the constraints.

## 6. Input & creator widgets

Recent additions to `drawen-widgets` (re-exported from `drawen`):

- `Knob` — rotary control with normalized `value()` property.
- `DropZone` (`FileDropArea`) — file drop area reacting to OS file drag
  events, with extension filtering via `with_accept`, `dragging()`,
  `browse_requested()`, and `files_dropped()`.
- `GradientEditor` — interactive multi-stop gradient stop editor.
- `PinInput` — segmented OTP/PIN entry control.
- `PasswordField` — masked text input with visibility toggle.
- `KeybindInput` — interactive shortcut recorder formatting all `NamedKey`
  variants.
