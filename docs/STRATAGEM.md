# Stratagems: reusable widget recipes

Drawen widgets compose: `Button::new()` takes no label because the label is a
child, and an icon-plus-label button is a `Button` with a `Row`, an `Image`,
and a `Text` inside. That is the right shape for a widget system, but an
application with thirty toolbar buttons should not write that composition
thirty times.

A **stratagem** declares the composition once. A **gem** is a cheap value that
holds the declaration plus per-instance overrides, and the framework expands
it into ordinary widgets when you place it. After placement there is nothing
stratagem-specific left in the tree: no second widget model, no per-frame
cost, no reactive graph.

```rust
use drawen::{Button, Color, Row, Slots, Stratagem, Text, UiRuntime, render::TextStyle};

let mut slots = Slots::new();
let label = slots.add("label", String::from("Save"));

let save_button = Stratagem::new("save-button", slots, move |context| {
    let label = context.slot(&label)?; // String, inferred from the key
    let button = context.append(Button::new())?;
    let row = context.append_to(button, Row::new())?;
    context.append_to(row, Text::styled(label, TextStyle::new(14.0, Color::BLACK)))?;
    Ok(button)
});

let mut runtime = UiRuntime::new(Row::new());
let toolbar = runtime.root();

// A gem is a value: hold it, clone it, fork it, hand it to the framework.
let save = save_button.gem();
let save_as = save_button.gem().fork(&label, String::from("Save as…"));

let placed = runtime.place(toolbar, save)?;
let placed_as = runtime.place(toolbar, save_as)?;
```

## Vocabulary

| Term | What it is |
| --- | --- |
| **stratagem** (`strat`) | The declaration: a named recipe closure plus slots declared through `Slots`. Owns nothing live. |
| **gem** | A placeable instance value: a shared reference to the declaration plus a small list of fork overrides. Cloneable, allocates nothing when un-forked. |
| **fork** | A per-instance slot override applied at placement: `gem.fork(&label, …)`. The stratagem and every other gem keep their own values. |
| **place** | The framework calling the gem: `runtime.place(parent, gem)` runs the recipe once and appends ordinary widgets under `parent`. |

`runtime.place` also accepts `&Stratagem` directly, which places an un-forked
instance — `runtime.place(toolbar, &save_button)` is `save_button.gem()`
without the intermediate value.

## Slots are typed — at compile time where it counts

`Slots::add(name, value)` declares a slot and returns a `SlotKey<T>` carrying
the value's exact type. The recipe captures the keys, so reads and forks
through a key are checked by the compiler:

```rust
let mut slots = Slots::new();
let label = slots.add("label", String::from("Save")); // SlotKey<String>
let icon = slots.add("icon", Arc::clone(&icon));      // SlotKey<Arc<RasterImage>>

let stratagem = Stratagem::new("icon-button", slots, move |context| {
    let label = context.slot(&label)?;  // String — no annotation needed
    let icon = context.slot(&icon)?;    // Arc<RasterImage>
    // …
});

let gem = stratagem.gem().fork(&label, String::from("Open")); // ok
// stratagem.gem().fork(&label, 42_u32);  // compile error: expected String
// context.slot::<&str>(&label);          // compile error: key pins String
```

A key is plain metadata — a name plus a type marker — so cloning it is cheap
and it is `Send`/`Sync`. When a declaration function also returns its keys
(a small recipe struct), call sites fork without ever typing a slot name.

**The dynamic escape hatch.** `slot` and `fork` also accept string names:

```rust
let label: String = context.slot("label")?;          // annotate the type
let gem = stratagem.gem().fork("label", String::from("Open"));
```

Through a string, the name and type are validated against the declaration
**before** the recipe runs, failing the placement with `StratagemError`. This
path exists for data-driven code where names arrive at runtime; prefer keys
in ordinary application code. A mistyped string fork is a placement error,
not a compile error — that is the documented price of the dynamic path.

`Stratagem::key::<T>(name)` extracts a typed key from an existing declaration,
validating name and type immediately — useful when you receive a stratagem
you did not declare, or when the recipe was written against strings.

Types are exact: `"Save"` declares a `&'static str` slot, `String::from("Save")`
a `String` slot. Redeclaring a name in `Slots` replaces its value and type;
keys returned earlier keep their old type.

### Heavy data: `slot_rc` shares, `slot` clones

`context.slot(&key)` returns an owned clone — right for `String`, `bool`,
colors, and other small values. For heavy data, `context.slot_rc(&key)`
returns `Rc<T>` pointing at the declaration's (or the fork's) one allocation:
no `Clone` bound, no copy, one pointer per read.

```rust
let pixels = slots.add("pixels", vec![0_u8; 4096]);
// in the recipe:
let pixels = context.slot_rc(&pixels)?; // Rc<Vec<u8>>, shared across placements
```

Placing a hundred gems copies a pointer, not the bytes. Wrapping heavy data
in `Rc`/`Arc` yourself and reading with `slot` works too — cloning an `Arc` is
also cheap.

### `Property` slots: read at expansion, reactive only through `bind`

> **Warning.** A `Property` in a slot is a *binding source*, not automatic
> reactivity. The recipe reads the property handle at expansion time; a
> widget follows later changes **only if the recipe binds it** and keeps the
> `Binding` alive — typically in the instance output.

```rust
let enabled = slots.add("enabled", Property::new(true));
// in the recipe:
let enabled: Property<bool> = context.slot(&enabled)?;
let binding = context.runtime().bind(&button_enabled, &enabled);
context.set_output(Handles { activated, _binding: binding });
```

Without the `bind`, the widget sees the value the property held when the gem
was placed and never hears about later writes. Two gems forked with different
properties follow different state; gems sharing one property share that state
deliberately.

## Per-instance outputs

A recipe exposes this instance's handles — typically its signals — through
`context.set_output(value)`. The application reads them back typed:

```rust
struct IconButton {
    activated: Signal<()>,
}

// in the recipe:
let button = Button::new();
let activated = button.activated();
let root = context.append(button)?;
// …build the content…
context.set_output(IconButton { activated });
Ok(root)

// at the call site:
let placed = runtime.place(toolbar, gem)?;
let handles = placed.output::<IconButton>().expect("recipe exposes handles");
let subscription = handles.activated.subscribe(|()| { /* … */ });
```

Every expansion creates fresh signals, so instances never share intent
channels: clicking one placed button fires only that instance's `activated`.
`placed.root()` is the subtree root, a direct child of the placement parent —
use it for `bounds`, `invalidate_paint_for`, or `remove_subtree` like any other
widget handle.

The output value is type-erased internally and downcast on read;
`placed.output::<WrongType>()` returns `None`. Store a struct when the recipe
exposes several handles.

## Introspection

Declarations are inspectable for tools and debugging:

```rust
for slot in stratagem.slots() {
    println!("{}: {}", slot.name(), slot.type_name());
}
assert!(stratagem.has_slot("label"));
```

`slots()` iterates name/type pairs in declaration order (the type name is
`std::any::type_name` recorded at `add` time). `Stratagem`, `Gem`, `Slots`,
`SlotKey`, and `PlacedGem` all implement `Debug`.

## Nested gems

A recipe can place other gems with `context.place(gem)` (under the placement
parent) or `context.place_at(parent, gem)` (under a node the recipe created):

```rust
let toolbar_row = Stratagem::new("toolbar", Slots::new(), move |context| {
    let row = context.append(Row::new())?;
    context.place_at(row, save_button.gem())?;
    context.place_at(row, open_button.gem().fork(&label, String::from("Open")))?;
    Ok(row)
});
```

Expansion depth is bounded by `drawen::MAX_EXPANSION_DEPTH` (32). A recipe
that places its own stratagem — directly or through a cycle — fails with
`StratagemError::ExpansionTooDeep` instead of recursing forever, and the depth
counter recovers so later placements still work.

## Styling stays in DSS

Recipes assign ids and classes through `Styled`; the visual values live in the
style sheet, exactly as for hand-built widgets:

```rust
let root = context.append(Styled::new(button).with_class("toolbar-button"))?;
```

```text
.toolbar-button { padding: 8px; border-radius: 4px; background: #eef2f7; }
```

A fork can override a class-name slot when an instance needs a different
style; the sheet still owns every visual value.

## Lifecycle and frugality

- **Expand once.** A gem expands when placed. Editing the declaration
  afterwards does not retarget live instances; place a new gem (and remove the
  old subtree with `remove_subtree`) when the composition itself must change.
- **No per-frame cost.** The runtime retains ordinary widgets. Stratagems and
  gems are build-time values; nothing stratagem-specific is visited during
  layout, paint, or input.
- **Sized to the real profile.** A stratagem typically declares two to five
  slots; they live in a flat vector resolved by linear scan, which beats
  hashing at that size. Forks are a small per-gem vector; an un-forked gem is
  one pointer.
- **Shared declaration.** Cloning a stratagem or a gem shares one `Rc`
  declaration. Slot values are shared behind `Rc`; `slot_rc` reads never copy
  them.
- **UI-thread only.** Recipes run on the UI thread inside `place`. Stratagems
  and gems hold `Rc` data and are neither `Send` nor `Sync`; never move them to
  a worker. Workers may own the plain data you later put into slots.
- **Invalidation is ordinary.** Expansion appends through `append_child`, which
  invalidates layout. Placed widgets register their properties at mount like
  any hand-built widget, so a direct write to a placed widget's property
  invalidates by itself; bindings created by the recipe wake redraws through
  the usual watched-property path.

## Why not a derive macro?

A derive macro generating a typed builder would also give compile-time slots,
but it does not fit this mechanism: the recipe is a closure over arbitrary
composition, not a struct of fields, and the workspace deliberately carries no
proc-macro crate (no `syn`/`quote` compile-time tax on every build). Typed
keys recover the compile-time guarantee at the boundaries where mistakes
actually happen — forks across the application and reads inside the recipe —
while keeping names inspectable at runtime, which a generated struct would
lose. The residual dynamic boundary (string names) is explicit, validated
eagerly, and documented.

## What stratagems are not

- Not a component framework: no lifecycle hooks, no diffing, no re-render.
- Not a second widget tree: the recipe's output is the one retained tree.
- Not a dependency graph: slot reads happen once at expansion; live state
  flows through `Property` and `bind`, as everywhere else in Drawen.
- Not a replacement for functions: a one-off composition is still clearest as
  plain code. Reach for a stratagem when the same composition repeats and the
  instances differ by named parameters.

## Errors

`StratagemError` variants:

| Variant | Meaning |
| --- | --- |
| `UnknownSlot(name)` | A fork or slot read named a slot the stratagem does not declare. |
| `SlotType(name)` | A fork's type differs from the declared default, or the recipe reads a slot as the wrong type. |
| `ExpansionTooDeep` | Nested expansion exceeded `MAX_EXPANSION_DEPTH`; check for a recipe cycle. |
| `Runtime(UiRuntimeError)` | Stale placement parent, or the recipe returned a root outside the parent. |

The recipe must return a live strict descendant of the placement parent, so a
placed gem always owns exactly the subtree it built.

## Typed outputs and automatic binding lifetimes

If a recipe binds `Property` slots or subscribes to signals and you want those
guards kept alive automatically with each placed instance, use
`ComponentBuilder<Out>`, `Component<Out>`, `PlacedComponent<Out>`, and
`BindingBag` from `drawen::custom_widget` (`drawen-custom-widget`). They layer
directly on top of `Stratagem` with no second widget tree; see
[`CUSTOM_WIDGET.md`](CUSTOM_WIDGET.md).

## Canonical example

[`crates/drawen/examples/stratagem_app.rs`](../crates/drawen/examples/stratagem_app.rs)
builds a toolbar of icon-plus-label buttons from one stratagem: the default
gem keeps `Save`, two forks replace label and icon through typed keys,
per-instance `activated` signals write application state, and a bound `Text`
readout follows it. Run it with `cargo run -p drawen --example stratagem_app`.
