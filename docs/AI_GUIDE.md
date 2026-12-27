# Ask AI safely

Drawen is unusual enough that a model will guess the wrong API unless the prompt
sets boundaries. This page is the short, copyable contract. It is written for
both humans asking a model and agents editing a Drawen codebase.

## The one architecture

```text
application state -> widgets -> layout -> input -> paint -> DisplayList -> renderer
```

- Application code depends on the `drawen` facade (`use drawen::prelude::*;`
  covers the common runtime, reactivity, geometry, layout, widget, render, and
  platform types without shadowing `std::boxed::Box`). Add
  `drawen-platform-winit` only for a native window.
- Do not import `drawen-ui`, `drawen-widgets`, `drawen-core`, or
  `drawen-render` in ordinary application code. Use the facade re-exports.
- `UiRuntime` owns the retained widget tree. Build it from the root with
  `UiRuntime::build(root, |s| ...)` / `build_with_environment` / `root_scope`,
  using `NodeScope`'s infallible `add` / `add_with` / `child`, signal and
  state-sync helpers (`on`, `forward`, `sync` / `sync_prop` via
  `ValueControl<T>`), derived property helpers (`map`, `combine`, `bind_mapped`,
  `bind_layout_mapped`), `place(gem)`, and `sync_children(items, key_fn,
  mount_fn)` (bindings and subscriptions are automatically scoped to each node's
  lifetime via `retain_for`). Do not keep live widget values outside the runtime
  after moving them in.
- Prefer semantic theme-aware `Text` constructors (`Text::body`, `Text::label`,
  `Text::heading`, `Text::caption`, `Text::muted`) over hardcoded
  `TextStyle::new(size, Color::BLACK)` so labels follow `LightTheme`,
  `DarkTheme`, and `SystemTheme` automatically; use `Text::styled` when you need
  full manual `TextStyle` control.
- For conditional subtrees without recreating widgets, use `Visibility` (alias
  `Show`) over `Property<bool>` or `Switcher` over `Property<usize>`; for
  dynamic keyed lists of cards/tags/tabs, use `UiRuntime::sync_children` /
  `NodeScope::sync_children`.
- Tree edits keep handles stable: `insert_child(parent, index, widget)` inserts
  at a clamped position, `move_child(node, new_parent, index)` reparents or
  reorders a whole subtree preserving every `WidgetId`, focus, and bindings,
  and `remove_subtree(node)` invalidates the removed handles. Cycles, the
  root, and runtime-managed overlay roots cannot be moved.
- The tree, widgets, signals, and subscriptions are **single-threaded** and
  UI-thread-local. They are not `Send`/`Sync` and must not be touched from a
  worker thread. Run owned work on `drawen::tasks::TaskPool` and deliver owned
  data to the UI thread through `drawen::tasks::UiDispatcher` (use
  `UiDispatcher::unbound()` with `RuntimeApp::with_dispatcher` so the waker is
  attached and messages are drained automatically).
- Widgets do not call platform APIs, open windows, spawn threads, or start
  timers. They emit typed signals and use `EventContext` requests. The
  application or `drawen-platform-winit` performs the platform action.
- The native event loop is the one from `minimal_window`:
  `Resized -> runtime.resize(size)`, `Input -> dispatch_event`, widget request
  -> redraw, `redraw -> runtime.paint_display_list()`, `CloseRequested -> Exit`.
  For ordinary apps, `drawen::platform::RuntimeApp` (also in `drawen::prelude`)
  implements `WindowApplication` over a `UiRuntime` out of the box (including
  `with_dispatcher`, `with_system_theme`, `with_event_handler`,
  `with_color_scheme_handler`, and `with_*_handler` capability hooks). When an
  app owns a custom struct and only needs to override 1–2 callbacks, implement
  `AppHost` and wrap it in `HostedApp::new(...)` instead of rewriting
  `WindowApplication`. Use `constraints.available_size()` and
  `Size::new_clamped(w, h)` to avoid manual `is_finite()` checks and
  `.expect(...)` boilerplate.

## State, intent, and builders

One contract governs how application state reaches the tree. Every standard
widget follows it, and new widgets must too.

- **State is a `Property<T>`.** Every value a retained widget must follow
  over time is exposed as a property: a value cell whose clones share one
  value and whose `set` emits `changed` only when the value differs.
  Aggregate application models may stay plain Rust (`Rc<RefCell<State>>`),
  but a value that changes while a widget is retained belongs in a
  `Property`.
- **Intent is a `Signal<T>`.** Widget signals such as `activated()`,
  `toggled()`, and `changed()` report user interaction only; they never fire
  for programmatic writes. A property's own `changed()` fires on every write
  and is the binding channel, not the user-intent channel.
- **Builders are `with_*`.** Constructors configure shape and domain
  (`with_range`, `with_items`, `with_debounce`); they take no callbacks.
- **`&mut` setters are doors into the same property.** `set_text`,
  `set_selected`, and friends write the widget's property, normalized exactly
  like a binding copy, and emit the property's `changed()` — never the
  user-only widget signal. They are conveniences for code that already holds
  the widget (before appending it, or through `UiRuntime::widget_mut`), not a
  second state system.
- **New widgets declare their properties.** Implement
  `Widget::register_properties` and register every property a public accessor
  exposes: `properties.paint(&prop)` when a changed value only alters
  appearance, `properties.layout(&prop)` when the widget reads or reconciles
  it during layout. The runtime calls the hook once when the widget enters
  the tree; wrapper widgets forward it to the inner widget.
- **New widgets support downcasting.** Implement `Widget::as_any` and
  `as_any_mut` returning `self`; wrapper widgets forward them to the inner
  widget. This is what lets `UiRuntime::widget_as::<T>` and `widget_mut_as::<T>`
  reach a concrete widget through its `WidgetId`.

Who invalidates, and when:

- **Mounted widget properties watch themselves with localized damage.** When a
  widget enters the tree — `append_child`, `mount`/`append_with`, gem placement,
  or an overlay mount — the runtime calls `Widget::register_properties` with the
  node's `WidgetId`, and every standard widget declares its bindable properties
  there: `paint` for appearance-only values, `layout` for values read or
  reconciled during layout. A direct `set` (or a `bind` copy) on a mounted
  widget's property therefore produces localized `invalidate_paint_for(id)` or
  `invalidate_layout_for(id)` damage automatically instead of repainting the
  whole window; no explicit `watch` is needed. A custom widget with public
  properties declares them in the same hook.
- `bind` / `bind_layout` copy every source change into a target property and
  watch the target; use them when the source is application state. `watch` /
  `watch_layout` watch a property a custom widget reads but does not declare
  (for example a shared readout cell). Watched changes drain into
  `take_redraw_request`, `tick`, and `paint` by themselves — no application
  dirty flag.
- A direct `Property::set` on application state nobody watches or binds is
  silent by design: the property layer knows nothing about runtimes. Watch
  it, bind it into a widget property, or invalidate explicitly
  (`invalidate_paint` / `invalidate_layout`).
- `UiRuntime::widget_mut` invalidates layout, so a setter called through it
  repaints even when the property is unwatched. Prefer the typed forms:
  `widget_as::<Button>(id)` reads without invalidating, and
  `widget_mut_as::<Button>(id)` invalidates layout and hands back the concrete
  widget (`None` for a stale handle or a type mismatch). `Styled` and `Box<W>`
  forward the downcast to the inner widget.
- User input invalidates through `EventContext` requests inside
  `handle_event`; widgets never call the runtime directly.
- Equal writes are silent everywhere, so opposite bindings converge instead
  of looping. `bind_two_way` / `bind_two_way_layout` are sugar for two opposite
  one-way binds; underneath there is no dependency graph and no two-way magic.

The one convention the retained model cannot enforce by construction is that
a paint-only invalidation really leaves everything read during
`Widget::layout` unchanged. The runtime verifies it empirically: the **layout
audit** (`UiRuntime::set_layout_audit`, on by default in debug builds, off in
release) re-runs layout and records a second display list on every frame that
re-records paint over a retained layout after a paint-only invalidation. If
the outputs differ, it emits an error `Diagnostic` naming the widget whose
placement changed — or reports a stale layout-derived cache when geometry is
equal — and paints the fresh output instead of the stale one. A clean frame
keeps its original recording. While the audit is on, a paint-only dirty frame
pays one extra layout and paint pass, so tests asserting exact pass or
widget-call counts across a paint-only invalidation can disable it. The audit
never schedules extra frames and never runs on idle or layout-damaged frames.
What it cannot catch: a widget whose own memo key misses an input (for
example a layout cache keyed without spans) produces the same stale output on
both passes; that class of bug needs a correct cache key, not a runtime check.

## Facts models commonly get wrong

| Wrong guess | What Drawen actually has |
| --- | --- |
| `Button::new("Save")` | `Button::new()` then append a `Text` child |
| Hand-copying a composed widget for every button | A `Stratagem` recipe with typed `Slots`/`SlotKey`; place cheap `Gem` values, `fork` overrides a slot per instance — see [STRATAGEM.md](STRATAGEM.md) |
| Implementing all of `drawen_ui::Widget` for a custom control | Implement `CustomWidget` from `drawen::custom_widget` (`drawen-custom-widget`) and mount with `into_widget()`; use `ComponentBuilder`/`BindingBag` for typed stratagem components — see [CUSTOM_WIDGET.md](CUSTOM_WIDGET.md) |
| `button.on_click(...)` | `button.activated().subscribe(...)`, keep the `Subscription` |
| `Text::new("hello")` | `Text::styled("hello", TextStyle::new(px, color))`, or `Text::new(prepared_layout)` |
| `use drawen::TextStyle` | `TextStyle` is in `drawen::render`; `TextLayout` and shapers are there too |
| `text.set_text("...")` on a pre-shaped label | `Text::styled`/`Text::wrapping` have `set_text` and a bindable `text()` property; pre-shaped `Text::new(layout)` is fixed |
| `label.text = state.label` | `runtime.bind_layout(&label.text().expect("styled text"), &state.label)` — text changes the label's size; capture the property before appending |
| React hooks, `use_state`, virtual DOM | Plain Rust state; retained widgets are updated explicitly |
| `Widget::new().build()` | Widgets are values appended with `UiRuntime::append_child` |
| CSS sibling selectors, keyframes, media queries | DSS has descendant and child combinators, structural and custom states, and the node properties `transition`, `elevation`, and `opacity`; no keyframes or sibling combinators |
| `signal.connect` from any thread | `Signal::subscribe` on the UI thread, returns `drop`-based `Subscription` |
| A `Signal<T>` that stores a value | `Signal` is value-less; `Property<T>` stores a value and emits `changed` |
| Calling `rfd::FileDialog` directly in app code | Use `WindowApplication::attach_file_dialog` and `FileDialog` / `FileDialogOptions` — see [PLATFORM_AND_INPUT.md](PLATFORM_AND_INPUT.md) |
| Building a custom global drag bus | Use `EventContext::start_drag_with_preview`, `DragPayload`, and `Widget::on_drag_over`/`on_drop` — see [PLATFORM_AND_INPUT.md](PLATFORM_AND_INPUT.md) |
| Manually calling `p.set(f(p.get()))` or hand-wiring derived properties | Use `Property::update`, `Property::map`, `Property::combine`, `Signal::subscribe_once`, and `batch` |
| `button.enabled = state.is_valid` | `runtime.bind(&button.enabled(), &state.is_valid)`, keep the `Binding` |
| `checkbox.checked = state.agreed` | `runtime.bind(&checkbox.checked(), &state.agreed)`; `Switch::checked()` too |
| `slider.value = state.volume` | `runtime.bind(&slider.value(), &state.volume)`; copies are clamped to the range |
| Reading a slider value | `slider.value().get()` (`value()` returns `Property<f32>`); `minimum()`/`maximum()` stay `f32` |
| `progress.value = state.fraction` | `runtime.bind(&bar.progress(), &state.fraction)`; copies are clamped to `0.0..=1.0` |
| `expander.open = state.open` | `runtime.bind_layout(&expander.expanded(), &state.open)` — expanding changes geometry |
| `tabs.selected = state.tab` | `runtime.bind_layout(&tabs.selected(), &state.tab)`; `SegmentedControl`/`Dropdown` use `bind` |
| Reading a selection | `tabs.selected().get()` returns `Option<usize>`; an out-of-range binding copy resolves to `None` |
| `spinner.progress = state.fraction` | `runtime.bind(&spinner.progress(), &state.fraction)`; `Property<Option<f32>>`, `None` is indeterminate |
| `radio_group.selected = state.choice` | `runtime.bind(&group.selected(), &state.choice)`; `Property<Option<T>>`, `changed()` fires on every `set_selected` |
| `viewer.zoom = state.zoom` | `runtime.bind_layout(&viewer.zoom(), &state.zoom)` — zoom changes geometry; call `with_zoom_range` before binding |
| `splitter.ratio = state.ratio` | `runtime.bind_layout(&splitter.ratio(), &state.ratio)` — the ratio sets the pane sizes |
| `field.text = state.name` | `runtime.bind_layout(&field.text(), &state.name)`, or `bind_two_way_layout` to flow user edits back into state; `TextEdit::text()`, `Autocomplete::query()`, `CommandPalette::query()` too. User edits keep the caret; an external write resets it |
| Two-way text state | Two opposite `bind`s converge (equal writes are silent); no `bind_from` or reactive graph |
| `view.offset = state.scroll` | `runtime.bind_layout(&view.offset(), &state.scroll)`; `ListView`, `VirtualList`, `VirtualTable` too. Kept `>= 0`; the content upper bound is clamped at layout. `VirtualListHandle` commands write the same property |
| `std::thread::spawn` that captures a widget | `drawen::tasks::TaskPool` + `UiDispatcher`; workers own plain data |
| A SQL query in a click handler or `paint` | `drawen-sql` on a `drawen::tasks` worker; deliver `QueryModel` snapshots, never a `Database`, to the UI thread |
| A throwaway database for tests or prototypes | `drawen_sql_gluesql::GlueDriver` with `ConnectOptions::new(":memory:")`; it is pure Rust and needs no service |
| An audio widget with its own timer | `AudioPlayer` + `MediaSession`; audio is part of the media session, not a second clock |
| `drawen::MediaDirector` by default | Enable the `director` feature; `AudioPaleoSession` needs `audio` |
| `Video` after `--no-default-features` | Enable `media`; `drawen-widgets` also gates media widgets behind `media` |
| A dropdown that expands inside its parent | `Dropdown` floats its list through the overlay layer; append `dropdown.popup()` as its single child |
| `tooltip.attach(widget)` | `Tooltip` is a one-child container; append the anchor as its child |
| `popover.set_content(...)` | `Popover` has exactly two children: anchor first, floating content second |
| `menu.add_item(...)` | `Menu::new([MenuEntry::item("...")])`, placed in a `Popover` content slot |
| Hand-built context menu | `ContextMenu` with a target child and a `Menu` child; right-click floats the menu at the pointer, and selectable targets (`VirtualList`, `VirtualTable`, `TreeView`, `TreeTable`, `LogView`) first select the row under the press |
| A centered modal dialog | `Modal` + `Dialog`; the runtime adds the scrim, input blocking, and focus trap |
| `dialog.show()` that also lays out | `ModalHandle::open()`, then `runtime.invalidate_layout()`; focus after the next layout |
| A searchable command palette | `Modal` + `CommandPalette::new([PaletteCommand::new("...")])`; `executed(index)` dismisses the modal |
| Transient corner notifications | `ToastHost` + `ToastHandle::show(Toast::new("..."))`; cards paint above the tree and expire on their own |
| OS-level notification outside the window | `Notifier` installed via `attach_notifier`; `show(SystemNotification::new(...).with_id(...))`, clicks arrive as `WindowEvent::Notification` |
| A primary action plus a dropdown | `SplitButton::new("Save")` with one `Menu` child; `activated()` runs the action, the arrow floats the menu |
| Copyable read-only text | `Text::styled("...", style).selectable()`; drag, double-click, or Shift+arrows to select, Ctrl+C copies, the text is never edited |
| A numeric field with steppers | `NumberInput::new().with_range(min, max).with_step(s)`; `value()` is a `Property<f64>`, arrows and steppers step, Enter commits |
| An interval with two thumbs | `RangeSlider::with_value(min, max, lo, hi)`; `value()` is a `Property<(f32, f32)>`, thumbs stop at each other, arrows select and step |
| A hierarchical tree with selection | `TreeView::new().with_roots(vec![TreeNode::new(id, label).child(...)])`; `selected()` is a `Property<Option<String>>` of node ids, twisties expand, Enter/double-click activates |
| A calendar date picker | `DatePicker::with_month(y, m).with_value(Date::new(y, m, d)?)`; `selected()` is a `Property<Option<Date>>`, header arrows and PageUp/PageDown page months, no platform clock |
| An editable combobox / mention picker | `Autocomplete::new([...])` with its `popup()` appended as the single child; `selected(index)` commits, `with_caret_anchor(true)` for mentions. Enter accepts the highlight (or an unambiguous closed query), Tab accepts the highlight and moves focus on |
| A chat timeline with wrapped messages | `VirtualList::new(source, estimate).with_variable_heights(true)`; stable `row_key`, `VirtualListHandle::anchor_prepended(count)` when history loads above |
| A virtualized table with columns | `VirtualTable::new(source, vec![TableColumn::new("Name", 240.0), ...])`; `TableColumn` is the facade alias for table column metadata, while `Column` stays the vertical layout container |
| A sortable, editable data table | `VirtualTable` headers cycle sort (`sort_changed()`), dragging a boundary resizes, `TableColumn::with_pinned(true)`/`with_editable(true)` pin and edit; commits emit `cell_edited()`, `with_row_actions` emits `row_action()`. The application owns row order and writes edits back into its source |
| Flutter-style layout helpers | `Spacer`, `Center`, `AspectRatio::new(ratio)`, `Wrap`, `Grid::new(columns)`; plain containers, not virtualized — long data belongs in `VirtualList`/`VirtualTable` |
| A row that fills the width / splits space | `Flexible::expanded()` (append the child inside) or `Spacer::expanded()`; weights via `Flexible::new().grow(..).shrink(..).basis(..)`, placement via `Row::with_justify`/`with_align`/`with_gap` — see the flex layout contract; `shrink` defaults to 0, not the CSS 1 |
| `canvas.on_paint(...)` | `Canvas::new(\|context, bounds, environment\| ...)` paints behind an optional child; `CustomPaint` is the same widget, `with_size`/`with_width`/`with_height` fix the extent |
| Hand-built empty/error placeholders | `EmptyState`/`ErrorState` with `with_title`/`with_message` and one optional action child centered below |
| Manual label/error stacks | `Form` stacks `FormField`s; `FormField::with_label`/`with_hint`/`with_required`, `error()` is a `Property<Option<String>>` bound with `bind_layout` |
| `plot.set_data(points)` | `Plot::new().with_series(PlotSeries::points(...))`; retained updates go through `PlotHandle::set_series` + `runtime.invalidate_layout()` |
| `plot.view = state.window` | `runtime.bind_layout(&plot.view(), &state.window)` — tick labels are shaped in layout; `PlotView` writes are normalized |
| Hover readout text inside a plot | `plot.cursor_moved()` emits `Option<(f64, f64)>`; present the values in your own text widget |
| An inline trend line | `Sparkline::new(values).with_area(true)`; no axes or interaction, `SparklineHandle::set_values` replaces samples |
| A bar chart or histogram | `BarChart::new(vec![Bar::new("label", value)])`, `Histogram::new(values, bins)`; `selected()` is `Property<Option<usize>>`, `changed()` fires on user picks only |
| A side navigation menu | `Sidebar`/`NavigationRail` with `NavigationItem::new(id, label)`; `selected()` is `Property<Option<String>>` of ids, `changed()` fires on user picks only, `set_items` prunes a vanished selection |
| Master-detail with a draggable divider | `NavigationSplitView`: child 0 is the master, child 1 the detail; `sidebar_width()` is a clamped `Property<f32>` (`bind_layout`), `resized()` fires only on user resizes (drag, keyboard, accessibility) |
| A breadcrumb trail | `Breadcrumbs::new().with_items(vec![BreadcrumbItem::new(id, label)])`; the last item is the current page (not clickable), `navigated()` emits ancestor ids, `overflow()` the ellipsis click |
| A step indicator that advances itself | `Stepper::step_clicked()` is intent only — bind `current()` and let the application validate. `Wizard` shows one page child at a time; drive it with `WizardHandle::next`/`back`, `finished()` fires on next at the last step |
| Page numbers for a long list | `Pagination::new().with_total_items(n).with_page_size(k)`; `current()` is a zero-based `Property<usize>` (`bind_layout`), `page_changed()` fires on user navigation only |
| A bottom status line | `StatusBar`: child 0 is the left group, child 1 the right group (further children hidden); fills the width, hit-test transparent |
| An edge-anchored modal panel | `Drawer::new(DrawerEdge::Left)` or `BottomSheet::new()`; `DrawerHandle` mirrors `ModalHandle`, with the same scrim, input blocking, and focus trap as `Modal` |
| A dropdown with checkboxes | `MultiSelect::new([...])`; `selected()` is a `Property<Vec<usize>>` sorted, deduplicated, and pruned on every write; the list expands inline, not as an overlay |
| Pill tokens and a tag editor | `Chip::new(label).with_selectable(true).with_removable(true)`; `TagInput` commits tokens on Enter/comma, `tags()` is a `Property<Vec<String>>` (`bind_layout`), trimmed and deduplicated |
| A time-of-day spinner | `TimePicker::with_time(Time::new(h, m)?)`; `time()` is a `Property<Time>`, `with_minute_step` clamps 1..59, no platform clock |
| A start–end date calendar | `DateRangePicker`; `range()` is a `Property<Option<(Date, Date)>>` normalized so start never follows end; two picks complete a range, Escape cancels the anchor |
| A color editor with alpha | `ColorPicker` (SV square, hue/alpha strips, hex field, palette); `color()` is a clamped `Property<Color>`; `ColorSwatch` previews alpha over a checkerboard |
| A star rating | `Rating::new().with_max(n).with_half_steps(true)`; `value()` is clamped and quantized on every write; stars are procedural rasters — the embedded font has no star glyphs |
| A debounced search input | `SearchField` (a dedicated widget, not a `TextField` variant); `query()` is a `Property<String>`, `debounced()` fires after silence, `submitted()` on Enter, `cleared()` on ×/Escape |
| A gradient or pattern behind content | `Background::new().with_linear_gradient(angle, stops)` / `.with_radial_gradient(stops)` / `.with_pattern(PatternKind::Dots, fg, bg, spacing)`; paints behind a child, hit-test transparent; gradients are native full-resolution paint, patterns use a cached raster with a byte budget |
| A hierarchical table with expandable rows | `TreeTable::new(columns, vec![TreeTableRow::new(id, cells).with_parent(parent)])`; flat rows with stable ids, `selected()` is `Property<Option<String>>`, `toggled()`/`activated()` report user intent |
| A property inspector | `PropertyGrid` (alias `Inspector`) over `PropertyEntry::new(id, label, PropertyValue::…)`; the typed value picks its editor, `changed()` fires on user edits only — the application owns the model |
| A log console | `LogView` (alias `ConsoleView`); `LogViewHandle::push(LogEntry::new(level, message))`, capacity trims the oldest, `min_level()`/`query()` filter at layout, timestamps are application-formatted strings |
| A diff of two texts | `DiffView::new(old, new)`; bounded Myers line diff with a replace-block fallback, `mode()` is a bindable `DiffMode`, `stats()` counts added/removed/unchanged |
| Rendered Markdown | `MarkdownView::new(source)`; a modest subset, links emit user-only `link_activated(url)` — the application navigates; no text selection |
| Syntax-highlighted code | `CodeView::new(source).with_language(CodeLanguage::Rust)`; virtualized rows with line numbers, `language()` is bindable, Ctrl+C copies the selected line |
| Emitting a signal from `advance_animation` | Forbidden — animation ticks must not run application code. Queue the delivery and flush it from `Widget::deliver_deferred` at a frame boundary (the `SearchField` debounce idiom) |
| `padding: 12.0` and `gap: 16.0` in layouts | `theme.spacing_md()` / `theme.spacing_lg()`; `spacing_xs..xl` derive from `spacing()`, so one token rescales the family |
| A hand-tuned `Color::rgba(0, 0, 0, 0.4)` shadow at +2 px | `context.draw_elevation(bounds, corners, elevation, theme.shadow_color())` — three analytic layers, per-corner, tinted |
| `card.shadow = true` or a hand-tuned box shadow | `Card::with_elevation(6.0)`, DSS `elevation: 6px`, or `elevation_tint` + `draw_elevation` in custom paint |
| A per-widget `Instant` for hover or animation | `context.transition()` (advanced by the runtime) and `Widget::advance_animation(delta, settle)` + `is_animating()`; `Easing`/`Spring`/`Progress` are clock-free data |
| An `ease-in-out` polynomial written by hand | `Easing::EASE_IN_OUT` or `Easing::cubic_bezier(...)`; the default is `SMOOTH` (`MICRO`) |
| A grey-to-white gradient interpolated in sRGB | `Gradient::with_space(GradientSpace::Oklab)`; sRGB stays the byte-identical default |
| An icon font or bundled PNG toolbar glyphs | `Icon::new(IconName::Plus)` — procedural, no font, raster, or cache; color follows DSS `color` |
| `backdrop-filter: blur(...)` in a stylesheet | DSS has no backdrop property; override `Theme::backdrop_blur()` (default `0.0` disables it) |
| `text.set_letter_spacing(1.2)` on headings | `TextStyle::with_tracking(Tracking::Wide)` scales with the label; cap-height centering and the 4-point grid are opt-in too |

## The flex layout contract

`Row` and `Column` share one free-space distribution contract. The default is
the natural layout: children are measured along an unbounded main axis, and the
container is the sum of child main sizes and the largest cross size. Flex is
opt-in per child and per container; without it the result is byte-for-byte the
natural layout.

- A child declares `FlexParams` through `Widget::flex_params` (default
  `FlexParams::NONE`). The ergonomic way is the `Flexible` wrapper — append the
  real child inside it: `Flexible::new().grow(1.0).shrink(1.0).basis(px)`.
  `Flexible::expanded()` is `grow = 1`; `Spacer::expanded()` declares the same
  grow without a wrapper.
- The container reads parameters with `LayoutContext::child_flex(index)`; no
  downcast and no node-level layout fields.
- On a bounded main axis, `free = available - sum(bases) - gaps`, where a basis
  is the explicit `basis` or the natural measured main size.
  - `free > 0`: every child with `grow > 0` receives `free * grow / sum(grow)`
    extra and is re-measured tight at its resolved main size (text reflows).
  - `free < 0`: every child with `shrink > 0` loses
    `overflow * (shrink * basis) / sum(shrink * basis)`, clamped at zero.
    **`shrink` defaults to 0** (opt-in), not the CSS 1: an overflowing
    container keeps natural child sizes and clamps itself, exactly as before.
  - An unbounded main axis ignores grow/shrink; an explicit basis still fixes
    the slot's main size.
- Leftover space that no grow consumed goes to `with_justify`
  (`JustifyContent::Start` default, `Center`, `End`, `SpaceBetween`,
  `SpaceAround`, `SpaceEvenly`).
- `with_align` (`AlignItems::Start` default, `Center`, `End`, `Stretch`)
  positions children on the cross axis; `Stretch` re-measures children tight
  at the bounded cross extent.
- `with_gap` inserts fixed gaps between children; DSS `spacing` overrides the
  builder value. Gaps count into the free-space sum.
- Container size: with any grow/shrink or a non-`Start` justify on a bounded
  main axis the container fills the available main extent; otherwise it stays
  the natural sum. The cross extent is the largest child, or the bounded cross
  extent under `Stretch`.

## Q&A

### "Make me a window with a button."

Copy [`minimal_window.rs`](../crates/drawen/examples/minimal_window.rs). The
essential shape is:

```rust
let mut runtime = UiRuntime::new(root);
let button = runtime.append_child(runtime.root(), Button::new())?;
runtime.append_child(button, Text::styled("Save", TextStyle::new(16.0, Color::BLACK)))?;
runtime.layout(Constraints::tight(size)?)?;
```

Then implement `WindowApplication`: `window_options`, `window_event`, and
`redraw`. Do not add a second event loop or a background thread that mutates the
runtime.

### "Why doesn't `Button::new()` take text?"

`Button` is a clickable single-child surface. The child is arbitrary content:
`Text`, `Row`, an icon, a spinner, or a composed widget. This is composition,
not an omission. Put labels in the child; put padding, border, hover, pressed,
and focus styling on the button.

### "I keep repeating the same composed widget."

Declare a [`Stratagem`](STRATAGEM.md) once and place cheap `Gem` values:

```rust
let mut slots = Slots::new();
let label = slots.add("label", String::from("Save"));
let save_button = Stratagem::new("save-button", slots, move |context| {
    let label = context.slot(&label)?; // String, inferred from the typed key
    let button = context.append(Button::new())?;
    context.append_to(button, Text::styled(label, TextStyle::new(16.0, Color::BLACK)))?;
    Ok(button)
});

let placed = runtime.place(toolbar, save_button.gem())?;
let forked = runtime.place(toolbar, save_button.gem().fork(&label, String::from("Save as…")))?;
```

A gem is a value holding the recipe plus fork overrides; `UiRuntime::place`
expands it into ordinary widgets once. `Slots::add` returns a typed
`SlotKey<T>`: reads and forks through keys are compile-time checked, string
names remain a dynamic escape hatch validated at placement. Heavy slot data
is read with `context.slot_rc` (shared `Rc<T>`, no clone); a `Property` slot
is read at expansion and becomes reactive only when the recipe binds it and
keeps the `Binding` alive. Recipes expose per-instance signals through
`context.set_output(...)`, read back with `placed.output::<T>()`;
`stratagem.slots()` introspects names and types. There is no live
re-templating and no second widget tree. See [STRATAGEM.md](STRATAGEM.md) and
[`stratagem_app.rs`](../crates/drawen/examples/stratagem_app.rs).

### "Add application state and update the UI."

Use `Rc<RefCell<State>>` for shared model state, a widget signal to mutate it,
and one redraw path. The canonical runnable example is
[`stateful_app.rs`](../crates/drawen/examples/stateful_app.rs). A state signal
handler should set a dirty flag; the event loop calls `invalidate_paint()` and
returns `WindowAction::RequestRedraw`. Call `invalidate_layout()` only when
geometry changes. When only one widget or region changed, prefer
`invalidate_paint_for(id)` / `invalidate_rect(rect)` so the backend repaints
just that area, and forward `runtime.frame_damage()` from
`WindowApplication::frame_damage` (see [PERFORMANCE.md](PERFORMANCE.md)).

Do not invent a reactive dependency graph, hooks, or a global store. A
`Signal<T>` is a synchronous notification channel, not an observable framework.
For a direct state-to-widget link, use `Property<T>` and `UiRuntime::bind`: a
one-way synchronous copy that invalidates paint, not a dependency graph. Drawen
does **not** track dependencies automatically: reading `prop.get()` inside
`paint` or `layout` subscribes nothing. You explicitly `watch` / `watch_layout`
a property (or `bind` it) to declare that it affects the output. See
[RECIPES.md](RECIPES.md#13-property-bindings) and
[`bound_app.rs`](../crates/drawen/examples/bound_app.rs).

### "Bind a widget property to application state."

Store the state in a `Property<T>` and bind the widget's property to it before
or after appending the widget:

```rust
let is_valid = Property::new(false);
let button = Button::new();
let enabled = button.enabled();
let button = runtime.append_child(runtime.root(), button)?;
let binding = runtime.bind(&enabled, &is_valid);
// keep `binding` alive; later, from any UI-thread code:
is_valid.set(true);
```

`bind` copies the current value once, then follows every source change and
wakes redraws through `take_redraw_request`. Keep the returned `Binding` like a
`Subscription`. Equal writes are silent, so chains and cycles converge.
`bind_two_way(a, b)` is sugar for two opposite one-way binds merged into a
single `Binding` — `b`'s value wins at setup, then each side follows the other
— and `bind_two_way_layout` is the layout form; keep the returned binding alive
(or pass it to `runtime.retain(...)` / `runtime.retain_for(node, ...)`). The
cycle converges through equal-write deduplication, a normalizing widget property
pulls state to the normalized value, and user edits keep the caret because the
equal copy back is a no-op. For intent-driven flows, forward or subscribe to the
widget signal (`signal.forward_to(&property)` / `forward_map`) and write the
property explicitly instead. Use `bind_layout` when the target participates in
layout, and `runtime.watch(&property)` for state a custom widget reads at paint
time.

### "Move a widget to another container."

```rust
// Insert at a position instead of appending (index is clamped):
let banner = runtime.insert_child(root, 0, Banner::new())?;
// Reparent or reorder a whole subtree; handles, focus, and bindings survive:
runtime.move_child(panel, other_column, 0)?;
```

`move_child` detaches the subtree first, so `index` names the position in the
final child list — moving within one parent reorders. Every `WidgetId` inside
the subtree stays valid, a focused widget keeps focus, and bindings keep
working because they address properties, not tree positions. Moving the root,
moving into the subtree itself (a cycle), or moving a runtime-managed overlay
root fails with an error; close and reopen overlays instead.

### "Can I update the UI from another thread?"

No. The widget tree is UI-thread-only. Run decoding, parsing, or computation on
a `drawen::tasks::TaskPool` worker, then deliver owned data through a
`drawen::tasks::UiDispatcher` and apply it from `window_event` (the native
adapter wakes the loop through `WindowApplication::attach_waker`),
`next_frame_in`, or a widget animation tick. Never hold a `UiRuntime`, `Widget`,
`Signal`, or `Subscription` across threads.

### "Let an LLM agent see and drive the app without screenshots."

Enable the facade's `agent` feature (or `agent-serve` for the TCP endpoint)
and use `drawen::agent`. `Agent::observe` renders the runtime's semantic tree
as compact text or JSON; `Agent::execute` applies typed commands through the
same accessibility and input paths a human uses, and every reply carries a
fresh snapshot. Snapshots are bounded (`total`/`truncated`); observe subtrees
with `{"op":"observe","target":<id>}` when the tree is large, and use
`advance`/`wait_until_idle` to settle animations before judging a result.
`AgentServer::bind` serves JSON lines on loopback; drain it on the UI thread
once per event-loop turn, exactly like a `UiDispatcher`. Do not screenshot the
window or synthesize OS input for this — the semantic tree is the observation
channel. See [AGENT.md](AGENT.md).

### "Add a stylesheet."

Use `UiEnvironment::from_dss(theme, source)` and
`UiRuntime::with_environment`. Attach identity with
`Styled::new(widget).with_id(...)` and `.with_class(...)`. The runtime adds
`:hover` and `:focus`. Application states such as `:invalid` or `:dirty` are
custom pseudo-classes: any unrecognized name parses as
`PseudoClass::custom(name)`. DSS is not full CSS: no sibling combinators, media
queries, keyframes, or animations. See
[RECIPES.md](RECIPES.md#4-a-stylesheet-with-dss) and [DSS.md](DSS.md).

### "Style a widget from application state."

Restyle a mounted node without rebuilding it: the runtime's style setters are
additive over the widget's own `Styled` metadata and survive `move_child`.

```rust
// DSS: field.error { border: 1px solid #ff0000; }
runtime.add_class(field, "error")?; // state became invalid
runtime.remove_class(field, "error")?; // state healed
runtime.set_state(field, PseudoClass::custom("dirty"), true)?; // :dirty
```

`set_classes` replaces the runtime class set, `set_style_id` overrides the
`#id`, `set_state` toggles any pseudo-class, and `set_style_target` applies
bulk metadata. Equal writes return `Ok(false)` and stay silent; real changes
invalidate layout because DSS rules may size widgets. Bind a state property
and call the setters from a subscription, or call them directly from event
handlers — no node recreation, no custom widget.

### "Add a tooltip or a dropdown menu."

Do not expand the menu inside the parent. `Tooltip` and `Popover` use the
runtime's anchored overlay layer, which flips and clamps against the window
edges and paints above the rest of the tree.

```rust
let tooltip = runtime.append_child(runtime.root(), Tooltip::new("Refresh"))?;
let button = runtime.append_child(tooltip, Button::new())?;

let menu = Menu::new([
    MenuEntry::item("Duplicate").with_shortcut("Ctrl+D"),
    MenuEntry::separator(),
    MenuEntry::item("Move to trash").disabled(),
]);
let popover = runtime.append_child(
    runtime.root(),
    Popover::new().with_trigger(PopoverTrigger::Primary),
)?;
let anchor = runtime.append_child(popover, Button::new())?;
let panel = runtime.append_child(popover, menu)?; // child 1 floats
```

`Tooltip` takes one child (the anchor). `Popover` takes exactly two: anchor,
then floating content. `Menu` supplies data-driven rows and emits
`selected(index)`; selecting a row also dismisses the surrounding overlay. Light
dismissal (outside primary click, Escape, focus loss) is on by default. See
[RECIPES.md](RECIPES.md#8-tooltips-popovers-and-floating-menus).

### "Make a modal dialog."

Use `Modal` as a zero-size host and `Dialog` as the visible panel. The runtime
centers the panel, paints a themed scrim behind it, blocks pointer input to the
tree behind it, and traps sequential focus inside it.

```rust
let modal = Modal::new();
let handle = modal.handle();
let modal = runtime.append_child(runtime.root(), modal)?;
let dialog = runtime.append_child(modal, Dialog::new())?;
let content = runtime.append_child(dialog, Column::new())?;
// title, body, and an action row of buttons inside `content`
```

`handle.open()` / `handle.close()` change the state and emit `opened()` /
`closed()`, but do not lay out. Call `runtime.invalidate_layout()` afterwards,
and move focus into the dialog only after the next layout pass. Escape, a click
on the scrim, or focus loss closes a light modal; pass
`.with_dismiss(DismissPolicy::None)` to require an explicit button. When the
modal closes, focus returns to the widget that held it when the modal opened.
See [RECIPES.md](RECIPES.md#9-modal-dialogs).

### "Add a command palette."

Use `CommandPalette` as the single child of a `Modal`. It is data-driven like
`Menu`: it owns the query field and the filtered rows, so append no children.

```rust
let palette = CommandPalette::new([
    PaletteCommand::new("Open file").with_hint("Ctrl+O"),
    PaletteCommand::new("Save all"),
]);
let executed = palette.executed();
let palette = runtime.append_child(modal, palette)?;
```

Focus the palette after opening and laying out the modal. Typing filters by
case-insensitive substring, arrows move the active row, and Enter or a row
click emits `executed(index)` and dismisses the modal. Do not handle Escape in
application code; the runtime's light dismissal closes the modal. See
[RECIPES.md](RECIPES.md#10-a-command-palette).

### "Show a toast notification."

Append one `ToastHost` anywhere in the tree; it is zero-size and paints its
cards above everything through the floating paint pass. Show notifications
through its handle:

```rust
let host = ToastHost::new();
let handle = host.handle();
let host = runtime.append_child(runtime.root(), host)?;
// later, from a signal handler:
let _ = handle.show(Toast::new("Saved").with_tone(ToastTone::Success));
```

Invalidate paint afterwards, not layout. Toasts fade in, expire after their
duration, and remove themselves; `next_frame_in()` schedules the frames while
any toast is queued. Durations keep elapsing while the window is hidden, so
stale toasts do not pile up and appear on restore. Hovering a card pauses its
countdown; clicking its body closes it (`dismissed(id)`), and
`Toast::new(...).with_action("Undo")` adds an accent button whose click emits
`action_clicked(id)` and closes the toast. Keep toasts to status reports and at
most one short action. See [RECIPES.md](RECIPES.md#11-toast-notifications).

### "Notify the user outside the window when a message arrives."

Use the system notifier, not a widget. The winit adapter installs an OS-backed
`Notifier` through `WindowApplication::attach_notifier` (the clipboard
pattern); store it and show plain-data notifications from the UI thread:

```rust
fn attach_notifier(&mut self, notifier: Box<dyn drawen::Notifier>) {
    *self.notifier.borrow_mut() = notifier; // Rc<RefCell<Box<dyn Notifier>>>
}
// from a signal handler:
self.notifier.borrow_mut().show(
    drawen::SystemNotification::new("Alice", "Hey!").with_id("chat:alice"),
);
```

Clicking the notification restores and focuses the window (the adapter does
that) and delivers `WindowEvent::Notification(NotificationEvent::Activated {
id })`; route the id to the chat it names, invalidate paint, and return
`WindowAction::RequestRedraw`. `show` is cheap — the adapter owns the blocking
platform work on short-lived worker threads. Headless tests use
`MemoryNotifier` or `NoopNotifier`. See
[RECIPES.md](RECIPES.md#19-system-notifications) and
[`system_notifications.rs`](../crates/drawen/examples/system_notifications.rs).

### "Add a split button with a dropdown."

`SplitButton::new("Save")` takes the primary label as a string, not a `Text`
child. Append exactly one child: the floating `Menu`.

```rust
let split = SplitButton::new("Save");
let activated = split.activated();
let opened = split.opened();
let split = runtime.append_child(parent, split)?;
let menu = Menu::new([MenuEntry::item("Save as…"), MenuEntry::item("Save all")]);
let selected = menu.selected();
let menu = runtime.append_child(split, menu)?;
```

The left segment emits `activated()`; the arrow toggles the menu, which floats
below the button through the overlay layer with light dismissal. On `opened`,
invalidate layout and focus the menu after the next pass. Enter and Space always
activate the primary segment; `ArrowDown` opens the menu. Do not close the menu
from `selected` — the split button dismisses itself.
See [RECIPES.md](RECIPES.md#12-a-split-button).

### "Let the user copy text from a label."

Plain `Text` is decorative. Call `.selectable()` to opt it into read-only
selection:

```rust
let label = Text::styled("Build 2026.11.27", TextStyle::new(14.0, color)).selectable();
let label = runtime.append_child(parent, label)?;
```

The reader can drag a range, double-click a word, Shift-click to extend, press
Ctrl+C to copy, Ctrl+A to select everything, and Escape to clear. Arrow keys
move the selection focus — Shift extends from the anchor, a plain arrow
collapses to the selection edge, Home/End jump to the text ends — and honor
auto-repeat. The selection paints with the theme selection color; the text is
never edited and the widget reports a read-only, focusable label to
accessibility. Use a `TextEdit` instead when the user must change the text.

The application can also drive the selection programmatically — for example to
highlight a search match. After mounting, reach the label through
`widget_mut_as` so the change repaints:

```rust
let label = runtime.widget_mut_as::<Text>(label_id).expect("a Text label");
label.select(0..5);          // clamps to whole characters; returns whether it changed
let copied = label.selected_text(); // Option<&str>, None when empty
label.clear_selection();     // returns whether there was a selection
```

`select` clamps the range to the text and snaps it to whole UTF-8 characters,
normalizes a reversed range, and moves the anchor to the range start; an equal
write is silent. The highlight paints only for a `.selectable()` label. The
selection is widget state, not a bound property, and an external text change
clears it.

### "Show rich text with colored spans and links."

`Text::styled` and `Text::wrapping` accept `TextSpan` overrides and `TextLink`
ranges. Spans recolor (or re-font) byte ranges; links underline a range and emit
`link_activated` on click:

```rust
use drawen::{Color, Text, render::{TextSpan, TextStyle}};

let label = Text::styled("Read the docs for details", TextStyle::new(14.0, color))
    .with_spans(vec![TextSpan::colored(9..13, link_color)])
    .with_link(9..13, "https://example.com/docs");
let link_signal = label.link_activated();
let label = runtime.append_child(parent, label)?;
let _sub = link_signal.subscribe(|url| { /* the application navigates */ });
```

Spans apply when the label reshapes, so they work on `styled`/`wrapping` labels,
not a pre-shaped `Text::new(layout)`. They are widget state: after mounting, write
them through `runtime.widget_mut_as::<Text>(id)`; an equal write is silent. Links
make the label hit-testable even when it is not selectable, and a click on a link
activates it instead of starting a selection. The underline uses the label's base
color, so color the link text with a matching span. The application owns
navigation — the widget only reports the URL. A span font varies family, weight,
and style; the pixel size stays the style's size.

For inline icons, insert `\u{FFFC}` into the text and register a `TextIcon`
(an `Arc`-shared `RasterImage` plus a logical size) with `with_icons`/`set_icons`.
Shaping reserves the icon's advance for the placeholder and paints no glyph there;
the label blits the image into the slot. Icons reshape like spans, so they work on
`styled`/`wrapping` labels, and an equal write is silent.

### "Show a label that follows application state."

`Text::styled` and `Text::wrapping` expose their string as a
`Property<String>`. Capture it before appending the label and bind it with
`bind_layout` — text changes the label's size:

```rust
let status = Property::new(String::from("Idle"));
let label = Text::styled("Idle", TextStyle::new(14.0, color));
let text = label.text().expect("styled text is property-driven");
let label = runtime.append_child(parent, label)?;
let _binding = runtime.bind_layout(&text, &status);
// later, from any UI-thread code:
status.set(String::from("Done"));
```

The binding reshapes the label on the next layout pass and wakes redraws by
itself; equal writes keep the memoized shaping, and an external change clears
any read-only selection. `label.set_text("...")` writes the same property for
code that holds the widget before appending it. A label built from a
pre-shaped `TextLayout` (`Text::new`) is fixed: it has no property, and
`set_text` panics. The runnable binding shape is in
[`bound_app.rs`](../crates/drawen/examples/bound_app.rs).

### "Align, truncate, or space a label."

Typography lives on `TextStyle`, is baked into shaping, and adds no per-glyph
memory:

```rust
use drawen::render::{TextAlign, TextOverflow};

// Centered inside the wrap width:
let title = Text::styled("Report", TextStyle::new(18.0, color).with_align(TextAlign::Center));
// One line, tail replaced with an ellipsis:
let path = Text::styled(long_path, TextStyle::new(13.0, color).with_overflow(TextOverflow::Ellipsis));
// Two wrapped lines and an ellipsis:
let summary = Text::styled(
    text,
    TextStyle::new(14.0, color)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(2),
);
// Airier lines:
let body = Text::styled(text, TextStyle::new(14.0, color).with_line_height_factor(1.5));
```

The measurement contract: defaults (left, natural line height, zero spacing,
wrap) measure exactly as before — ink width, font line height. With a wrap
width, non-left alignment or clip/ellipsis makes `TextLayout::size().width()`
the wrap width; an explicit line height changes the height. `Justify`
stretches whitespace on full lines only. Ellipsis keeps the full text for
copying; clusters cover the visible prefix. See [FONTS.md](FONTS.md).

### "Shape CJK text for the right locale."

Han characters look different in Chinese, Japanese, and Korean. Set the
application locale and enable system fallback so the shaper picks the right
flavor and applies language-specific substitution:

```rust
runtime.environment_mut().use_system_fallback_fonts();
runtime.environment_mut().set_locale("ja-JP");
```

`set_locale` forwards the tag to the text shaper and bumps its generation, so
labels reshape instead of serving geometry cached under the previous locale; an
equal write is silent. `zh`/`ja`/`ko` select the Han fallback flavor; other
scripts ignore the tag. See [FONTS.md](FONTS.md#locale-aware-shaping).

### "Add a placeholder, read-only mode, or a context menu to a text input."

`TextField` and `TextEdit` share three input affordances:

```rust
let field = TextField::new()
    .with_placeholder("Search…")
    .with_read_only(false);
let read_only = field.read_only();
let menu_requested = field.context_menu_requested();
let field = runtime.append_child(parent, field)?;
let _binding = runtime.bind_layout(&read_only, &state.locked);
```

- `placeholder()` is a `Property<String>` shown in the theme's muted foreground
  while the value is empty; bind it with `bind_layout`. It never affects the
  control's size.
- `read_only()` is a `Property<bool>` distinct from `enabled`: the control stays
  focusable and selectable (caret, selection, Ctrl+C all work) while typing,
  deletion, paste, cut, and undo are blocked. DSS sees `text-field:read-only` /
  `text-edit:read-only`, and accessibility reports the read-only state.
- A secondary press places the caret (keeping a selection it lands inside) and
  emits the user-only `context_menu_requested(Point)` in local coordinates. The
  press also bubbles, so wrapping the control in `ContextMenu` opens a menu
  without extra wiring — use the wrapper or the signal, not both.

For an application-owned menu, drive the edit through the public editing API
after mounting (`widget_mut_as` invalidates layout). `UiRuntime::read_clipboard`
/ `write_clipboard` use the same clipboard the widgets use:

```rust
let field = runtime.widget_mut_as::<TextField>(field_id).expect("a TextField");
match action {
    Action::Cut => {
        if let Some(text) = field.delete_selection() {
            runtime.write_clipboard(&text);
        }
    }
    Action::Copy => {
        if let Some(text) = field.selected_text() {
            runtime.write_clipboard(&text);
        }
    }
    Action::Paste => {
        if let Some(text) = runtime.read_clipboard() {
            field.insert_text(&text);
        }
    }
    Action::SelectAll => field.select_all(),
}
```

`insert_text` and `delete_selection` emit `changed()` like user edits and are
no-ops while read-only. See [RECIPES.md](RECIPES.md#25-context-menus).

### "Add a numeric input with up/down steppers."

`NumberInput` edits a number, not free text. Give it a range and a step, then
bind its value property to state:

```rust
let input = NumberInput::new().with_range(0.0, 100.0).with_step(1.0).with_value(10.0);
let value = input.value();
let changed = input.changed();
let input = runtime.append_child(parent, input)?;
let _binding = runtime.bind(&value, &state.amount);
```

Typing keeps the text structurally numeric: one leading sign and one decimal
point, so `1.2.3` or `--5` never form. ArrowUp/ArrowDown and the stacked arrows
on the right step by `step`, PageUp/PageDown by ten steps, and the wheel steps
while focused — all clamped to the range. Enter commits the typed text, Escape
reverts, and losing focus commits. Text that does not parse yet (`-`, `1.`)
stays visible and marks the control invalid (danger border, `:invalid` DSS
state) instead of silently reverting. `value()` is a `Property<f64>` (every
write is clamped), while `changed()` fires only on user interaction. See
[RECIPES.md](RECIPES.md#15-a-number-input).

### "Let the user pick a range with two thumbs."

`RangeSlider` keeps the interval in one ordered property:

```rust
let slider = RangeSlider::with_value(0.0, 100.0, 20.0, 80.0);
let value = slider.value(); // Property<(f32, f32)>, lower <= upper always
let slider = runtime.append_child(parent, slider)?;
let _binding = runtime.bind(&value, &state.span);
```

The pointer grabs the nearest thumb and stops it at the other thumb;
`ArrowDown`/`ArrowUp` select a thumb and `ArrowLeft`/`ArrowRight` step it.
Binding copies clamp both ends and swap a reversed pair, so state can never
push an inverted interval into the widget. See
[RECIPES.md](RECIPES.md#16-a-range-slider).

### "Show a file tree the user can expand and select."

`TreeView` flattens the branches whose ancestors are expanded and addresses
selection by stable node id:

```rust
let tree = TreeView::new().with_roots(vec![
    TreeNode::new("src", "Source").child(TreeNode::new("main", "main.rs")),
]);
let selected = tree.selected(); // Property<Option<String>>
let tree = runtime.append_child(parent, tree)?;
let _binding = runtime.bind_layout(&selected, &state.current_node);
```

Click a twisty to expand or collapse (`toggled()`), click a row to select
(`changed()`), double-click or press Enter to open (`activated()`). Arrow keys
navigate, expand, and collapse; ids survive structure changes, so bind the id
property rather than row indices. See
[RECIPES.md](RECIPES.md#17-a-tree-view).

### "Let the user pick a date from a calendar."

`DatePicker` shows one month at a time and never reads the platform clock, so
give it the initial date yourself:

```rust
let picker = DatePicker::with_month(2026, 11)
    .with_value(Date::new(2026, 11, 27).expect("valid date"));
let selected = picker.selected(); // Property<Option<Date>>
let picker = runtime.append_child(parent, picker)?;
let _binding = runtime.bind(&selected, &state.deadline);
```

Click a day or press Enter on the cursor to select (`changed()`); header arrows
and PageUp/PageDown page months; arrow keys walk days and weeks across month
boundaries. `Date::new` validates leap years and formats as `YYYY-MM-DD`. For a
dropdown field, host the picker in a `Popover`. See
[RECIPES.md](RECIPES.md#18-a-date-picker).

### "Show a data table the user can sort and edit."

`VirtualTable` virtualizes rows and reports intent; the application owns the
data, the row order, and the write-back:

```rust
let table = VirtualTable::new(source, vec![
    TableColumn::new("Name", 240.0),
    TableColumn::new("Size", 90.0).with_editable(true),
]);
let _sort = table.sort_changed().subscribe(move |sort| {
    reorder_rows(sort); // Option<TableSort>; None clears the sort
    runtime.invalidate_layout();
});
let _edit = table.cell_edited().subscribe(move |(row, column, text)| {
    write_cell(*row, *column, text);
    runtime.invalidate_layout();
});
```

Clicking a sortable header cycles ascending, descending, unsorted; dragging a
header boundary freezes widths and enables horizontal scroll (Shift+wheel);
`with_pinned(true)` keeps a column at the left edge. Double-click or Enter on
an editable cell opens the inline editor (Enter commits, Escape cancels).
`with_row_actions(vec!["Delete".into()])` adds hover actions emitting
`row_action()`. See [RECIPES.md](RECIPES.md#26-a-data-table).

### "Add side navigation with a resizable content pane."

```rust
let sidebar = Sidebar::new().with_items(vec![
    NavigationItem::new("books", "Books"),
    NavigationItem::new("authors", "Authors"),
]);
let _nav = sidebar.changed().subscribe(move |id| {
    show_page(id.as_deref()); // user-only; Option<String> of ids
});
let split = NavigationSplitView::new();
let split = runtime.append_child(root, split)?;
let sidebar = runtime.append_child(split, sidebar)?; // child 0: master
let detail = runtime.append_child(split, content)?;  // child 1: detail
let _binding = runtime.bind_layout(&split.sidebar_width(), &state.width);
```

User resizes — pointer drag, Left/Right arrows on the focused split view, or
accessibility — write `sidebar_width()` and emit `resized()`; the
application persists the width. `NavigationRail::with_labels(false)` is the
compact glyph-only variant. For a path trail use `Breadcrumbs`
(`navigated()`/`overflow()`), for paged data `Pagination` (`page_changed()`),
and for the bottom line `StatusBar` (left group first, right group second).
See [RECIPES.md](RECIPES.md#27-navigation-sidebar-rail-and-split-view).

### "Show a wizard with step validation."

```rust
let stepper = Stepper::new([StepperStep::new("Account"), StepperStep::new("Review")]);
let _jump = stepper.step_clicked().subscribe(move |index| {
    if step_is_valid(*index) { state.step.set(*index); } // intent only
});
let wizard = Wizard::new();
let handle = wizard.handle(); // capture before appending
let wizard = runtime.append_child(parent, wizard)?;
runtime.append_child(wizard, page_account)?; // one child per step
runtime.append_child(wizard, page_review)?;
let _b1 = runtime.bind(&stepper.current(), &state.step);
let _b2 = runtime.bind_layout(&wizard.current(), &state.step);
```

`Wizard` lays out only the current page and hides the rest. Back/Next buttons
call `handle.back()`/`handle.next()` then `runtime.invalidate_layout()`;
`next` on the last step emits `finished()`. The stepper never advances itself —
the application validates before writing the shared step state. See
[RECIPES.md](RECIPES.md#29-a-stepper-and-a-wizard).

### "Open a drawer or bottom sheet."

```rust
let drawer = Drawer::new(DrawerEdge::Left);
let handle = drawer.handle();
let drawer = runtime.append_child(root, drawer)?;
let panel = runtime.append_child(drawer, Box::new())?; // child owns its surface
// from a button handler:
handle.open();
runtime.invalidate_layout();
```

`Drawer` and `BottomSheet` are modal overlays like `Modal`: themed scrim, input
blocking, focus trap, and focus restore, but the panel hugs a window edge
instead of centering. Left/right panels span the viewport height, top/bottom
the full width. Light dismissal (scrim click, Escape, window focus loss) closes
them by default. See [RECIPES.md](RECIPES.md#32-drawers-and-bottom-sheets).

### "Plot a function and let the user pan and zoom."

```rust
let plot = Plot::new()
    .with_series(PlotSeries::function(|x| x.sin()).with_label("sin"))
    .with_view(PlotView::new(-6.0, 6.0, -1.5, 1.5));
let view = plot.view();      // Property<PlotView>, normalized writes
let handle = plot.handle();  // replace series on the retained widget
let plot = runtime.append_child(parent, plot)?;
let _binding = runtime.bind_layout(&view, &state.window);
```

Drag pans, the wheel zooms around the pointer (Shift x only, Control y only),
arrows pan, `+`/`-` zoom, and `Home` resets. `view_changed()` fires on user
interaction only; `cursor_moved()` emits data coordinates for your own readout
text. After `handle.set_series(...)`, call `runtime.invalidate_layout()`.
`PlotSeries` also paints `scatter` markers, `area` / `area_function` fills, and
`bubble` triples scaled by weight. For compact trends use `Sparkline`, for
categories `BarChart`, for distributions `Histogram` — their `selected()` is a
`Property<Option<usize>>`. See
[RECIPES.md](RECIPES.md#20-plots-and-analytics-widgets).

### "Let the user pick several options or edit tags."

```rust
let multi = MultiSelect::new(["Red", "Green", "Blue"]);
let selected = multi.selected(); // Property<Vec<usize>>, normalized writes
let multi = runtime.append_child(parent, multi)?;
let _binding = runtime.bind(&selected, &state.colors);

let input = TagInput::new().with_placeholder("Add tag…");
let tags = input.tags(); // Property<Vec<String>>, trimmed and deduplicated
let input = runtime.append_child(parent, input)?;
let _binding = runtime.bind_layout(&tags, &state.tags); // size changes with tags
```

`MultiSelect` expands its checkbox list inline; `changed()`
fires on user toggles only. `TagInput` commits the pending text on Enter or
comma, Backspace on an empty editor removes the last tag. For standalone
tokens use `Chip::new(label).with_selectable(true).with_removable(true)` —
`toggled()` and `removed()` are intent; the application owns the tree. See
[RECIPES.md](RECIPES.md#33-a-multi-select) and
[RECIPES.md](RECIPES.md#34-chips-and-a-tag-input).

### "Let the user pick a time or a date range."

```rust
let picker = TimePicker::with_time(Time::new(9, 30).expect("valid time"))
    .with_minute_step(5);
let time = picker.time(); // Property<Time>, clamped on every write
let _binding = runtime.bind(&time, &state.alarm);

let range = DateRangePicker::with_month(2026, 11);
let stay = range.range(); // Property<Option<(Date, Date)>>, start <= end
let _binding = runtime.bind(&stay, &state.stay);
```

Neither widget reads the platform clock — supply initial values yourself.
`TimePicker` steps the active hour/minute column with arrows, wheel, or typed
digits. `DateRangePicker` completes a range on the second pick (swapping ends
when needed); Escape cancels a pending anchor. Host either in a `Popover` for
a dropdown field. See [RECIPES.md](RECIPES.md#35-a-time-picker) and
[RECIPES.md](RECIPES.md#36-a-date-range-picker).

### "Let the user pick a color or rate something."

```rust
let picker = ColorPicker::new(); // SV square, hue/alpha strips, hex, palette
let color = picker.color();      // Property<Color>, components clamped 0..1
let _binding = runtime.bind(&color, &state.tint);

let rating = Rating::new().with_max(5).with_half_steps(true).with_value(3.5);
let value = rating.value(); // Property<f32>, clamped and quantized
let _binding = runtime.bind(&value, &state.score);
```

`ColorPicker`'s hex field accepts `RRGGBB`/`RRGGBBAA` (Enter commits, Escape
reverts); HSV conversion preserves the hue of grays. `ColorSwatch::new(color)`
previews alpha over a checkerboard. `Rating`'s stars are procedural rasters
(the embedded font has no star glyphs) with a budgeted cache; both widgets
expose `cache_stats()`. `changed()` fires on user interaction only. See
[RECIPES.md](RECIPES.md#37-a-color-picker-and-swatch) and
[RECIPES.md](RECIPES.md#38-a-star-rating).

### "Search as the user types without flooding my handler."

```rust
let field = SearchField::new().with_debounce(Duration::from_millis(300));
let query = field.query(); // Property<String>, line breaks stripped
let _quiet = field.debounced().subscribe(move |q| run_search(q.clone()));
let _enter = field.submitted().subscribe(move |q| run_search(q.clone()));
let _clear = field.cleared().subscribe(move |old| log_clear(old.clone()));
let field = runtime.append_child(parent, field)?;
let _binding = runtime.bind(&query, &state.query);
```

`SearchField` is a dedicated widget, not a `TextField` variant: `changed()`
fires per keystroke, `debounced()` after the query stays quiet, `submitted()`
on Enter, `cleared()` on the × button or Escape (with the previous text).
Submitting or clearing cancels a pending debounce. The timer runs through
`advance_animation`, which must not emit application signals: the widget
queues the delivery and the runtime flushes it from `Widget::deliver_deferred`
at a frame boundary. It keeps elapsing while hidden and schedules no frames
when idle. See [RECIPES.md](RECIPES.md#39-a-search-field-with-a-debounced-signal).

### "Paint a gradient or pattern behind content."

```rust
let bg = Background::new().with_linear_gradient(
    135.0,
    GradientStop::even(&[Color::rgb(0.1, 0.2, 0.4), Color::rgb(0.4, 0.1, 0.3)]),
);
let bg = runtime.append_child(parent, bg)?;
runtime.append_child(bg, content)?; // painted on top

let dots = Background::new().with_pattern(
    PatternKind::Dots, Color::rgba(1.0, 1.0, 1.0, 0.15), Color::TRANSPARENT, 12.0,
);
```

One widget covers linear gradients (angle in degrees clockwise from the
positive x-axis), radial gradients (normalized center/radius), and tiled
patterns (dots, stripes, checkerboard, grid). Gradients are first-class paint:
the widget records `DisplayCommand::FillGradient` with a shared
`drawen::render::Gradient`, every backend shades it at full resolution, and it
honors the corner radius — no widget raster is involved. Patterns render into
a single cached raster capped at 256 pixels per side with a byte budget and
`cache_stats()`; solid colors paint directly. Sizing follows `CustomPaint`:
explicit `with_size` wins, then shrink-wrap the child, then fill bounded
space. Hit-test transparent. See
[RECIPES.md](RECIPES.md#40-background-gradients-and-patterns).

### "Show shares as a pie or donut with a legend."

```rust
let pie = PieChart::donut(vec![Slice::new("paint", 58.0), Slice::new("layout", 31.0)]);
let legend = Legend::new(vec![LegendItem::new("paint"), LegendItem::new("layout")]);
let selected = pie.selected(); // Property<Option<usize>>
let pie = runtime.append_child(parent, pie)?;
let _binding = runtime.bind(&selected, &state.slice);
```

Slices paint into one budgeted procedural raster (256 px per side, 256 KiB,
replacement eviction, `cache_stats()`); percentages are native text. Clicking
a slice selects it; `changed()` fires on user picks only. `Legend` defaults to
the shared series palette so item i matches slice i, takes explicit
`LegendItem::with_color`, and mirrors a selection through its own
`Property<Option<usize>>`. Replace data with `PieChartHandle::set_slices` /
`LegendHandle::set_items`, then `runtime.invalidate_layout()`. See
[RECIPES.md](RECIPES.md#41-pie-charts-gauges-and-heatmaps).

### "Show a gauge or a circular progress ring."

```rust
let gauge = Gauge::with_value(0.0, 100.0, 42.0).with_units("°C");
let ring = RadialProgress::with_value(0.62).with_percentage(true);
let busy = RadialProgress::new(); // indeterminate
let gauge = runtime.append_child(parent, gauge)?;
let _value = runtime.bind_layout(&gauge.value(), &state.temperature);
```

Both are passive indicators over budgeted arc rasters shared with the pie
technique. `Gauge` clamps its `Property<f64>` into `min..=max` on every write,
sweeps 270° by default (`with_sweep`), and paints native ticks and a needle.
`RadialProgress` is `Property<Option<f32>>`: `Some` clamps to `0.0..=1.0`,
`None` rotates an arc through `advance_animation` — it freezes while hidden
and schedules no frames once determinate. Center text is shaped in layout, so
bind values with `bind_layout`. See
[RECIPES.md](RECIPES.md#41-pie-charts-gauges-and-heatmaps).

### "Show a heatmap over a grid or a calendar."

```rust
let map = Heatmap::new(rows, columns, values).with_values(true);
let cell = map.selected(); // Property<Option<(usize, usize)>>
let calendar = CalendarHeatmap::with_values(start, end, day_values);
let day = calendar.selected(); // Property<Option<Date>>
```

Cells are native rounded rects colored between a low and a high color by the
value's position in the auto or `with_range` range; `NaN` and missing cells
paint as empty. Not virtualized — keep grids to a few hundred cells and
calendar ranges to a few years. Clicking selects, arrows move, `Home`/`End`
jump; `changed()` fires on user interaction only. The calendar is Monday-first
week columns over an explicit range and never reads the platform clock.
Replace data through `HeatmapHandle` / `CalendarHeatmapHandle`, then
`runtime.invalidate_layout()`. See
[RECIPES.md](RECIPES.md#41-pie-charts-gauges-and-heatmaps).

### "Show a hierarchical table or a property inspector."

```rust
let tree = TreeTable::new(columns, vec![
    TreeTableRow::new("src", vec!["src".into(), "—".into()]),
    TreeTableRow::new("main", vec!["main.rs".into(), "4 KiB".into()]).with_parent("src"),
]);
let grid = Inspector::new(vec![
    PropertyEntry::new("width", "Width", PropertyValue::Number(240.0)),
]);
```

Rows are flat values with stable ids: `TreeTableRow::new(id, cells)` and
`.with_parent(parent_id)` build the hierarchy; twisties expand, `toggled()`
emits `(id, expanded)`, `activated()` fires on Enter or double-click, and
`selected()` is a `Property<Option<String>>`. For an inspector,
`PropertyGrid::new(entries)` (alias `Inspector`) edits typed
`PropertyValue`s — `Text`/`Number` inline, `Bool` toggle, `Choice` cycle —
and `changed()` emits `(id, PropertyValue)` on user edits only. Apply edits
to application state and write normalized values back through
`PropertyGridHandle::set_value`. See
[RECIPES.md](RECIPES.md#42-tooling-surfaces-tree-tables-inspectors-logs-diffs-markdown-code).

### "Show a log console that follows the tail."

```rust
let log = LogView::new().with_capacity(10_000);
let handle = log.handle();
let log = runtime.append_child(parent, log)?;
handle.push(LogEntry::new(LogLevel::Info, "ready").with_timestamp("12:00:01"));
runtime.invalidate_layout();
```

`LogView` (alias `ConsoleView`) trims the oldest entries at capacity.
`min_level()` and `query()` are bindable filter properties applied at layout
— compose your own controls, there is no built-in chrome. `follow()` sticks
to the tail; scrolling up pauses it and returning to the bottom resumes.
Timestamps are application-formatted strings; the widget never reads the
platform clock. Ctrl+C copies the selected message. See
[RECIPES.md](RECIPES.md#42-tooling-surfaces-tree-tables-inspectors-logs-diffs-markdown-code).

### "Show a diff, rendered Markdown, or highlighted code."

```rust
let diff = DiffView::new(old_text, new_text); // stats(): added/removed/unchanged
let markdown = MarkdownView::new(readme); // link_activated(): user-only URLs
let code = CodeView::new(source).with_language(CodeLanguage::Rust);
```

`DiffView` runs a bounded Myers line diff (4000 lines / 1024 edits, then a
whole-file replace fallback) in `DiffMode::Unified` or `SideBySide` — a
bindable property. `MarkdownView` renders a modest subset (headings,
paragraphs, fenced code, lists, quotes, rules, inline bold/italic/code/links)
with variable-height virtualization; clicking a link emits
`link_activated(url)` and the application navigates. `CodeView` tokenizes
keywords, strings, numbers, comments, and type names per `CodeLanguage`,
paints a line-number gutter, and virtualizes fixed-height rows. All three
copy with Ctrl+C and scroll a bindable `offset()`. See
[RECIPES.md](RECIPES.md#42-tooling-surfaces-tree-tables-inspectors-logs-diffs-markdown-code).

### "Copy from my native window never reaches the OS clipboard."

The runtime starts with an in-memory clipboard. The winit adapter delivers an
OS-backed clipboard once through `WindowApplication::attach_clipboard`; forward
it to the runtime:

```rust
fn attach_clipboard(&mut self, clipboard: Box<dyn drawen::Clipboard>) {
    self.runtime.set_clipboard(clipboard);
}
```

Without that override, cut/copy/paste only touch the in-memory clipboard, so
pasting into another application sees nothing. Headless runtimes and tests keep
the in-memory clipboard on purpose. See
[RECIPES.md](RECIPES.md#14-copyable-text).

### "Play this MP4 and turn on the sound."

Choose the backend explicitly:

```rust
let video = Video::open_paleo("clip.mp4")?;        // "media"; pure Rust: H.264/HEVC/VP9/AV1, no audio
let video = Video::open_paleo_audio("clip.mp4")?;  // "audio" (implies "media")
let video = Video::open("clip.mp4")?;              // "media"; external ffmpeg/ffprobe, no audio
let audio = AudioPlayer::open("song.flac")?;       // "audio"; music player with cover art
```

Only `open_paleo_audio` has an audio-mastered clock. Audio continues only while
the event loop ticks the session; return `runtime.next_frame_in()` from
`WindowApplication::next_frame_in`. Forward `WindowPresentation` to
`runtime.set_presented` from `presentation_changed` and return
`runtime.tick(delta)` from `tick`, so a hidden window advances media without
painting. Use `drawen-director` with the `director` feature for
minimize/occlude/close policy. Background playback after the last window closes
requires `MediaDirector::with_background_playback(true)`; it is deliberately not
the default.

### "Respect the OS reduced-motion preference."

```rust
fn motion_preference_changed(&mut self, reduced_motion: bool) -> WindowAction {
    self.runtime
        .environment_mut()
        .set_animations_enabled(!reduced_motion);
    self.runtime.settle_animations();
    WindowAction::RequestRedraw
}
```

The winit adapter queries the OS preference once after the window is created
and again whenever the window regains focus, delivering changes through
`WindowApplication::motion_preference_changed` (Windows "animation effects",
macOS "reduce motion"; other platforms report `false`). Forward it to
`UiEnvironment::set_animations_enabled` and settle in-flight transitions so
they snap to their targets. Decorative loops (`Spinner`, `Skeleton`, button
and overlay transitions, the expander's height glide, smooth scrolling) then
freeze and schedule no frames; media clocks and toast lifetimes are
unaffected. Applications can also set the switch manually for an in-app
"reduce motion" toggle.

### "Follow the desktop color scheme."

```rust
fn color_scheme_changed(&mut self, scheme: SystemColorScheme) -> WindowAction {
    self.runtime
        .environment_mut()
        .set_theme(SystemTheme::from_scheme(&scheme));
    WindowAction::RequestRedraw
}
```

Enable the winit adapter's opt-in `system-scheme` feature
(`drawen-platform-winit = { version = "0.7", features = ["system-scheme"] }`);
without it nothing is read and the callback never fires. Every source is read
once before the first layout — so the very first frame already uses the system
appearance — and re-read when the window regains focus. On Linux the adapter
also watches the XDG Settings portal's `SettingChanged` signal on a dedicated
thread and pushes every change. `SystemColorScheme` carries the light/dark
preference and an optional accent; `SystemTheme::from_scheme` picks the bundled
palette and re-derives the accent family (selection, focus ring, dock
highlights, and a contrast-checked accent foreground) from the desktop accent.
When the desktop ships a full theme the scheme also carries a `SystemPalette`
whose reported roles override the built-in palettes (its mode and accent win),
so the app renders in the environment's own colors; unreported roles keep the
usual derivations. Sources: Omarchy's `colors.toml`, a Qt color scheme
(qtengine, qt6ct/qt5ct), and KDE's `kdeglobals` on Linux; the effective
appearance, control accent, and system colors on macOS; the registry light/dark
preference and DWM accent on Windows (no full UI palette there). `NoPreference`
keeps Drawen's default dark appearance; without a scheme source the app keeps
its own theme. `environment_mut()` already invalidates layout and paint, so the
tree restyles without rebuilding. If the app styles labels through DSS,
regenerate the sheet next to the theme (`set_stylesheet`); the `system_scheme`
example shows the full pattern.

### "Make a hover and press change animate."

Standard controls already do this: the runtime advances each node's transition
and hands the progress to paint. A custom widget reads that progress instead of
keeping its own clock:

```rust
fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
    let theme = environment.theme();
    let color = context.transition().control_color(
        theme.control_background(),
        theme.control_hover_background(),
        theme.control_pressed_background(),
    );
    context.fill_rounded_rect(bounds, theme.corner_radius(), color);
}
```

Retime the whole app through the theme, or one node through DSS:

```rust
impl Theme for Quiet {
    // ...
    fn animation_duration(&self) -> Duration { Duration::from_millis(90) }
    fn motion_curve(&self) -> Easing { Easing::EASE_OUT }
}
```

```dss
.card { transition: 120ms ease-out; }  /* this node's hover, press, and focus */
.card:hover { background: #eef2f8; }
```

Geometry is not a paint transition: a height, offset, or scale change belongs in
`Widget::advance_animation` (`Easing`, `Spring`, and `Progress` are clock-free
data), and the widget schedules frames only while it moves. Forward the OS
reduced-motion preference as in the previous entry.

A widget that changes only at discrete moments — a blinking caret, a pending
debounce — should not request a continuous frame loop. Return the wait until its
next change from `Widget::next_animation_change_in` (the default `None` means a
continuous cadence); `UiRuntime::next_frame_in` then sleeps until that moment,
shortened only when another animation needs frames sooner. `TextField`,
`TextEdit`, and `SearchField` use this so a focused field schedules one frame per
blink instead of sixty per second.

### "Make a card float above the page."

```rust
let card = Card::new().with_elevation(6.0); // three-layer shadow, tinted surface
```

In custom paint, cast the shadow before the surface and tint it for depth:

```rust
let theme = environment.theme();
let corners = ShapeCorners::new(CornerRadii::all(theme.corner_radius_lg()))
    .with_squircle(4.0);
context.draw_elevation(bounds, corners, 6.0, theme.shadow_color());
let surface = tint_surface(theme.raised_surface(), theme.elevation_tint(6.0));
context.fill_rounded_rect(bounds, corners, surface);
```

```dss
.card { elevation: 6px; border-radius: 12px; }
```

Never fake the shadow with an offset rectangle: the elevation table is what
makes the falloff read. `elevation` and `opacity` apply at once when a rule
matches — `transition` covers hover, press, and focus colors only.

### "Put an icon on a toolbar button."

```rust
let button = Button::new();
let button = runtime.append_child(toolbar, button)?;
runtime.append_child(button, Icon::new(IconName::Plus).with_size(18.0))?;
```

`Icon` paints a named procedural glyph from capsules, rings, and dots — no font
glyph, raster, or cache, crisp at any size and DPI. It is hit-test transparent,
so the `Button` owns the click; color resolves from `with_color`, then DSS
`color`, then the theme foreground. A glyph inline in a sentence is a
`TextIcon` registered at a U+FFFC placeholder instead. See
[RECIPES.md](RECIPES.md#43-vector-icons).

### "Frost the content behind a modal."

```rust
impl Theme for Frosted {
    // ... background, foreground, accent, spacing, font_size, corner_radius ...

    fn backdrop_blur(&self) -> f32 { 16.0 }
    fn scrim(&self) -> Color { Color::rgba(0.0, 0.0, 0.0, 0.25) }
}
```

The runtime captures the pixels beneath the overlay, blurs them through pooled
offscreen targets, and composites the result before the scrim tint. The default
`0.0` records nothing, so an ordinary modal stays byte-identical — frosting is
opt-in because it costs a pass over the backdrop. Recipe 44 in
[RECIPES.md](RECIPES.md#44-a-frosted-modal-backdrop) has the full theme.

### "Scale the design system with one token."

```rust
impl Theme for Brand {
    // ... colors ...
    fn spacing(&self) -> f32 { 10.0 }
    fn font_size(&self) -> f32 { 15.0 }
    fn corner_radius(&self) -> f32 { 10.0 }
    fn animation_duration(&self) -> Duration { Duration::from_millis(110) }
}
```

The derived steps follow automatically: `spacing_xs..xl`, `font_size_sm..xxl`,
`corner_radius_sm..xl`/`pill`, `letter_spacing_tight..wide`, `motion_fast..slow`,
and the shadow tints. A stylesheet does the same from the root:

```dss
:root { gap: 10px; font-size: 15px; border-radius: 10px; animation-duration: 110ms; }
```

Read [VISUAL_SYSTEM.md](VISUAL_SYSTEM.md) for the full vocabulary and the review
rubric a new widget should satisfy.

### "Why is my window frozen or my audio stopped?"

Common causes:

- `UiRuntime::layout` is not called after a resize, so hit testing and painting
  use stale geometry.
- A `Subscription` was dropped immediately, so the click handler never runs.
- A `Binding` was dropped immediately, so the widget property stopped following
  its source property.
- The event loop ignores `take_redraw_request()` or never returns a frame
  interval from `next_frame_in()`.
- `presentation_changed` does not forward to `UiRuntime::set_presented`, so the
  runtime keeps scheduling visible frames while the window is hidden. With the
  forwarding in place, `next_frame_in()` returns the background interval only
  for media widgets and queued toasts, and `None` for purely visual animation.
- A visual loop (sticker, spinner) sits outside the scroll viewport, inside a
  collapsed branch, or under a modal scrim. Freezing is a property of the tree:
  the runtime stops purely visual animation per widget visibility, not just per
  window, and resumes it when the widget is visible again. Media clocks and
  toast lifetimes keep running through `Widget::advances_while_hidden`; do not
  "fix" an offscreen loop by forcing frames.
- A long decode or file read runs inside `paint`; paint must only record display
  commands. Move blocking work out of the UI thread.
- A worker thread tries to mutate the runtime; that is not supported.

## Prompt template

Paste this before asking a model for Drawen code:

```text
Use Drawen 0.7. Application code depends on the `drawen` facade, plus
`drawen-platform-winit` for a native window. Do not use drawen-ui or
drawen-widgets directly.

The widget tree, signals, and subscriptions are UI-thread-only. Widgets do not
spawn threads or timers and do not call platform APIs. Build with
`UiRuntime::append_child`, lay out with `Constraints`, dispatch `InputEvent`s,
paint to a `DisplayList`, and let `WindowApplication` return `WindowAction`s.

`Button::new()` takes no label: append a `Text` child. Signals use
`.subscribe(...)` and the returned `Subscription` must be kept alive. State is
plain Rust (`Rc<RefCell<_>>`); after a state change call `invalidate_paint()` and
return `WindowAction::RequestRedraw`. `Property<T>` stores state with a change
signal; `runtime.bind(&target, &source)` copies source changes into a widget
property and wakes redraws, and the returned `Binding` must be kept alive. DSS
has no sibling combinators, keyframes, or media queries, but it does have the
node properties `transition`, `elevation`, and `opacity`.

Lengths, type sizes, radii, and durations come from the theme token scales
(`spacing_xs..xl`, `font_size_sm..xxl`, `corner_radius_sm..xl`, `motion_fast..slow`).
Depth is `context.draw_elevation(...)` with the theme's shadow color, not an
offset rectangle; hover, press, and focus animate through
`context.transition()`. Icons are `Icon::new(IconName::…)`, not an icon font.

Copy the event loop and media policy from:
- crates/drawen/examples/minimal_window.rs
- crates/drawen/examples/stateful_app.rs
- crates/drawen/examples/bound_app.rs
- docs/RECIPES.md
- docs/MEDIA.md
```

## Canonical files to copy

- [`minimal_window.rs`](../crates/drawen/examples/minimal_window.rs) — native
  window, button, resize, close, redraw.
- [`stateful_app.rs`](../crates/drawen/examples/stateful_app.rs) — state,
  signal subscription, dirty paint, lifecycle.
- [`bound_app.rs`](../crates/drawen/examples/bound_app.rs) — property cells,
  `UiRuntime::bind`, watched state, no dirty flag.
- [`hello_drawen.rs`](../crates/drawen/examples/hello_drawen.rs) — a more
  complete single-window application.
- [`workspace.rs`](../crates/drawen/examples/workspace.rs) — docking, tabs,
  persistence.
- [`background_tasks.rs`](../crates/drawen/examples/background_tasks.rs) —
  worker pool, progress, and UI delivery.
- [`system_notifications.rs`](../crates/drawen/examples/system_notifications.rs)
  — OS-level notifications, correlation ids, and click routing.
- [`analytics.rs`](../crates/drawen/examples/analytics.rs) — plots, sparklines,
  bar charts, histograms, a donut with a legend, handles, and a crosshair
  readout.
- [`RECIPES.md`](RECIPES.md) — the canonical application patterns.
- [`VISUAL_SYSTEM.md`](VISUAL_SYSTEM.md) — token scales, typography, depth,
  materials, motion, and the review rubric for new widgets.
- [`MEDIA.md`](MEDIA.md) — sessions, clocks, backends, lifecycle policy.
- [`SQL.md`](SQL.md) — driver contract, prepared queries, snapshots, and the
  worker boundary.
- [`IPC.md`](IPC.md) — local sockets/pipes, bounded framing, RPC, pub-sub,
  single-instance handoff, and `UiDispatcher` bridging.
- [`OS.md`](OS.md) — standard app paths, streaming child processes, debounced
  FS watching, opener, trash, secrets, autostart, sleep inhibition, and system
  info.
- [`THREADING.md`](THREADING.md) — task pools, cancellation, and the UI bridge.
