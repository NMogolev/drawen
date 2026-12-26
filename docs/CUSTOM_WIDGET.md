# Custom widgets and typed stratagem components

`drawen-custom-widget` (re-exported through the facade as `drawen::custom_widget`)
is the safe, minimal authoring layer for custom retained widgets and typed
[`Stratagem`](STRATAGEM.md) components.

It depends only on `drawen-core`, `drawen-render`, and `drawen-ui` — no
`drawen-widgets`, GPU, or platform crates — forbids `unsafe` code, stays
UI-thread-only, and introduces no second widget tree.

```rust
use drawen::custom_widget::prelude::*;
```

Standalone widget crates can depend on `drawen-custom-widget` directly with the
same `use drawen_custom_widget::prelude::*;`.

## Why use `CustomWidget` instead of raw `Widget`

Implementing `drawen_ui::Widget` directly exposes every runtime hook and
leaves several easy-to-break invariants to the author. Wrapping a
[`CustomWidget`] in `CustomWidgetHost<W>` (via `widget.into_widget()`) enforces
them automatically:

| Invariant | How `CustomWidgetHost<W>` enforces it |
| --- | --- |
| Safe layout sizes | `safe_size` / `constrain_size` clamp negative, `NaN`, and infinite dimensions to `0.0`, and `layout` constrains the returned `LayoutResult` to the incoming `Constraints`. |
| Visual transforms & opacity | `subtree_opacity` clamps non-finite values to `1.0` and finite values to `0.0..=1.0`; `subtree_transform` falls back to `Affine::IDENTITY` if non-finite. |
| Self-watching properties | `CustomWidget::register` wires directly to `Widget::register_properties`. |
| Typed downcasting | `as_any` / `as_any_mut` expose `CustomWidgetHost<W>`; use `custom_widget_as::<W>` / `custom_widget_mut_as::<W>` (the mutable helper invalidates layout like `UiRuntime::widget_mut_as`). |
| Pointer capture safety | `EventCtx::capture_pointer` records active captures; `CustomWidgetHost::handle_event` mirrors the runtime and automatically releases any stale capture on both `PointerUp` and `PointerCancel`. |
| Deferred animation signals | `AnimationCtx::defer` queues callbacks instead of emitting signals inside `advance_animation`. `CustomWidgetHost` flushes them in `Widget::deliver_deferred` at the frame boundary, keeps `is_animating()` and `advances_while_hidden()` true, and returns `Some(Duration::ZERO)` from `next_animation_change_in()` until the queue drains. |
| Complete hook forwarding | All runtime hooks are forwarded, including `paint_floating`, `paints_floating`, `hit_test_floating`, `ime_cursor_area`, `accessibility_children`, and `accessibility_child_action`. |

## Contexts

- **`LayoutCtx`** — wraps `LayoutContext` with `environment()`, `theme()`,
  `style()`, `child_count()`, `layout_child(...)`, and `single_child(constraints,
  fallback_padding)`.
- **`PaintCtx`** — bundles `PaintContext`, `UiEnvironment`, `theme()`, `tokens()`,
  `split()`, `style()`, `bounds()`, `size()`, `transition()`,
  `content_rect(padding)`, `fill_surface(fallback_background, fallback_radius)`,
  `with_clip(...)`, and liquid-glass helpers:
  - `tokens()` returns a `Copy` [`PaintTokens`] snapshot of common theme tokens
    (`background`, `surface`, `raised_surface`, `foreground`, `muted_foreground`,
    `accent`, `accent_foreground`, `border`, `control_*_background`, `spacing`,
    `corner_radius`, `font_size`, `is_glass`) so you can call `&mut self`
    helpers (`fill_surface`, `fill_glass_*`, `paint`) without copying values
    into a tuple first.
  - `split()` returns `(&mut PaintContext<'_>, &UiEnvironment, &DssStyle)` for
    disjoint borrows when you need `environment().text_shaper()` or arbitrary
    `Theme` methods alongside paint commands.
  - `glass_material()` / `is_glass()` / `glass_corners(corners)` /
    `glass_tint(color)` inspect and match the active theme's `GlassSpec`.
  - `fill_surface(...)` automatically switches to a flat glass panel (and
    squircle border) when `ctx.is_glass()` is true, while remaining a plain
    opaque fill on `DarkTheme` / `LightTheme` / `SystemTheme`.
  - `fill_glass_panel`, `fill_glass_control`, and `fill_glass_floating` paint
    theme-aware glass surfaces (with solid fallbacks on opaque themes).
  - `fill_glass_surface(rect, corners, base_color, spec)` and
    `backdrop_glass(rect, corners, blur, refraction, chromatic)` paint explicit
    frosted or liquid-glass surfaces with any `GlassSpec` (such as
    `GlassSpec::CRYSTAL`).
  - `paint` and `paint_above` receive the node's **resolved** DSS style
    (forwarded via `Widget::paint_above_children_styled`, including through
    `Styled<W>`).
  - `paint_floating` has no styled hook on `Widget`, so `ctx.style()` is
    `DssStyle::default()` during that pass.
- **`EventCtx`** — wraps `EventContext` with `is_target()`, `size()`,
  `contains(point)`, capture-tracked `capture_pointer` / `release_pointer` /
  `captured_pointers()`, focus helpers, redraw/layout requests, clipboard,
  drag-and-drop, and `WindowCommand` helpers.
- **`AnimationCtx<W>`** — exposes `delta()`, `settle()`, `defer(FnOnce(&mut W))`,
  and `has_deferred()`.

## `PressTracker`

`PressTracker` is a capture-safe hover/press/click state machine for custom
controls:

- Handles `PointerEnter`, `PointerLeave`, `PointerMove`, `PointerDown`,
  `PointerUp`, and `PointerCancel` in the target phase.
- **Focus is opt-in.** `PressTracker::new()` defaults to `focusable = false` so
  clicking a non-focusable badge or tile never triggers Drawen's runtime focus
  clear on a sibling `TextField`. Enable focus requests with
  `.with_focusable(true)` only on widgets whose `accepts_focus()` returns `true`.
- **Multitouch-safe.** While one pointer is captured, secondary `PointerDown`
  events are ignored instead of overwriting `captured` and leaking the first id.
- **Drag-off feedback.** `PointerMove` for the captured pointer updates
  `is_hovered()` and `is_pressed()` when moving outside and back inside bounds,
  emitting `PressOutcome::Changed` only when state changes.
- **Balanced resets.** Call `reset_with(ctx)` inside an event handler to release
  runtime capture before clearing state; `reset()` clears local state only (for
  calls outside an event handler).

## Typed stratagem components

When composing reusable subtrees with [`Stratagem`](STRATAGEM.md), forgetting to
keep a `Binding` or `Subscription` alive silently breaks reactivity.
`drawen::custom_widget` wraps `Stratagem` with compile-time-checked outputs and
automatic lifetime management:

- `ComponentBuilder<Out>` declares typed `SlotKey<T>` slots and builds a
  `Component<Out>` from a recipe closure over `ComponentScope`.
- `ComponentScope` adds:
  - `append_custom(widget)` / `append_custom_to(parent, widget)` to mount a
    `CustomWidget` via `CustomWidgetHost`.
  - `place_component(parent, gem)` to nest another `ComponentGem<T>` while
    retaining its bindings.
  - `bind`, `bind_layout`, `subscribe`, and `keep`, which automatically store
    guards in the instance's `BindingBag`.
- `PlacedComponent<Out>` owns the `PlacedGem`, its typed `output() -> &Out`, and
  its `bindings() -> &BindingBag`. Reactivity stays connected for exactly as
  long as the `PlacedComponent` is kept alive; dropping it disconnects all
  bindings cleanly.

## Example

```rust
use drawen::custom_widget::prelude::*;

struct ClickBadge {
    count: Property<u32>,
    press: PressTracker,
    clicked: Signal<()>,
}

impl ClickBadge {
    fn new(initial: u32) -> Self {
        Self {
            count: Property::new(initial),
            press: PressTracker::new(), // non-focusable by default
            clicked: Signal::new(),
        }
    }
}

impl CustomWidget for ClickBadge {
    fn register(&self, props: &PropertyRegistration<'_>) {
        props.paint(&self.count);
    }

    fn style_target(&self) -> StyleTarget {
        let mut target = StyleTarget::new("click-badge");
        if self.press.is_pressed() {
            target = target.with_state(PseudoClass::Pressed);
        }
        target
    }

    fn layout(&mut self, _ctx: &mut LayoutCtx<'_, '_>, constraints: Constraints) -> LayoutResult {
        LayoutResult::new(constrain_size(constraints, 88.0, 32.0))
    }

    fn paint(&self, ctx: &mut PaintCtx<'_, '_>) {
        let theme = ctx.theme();
        let bg = if self.press.is_pressed() {
            theme.accent()
        } else {
            theme.control_background()
        };
        ctx.fill_surface(Some(bg), theme.corner_radius_sm());
    }

    fn event(&mut self, ctx: &mut EventCtx<'_, '_>, event: &InputEvent) -> EventStatus {
        match self.press.handle(ctx, event, true) {
            PressOutcome::None => EventStatus::Ignored,
            PressOutcome::Changed => EventStatus::Handled,
            PressOutcome::Activated => {
                self.count.set(self.count.get() + 1);
                self.clicked.emit(&());
                EventStatus::Handled
            }
        }
    }
}
```

Mount it inside a `ComponentBuilder`:

```rust
let mut builder = ComponentBuilder::<Property<u32>>::new("badge-item");
let source_slot = builder.slot("source", Property::new(0_u32));
let source_key = source_slot.clone();
let badge_component = builder.build(move |scope| {
    let source = scope.slot(&source_key)?;
    let badge = ClickBadge::new(0);
    let count = badge.count.clone();
    scope.bind(&count, &source); // kept alive in PlacedComponent's BindingBag
    let id = scope.append_custom(badge)?;
    Ok((id, count))
});
```

## Rules preserved

- Everything in `drawen-custom-widget` is UI-thread-only (`Rc`, non-`Send`).
- Custom widgets never spawn threads, own timers, or call platform APIs.
- Use `AnimationCtx::defer` to emit signals after time-driven updates.
- Do not build a second widget tree or bypass `UiRuntime`.
