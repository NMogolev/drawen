# Platform capabilities, input, drag-and-drop, vector drawing, and reactivity

This page documents the platform, input, rendering, and reactivity APIs added
to Drawen on top of the core retained-mode runtime. Every public type is
re-exported through the `drawen` facade (`drawen::*`, `drawen::platform::*`,
`drawen::render::*`).

## 1. Platform capabilities

Platform adapters attach OS-backed capabilities to a `WindowApplication` once
before the first event. Applications keep the default no-op implementations in
headless tests and swap in real backends when running under
`drawen-platform-winit`.

| Capability | Trait | Headless / test impl | `WindowApplication` hook | Events back |
| --- | --- | --- | --- | --- |
| Clipboard | `Clipboard` | `MemoryClipboard`, `NoopClipboard` | `attach_clipboard` | — |
| Notifications | `Notifier` | `MemoryNotifier`, `NoopNotifier` | `attach_notifier` | `WindowEvent::Notification` |
| File dialogs | `FileDialog` | `MemoryFileDialog`, `NoopFileDialog` | `attach_file_dialog` | — (synchronous return) |
| System tray | `TrayIcon` | `MemoryTrayIcon`, `NoopTrayIcon` | `attach_tray_icon` | `WindowEvent::Tray` |
| Multi-window | `WindowManager` | `WindowManager::noop()` | `attach_window_id`, `attach_window_manager` | `WindowEvent::CloseRequested`, etc. |

### Native file dialogs (`FileDialog`)

`FileDialog` avoids calling `rfd` or OS dialog crates directly from application
code. Enable it in `drawen-platform-winit` with the default `file-dialog`
feature.

```rust
use drawen::{FileDialog, FileDialogOptions, NoopFileDialog};

let options = FileDialogOptions::new()
    .with_title("Open image")
    .with_filter("Images", [".png", "jpg"]); // leading dot stripped, lowercased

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
`ArboardClipboard` implements text and image reads/writes natively.
`MemoryClipboard` implements every format in memory for headless tests.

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

`drawen-platform-winit` supports multiple windows in a single native event loop
via `run_multi(applications)` and `run_multi_with(applications, backend)`.
`run` and `run_with` delegate to `run_multi_with`.

Each window receives:

- its assigned `WindowId` through `attach_window_id`,
- a cloneable `WindowManager` through `attach_window_manager`,
- its own `WindowWaker`, `Clipboard`, `FileDialog`, and `Notifier`.

Closing a window (`WindowAction::Exit`) removes only that window; the event
loop exits when the last window closes.

```rust
let child_id = manager.open_child(self.window_id, InspectorWindow::new());
manager.set_title(child_id, "Inspector");
manager.set_min_size(child_id, Some(min_size));
manager.set_resizable(child_id, true);
manager.set_icon(child_id, WindowIcon::from_rgba(rgba, 32, 32));
manager.request_user_attention(child_id, Some(UserAttentionLevel::Informational));
manager.focus(child_id);
manager.close(child_id);
```

### Additional window events and actions

- `WindowEvent::ScaleFactorChanged(f32)` — fired when moving between monitors
  with different DPI.
- `WindowEvent::Moved(Point)` — outer window position in logical desktop
  coordinates.
- `WindowAction::Focus` — restore and focus this window.
- `WindowAction::SetResizable(bool)` — toggle user resizing.
- `WindowAction::RequestUserAttention(Option<UserAttentionLevel>)` —
  `Critical` or `Informational`.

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
local widget coordinates.

### Keyboard, modifiers, and `KeyChord`

- `Modifiers` adds `is_empty()`, `BitAnd`, `BitAndAssign`, and `Not` (masked to
  the four modifier bits).
- `InputEvent::ModifiersChanged(Modifiers)` is forwarded by
  `drawen-platform-winit`.
- `NamedKey` adds `Insert`, `CapsLock`, `NumLock`, `ScrollLock`, `ContextMenu`,
  `PrintScreen`, `Pause`, `F1..=F24`, `MediaPlayPause`, `MediaPlay`,
  `MediaPause`, `MediaStop`, `MediaTrackNext`, `MediaTrackPrevious`,
  `AudioVolumeUp`, `AudioVolumeDown`, and `AudioVolumeMute`.
- `KeyChord` supports parsing and formatting:
  - `KeyChord::parse("shift+ctrl+k")` / `"Alt+F4".parse::<KeyChord>()`
  - `KeyChord::format()` / `Display` → `"Ctrl+Shift+K"`
  - `KeyChord::key()` and `KeyChord::modifiers()`
  - Recognizes `ctrl`/`control`, `alt`/`option`, `shift`,
    `meta`/`cmd`/`command`/`super`/`win`, all `NamedKey` variants, single
    characters, and literal `+` (`"+"`, `"Ctrl++"`).

## 4. Vector drawing, clips, transforms, and image regions

`drawen::render` adds backend-neutral vector primitives without requiring
offscreen layers or widget-owned rasters:

- **Styles & enums**: `LineCap` (`Butt`, `Round`, `Square`), `LineJoin`
  (`Miter`, `Round`, `Bevel`), `FillRule` (`NonZero`, `EvenOdd`),
  `ImageFilter` (`Linear`, `Nearest`), `StrokeStyle` (`width`, `cap`, `join`,
  `miter_limit`, `dash`, `dash_offset`).
- **Paths**: `Path` with `move_to`, `line_to`, `quad_to`, `cubic_to`, `close`,
  `rect`, `rounded_rect`, `circle`, `ellipse`, `arc`, `commands`, `bounds`, and
  `flatten(tolerance)`.
- **`DisplayCommand` variants**: `DrawLine`, `FillPath`, `StrokePath`,
  `FillCircle`, `StrokeCircle`, `FillEllipse`, `StrokeEllipse`, `StrokeArc`,
  `DrawImageRegion` (`source: Option<Rect>`, `filter: ImageFilter`),
  `PushRoundedClip`, `PushPathClip`.
- **`PaintContext` helpers**:
  - Primitives: `draw_line`, `draw_line_styled`, `fill_path`,
    `fill_path_with_rule`, `stroke_path`, `fill_circle`, `stroke_circle`,
    `fill_ellipse`, `stroke_ellipse`, `stroke_arc`.
  - Images: `draw_image_region(image, source, destination, filter)`.
  - Clips: `clip_rounded_rect` / `with_rounded_clip`,
    `clip_path` / `with_path_clip`.
  - Transforms: `scale`, `rotate`, `with_translation`, `with_scale`,
    `with_rotation`.

`drawen-software` rasterizes lines (with caps and dash patterns), scanline
filled paths (`NonZero`/`EvenOdd`), arcs, circles, ellipses, and
`DrawImageRegion` (crop + `Nearest`/`Linear` bilinear sampling).
`drawen-wgpu` and `drawen-vulkan` handle all variants through their SDF shape
and clip pipelines.

## 5. Reactivity and `UiRuntime` helpers

### Signals and properties (`drawen-signals`)

- `Signal::subscribe_once(listener)` fires at most once and auto-disconnects.
- `Subscription::merge(other)` combines two subscriptions into one handle.
- `Property::update(|v| ...)` mutates in place and notifies only when changed.
- `Property::map(|v| ...)` and `Property::combine(&other, |a, b| ...)` return
  `(Property<Derived>, Subscription)`.
- `Property::unwatch(&damage)` removes an installed damage watcher.
- `batch(|| { ... })` coalesces property notifications and watcher marks so
  each modified property notifies once with its final value when the outermost
  batch exits.

### Commands, geometry, and scrolling (`drawen-ui`)

- `KeyboardCommand`: `with_enabled`, `is_enabled`, `set_enabled`,
  `with_scope(widget_id)`, `scope()`, `same_command(&other)`.
- `UiRuntime`:
  - `unregister_command(&command)` and `clear_commands()`.
  - `unwatch(&property)`.
  - `local_to_window(node, point)` and `window_to_local(node, point)`.
  - `is_visible(id)`.
  - `ensure_visible(id)` walks ancestors bottom-up and calls
    `Widget::scroll_into_view(child_bounds, container_bounds)` (implemented by
    `ScrollView` for both vertical and horizontal axes).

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
