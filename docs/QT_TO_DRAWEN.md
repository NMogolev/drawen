# From Qt thinking to Drawen thinking

This is not a Qt-to-Rust API translation and not a performance comparison. It is
about the mental model: which Qt habits stop working when you move to Drawen,
which questions to ask before writing code, and where to look in the repository.

It is written for developers who are fluent in Qt Widgets (or QML) and want to
start thinking in Drawen terms quickly instead of looking for the Drawen
"equivalent of `QPushButton`".

## 1. The core inversion: who owns what

In Qt, a widget is an object that is at once:

- a node in the ownership tree (`QObject` with a parent),
- the owner of behavior (virtual handlers, slots),
- the owner of state (class fields),
- the unit of styling (`QStyle`, `QSS`, `QPalette`),
- and the thing that paints itself in `paintEvent(QPainter&)`.

In Drawen those roles are split apart:

```text
Qt:
  QApplication + event loop
    └─ QObject ownership tree
         └─ QWidget = object + state + behavior + painting
              ├─ QLayout (layout objects)
              ├─ QSS / QPalette / QStyle
              └─ paintEvent(QPainter&) ── imperative painter state

Drawen:
  window host adapter (winit or another)
    └─ WindowApplication — your event loop
         ├─ UiRuntime — owns the retained widget tree (WidgetId)
         │    ├─ layout(constraints) ──▶ LayoutResult
         │    ├─ dispatch_event(event) ──▶ EventContext requests
         │    └─ paint(...) ──▶ DisplayList ──▶ backend
         │         (software / wgpu / Vulkan / ...)
         └─ application state
              Property<T>  ◀── intent Signal<T>
              Binding / Subscription
```

The order of one Drawen frame is explicit:

```text
application state -> widget properties -> layout -> input -> paint -> DisplayList -> renderer
```

Qt hides most of that loop inside `QApplication`. Drawen shows all of it in
`WindowApplication`: `Resized -> layout`, `Input -> dispatch_event`, a widget
request -> `RequestRedraw`, `redraw -> paint`, `CloseRequested -> Exit`. The
canonical skeleton is
[`minimal_window.rs`](../crates/drawen/examples/minimal_window.rs).

Hence the main idea: **the application owns state and connections, the runtime
owns the tree, and a widget is a value in that tree that knows how to lay
itself out, handle input, and record paint commands.**

## 2. Who is who

| Qt role | In Drawen | Notes |
| --- | --- | --- |
| `QApplication` / `QGuiApplication` | `WindowApplication` + platform adapter (`drawen-platform-winit`) | No global singleton; the loop calls your code. |
| `QWidget` | `Widget` trait + a value appended to `UiRuntime` | The runtime owns the widget; the widget has no parent field. |
| `QObject` ownership tree | `UiRuntime` tree + `WidgetId` | Parent-child links are runtime metadata. |
| `QLayout` / `QSizePolicy` | `Widget::layout(constraints) -> LayoutResult` + containers | Each widget positions its direct children. |
| `QObject` signals/slots | `Signal<T>`, `Property<T>`, `Subscription`, `Binding` | State is separate from user intent. |
| `QPainter` / `paintEvent` | `Widget::paint(&self, &mut PaintContext, ...)` | Records commands into a `DisplayList`; the backend rasterizes it. |
| `QSS` / `QPalette` / `QStyle` | DSS (`DssStyle`, `StyleTarget`) + `Theme` tokens | Typed subset, resolved per node by the runtime. |
| `QDialog` / `QMenu` / `QToolTip` as windows | The runtime overlay layer (`Modal`, `Popover`, `Menu`, ...) | Same window, LIFO, focus trap, no nested event loop. |
| `QAbstractItemModel` / delegate / proxy | Source traits (`VirtualDataSource`, `VirtualTableSource`) + signals | The application owns data, order, and filtering. |
| `QThread` / `QThreadPool` / `QtConcurrent` | `drawen::tasks` (`TaskPool`, `UiDispatcher`) | UI types are not `Send`; only owned data crosses the boundary. |
| `QTimer` / `QPropertyAnimation` | `advance_animation` / `tick` / `next_frame_in` + `Easing`, `Spring`, `Progress` | Widgets own no timers. |
| `QShortcut` / `QAction` | `KeyboardCommand` / `KeyChord`, `MenuEntry`, `MenuBar` | Commands are registered on the runtime. |
| `QAccessible` | `Widget::accessibility` + `accessibility_action` | The runtime builds the accesskit tree. |
| `QFont` / `QFontMetrics` / `QFontDatabase` | `Font`, `FontSize`, `TextStyle`, `FontdueTextShaper`, `TextLayout` | The font model intentionally resembles Qt: request -> face. |

## 3. Twelve mental shifts

### 3.1. A widget is a value in the tree, not a controller object

**Qt instinct:** `new QPushButton("Save", parent)`, keep the pointer, call
`findChild<QPushButton*>("save")`, `setParent`, `deleteLater`.

**In Drawen:** `runtime.append_child(parent, Button::new())?` takes the widget
by value and returns a `WidgetId`. The runtime owns the node and stores
parent-child links. You do not keep a `&mut QWidget` for the life of the window:
after `append_child` you hold an identifier, not an object.

```rust
let button = Button::new();
let activated = button.activated(); // take the Signal before mounting
let button = runtime.append_child(runtime.root(), button)?; // now a WidgetId
runtime.append_child(button, Text::styled("Save", style))?;
```

What matters:

- `WidgetId` stays stable across `insert_child` and `move_child` (moving a
  subtree preserves identifiers, focus, and bindings). `remove_subtree`
  invalidates the handles; stale handles are rejected safely
  (`InvalidWidgetId` / `None`) instead of causing use-after-free.
- After mounting, typed access is available through
  `runtime.widget_as::<T>(id)` (read-only) and
  `runtime.widget_mut_as::<T>(id)` (invalidates layout). `Styled<W>` and
  `Box<W>` forward the downcast to the inner widget.
- `objectName` in Qt is both identity and styling. In Drawen they are separate:
  identity is a `WidgetId`, and a style id is part of `StyleTarget`
  (`Styled::with_id`).
- When you need the same composite several times, put it in a `Stratagem`
  (see 3.2) instead of carrying live widget values around.

**Pitfall:** trying to keep a widget as a field and mutate it later; looking it
up "by name"; deleting a child by hand. Removal is `remove_subtree` only;
reordering is `insert_child` / `move_child`.

### 3.2. Compose widgets; containers replace layouts

**Qt instinct:** `QPushButton("Save")` knows about its text; a custom control is
a `QWidget` subclass with `paintEvent`; repeated compositions are copied around.

**In Drawen:** standard controls are containers with one or more children.
`Button::new()` takes no caption; the caption is a child:

```rust
let button = Button::new();
let button = runtime.append_child(parent, button)?;
runtime.append_child(button, Text::styled("Save", TextStyle::new(14.0, Color::BLACK)))?;
```

`Button` can wrap a `Row` with an icon and a label, a spinner, or anything else.
`Checkbox`, `Switch`, `Chip`, `Expander`, `Card`, and `Popover` follow the same
shape: content is children; the surface and behavior live on the wrapper.

When something is missing:

- You only need nonstandard drawing — `Canvas` / `CustomPaint` (behind an
  optional child). It does not create a new container type.
- You need a gradient or pattern background — `Background`.
- You need a vector glyph — `Icon::new(IconName::…)` or a `TextIcon` inline in
  text; icon fonts are not used for UI glyphs.
- You need custom behavior or a custom layout protocol — implement `Widget`.
  Containers and most elements are then assembled from children.

For repeated compositions there is `Stratagem`:

```rust
let mut slots = Slots::new();
let label = slots.add("label", String::from("Save"));

let save_button = Stratagem::new("save-button", slots, move |context| {
    let label = context.slot(&label)?;
    let button = context.append(Button::new())?;
    context.append_to(button, Text::styled(label, style))?;
    Ok(button)
});

let gem = save_button.gem().fork(&label, String::from("Save as…"));
let placed = runtime.place(toolbar, gem)?;
```

A `Gem` is a cheap value that expands into ordinary widgets when placed. After
`place` there is no "template" entity in the tree: only ordinary nodes. Slots
are typed through `SlotKey<T>`; a `Property` in a slot is reactive only if the
recipe itself binds it and keeps the `Binding` alive (see
[`STRATAGEM.md`](STRATAGEM.md)).

**Pitfall:** looking for `Button::new("Save")`; copying the same composition
all over the application; writing a custom `Widget` for a layout that `Row` /
`Column` / `Grid` already handle. And remember: `Widget` is a trait, but an
ordinary widget is almost always assembled from ready-made values.

### 3.3. State is a `Property`, intent is a `Signal`

**Qt instinct:** `QObject` + `Q_PROPERTY`, `connect(button, clicked, this,
slot)`, `setText` repaints by itself, `QMetaObject` / `QVariant` for dynamic
properties.

**In Drawen** state is plain Rust, and its addressable form is `Property<T>`:

- A `Property<T>` stores a value. Clones share one cell. `get()` returns a
  clone, `with(|v| ...)` reads without cloning, and `set(v)` returns `bool`
  (whether the value changed). Equal writes are silent.
- `Property::normalized(v, f)` passes every write through a normalizer
  (sliders, ranges, and ratings keep their value in the valid domain that way,
  including binding copies).
- `Property::changed()` is a `Signal<T>` that fires on **every** real value
  change, whether programmatic or from a binding. It is a channel for
  synchronization and derivation, not for "the user did something".

User intent is a separate `Signal<T>` on the widget:

- `button.activated()`, `checkbox.toggled()`, `text_field.changed()`,
  `menu.selected()`, `tab_bar.changed()`, and so on.
- These signals fire only on user interaction, never on programmatic writes or
  binding copies.
- `subscribe` returns a `Subscription`. While the `Subscription` is alive the
  listener is connected; dropping it disconnects. There is no automatic tie to
  the receiver's lifetime as with `QObject::connect`.

Widgets usually expose their properties and signals like this:

```rust
let slider = Slider::new().with_range(0.0, 100.0);
let value = slider.value();        // Property<f32>
let changed = slider.changed();    // Signal<f32>, user edits only
```

`scroll_view.offset()`, `tabs.selected()`, `expander.expanded()`,
`text_field.text()`, `number_input.value()`, `checkbox.checked()`,
`button.enabled()`, and `text.text()` are all `Property` values. Read a scalar
with `.get()`.

**`&mut` setters** (`set_text`, `set_expanded`, `set_open`, ...) write the same
`Property`, normalize the value like a binding copy, and do **not** emit the
widget's user-intent signal. They are a convenience for code that already holds
the widget before insertion or has obtained it through `widget_mut_as`. Builders
(`with_*`) configure shape and domain (range, items, debounce); they take no
callbacks.

#### Binding: an explicit one-way copy

```rust
let binding = runtime.bind(&label_text, &state.display);
let layout_binding = runtime.bind_layout(&label_text, &state.display);
```

- `bind` copies the value immediately and then on every source change. The
  target is watched for damage (paint-only). `bind_layout` does the same with
  layout damage (for values that affect size or layout).
- Keep the `Binding`: dropping it disconnects the link. Source and target must
  have the same type; for transformations (`u32 -> String`) use a subscription
  and a derived `Property<String>`.
- `bind_two_way` / `bind_two_way_layout` are sugar for two opposite `bind`
  calls. There is no dependency graph and no two-way magic: cycles converge
  because equal writes are silent.
- A bound target property is normalized by the target (for example, clamped to
  a slider's range), but the source `Property` is not rewritten. If the
  canonical value must live in application state, read the widget property or
  subscribe to its intent signal.

#### Who invalidates

- **Mounted widget properties watch themselves** when the widget declares them
  in `Widget::register_properties`: `properties.paint(&prop)` for appearance
  only, `properties.layout(&prop)` for geometry/layout. All standard widgets do
  this. A custom widget with public properties must implement
  `register_properties` (and `as_any` / `as_any_mut`); otherwise a direct `set`
  on its property repaints nothing.
- `runtime.watch(&prop)` / `runtime.watch_layout(&prop)` are for application
  `Property` values that a widget reads directly (for example in a custom
  `paint`) but does not declare as its own.
- Nobody watches ordinary state fields. If `paint` reads such a field, an
  explicit `invalidate_paint` / `invalidate_paint_for` or `invalidate_layout` is
  required after changing it.

#### What it looks like together

Qt:

```cpp
class Counter : public QWidget {
    Q_OBJECT
public:
    Counter() {
        auto *layout = new QVBoxLayout(this);
        label = new QLabel("Count: 0");
        auto *button = new QPushButton("Increment");
        layout->addWidget(label);
        layout->addWidget(button);
        connect(button, &QPushButton::clicked, this, [this] {
            label->setText(QString("Count: %1").arg(++count));
        });
    }
private:
    QLabel *label{};
    int count = 0;
};
```

Drawen (an assembly fragment; `label_binding` and `subscriptions` must live in
the application struct):

```rust
use std::rc::Rc;
use drawen::{Button, Color, Column, Property, Text, UiRuntime};
use drawen::render::TextStyle;

struct CounterState {
    count: Property<u32>,
    display: Property<String>,
}

let state = Rc::new(CounterState {
    count: Property::new(0),
    display: Property::new(String::from("Count: 0")),
});

let column = runtime.append_child(runtime.root(), Column::new())?;

let label = Text::styled("Count: 0", TextStyle::new(16.0, Color::BLACK));
let label_text = label.text().expect("styled text is bindable");
runtime.append_child(column, label)?;

let button = Button::new();
let activated = button.activated();
runtime.append_child(column, button)?;
runtime.append_child(
    button,
    Text::styled("Increment", TextStyle::new(14.0, Color::BLACK)),
)?;

// state -> widget: text changes geometry, so use bind_layout
let label_binding = runtime.bind_layout(&label_text, &state.display);

// intent -> state -> derived display
let subscriptions = vec![
    activated.subscribe({
        let state = Rc::clone(&state);
        move |()| state.count.set(state.count.get() + 1)
    }),
    state.count.subscribe({
        let state = Rc::clone(&state);
        move |count| state.display.set(format!("Count: {count}"))
    }),
];
```

There is no MOC, no `Q_OBJECT`, no `QString::arg`, and no `connect` with
automatic disconnection. There are explicit data, explicit connections, and
explicit lifetimes (`Binding`, `Subscription`). The full working example of this
style is [`bound_app.rs`](../crates/drawen/examples/bound_app.rs).

**Pitfall:** forgetting to keep a `Subscription` / `Binding` alive; expecting a
`Signal` to store a value (it does not — use `Property`); confusing a widget's
user-intent `changed()` with a property's `changed()`; expecting `set` on an
ordinary state field to repaint by itself.

### 3.4. Layout is a protocol, not a set of objects

**Qt instinct:** `QVBoxLayout`, `QHBoxLayout`, `QGridLayout`, `addWidget`,
`setStretch`, `sizeHint`, `sizePolicy`, `setGeometry`, `setFixedSize`. Layout
manager objects own geometry.

**In Drawen:** every widget lays out its direct children in
`Widget::layout(&mut self, &mut LayoutContext<'_>, constraints: Constraints) ->
LayoutResult`. It is a two-step protocol:

1. Constraints come down (`Constraints` is a size range).
2. The parent calls `context.layout_child(index, child_constraints)` for each
   child, gets its size, picks a relative position, and returns a `LayoutResult`
   with its own size and a list of `ChildLayout` (id, origin, visibility, paint
   order).

The runtime computes and stores absolute `bounds`. The application reads them
(`runtime.bounds(id)`) but does not set them: there is no `move()` / `resize()` /
`setGeometry()` in the model. There is no `sizeHint()` either — size is the
result of a layout pass under specific constraints.

The containers already implement that protocol:

| Qt | Drawen |
| --- | --- |
| `QVBoxLayout` | `Column` |
| `QHBoxLayout` | `Row` |
| `QGridLayout` | `Grid::new(columns)` |
| `QStackedLayout` | `Stack` (or a widget that chooses the visible child) |
| `QSpacerItem` | `Spacer::horizontal(w)` / `Spacer::vertical(h)` / `Spacer::expanded()` |
| `QLabel` with alignment | `Align` / `Center` |
| `QScrollArea` + list | `ScrollView`, `ListView`, `VirtualList` |

The important difference: `Row` and `Column` measure children naturally by
default and **do not divide free space**. Flex is explicit opt-in:

```rust
let toolbar = runtime.append_child(
    parent,
    drawen::Row::new().with_gap(8.0).with_align(AlignItems::Center),
)?;
runtime.append_child(toolbar, back_button)?;
let search_slot = runtime.append_child(toolbar, Flexible::expanded())?;
runtime.append_child(search_slot, search_field)?;
```

- `Flexible::new().grow(1.0)` / `.shrink(..)` / `.basis(..)`; `shrink` defaults
  to `0`, not `1` as in CSS.
- `Flexible::expanded()` fills the remaining space; `Spacer::expanded()` pushes
  siblings apart.
- `with_justify` / `with_align` / `with_gap` control alignment and spacing.
- After mounting, change a `Flexible` through `widget_mut_as::<Flexible>(id)`
  (`set_grow`, `set_shrink`, `set_basis`).

**Visibility is also a layout decision.** A child that the parent omits from
its `LayoutResult` remains retained but is excluded from painting, hit testing,
and focus traversal until a later layout includes it again. That is how
`Expander` works (its collapsed body stays retained) and how virtualized lists
measure only visible rows. There is no universal `widget.hide()` flag: the
parent or container hides a child.

**Pitfall:** expecting a `Column` to stretch like a `QVBoxLayout` with
`stretch`; using `Grid` / `Wrap` for thousands of rows (they are not virtualized
— long data belongs in `VirtualList` / `VirtualTable`); changing geometry from a
handler instead of calling `invalidate_layout` or `request_layout`.

### 3.5. Painting records commands, it does not drive a stateful QPainter

**Qt instinct:** override `paintEvent(QPaintEvent*)`, get a `QPainter`, change
pen/brush/transform, draw, cache a `QPixmap`, call `update()`.

**In Drawen:** `Widget::paint(&self, context: &mut PaintContext<'_>,
environment: &UiEnvironment, bounds: Rect)` records commands into a
`DisplayList`. `paint` takes `&self` and must not mutate state. The runtime
calls:

1. the node's own `paint_styled` / `paint` (styled widgets receive the resolved
   `DssStyle` in `paint_styled`),
2. then visible children,
3. then `paint_above_children` (for example, a scrollbar above content),
4. while `paint_floating` runs in a separate pass above the normal tree.

A `DisplayList` is backend-neutral data. It is executed by the software
renderer (deterministic PNGs for tests and headless work), the wgpu backend,
Vulkan, and so on. The widget itself rasterizes nothing and does not know which
backend is active.

Practical consequences:

- **Custom paint:** either `Canvas::new(|context, bounds, environment| { ... })`
  (hit-test transparent, may have one child), or a custom `Widget` with
  `paint`. For DSS styling, override `paint_styled`.
- **Animation and time:** time changes state in
  `Widget::advance_animation(delta, settle) -> bool`, never in `paint`. Return
  `true` if anything changed; `is_animating()` tells the runtime whether more
  frames are needed. `advance_animation` must not emit application signals —
  `deliver_deferred` exists for that (see 3.11).
- **Hover/press/focus:** standard transitions are handled by the runtime through
  the theme and DSS (`transition`, `PaintTransition`). Do not paint a focus ring
  by hand unless the widget has a specific reason to return its own
  `FocusStyle`.
- **Depth:** `context.draw_elevation(...)` and theme tokens instead of offset
  rectangles. Compositing is linear-light, gradients support
  `GradientSpace::Oklab`; do not hand-roll gamma math.
- **Caches:** `Background` patterns, icons, and raster images already have byte
  budgets and statistics; do not invent a global cache of your own.

**Pitfall:** trying to mutate the widget in `paint` (state changes belong in
`handle_event` or `advance_animation`); carrying a `QPixmap` cache into the
widget; painting "like QPainter" on every frame and wondering why an idle window
uses CPU/GPU; hand-painting shadows, focus, and hover when the theme and DSS
already do it.

### 3.6. Invalidation and damage are explicit; frames are event-driven

**Qt instinct:** `update()` / `repaint()` / `updateGeometry()`; Qt knows what
changed and repaints the window in a loop.

**In Drawen:** no frame is drawn until something marks the runtime dirty:

- `runtime.invalidate_paint()` — repaint everything;
- `runtime.invalidate_paint_for(id)` — only a subtree (its bounds plus the
  standard effect margin);
- `runtime.invalidate_rect(rect)` — a specific region;
- `runtime.invalidate_layout()` — recompute geometry, then paint;
- `watch` / `watch_layout` / `bind` / `bind_layout` — mark damage when a
  `Property` changes;
- `EventContext::request_redraw()` / `request_layout()` /
  `request_redraw_in(rect)` — requests from event handlers;
- registered properties of mounted widgets mark damage by themselves (see 3.3).

After handling events the application asks `runtime.take_redraw_request()` and
returns `WindowAction::RequestRedraw`. In `redraw()` it calls `runtime.paint(...)`
and returns the `DisplayList`. `runtime.frame_damage()` reports the damaged
region (`Unchanged`, `Region`, `Full`) to the backend, and
`WindowApplication::frame_damage()` must forward it. An unchanged frame reuses
the retained display list and is not rasterized by the backend; an idle window
schedules no frames.

A layout invalidation implies paint invalidation. The reverse is not true: if
only appearance changed (a color, or text that happens not to change geometry,
though text usually does), do not invalidate layout.

**Pitfall:** "I changed a state field that `paint` reads, but the picture is
stale" — the field is not watched; use `watch` / `bind` or an explicit
`invalidate_*`. "I changed the size, but only part repainted / stale pixels
remain" — you need `invalidate_layout` (`bind_layout`), not paint-only
invalidation. Calling `paint` by hand from a handler. For diagnostics use
`frame_diagnostics()` / `stats()`, `take_diagnostics()`, and `PanicOnDiagnostic`.

### 3.7. Events: capture, target, bubble — no event filters

**Qt instinct:** override `mousePressEvent`, `keyPressEvent`, `event()`; install
an `eventFilter`; accept or ignore the event; use a global `QShortcut` / `QAction`.

**In Drawen:** `Widget::handle_event(&mut self, context: &mut EventContext,
event: &InputEvent) -> EventStatus`. The router does hit testing itself and
delivers pointer and wheel events through `Capture -> Target -> Bubble`, while
keyboard and `TextInput` go to the focused widget. Event coordinates are local
to the current widget in every phase.

`EventContext` is the only way to request side effects from a handler; requests
take effect after it returns:

- `stop_propagation()`;
- `capture_pointer(pointer_id)` / `release_pointer(...)` — pointer capture
  (move/up keep arriving even when the pointer leaves the bounds);
- `request_focus()`, `focus_widget(id)`, `clear_focus()`;
- `request_redraw()`, `request_layout()`, `request_redraw_in(rect)`;
- `request_overlay_dismiss()`;
- `request_window_command(WindowCommand::…)`, `request_cursor(icon)`;
- `read_clipboard()` / `write_clipboard(text)`.

A widget changes its own state in the handler, emits its own user-only `Signal`
when needed, and returns `EventStatus::Handled` or `Ignored`. A widget never
calls the runtime directly, never touches the platform, and never starts threads
or timers.

Focus:

- `Widget::accepts_focus()` and `tab_index()` determine participation in Tab
  traversal; the runtime owns the focus order. Tab/Shift+Tab reach the focused
  widget first: a handler that calls `stop_propagation()` consumes the key,
  otherwise the runtime advances focus after routing. `Autocomplete` accepts
  its highlighted suggestion on Tab and lets focus move on.
- `runtime.focus_widget(id)` moves focus programmatically; `clear_focus()`
  clears it.
- `FocusStyle` selects the indicator; override it per node with DSS
  `focus-style` or `set_focus_style`. A custom widget that paints its own
  cursor/indicator can return `Some(FocusStyle::None)`.
- `accepts_focus` and visible focus are different things: the runtime stores
  focus, and `:focus` appears in `StyleTarget` automatically.

Commands and keys:

- `KeyboardCommand::new(KeyChord::new(Key, modifiers))` + `activated()`; register
  it with `runtime.register_command(...)` and it runs before the focused widget
  receives a matching key-down.
- `MenuEntry::item("...").with_shortcut("Ctrl+D")` shows a hint in the menu; a
  global hotkey still has to be a `KeyboardCommand`.
- Editable widgets return the caret rectangle from `ime_cursor_area()` for IME.

**Pitfall:** looking for `eventFilter` — handle the event in the `Capture` phase
of the right ancestor, or wrap the widget; Qt's `accept()` / `ignore()` become
`EventStatus` and `context.stop_propagation()`; `grabMouse()` becomes
`capture_pointer`; a direct `setFocus()` becomes a request through
`EventContext` or `runtime.focus_widget`. And `handle_event` must not call
`runtime.paint` or `layout` itself.

### 3.8. Styling is a typed DSS cascade plus theme tokens

**Qt instinct:** `setStyleSheet("QPushButton { ... }")`, `QPalette`,
`QStyle` / `QProxyStyle`, dynamic-property selectors `[state="error"]` in QSS,
pixel literals in code.

**In Drawen:** two layers.

1. **Theme (`Theme`)** — semantic roles and scales: `background`, `surface`,
   `raised_surface`, `foreground`, `accent`, `danger`, `focus_ring`,
   `spacing_md()`, `corner_radius_lg()`, `font_size_lg()`, `motion_fast()`, and
   so on. `LightTheme` / `DarkTheme` are ready-made palettes; `Theme` can be
   implemented for a custom one. Widgets read tokens rather than literals
   (`12.0` in a layout is a reason to add or use a token).
2. **DSS** — a CSS-inspired but deliberately restricted language parsed into
   typed values and resolved by the runtime for every retained node into a
   `DssStyle` before layout and paint (see [`DSS.md`](DSS.md) and
   [`VISUAL_SYSTEM.md`](VISUAL_SYSTEM.md) for details).

```rust
let environment = UiEnvironment::from_dss(
    DarkTheme,
    r#"
        :root {
            gap: 12px;
            font-size: 15px;
            accent-color: #2edcb3;
        }
        button { background: #243447; padding: 6px 10px; }
        button:hover { background: #34516b; }
        button:pressed { background: #182838; }
        .danger { color: #ff6b6b; }
    "#,
)?;
```

How it works:

- A node is identified by a `StyleTarget`: type name (`button`, `text-field`,
  `virtual-table`, ...), id, classes, and states. `Styled::new(widget)
  .with_id("save").with_class("primary")` adds selectors without changing the
  widget API or its type name.
- The runtime adds `:hover` and (where applicable) `:focus` itself; widgets
  publish `:pressed` and similar states; accessibility flags provide
  `:disabled`, `:checked`, and `:selected`; any unrecognized pseudo-class is an
  application state, `PseudoClass::custom("invalid")`.
- State-to-style updates on a mounted node happen **without recreating the
  tree**: `runtime.set_classes(id, [...])`, `add_class`, `remove_class`,
  `set_style_id`, `set_state(id, PseudoClass::custom("invalid"), true)`, and
  `set_style_target`. They are additive over `Styled`; an equal write returns
  `false` and invalidates nothing. A real change invalidates layout (DSS can
  change sizes), so do not call them every frame without a reason.
- Text properties (`color`, `font-*`) and `accent-color` inherit. `:root` sets
  global tokens; `background` on `:root` is a token, not a window fill. To fill
  the window, give the root `Box` a background.
- `paint_styled(..., style)` receives the resolved style; a custom widget can
  resolve its style via `UiEnvironment::style_for(&target)` or read
  `LayoutContext::style()`.

DSS limitations (deliberate, not a bug): no sibling combinators `+` / `~`, no
`@keyframes`, no media queries, no percentages / `em` / `vh`; `calc()` handles
only `px` and unitless numbers; `var()` defines global tokens where the last
definition wins; `!important` is supported. `transition`, `elevation`, and
`opacity` are built-in node properties.

**Pitfall:** looking for `widget.setStyleSheet(...)`; writing a selector against
a Rust field name or `objectName`; expecting `background` on `:root` to paint the
window; using `QStyle` / `QProxyStyle` instead of the theme and DSS; mutating a
class field by hand instead of calling `runtime.set_state` / `set_classes` when
appearance depends on it.

### 3.9. Dialogs, menus, and tooltips are overlays, not windows

**Qt instinct:** `QDialog::exec()` (a nested event loop), `QMenu::exec()`,
`QToolTip::showText`, `QMessageBox`, and a `QComboBox` with a popup window.

**In Drawen:** floating surfaces are ordinary retained subtrees in the overlay
layer of the same runtime/window. They do not create OS windows and do not run a
nested loop:

- `Modal` is an invisible host with one child (usually a `Dialog`). The runtime
  paints a scrim, blocks input to the tree behind it, traps focus inside, and
  closes on Escape, a scrim click, or window focus loss (unless
  `DismissPolicy::None` is set).
- `ModalHandle` has `open()` / `close()`; changing the handle does not lay out
  the panel, so call `runtime.invalidate_layout()` after `open()`, and move
  focus to the intended control after the next layout pass. Closing restores
  focus to where it was; subscribe to `closed()`.
- `Popover` has exactly two children: the anchor (child 0) and the floating
  content (child 1). `Tooltip` wraps one anchor; the bubble paints through
  `paint_floating` and is excluded from hit testing. `Dropdown` floats
  `dropdown.popup()` as its only child; `Autocomplete` does the same.
- `Menu` is a data-driven list (`MenuEntry::item`, `separator`, disabled rows)
  placed in a `Popover` or `ContextMenu`. `ContextMenu` is a wrapper with two
  children: the target and the menu; it opens on a secondary press at the
  pointer.
- `Drawer` / `BottomSheet` are edge-anchored modal overlays driven by
  `DrawerHandle`; `ToastHost` + `ToastHandle` are in-window transient
  notifications, and `ToastHandle::show` paints cards above the tree.
- Placement is a request (`OverlayPlacement`), not absolute coordinates: the
  runtime measures the content, flips the side at an edge, clamps it into the
  window, and shrinks/scrolls it when space is short. Open overlays stack LIFO
  by open time and overlap each other regardless of tree position; closing a
  modal cascades to popovers opened from inside it.
- There is no `exec()` equivalent. Code after `open()` keeps running
  immediately; results arrive through subscriptions (`closed()`, `selected()`,
  `executed()`, `activated()`). This matters architecturally: never block the
  UI thread waiting for a user response.
- OS notifications are not a widget: the host attaches a `Notifier`
  (`attach_notifier`), the application shows `SystemNotification`, and clicks
  arrive as `WindowEvent::Notification`. There is no ready-made `QMessageBox` /
  `QFileDialog`: the first is assembled from `Modal + Dialog + buttons`, the
  second comes from a platform dialog (the examples use `rfd`) or a custom
  `Modal`.

**Pitfall:** adding a dialog or menu as a child of a normal container and
expecting it to float; painting an overlay by hand through `paint_floating`
when `Popover` / `Menu` already exist; opening a modal and looking for focus in
its children before layout; assuming code after `open()` waits for the close.

### 3.10. Collections: the application owns data, the widget reports intent

**Qt instinct:** `QAbstractItemModel` (`rowCount`, `data(index, role)`,
`QModelIndex`), `QStyledItemDelegate`, `QSortFilterProxyModel`,
`QStandardItemModel`; the widget sorts, filters, and edits through the model.

**In Drawen:** there is no model/view framework. Instead, data-driven widgets
read data from your source through a small read-only trait:

- `VirtualList::new(source, estimate)` — rows with variable height
  (`VirtualDataSource`: `row_count`, `row_key`, `row_text(row, &mut String)`),
  plus `VirtualListHandle` and `with_variable_heights(true)`; for chat history
  loading above, `anchor_prepended`.
- `VirtualTable::new(source, columns)` — `VirtualTableSource` returns headers,
  widths, and cell text; `TableColumn::new("Name", 240.0)` (a distinct type, not
  to be confused with the vertical layout `Column`).
- `TreeView` / `TreeNode`, `TreeTable` / `TreeTableRow` (flat rows with
  `with_parent`), `PropertyGrid` / `Inspector` (typed `PropertyValue`),
  `LogView`, `DiffView`, `CodeView`, and `MarkdownView` each have their own data
  shape and cloneable handles.

The key inversion: **the widget does not own row order and does not mutate the
source.** It reports intent through signals, and the application decides what to
do, updates its data, and invalidates layout:

- `selection_changed()` — selection changed;
- `activated()` — the user activated a row or cell;
- `sort_changed()` (`VirtualTable`) — a sort was requested; you reorder the
  source and call `runtime.invalidate_layout()`; `set_sort` restores saved state
  without emitting;
- `cell_edited()` — an edit was committed; the application writes it into the
  source;
- `row_action()` — a row action was clicked;
- `offset()` — `Property<f32>`, bind with `bind_layout`; the table's
  `horizontal_offset()` is also a property.

`row_key` must stay stable while a row's identity is unchanged: row visuals are
cached by it. `ListView` is **not** a data list: it is a virtualized vertical
container with fixed row height (`ListView::new(item_extent)`) where you append
row widgets yourself.

**Pitfall:** looking for `QModelIndex`, roles, or delegates; expecting
`VirtualTable` to sort or edit the source itself; using `Column` / `Grid` for a
long list; supplying unstable row keys; forgetting `bind_layout` for `offset()`
or `invalidate_layout()` after changing the source.

### 3.11. Threads and time do not live inside widgets

**Qt instinct:** `QThread`, `moveToThread`, queued connections,
`QThreadPool` / `QtConcurrent`, `QTimer`, `QPropertyAnimation`,
`QGraphicsEffect`.

**In Drawen:** one UI thread per window. `UiRuntime`, `Widget`, `Signal`,
`Subscription`, `UiEnvironment`, and `Theme` are UI-thread-local and are neither
`Send` nor `Sync`. Widgets do not start threads, own timers, or call platform
APIs. Deferred work goes through `drawen::tasks`:

```text
worker thread                           UI thread
TaskPool::spawn(...)  ──owned data──▶   UiDispatcher::drain()
owned data only                         widgets, signals, state, paint
```

- `TaskPool` — one pool per application; never block on `TaskHandle::join` on
  the UI thread (use `is_finished` or deliver the result instead). Cancellation
  is cooperative (`TaskContext::check_cancelled`), and progress uses
  `report_units`.
- `UiDispatcher<M>` + `UiSender<M>`: a worker sends an owned message; sending
  never touches widgets. The host attaches `WindowWaker` (`attach_waker`) to
  wake the event loop. Drain on the UI thread (the canonical example drains in
  `WindowEvent::RedrawRequested`), then apply values to state and call
  `invalidate_paint`. `UiSender::send` returns `UiSendError` after the window
  closes.
- Animations are not objects or timers. `Easing`, `Spring`, and `Progress` are
  plain data. A widget advances its state in
  `advance_animation(delta, settle)` and reports `is_animating()`. The platform
  loop asks the runtime for `next_frame_in()` and calls `tick(delta)`. The
  runtime freezes purely visual animation while the window is hidden or not
  presented, or a node is covered by a modal; media and queues (such as toasts)
  return `advances_while_hidden() == true` when their clocks must keep running.
  Purely visual widgets leave it `false`.
- Emitting signals from `advance_animation` is forbidden. When time must produce
  an application event (a debounced `SearchField`, a toast expiry), queue the
  delivery and flush it from `deliver_deferred()` — the runtime calls it at a
  frame boundary. While delivery is pending, `is_animating()` must stay `true`.
- Respect reduced motion: the host reports `motion_preference_changed`; call
  `environment_mut().set_animations_enabled(!reduced)` and
  `settle_animations()`. Transitions snap and decorative loops stop. Bounded
  animations can opt into `local_animation_damage() == true`.
- Media is a separate layer (`MediaDirector`, `MediaSession`, Paleo/FFmpeg; see
  [`MEDIA.md`](MEDIA.md)); media has its own clocks, but its widget still lives
  on the UI thread.

**Pitfall:** `std::thread::spawn` capturing a widget or signal (it will not
compile — that is the boundary working); waiting on `join` / `recv` on the UI
thread; `QTimer::singleShot` thinking inside a widget; emitting a signal from
`advance_animation`; forgetting `invalidate_layout()` after delivering data that
changes geometry; assuming an animation should run in a hidden window.

### 3.12. The window and platform boundary belong to the adapter

**Qt instinct:** `QWidget::winId()`, `QWindow`, `Qt::FramelessWindowHint`,
`startSystemMove`, `QScreen::devicePixelRatio`, `QClipboard`,
`QSystemTrayIcon` — all reachable from a widget.

**In Drawen:** a widget knows nothing about the platform. The application
implements `WindowApplication` (see `minimal_window.rs`):

- `window_options()` — title and size;
- `window_event(event) -> WindowAction` — `Resized` -> `layout`, `Input` ->
  `dispatch_event`, `CloseRequested` -> `Exit`;
- `redraw() -> DisplayList` — call `runtime.paint`;
- `frame_damage()` — return `runtime.frame_damage()`;
- `tick(delta)` — `runtime.tick(delta)`; `next_frame_in()` —
  `runtime.next_frame_in()`;
- `presentation_changed(...)` — `runtime.set_presented(...)` so a hidden window
  does not paint or advance purely visual animation;
- `motion_preference_changed(...)`, `color_scheme_changed(...)` (with the
  adapter's `system-scheme` feature; install `SystemTheme::from_scheme`),
  `attach_clipboard`, `attach_notifier`,
  `attach_waker`, `accessibility_tree`, `accessibility_action`,
  `ime_cursor_area` — as needed.

The platform adapter (`drawen-platform-winit`) creates the OS window, translates
OS events into `WindowEvent`, and passes the `DisplayList` to a renderer. It is
not a `QPA` plugin and contains no native controls: Drawen paints the interface
itself.

- Window operations from a widget are intents:
  `EventContext::request_window_command(WindowCommand::Minimize |
  ToggleMaximize | StartDrag | StartResize(edge) | ...)`. The application drains
  them with `runtime.take_window_commands()` and maps them to adapter actions.
  Custom chrome is built from `TitleBar` / `WindowFrame` (see
  [`WINDOW_CHROME.md`](WINDOW_CHROME.md)).
- Scale and DPI live in `UiEnvironment` (`set_scale_factor`, `set_logical_dpi`);
  coordinates are logical.
- Clipboard and notifications are capabilities, not global singletons:
  `runtime.read_clipboard()` / `write_clipboard()` and a `Notifier` whose events
  arrive through `WindowEvent::Notification`.
- Canonically one `UiRuntime` serves one window; a second window is a second
  application/event loop, not a `QWidget` with `Qt::Window` inside the same
  tree. One `TaskPool` belongs to the whole application.

**Pitfall:** calling `window` / `set_fullscreen` from a widget; expecting native
title bars with custom chrome but without `WindowCommand`; forgetting to
forward `frame_damage` / `presentation_changed`; trying to put two independent
top-level windows into one runtime.

## 4. Quick translation of Qt reflexes

| Qt habit | How to say it in Drawen |
| --- | --- |
| `QApplication app(argc, argv);` | `UiRuntime::new(root)` or `UiRuntime::with_environment(root, env)`; the window is `drawen_platform_winit::run(app)`. |
| Subclass `QWidget` | Compose ready-made widgets; `impl Widget` when custom behavior, layout, or paint is required. |
| `new QLabel("x", this)` | `runtime.append_child(parent, Text::styled("x", style))?` |
| `layout->addWidget(w)` / `setParent` | `append_child` / `insert_child`; order with `move_child`; removal with `remove_subtree`. |
| `deleteLater()` | `runtime.remove_subtree(id)` (handles become invalid). |
| `findChild<T>("name")` | Keep the `WidgetId`; read typed with `widget_as::<T>(id)`. |
| `connect(btn, &QPushButton::clicked, ...)` | `btn.activated().subscribe(...)`, keep the `Subscription`. |
| `Q_PROPERTY` / `setProperty` | `Property<T>`; equal writes are silent; `normalized` for domain invariants. |
| `signals:` / `emit` | A widget's `Signal<T>`; user-intent signals are emitted from widget code only. |
| Slot / lambda handler | `subscribe(|value| ...)`; state changes in the callback or event handler. |
| Two-way `QObject::connect` | `runtime.bind_two_way` / `bind_two_way_layout` (two opposite `bind` calls). |
| `QVBoxLayout` / `QHBoxLayout` | `Column` / `Row` (+ `with_gap`, `with_align`, `with_justify`). |
| `QGridLayout` | `Grid::new(columns)`; `Wrap` for flow; `Stack` for layers. |
| `setStretch` / `sizePolicy` / stretch factor | `Flexible::expanded()`, `Flexible::new().grow(n)`, `Spacer::expanded()`, `flex_params` / `with_*`. |
| Aligned `QLabel` | `Align` / `Center` around the child (or alignment in the container). |
| `sizeHint()` / `minimumSizeHint()` | `Widget::layout` returns a size under the given `Constraints`; there is no `sizeHint` hook. |
| `setFixedSize` / `setGeometry` | `SizedBox` / `Padding` / DSS `width` / `min-width`; the runtime owns `bounds`; pin with containers and constraints. |
| `hide()` / `show()` | The parent omits the child from its `LayoutResult` (as `Expander` does), or the subtree is removed; there is no universal widget flag. |
| `paintEvent(QPainter*)` | `Widget::paint(&self, &mut PaintContext, &UiEnvironment, bounds)` or `Canvas::new(...)`. |
| Stateful `QPainter` drawing | Record commands into `PaintContext` -> `DisplayList`; the runtime/backend executes them. |
| `update()` | A watched property/binding marks paint by itself; otherwise `invalidate_paint[_for]` or `EventContext::request_redraw()`. |
| `repaint()` | No immediate repaint; return `RequestRedraw` from the loop and let the frame run at the boundary. |
| `updateGeometry()` | `invalidate_layout()`, `bind_layout` / `watch_layout`, `EventContext::request_layout()`. |
| `setStyleSheet(...)` | `UiEnvironment::from_dss(theme, source)` + `Styled` (id/classes); state through `set_classes` / `set_state`. |
| `QPalette` | Semantic `Theme` roles (`background`, `surface`, `foreground`, `accent`, ...). |
| `QStyle` / `QProxyStyle` | No style object: theme tokens + typed DSS + the widget's `paint_styled`. |
| QSS `[state="error"]` | `runtime.set_state(id, PseudoClass::custom("error"), true)` + the `:error` selector. |
| `QFont` / `QFontMetrics` | `Font` + `TextStyle` + `FontdueTextShaper` / `TextLayout`; shaping during layout, `Text::styled`. |
| Rich-text / HTML `QLabel` | `TextSpan` overrides (`with_spans`), links -> user-only `link_activated`, inline `TextIcon`; no HTML. |
| `QDialog::exec()` | `Modal` + `Dialog` (child) + `ModalHandle`; `open()`, `invalidate_layout()`, focus after layout, subscribe to `closed()`. |
| `QMenu` / `QMenuBar` | `Menu` / `MenuEntry` in a `Popover` or `ContextMenu`; `MenuBar`; `SplitButton` for a button with a menu. |
| `QToolTip` | `Tooltip::new("...")` (one anchor child); the bubble uses the runtime's floating pass. |
| `QComboBox` popup | `Dropdown` + `dropdown.popup()` as its only child; `MultiSelect` is an inline checkbox list. |
| `QMessageBox` / `QInputDialog` | `Modal -> Dialog -> Column` with `Button` / `TextField`; there are no ready-made message boxes. |
| `QFileDialog` | Not a widget: a platform dialog (`rfd` in the examples) or a custom `Modal`. |
| `QShortcut` / `QAction` shortcut | `KeyboardCommand::new(KeyChord::new(...))`, `register_command`, `activated()`. |
| `QAbstractItemModel` / roles / delegates | `VirtualDataSource` / `VirtualTableSource` for lists and tables; other widgets have their own data-driven APIs; there are no delegate objects. |
| `QSortFilterProxyModel` | Sorting and filtering live in the application; the widget only reports intent (`sort_changed`, ...). |
| `QStandardItemModel` | Ordinary Rust `Vec`s / structs owned by the application. |
| `QThread` / `moveToThread` | `drawen::tasks::TaskPool`; a worker receives owned data only. |
| `Qt::QueuedConnection` / `invokeMethod` | `UiDispatcher` / `UiSender` + `WindowWaker`; drain on the UI thread. |
| `QTimer` / `QPropertyAnimation` | `advance_animation(delta, settle)` + `is_animating()` + `next_frame_in()`; `Easing` / `Spring` / `Progress` are plain data. |
| `QScreen::devicePixelRatio` | `UiEnvironment::set_scale_factor` / `set_logical_dpi`; everything stays in logical coordinates. |
| `QPainter` effects / `QGraphicsEffect` | `draw_elevation`, `opacity` (offscreen layer), DSS `transition` / `elevation`, `PaintTransition`. |
| `QAccessible` / `QAccessibleInterface` | `Widget::accessibility()` -> `Accessibility` + `accessibility_action`; the runtime builds an accesskit tree and names unlabeled controls from their text children (`Widget::accessible_text`). |
| `QDockWidget` | `DockArea` and the workspace (`docs/DOCKING.md`). |
| `QSqlDatabase` / `QSqlQuery` | `drawen-sql` + a driver (the bundled `drawen-sql-gluesql` is `:memory:` only); run queries on a worker. |
| `QMediaPlayer` | Media widgets/sessions (`MediaSession`, `MediaDirector`, Paleo/FFmpeg; `docs/MEDIA.md`). |
| `QWindow::startSystemMove` / `showMinimized` | `EventContext::request_window_command(WindowCommand::…)`; the host drains the commands. |

## 5. What Drawen deliberately does not have

Do not look for these things — their absence is part of the model:

- **Meta-objects and MOC.** No `Q_OBJECT`, `Q_PROPERTY`, `QVariant`, dynamic
  properties, reflection by name, or string-based `connect(sender, signal, ...)`.
- **Automatic connection lifetime.** There is no "the signal disconnects when
  the receiver dies". `Subscription` and `Binding` define lifetimes.
- **Layout objects and `sizeHint` / `QSizePolicy`.** Layout is the
  `Widget::layout` protocol under `Constraints`; the runtime stores geometry.
- **Immediate stateful painting.** There is no `QPainter`-style object; there is
  recording into a `DisplayList` and backends. `paint` takes `&self`.
- **Global `QStyle` / `QProxyStyle` / `QPalette` and full CSS.** There is a
  typed DSS subset and `Theme` tokens. DSS has no sibling combinators,
  keyframes, media queries, percentages / `em` / `vh`, or an arbitrary
  `backdrop-filter` property (blur is enabled through the
  `Theme::backdrop_blur()` option).
- **Child top-level windows and nested event loops.** Dialogs, menus, popovers,
  tooltips, and toasts are runtime overlays in the same window.
- **Model/view, delegates, and proxies.** There are read-only source traits and
  data-driven widgets that report intent.
- **Timers and threads inside widgets.** Time is the frame/animation protocol;
  background work is `TaskPool` + `UiDispatcher`.
- **A universal `show()` / `hide()` flag.** Visibility is a layout decision
  (omission from `LayoutResult`); removal is `remove_subtree`.
- **Native platform controls and their style.** Drawen paints everything; the
  adapter handles the window, input, IME, clipboard, notifications, and
  accessibility.
- **Ready-made `QMessageBox` / `QFileDialog`.** Assemble them from primitives or
  use the platform.
- **Rich-text HTML in `QLabel`.** There are `TextSpan` (font/color) and
  `TextIcon`; links go through `link_activated`.

## 6. Common migration mistakes

| Symptom | Likely cause | What to do |
| --- | --- | --- |
| The UI does not update after a click | State changed, but the runtime was never told: the field is unobserved or the property is not bound. | `runtime.watch` / `watch_layout` for manually read properties; `bind` / `bind_layout`; explicit `invalidate_paint[_for]` for plain fields. A custom widget must declare properties in `register_properties`. |
| `Text::styled` text does not update | `bind` was used instead of `bind_layout`, or the text came from `Text::new(layout)` (fixed). | `Text::styled` + `runtime.bind_layout(&label.text().expect(...), &state.display)`. |
| A subscription or binding "does not work" after construction | The `Subscription` / `Binding` was not kept (an `_` variable or a temporary). | Store guards in application struct fields; drop = disconnect. |
| A widget setting after mounting has no effect | You mutate a retained widget value instead of the runtime node. | `widget_mut_as::<T>(id)` for the setter; take properties needed in hot paths before `append_child` and bind them. |
| A child does not stretch in `Row` / `Column` | `Row` / `Column` do not divide space by default. | Wrap it in `Flexible::expanded()` or `Flexible::new().grow(..)`; use `Spacer::expanded()` to push siblings apart. |
| Lists or tables are slow | Long data is in `Column` / `Grid` / `Wrap` (not virtualized). | `VirtualList` / `VirtualTable` with a source and stable `row_key`; `TreeTable` / `TreeView` for hierarchies. |
| A button does not click or is blank | It has no children/size, or the widget was omitted from layout. | Add a `Text` child for a caption; check the parent's `LayoutResult`. |
| A modal is open, but keyboard focus is wrong | `ModalHandle::open()` does not lay out; focus was set before the next pass. | `handle.open(); runtime.invalidate_layout();` then `runtime.focus_widget(control)` on the next frame. |
| Code after opening a dialog behaves unexpectedly | Blocking `exec()` was expected. | Subscribe to `closed()` / `selected()`; state changes asynchronously. |
| A menu or popover paints under content or "will not close" | The surface was added to normal layout, or closed manually instead of through its handle. | Use `Popover` / `ContextMenu` / `Dropdown.popup` / `Modal`; rely on light dismissal and `closed()`; do not call `close()` again from `executed()`. |
| A signal from `advance_animation` is rejected or panics | Animation ticks must not run application code. | Queue the delivery and flush it in `deliver_deferred()`; `is_animating()` stays `true` until it flushes. |
| A worker does not compile because it captures a widget or signal | UI types are not `Send`; that is the intended boundary. | Pass owned data through `UiSender` / `UiDispatcher` and drain on the UI thread. |
| Styles do not apply | The sheet is not installed in `UiEnvironment`, the `StyleTarget` does not match (type/id/class), or an unsupported QSS selector is used. | `from_dss`, `Styled` / `with_id` / `with_class`, `set_state` / `set_classes`; check the type name and DSS subset. |
| `:root { background }` does not fill the window | On `:root`, `background` is a token, not a paint command. | Give the root `Box` a background. |
| A custom widget property changes without repainting | `register_properties` is missing (or a wrapper does not forward it). | Register `properties.paint` / `layout`; implement `as_any` / `as_any_mut` for downcasting. |
| A direct `set` on a widget property does not affect geometry | The property is not declared as a layout property, or a wrapper does not register it. | `properties.layout(&prop)` / `bind_layout`; `widget_mut_as` invalidates layout with typing. |
| Source data changed, but the table is stale | The widget does not own the data and does not know about the change. | Call `runtime.invalidate_layout()` after writing the source; bind the offset with `bind_layout`. |
| Scroll position does not match state | `offset()` is not bound, or the wrong kind of invalidation was used. | `runtime.bind_layout(&view.offset(), &state.scroll)`; geometry changes need layout damage. |
| No `paintEvent` / `QPainter` found | The model is different. | `Widget::paint` with `&self` or `Canvas`; painting records commands, mutation belongs in events or animation. |
| The window does not update after a background task | The waker is not attached or the dispatcher is not drained. | `attach_waker`, `UiDispatcher::drain()` on the UI thread, then `invalidate_paint()` and `RequestRedraw`; verify `presentation_changed`. |
| Window operations from a widget do nothing | A widget is not allowed to call the platform. | `EventContext::request_window_command(...)`; the application drains `take_window_commands()` and maps them to adapter actions. |

## 7. Porting one screen: a checklist

1. **Window.** Start from `minimal_window.rs`. One `UiRuntime` per window; a
   `UiEnvironment` with the theme/DSS/font; the host loop forwards `layout`,
   `dispatch_event`, `take_redraw_request`, `paint`, `frame_damage`, `tick`,
   `next_frame_in`, `presentation_changed`, and `motion_preference_changed`.
2. **State model.** List the values the screen manages. Values that change while
   widgets live become `Property<T>`; aggregates and collections may stay plain
   Rust data inside `Rc<State>`. For domains (ranges, list sorting), decide where
   normalization lives.
3. **Data flow.** For every control, answer:
   - which intent signal it emits -> what it writes into state;
   - which state property drives it -> `bind` or `bind_layout`;
   - which derived values are produced by subscriptions into a `Property` of
     another type (strings, validity flags).
   Store all `Subscription` and `Binding` guards in the application struct.
4. **Decomposition.** First assemble the screen from standard widgets and
   containers: `Column` / `Row` / `Grid` / `Wrap` / `Stack`, `ScrollView`,
   `Expander`, `Card`, `Form` / `FormField`, `VirtualList` / `VirtualTable`,
   and so on. Write a custom `Widget` only for new behavior, layout, or paint;
   move a repeated composition into a `Stratagem` instead of copy-pasting it.
5. **Layout.** Translate `QVBoxLayout` / `QHBoxLayout` / `QGridLayout` into
   containers; turn `stretch` / `sizePolicy` into `Flexible` /
   `Spacer::expanded`; drop manual coordinates. Test window resizing and the
   empty-data state (`EmptyState`).
6. **Overlays.** Translate `QDialog` / `QMenu` / `QToolTip` / `QComboBox` popups
   into `Modal` + `Dialog`, `Popover` / `Menu`, `Tooltip`,
   `Dropdown` / `Autocomplete`; replace `exec()` with a handle plus a
   subscription. Do not forget `invalidate_layout` after opening and focus after
   the next layout pass. OS notifications go through `Notifier`, not
   `ToastHost`.
7. **Styling.** Replace `QPalette` / `QStyleSheet` with `Theme` tokens + DSS.
   `:root` holds global tokens; ids/classes go through `Styled`; state goes
   through `set_state` / `set_classes` / `set_style_id` without rebuilding the
   tree. Depth comes from `elevation` / `draw_elevation`, hover/press/focus from
   `transition`.
8. **Events.** Standard widgets already handle input. For a custom widget,
   implement `handle_event`, mutate only your own state, use `EventContext`, and
   emit a user-intent signal. Global hotkeys are `KeyboardCommand`, not manual
   `KeyDown` parsing in every widget.
9. **Time and background work.** Remove `QTimer` / `QThread` from widgets.
   Visual animation uses `advance_animation` / `is_animating` / `next_frame_in`,
   transitions use DSS / `PaintTransition`, and background work uses `TaskPool` +
   `UiDispatcher`. Verify reduced motion (`settle_animations`) and hidden-window
   behavior.
10. **Platform.** Move everything that touches the window, clipboard, IME,
    notifications, or accessibility to `WindowApplication` / the adapter; keep
    only intents in widgets (`WindowCommand`, `CursorIcon`,
    `request_overlay_dismiss`, clipboard through `EventContext`).
11. **Verification.** Headless tests: build the tree, `layout`, dispatch an
    `InputEvent`, call `paint` into a `DisplayList`; in strict tests use
    `PanicOnDiagnostic`. Check `frame_diagnostics()` / `stats()` and
    `take_diagnostics()`. An unchanged frame must be reused (`Unchanged`), and a
    local change must produce a `Region`.

## 8. What to read and where to look

**The first hours**

- [`crates/drawen/examples/minimal_window.rs`](../crates/drawen/examples/minimal_window.rs)
  — the canonical window loop.
- [`crates/drawen/examples/stateful_app.rs`](../crates/drawen/examples/stateful_app.rs)
  — state, signals, and a manual dirty flag.
- [`crates/drawen/examples/bound_app.rs`](../crates/drawen/examples/bound_app.rs)
  — `Property`, `bind` / `bind_layout`, derived values, and a custom `Widget`
  with `watch`.
- [`docs/TUTORIAL.md`](TUTORIAL.md) — build, layout, events, paint,
  diagnostics, PNG export.
- [`docs/AI_GUIDE.md`](AI_GUIDE.md) — the "Facts models commonly get wrong"
  table; useful as a quick reference of constraints and contracts even for
  humans.

**Contracts**

- [`docs/VISUAL_SYSTEM.md`](VISUAL_SYSTEM.md) — tokens, color, typography,
  depth, motion.
- [`docs/DSS.md`](DSS.md) — selectors, properties, `StyleTarget`, states,
  `var()` / `calc()`, transitions.
- [`docs/FONTS.md`](FONTS.md) — font model, shaping, rich text, selection.
- [`docs/THREADING.md`](THREADING.md) — `TaskPool`, `UiDispatcher`,
  cancellation, progress, thread boundaries.
- [`docs/PERFORMANCE.md`](PERFORMANCE.md) — frame pipeline, damage,
  diagnostics, retention.
- [`docs/STRATAGEM.md`](STRATAGEM.md) — reusable compositions, slots, gem/fork,
  and outputs.
- [`docs/CUSTOM_WIDGET.md`](CUSTOM_WIDGET.md) — safe `CustomWidget` trait,
  `CustomWidgetHost`, `PressTracker`, and typed stratagem components with
  automatic `BindingBag` lifetimes (`drawen-custom-widget` /
  `drawen::custom_widget`).

**Cookbook**

[`docs/RECIPES.md`](RECIPES.md) — 44 recipes covering Qt-style tasks from
different angles: 1 (button), 3 (state and signals), 4 (DSS), 8
(tooltip/popover/menu), 9 (modals), 10 (command palette), 13 (bindings),
21 (layout primitives), 22 (custom paint), 25 (context menu), 26 (table),
32 (drawer/bottom sheet), 35–38 (date/time/color/rating), 39 (search/debounce),
42 (tooling surfaces), 43 (icons), 44 (frosted modal).

**Special topics**

- [`docs/DOCKING.md`](DOCKING.md) — `DockArea`, MDI documents, saved layouts.
- [`docs/WINDOW_CHROME.md`](WINDOW_CHROME.md) — custom title bars/frames and
  `WindowCommand`.
- [`docs/MEDIA.md`](MEDIA.md), [`docs/PALEO.md`](PALEO.md) — video and audio.
- [`docs/SQL.md`](SQL.md) — `drawen-sql` (Qt SQL-shaped) and GlueSQL.
- [`docs/CUBEX.md`](CUBEX.md) — 3D scenes and `CubeXView`.

**Source as documentation**

- [`crates/drawen-ui/src/runtime.rs`](../crates/drawen-ui/src/runtime.rs) —
  public API, layout/paint/event loop, damage, bindings.
- [`crates/drawen-ui/src/widget.rs`](../crates/drawen-ui/src/widget.rs) — the
  `Widget` trait, `register_properties`, `PropertyRegistration`.
- [`crates/drawen-ui/src/event.rs`](../crates/drawen-ui/src/event.rs) —
  `EventContext`, phases, `WindowCommand`.
- [`crates/drawen-ui/src/layout.rs`](../crates/drawen-ui/src/layout.rs) —
  `LayoutResult`, `ChildLayout`.
- [`crates/drawen-ui/src/styled.rs`](../crates/drawen-ui/src/styled.rs),
  [`src/dss/`](../crates/drawen-ui/src/dss) — `Styled` and typed DSS.
- [`crates/drawen-ui/src/overlay.rs`](../crates/drawen-ui/src/overlay.rs) —
  overlay placement.
- [`crates/drawen-ui/src/stratagem.rs`](../crates/drawen-ui/src/stratagem.rs)
  — `Stratagem`, `Slots`, `Gem`, `PlacedGem`.
- [`crates/drawen-signals/src/`](../crates/drawen-signals/src) — `Property`,
  `Signal`, `Subscription`.
- [`crates/drawen-widgets/src/lib.rs`](../crates/drawen-widgets/src/lib.rs) —
  the complete widget catalog.
- [`crates/drawen-platform/src/lib.rs`](../crates/drawen-platform/src/lib.rs) —
  the `WindowApplication` contract.

## 9. One-line rules

- **The runtime owns the tree. The application owns state. A widget is a value
  in the tree.**
- **If a value changes while widgets live, it is a `Property`. If the user acts,
  it is a `Signal`.**
- **Copied a value — keep the `Binding`. Subscribed — keep the `Subscription`.**
- **Text changes size — use `bind_layout`, not `bind`.**
- **Intent leaves through a signal, state enters through a property, pixels
  leave through `paint`.**
- **A widget has no timer, thread, or platform API inside it.**
- **If nothing changed, no frame is drawn.**
- **A dialog is not a window and not a nested loop; it is a subtree in the
  overlay layer.**
- **The data model belongs to the application; the widget reports intent.**
- **Change a `StyleTarget` / `Property` and the runtime finds out if the link is
  declared; otherwise tell it explicitly.**
