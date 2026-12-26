# Common recipes

These are the canonical application patterns. They assume a `UiRuntime` named
`runtime` and that errors are propagated with `?` from a function returning
`Result<(), Box<dyn std::error::Error>>`.

Use the `drawen` facade in application code. The only extra dependency a normal
native application needs is `drawen-platform-winit` for the window adapter.

## 1. A button with text

`Button` is a clickable single-child surface, not a text control. Compose the
label as a child:

```rust
use drawen::{Button, Color, Subscription, Text, render::TextStyle};

let button = Button::new();
let _clicks: Subscription = button.activated().subscribe(|()| println!("Save"));

let button = runtime.append_child(runtime.root(), button)?;
runtime.append_child(
    button,
    Text::styled("Save", TextStyle::new(14.0, Color::BLACK)),
)?;
```

Why this shape:

- `Button::new()` deliberately takes no text, so the same control can contain a
  `Text`, a `Row` with an icon, a `Spinner`, or a composed custom widget.
- The button paints the surface, padding, border, and interaction states. The
  child paints its content.
- `activated()` is a typed `Signal<()>`. Keep the returned `Subscription` alive
  for as long as the handler should run.
- The runtime names the button for assistive technology from its text children,
  so the `Text` label doubles as the accessible name. The same automatic naming
  applies to `Checkbox` and `RadioButton`; controls without text children (such
  as `Slider`) take an explicit `with_label`.

For a button that should be styled by DSS, wrap it without changing the child:

```rust
let save = Styled::new(Button::new())
    .with_id("save")
    .with_class("primary");
```

## 2. A form with `TextField`

`TextField` owns its editable text. `changed()` emits the current value after
user input; it does not fire for `set_text()`.

```rust
use std::{cell::RefCell, rc::Rc};

use drawen::{
    Button, Color, Column, Subscription, Text, TextField, render::TextStyle,
};

let field = TextField::with_text("");
let submitted_value = Rc::new(RefCell::new(String::new()));

let _changed: Subscription = field.changed().subscribe({
    let submitted_value = Rc::clone(&submitted_value);
    move |text| *submitted_value.borrow_mut() = text.clone()
});

let submit = Button::new();
let _submit: Subscription = submit.activated().subscribe({
    let submitted_value = Rc::clone(&submitted_value);
    move |()| println!("submit: {}", submitted_value.borrow())
});

let form = runtime.append_child(runtime.root(), Column::new())?;
let field = runtime.append_child(form, field)?;
let submit = runtime.append_child(form, submit)?;
runtime.append_child(
    submit,
    Text::styled("Submit", TextStyle::new(14.0, Color::BLACK)),
)?;
```

The window adapter translates keyboard layout and input methods into
`InputEvent::TextInput`. Click the field before typing; the runtime routes text
and key events to the focused widget. Clipboard operations use the runtime
clipboard, which `drawen-platform-winit` fills with the OS clipboard.

`TextField` (and `TextEdit`) also accept a `with_placeholder` hint shown while
the value is empty and a `with_read_only` mode that keeps selection and copy
working while blocking edits; a secondary press reports
`context_menu_requested(Point)` for an application-owned Cut/Copy/Paste menu.
See recipe 25 for the full wiring.

If the form also needs validation, keep the value in the same application state
struct as the rest of the screen (recipe 3) instead of a separate `String`.

## 3. Application state, signals, and one redraw path

State is ordinary Rust. There is no hook runtime, virtual DOM, or global store.
The canonical shape is:

1. application state lives in `Rc<RefCell<State>>` (or in the application
   struct when only one place needs it);
2. widgets emit typed signals;
3. a signal handler mutates state and marks the application dirty;
4. the event loop turns that dirty flag into a paint invalidation and a redraw
   request;
5. `redraw()` paints the current state.

The runnable version is
[`stateful_app.rs`](../crates/drawen/examples/stateful_app.rs). Its core:

```rust
use std::{cell::{Cell, RefCell}, rc::Rc};

#[derive(Default)]
struct AppState {
    count: u32,
}

let state = Rc::new(RefCell::new(AppState::default()));
let dirty = Rc::new(Cell::new(false));

let button = Button::new();
let _subscription = button.activated().subscribe({
    let state = Rc::clone(&state);
    let dirty = Rc::clone(&dirty);
    move |()| {
        state.borrow_mut().count += 1;
        dirty.set(true);
    }
});
```

In `WindowApplication::window_event`:

```rust
WindowEvent::Input(event) => {
    let _ = self.runtime.dispatch_event(&event);
    let state_changed = self.dirty.replace(false);
    let widget_changed = self.runtime.take_redraw_request();
    if state_changed {
        self.runtime.invalidate_paint();
    }
    if state_changed || widget_changed {
        WindowAction::RequestRedraw
    } else {
        WindowAction::None
    }
}
```

Rules that keep this predictable:

- Call `invalidate_paint()` for a visual state change; call `invalidate_layout()`
  (usually through a mutable widget accessor) only when geometry changes.
- Build the `DisplayList` from `UiRuntime::paint` in `redraw()`. Do not draw from
  the event handler.
- Keep every `Subscription` in the application or in a `Vec<Subscription>` so it
  is not dropped immediately.
- Signals are synchronous and UI-thread-local. Do not use them from a worker
  thread; send data to the UI thread first.
- For a direct state-to-widget link, recipe 13 replaces the dirty flag with
  `Property<T>` and `UiRuntime::bind`.

## 4. A stylesheet with DSS

DSS resolves typed values on retained nodes. It uses a semantic theme as a
fallback, so a stylesheet does not need to redefine every color.

```rust
use drawen::{
    Box as DrawenBox, Button, Color, DarkTheme, Styled, Text, UiEnvironment, UiRuntime,
    render::TextStyle,
};

let environment = UiEnvironment::from_dss(
    DarkTheme,
    r#"
        :root {
            background: #101820;
            color: #f1f3f5;
            accent-color: #2edcb3;
            font-size: 15px;
            border-radius: 6px;
        }

        button {
            background: #243447;
            padding: 6px 10px;
            font-weight: 600;
        }

        button:hover { background: #34516b; }
        button:pressed { background: #182838; }
        button:focus { border: 2px solid #2edcb3; }
        #save { background: #1f7a5a; }
        .primary { border-radius: 8px; }
    "#,
)?;

let mut root = DrawenBox::new();
root.set_background(Some(Color::BLACK));
let mut runtime = UiRuntime::with_environment(root, environment);
let save = Styled::new(Button::new())
    .with_id("save")
    .with_class("primary");
let save = runtime.append_child(runtime.root(), save)?;
runtime.append_child(
    save,
    Text::styled("Save", TextStyle::new(15.0, Color::WHITE)),
)?;
```

What DSS supports:

- type, id, class, and state selectors (`button`, `#save`, `.primary`,
  `:hover`, `:pressed`, `:focus`, `:disabled`, `:root`);
- application-defined custom states: any other pseudo-class name (`:invalid`,
  `:dirty`) parses as `PseudoClass::custom(name)` and matches a target carrying
  that state;
- descendant and child combinators (`toolbar button`, `toolbar > button`);
- structural pseudo-classes (`:first-child`, `:last-child`, `:only-child`,
  `:nth-child(2n+1)`) and `:not()`/`:is()`;
- `background`, `color`, `accent-color`, `border`, `padding`, `gap`,
  `font-family`, `font-size`, `font-weight`, `font-style`, `border-radius`,
  `width`, `height`, `min-*`, and `max-*`;
- custom properties with `var()`, `calc()`, `!important`, and the CSS Color
  Level 4 palette including `hsl()`;
- CSS specificity and source order;
- inheritance for text properties and `accent-color`.

What it does not support: sibling combinators, percentages, media queries,
keyframes, animations, or full browser CSS. The runtime owns `:hover` and
`:focus` and adds those states to the node's target automatically. See
[DSS.md](DSS.md).

State-driven styling restyles mounted nodes instead of rebuilding them:
`runtime.add_class(id, "error")`, `remove_class`, `set_classes`,
`set_style_id`, `set_state(id, PseudoClass::custom("invalid"), true)`, and
`set_style_target` are additive over the widget's `Styled` metadata and
survive `move_child`. Equal writes return `Ok(false)` and stay silent; real
changes invalidate layout because DSS rules may size widgets.

## 5. Scrolling and virtual lists

For a small, fully retained list, put a `Column` inside a `ScrollView` and give
the viewport a bounded height:

```rust
use drawen::{Color, Column, ScrollView, SizedBox, Text, render::TextStyle};

let viewport = runtime.append_child(
    runtime.root(),
    SizedBox::new(None, Some(320.0)),
)?;
let scroll = runtime.append_child(viewport, ScrollView::vertical())?;
let content = runtime.append_child(scroll, Column::new())?;
for index in 0..100 {
    runtime.append_child(
        content,
        Text::styled(format!("Row {index}"), TextStyle::new(14.0, Color::BLACK)),
    )?;
}
```

For a large data set, use `VirtualList`. It owns its row data, shapes only the
visible rows, and caches row visuals by stable key:

```rust
use drawen::{VirtualDataSource, VirtualList};

struct Rows(Vec<String>);

impl VirtualDataSource for Rows {
    fn row_count(&self) -> usize {
        self.0.len()
    }

    fn row_key(&self, row: usize) -> u64 {
        row as u64
    }

    fn row_text(&self, row: usize, buffer: &mut String) {
        buffer.clone_from(&self.0[row]);
    }
}

let list = VirtualList::new(
    Rows((0..100_000).map(|index| format!("Row {index}")).collect()),
    28.0,
);
let _selection = list.selection_changed().subscribe(|rows| println!("selected: {rows:?}"));
let list = runtime.append_child(runtime.root(), list)?;
```

`ListView` is the middle ground: the runtime owns each row widget, and the view
lays out only the visible range for a fixed row extent. Use `VirtualList` when
row count is large or row data is expensive to shape; use `ListView` when each
row is a real composed widget.

Every scrolling surface — `ScrollView`, `ListView`, `TextEdit`, `TreeView`,
`VirtualList`, `CodeView`, `MarkdownView` — shows the same overlay scrollbar
when its content overflows: drag the thumb to scroll, click the track to page
by a viewport. The bar reserves no layout space, takes its geometry and tints
from the theme's scrollbar tokens, and intercepts presses before the content
underneath, so a bar press never selects a row or activates a link.
An overflowing `ScrollView` or `ListView` is also a focus stop: arrow keys
step, PageUp/PageDown page by a viewport, and Home/End jump to the edges.

### Variable-height chat history

For a messenger timeline, rows wrap to the viewport width and keep different
heights. Enable measured rows and keep a handle for scroll commands:

```rust
use std::{cell::RefCell, rc::Rc};
use drawen::{VirtualDataSource, VirtualList};

#[derive(Clone)]
struct Messages(Rc<RefCell<Vec<(u64, String)>>>);

impl VirtualDataSource for Messages {
    fn row_count(&self) -> usize {
        self.0.borrow().len()
    }
    fn row_key(&self, row: usize) -> u64 {
        self.0.borrow()[row].0 // stable id, not the index
    }
    fn row_text(&self, row: usize, buffer: &mut String) {
        buffer.clone_from(&self.0.borrow()[row].1);
    }
}

let messages = Messages(Rc::new(RefCell::new(initial)));
let list = VirtualList::new(messages.clone(), 28.0).with_variable_heights(true);
let list_handle = list.handle();
let list = runtime.append_child(runtime.root(), list)?;
```

When older history arrives from the network, prepend it through the shared
source and anchor the reading position in the same UI-thread pass:

```rust
messages.0.borrow_mut().splice(0..0, older);
list_handle.anchor_prepended(older_count);
runtime.invalidate_layout();
```

The offset grows by the prepended extent, selection indices shift with the
data, and measured heights survive because they are keyed by `row_key`. Use
`list_handle.scroll_to_bottom()` after appending a new message while the user
is already at the bottom. Rows are shaped only for the visible window; the
construction height is the estimate for rows that have not been shaped yet.
Measured heights and shaped visuals share one retention limit: rows evicted
far outside the viewport fall back to the estimate on the next height rebuild,
so a million-row history never grows memory without bound.

### Autocomplete and mentions

`Autocomplete` is an editable combobox: typing filters options into a floating
list, `Enter` or a click commits one. With the list closed, `Enter` still
accepts an unambiguous query — an exact option match or the only filtered
option; an ambiguous query keeps the text as typed. `Tab` accepts the active
suggestion and then moves sequential focus onward. Append its popup as the
single child:

```rust
use drawen::Autocomplete;

let field = Autocomplete::new(["alice", "bob", "carol"])
    .with_placeholder("Search people");
let selected = field.selected();
let popup = field.popup(); // obtain before moving the field into the runtime
let field = runtime.append_child(runtime.root(), field)?;
runtime.append_child(field, popup)?;
let _subscription = selected.subscribe(|index| println!("picked {index}"));
```

For mention-style completion inside a composition flow, anchor the popup at
the caret with `.with_caret_anchor(true)` and replace the match predicate with
`.with_filter(|query, option| ...)`. The field handles IME preedit, and the
platform positions the candidate window at its caret automatically.

## 6. A docking workspace

`WorkspaceLayout` is serializable layout data; `DockArea` is the widget that
presents it. The panel widgets are still ordinary runtime children, appended in
the same order as the registered panel IDs.

```rust
use std::{cell::RefCell, rc::Rc};

use drawen::{
    Color, DockArea, DockAxis, LayoutNode, PanelId, Text, WorkspaceLayout, render::TextStyle,
};

let layout = WorkspaceLayout::new(LayoutNode::split(
    DockAxis::Horizontal,
    0.6,
    LayoutNode::Panel { id: PanelId::from("files") },
    LayoutNode::Panel { id: PanelId::from("editor") },
))?;
let layout = Rc::new(RefCell::new(layout));

let mut dock = DockArea::new(Rc::clone(&layout));
dock.register_panel(PanelId::from("files"))?;
dock.register_panel(PanelId::from("editor"))?;

let dock = runtime.append_child(runtime.root(), dock)?;
runtime.append_child(
    dock,
    Text::styled("Files", TextStyle::new(14.0, Color::BLACK)),
)?;
runtime.append_child(
    dock,
    Text::styled("Editor", TextStyle::new(14.0, Color::BLACK)),
)?;
```

Persist `WorkspaceLayout` as JSON at the application boundary, not the live
widget tree. Tabs, floating panels, MDI documents, split resizing, and restore
validation are covered in [DOCKING.md](DOCKING.md) and the `workspace` example.

## 7. Video and audio

Both players share one configuration vocabulary: `PlayerTheme`,
`PlayerBehavior`, and a plain control set. Open media through the backend that
matches the file:

```rust
use drawen::{Color, PlayerBehavior, PlayerTheme, Video, VideoControls};

// Pure Rust, in-process. H.264 video only; no audio.
let video = Video::open_paleo("clip.mp4")?
    .with_title("A short film")
    .with_subtitle("Paleo · 1080p")
    .with_control_set(VideoControls::new())
    .with_theme(PlayerTheme::new().with_accent(Color::rgba8(255, 45, 85, 255)))
    .with_behavior(PlayerBehavior::new().with_auto_hide(None));
let video = runtime.append_child(runtime.root(), video)?;

// External ffmpeg/ffprobe. Broad codecs, but no audio track.
// let video = Video::open("clip.mp4")?;
```

The overlay behaves like a web player: hovering shows it, inactivity hides it
after `PlayerBehavior::auto_hide` (three seconds by default), the center badge
pauses, and the seek bar shows a hover time preview. Set `auto_hide: None` to pin
the controls, or start from `VideoControls::none()` / `minimal()`.

For files with audio, enable the `audio` feature and open the audio-mastered
Paleo session:

```text
cargo add drawen --features audio,director
```

```rust
// H.264 video (when present) plus decoded audio through the default output.
let video = Video::open_paleo_audio("clip.mp4")?;
let video = runtime.append_child(runtime.root(), video)?;
```

The audio player is a separate widget over the same `MediaSession` contract:

```rust
use drawen::{AudioControls, AudioPlayer, AudioPlayerLayout, PlayerTheme, RepeatMode};

let audio = AudioPlayer::open("song.flac")?
    .with_title("Night drive")
    .with_subtitle("Paleo · FLAC")
    .with_layout(AudioPlayerLayout::Inline)
    .with_control_set(AudioControls::new())
    .with_repeat(RepeatMode::All)
    .with_theme(PlayerTheme::new().with_accent(Color::rgba8(46, 196, 182, 255)));

// Take the signals before moving the widget into the tree.
let previous = audio.previous_requested();
let next = audio.next_requested();
let audio = runtime.append_child(runtime.root(), audio)?;
previous.subscribe(|()| { /* load the previous track */ });
next.subscribe(|()| { /* load the next track */ });
```

`AudioPlayerLayout::Compact` collapses to a single row for tight surfaces.
Previous and next are requests: subscribe to the signals and rebuild the player
with the new session, so the widget never invents playlist policy. `RepeatMode`
and shuffle are also signals rather than implicit playlist mutations.

Both players present frames and forward play/pause/seek/rate intent to their
`MediaSession`. They do not own a timer. Return `runtime.next_frame_in()` from
`WindowApplication::next_frame_in` so the event loop ticks playback while the
session is active. Forward presentation changes and the hidden tick as well:

```rust
fn presentation_changed(&mut self, presentation: WindowPresentation) -> WindowAction {
    self.runtime.set_presented(presentation.is_presented());
    WindowAction::None
}

fn tick(&mut self, delta: std::time::Duration) -> bool {
    self.runtime.tick(delta)
}

fn next_frame_in(&self) -> Option<std::time::Duration> {
    self.runtime.next_frame_in()
}
```

A hidden runtime freezes visual transitions and animated images, but keeps
`Video` and `AudioPlayer` sessions on the low-frequency background cadence.

Audio is the master clock in `AudioPaleoSession`. If the window is minimized or
occluded, use `drawen-director` to stop video presentation while keeping audio,
and opt into background playback explicitly. See [MEDIA.md](MEDIA.md),
[PALEO.md](PALEO.md), and the background-playback section in the README.

## 8. Tooltips, popovers, and floating menus

Floating surfaces do not expand in place. `UiRuntime` owns an overlay layer:
a widget requests placement through `LayoutContext::layout_child_overlay`, and
the runtime measures the content only while it is visible, flips it to the
opposite side when it would leave the window along that side's axis, clamps it
inside the viewport margin, paints it above the rest of the tree, and hit tests
it first. Open overlays stack LIFO by open time: the surface opened last paints
on top and receives hits first, regardless of where its owner sits in the tree,
and a nested menu always stacks above the modal that contains it.

Stacking orders the layer but does not own it. The runtime also records which
overlay opened each surface, so closing a modal or popover cascades to the
overlays opened from inside it: they close in the same pass and their owners'
open flags are synced, so nothing reappears when the surface is reopened.
Closing an overlay returns keyboard focus to the widget that held it when the
overlay opened; if that opener was removed or hidden in the meantime, focus
falls back to the root instead of a dead handle. Overlay content stays a normal
retained subtree, so bubbling, focus, and accessibility keep working.

Placement resolves to a side and a budget. `place_overlay` returns a
`ResolvedOverlay` carrying the origin, the side actually used after flipping,
and the largest size that fits on that side without covering the anchor. When
the measured content is bigger than that budget, the runtime re-measures it with
capped constraints, so a long menu shrinks and scrolls instead of overflowing.
The resolved side is also what anchor-facing decorations, such as the tooltip
nib, follow after a flip.

`Tooltip` wraps one anchor and adds a non-interactive hover hint:

```rust
use std::time::Duration;
use drawen::{Button, Color, OverlayPlacement, Text, Tooltip, TextStyle};

let tooltip = Tooltip::new("Refresh")
    .with_placement(OverlayPlacement::top())
    .with_delay(Duration::from_millis(400));
let tooltip = runtime.append_child(runtime.root(), tooltip)?;
let button = runtime.append_child(tooltip, Button::new())?;
runtime.append_child(button, Text::styled("Refresh", TextStyle::new(14.0, Color::BLACK)))?;
```

The bubble is painted through the runtime's floating pass, so toolbars and later
siblings cannot cover it, and it is skipped by hit testing: moving the pointer
onto the bubble dismisses it. A small nib points at the anchor and follows the
resolved side after a flip. Near a window edge the bubble shrinks to the space
available and clips its text rather than covering the anchor. Reduced motion
removes the fade. The hint shows on hover and when the anchor gains keyboard
focus, and stays while either remains; it also becomes the anchor's accessible
description, so assistive technologies read it even while the bubble is hidden.

`Popover` has exactly two children: the anchor and the floating content.

```rust
use drawen::{Button, Color, OverlayPlacement, Popover, PopoverTrigger, Text, TextStyle};

let popover = Popover::new()
    .with_trigger(PopoverTrigger::Primary)
    .with_placement(OverlayPlacement::bottom());
let popover = runtime.append_child(runtime.root(), popover)?;
let anchor = runtime.append_child(popover, Button::new())?;
runtime.append_child(anchor, Text::styled("Options", TextStyle::new(14.0, Color::BLACK)))?;

// Child 1 is the floating panel, built like any other subtree.
let panel = runtime.append_child(popover, /* your menu or form */)?;
```

Light dismissal is on by default: a primary click outside the content and its
anchor, Escape, or losing window focus asks the popover to close. Use
`.with_dismiss(DismissPolicy::None)` for surfaces the application closes itself,
such as a modal dialog or a command palette. `PopoverTrigger::Secondary` opens
the panel at the pointer, which is the usual context-menu shape.
`PopoverTrigger::Manual` is the default: the application calls `set_open`,
`open_at`, or `close` and reacts to the `opened()` and `closed()` signals.

`Menu` supplies the rows for a dropdown or context menu. It is data-driven,
paints its own surface, and handles pointer and keyboard navigation. When the
overlay layer caps its height, the list scrolls: the wheel and the arrow keys
keep the active row visible, and clicks land on the scrolled row under the
pointer:

```rust
use drawen::{Button, Menu, MenuEntry, Popover, PopoverTrigger};

let menu = Menu::new([
    MenuEntry::item("Duplicate").with_shortcut("Ctrl+D"),
    MenuEntry::item("Rename").with_shortcut("F2"),
    MenuEntry::separator(),
    MenuEntry::item("Move to trash").with_shortcut("Del"),
]);
let selected = menu.selected();
let popover = Popover::new().with_trigger(PopoverTrigger::Primary);
let popover = runtime.append_child(runtime.root(), popover)?;
let anchor = runtime.append_child(popover, Button::new())?;
let menu = runtime.append_child(popover, menu)?;

selected.subscribe(|index| { /* run the action */ });
// After opened() fires and dispatch_event returns, move focus into the menu
// with runtime.focus_widget(menu) so the arrow keys reach it.
```

Use `PopoverTrigger::Secondary` for a context menu: the same menu opens at the
pointer instead of the anchor's edge. Selecting a row emits `selected(index)` and
asks the runtime to dismiss the surrounding overlay, so the application does not
close it manually. Separators and disabled rows are skipped by keyboard
navigation and the pointer hover highlight, and never emit. The menu's value
names the highlighted row, and every entry is also a named `MenuItem` child
node (separators stay hidden, disabled entries report `DISABLED`, shortcuts
become descriptions): Click or Select on a child activates that entry, and
Increment/Decrement on the menu step the highlight over disabled rows, so
assistive tech can pick an item without a pointer.

Rules that keep overlays predictable:

- Placement is a request, not a coordinate. Choose a side and an alignment with
  `OverlayPlacement` and let the runtime flip and clamp.
- Oversized content shrinks to the space available on the resolved side and
  scrolls there; do not force a fixed height that would cover the anchor.
- Overlay content is still a normal subtree. Do not also position it absolutely.
- A closed popover does not lay out its panel, so hidden menus cost no geometry
  work.
- Keep overlay trees shallow. They are painted last and hit tested first, but
  they are not a second window.

## 9. Modal dialogs

A modal is the same overlay layer with three extra guarantees: the runtime paints
a themed scrim behind it, blocks pointer input to the tree behind it, and keeps
sequential focus inside it. Build it from two widgets: `Modal` is an invisible
one-child host, and `Dialog` is the visible panel.

```rust
use drawen::{Button, Column, Dialog, Modal, Row, Text, TextStyle};

let modal = Modal::new();
let handle = modal.handle();
let modal = runtime.append_child(runtime.root(), modal)?;

let dialog = runtime.append_child(modal, Dialog::new())?;
let content = runtime.append_child(dialog, Column::new())?;
let title = runtime.append_child(content, Text::styled("Delete project?", TextStyle::new(18.0, ink)))?;
// ... body text and an action row with Cancel and Delete buttons ...
let cancel = runtime.append_child(actions, Button::new())?;
```

Open and close it through the handle. Changing the handle does not lay out the
panel, so invalidate layout once per change:

```rust
handle.open();
runtime.invalidate_layout();
// On the next frame, after layout, move focus into the dialog:
let _ = runtime.focus_widget(cancel);
```

`Dialog` is a single-child surface with padding, rounded corners, a border, and a
soft shadow. It reports the `Dialog` accessibility role with the modal state.
The `Modal` host itself is zero-size and skips hit testing, so it does not affect
the surrounding layout.

Light dismissal is on by default: Escape, a primary click on the scrim, or
losing window focus closes the modal and emits `closed()`. Use
`.with_dismiss(DismissPolicy::None)` for a dialog that only its own buttons may
close. When a light modal closes itself, the runtime invalidates layout and
returns focus to the widget that held it when the modal opened; closing through
the handle restores focus on the next layout pass. The application only needs
to react to `closed()`.

Rules for modal dialogs:

- Put the `Modal` in the tree once and toggle the handle, rather than adding and
  removing nodes.
- Lay out after opening before focusing a control inside it. A closed modal does
  not lay out its panel, so focus metadata is stale until the next pass.
- Prefer a `Modal -> Dialog -> Column` structure. The `Dialog` is the panel users
  see; the `Modal` only supplies centering, the scrim, and the focus trap.
- Do not nest a second modal inside a modal. Open a popover or menu from inside
  the dialog instead; the runtime still dismisses those with the dialog.

## 10. A command palette

A command palette is a modal search surface: a query field above a filtered
list of commands. `CommandPalette` is data-driven like `Menu` — it owns its
query editor and rows, so it needs no child widgets. Place it directly as the
single child of a `Modal`:

```rust
use drawen::{CommandPalette, Modal, PaletteCommand};

let modal = Modal::new();
let handle = modal.handle();
let modal = runtime.append_child(runtime.root(), modal)?;

let palette = CommandPalette::new([
    PaletteCommand::new("Open file").with_hint("Ctrl+O"),
    PaletteCommand::new("Save all").with_hint("Ctrl+S"),
    PaletteCommand::new("Copy path"),
]);
let executed = palette.executed();
let palette = runtime.append_child(modal, palette)?;
```

Open it like any modal, then focus the palette after the next layout pass:

```rust
handle.open();
runtime.invalidate_layout();
// On the next frame, after layout:
let _ = runtime.focus_widget(palette);
```

Typing filters commands by case-insensitive substring; the first match is
active immediately. Arrow keys move the active row, Enter executes it, and a
primary click on a row executes it directly. The query field supports the usual
single-line editing: caret movement, shift selection, clipboard, and undo.

`executed()` emits the command's index in the original list, then the palette
asks the runtime to dismiss the surrounding overlay — which closes a
light-dismiss `Modal`. Escape and scrim clicks close the palette through the
same modal dismissal; the palette itself does not handle Escape.

```rust
let _subscription = executed.subscribe(move |index| {
    // Run the command, set a dirty flag, request one redraw.
});
```

Rules for command palettes:

- Keep the command list fixed at construction. The palette filters and scrolls
  the rows itself; it shows up to eight rows and scrolls the rest.
- React to `executed()` with plain state changes; the modal closes itself, so
  do not call `handle.close()` again from the handler.
- Use `matched()` and `active_command()` for read-only inspection, and
  `query()` for the current filter text.
- Style it through the `command-palette` style target; padding, background,
  border, corner radius, foreground, and accent resolve from DSS or the theme.

## 11. Toast notifications

Toasts are transient notifications stacked in a window corner. `ToastHost` is a
zero-size widget that paints its cards through the floating paint pass, so they
appear above the tree and any open overlays without affecting layout or focus.
A shared `ToastHandle` shows and dismisses them:

```rust
use drawen::{Toast, ToastHost, ToastTone};

let host = ToastHost::new();            // bottom-right corner by default
let handle = host.handle();
let host = runtime.append_child(runtime.root(), host)?;

// From a signal handler or window_event:
let _ = handle.show(Toast::new("Project saved").with_tone(ToastTone::Success));
// ... then invalidate paint and request one redraw.
```

Each toast fades in, stays for its duration (four seconds by default, override
with `.with_duration(...)`), fades out, and removes itself. Timed dismissal runs
through `Widget::advance_animation`; while any toast is queued,
`runtime.next_frame_in()` keeps scheduling frames, so the standard
`tick`/`next_frame_in` wiring in `WindowApplication` is all the timing support
an application needs. Durations keep elapsing while the window is hidden or
minimized, so stale notifications expire in the background instead of piling up
and appearing all at once on restore.

Cards are interactive. Hovering a card pauses its countdown so the user can
read it; the clock resumes when the pointer leaves. Clicking a card's body
closes it early and emits `dismissed(id)`. A toast built with
`Toast::new(...).with_action("Undo")` paints an accent action button; clicking
it emits `action_clicked(id)` and closes the toast, and the application performs
the labelled work. Both signals are user-only — programmatic `handle.dismiss`
does not emit them. The host also exposes an accessibility Click action that
closes the newest toast.

The queue keeps at most five toasts and drops the oldest when a sixth arrives.
`handle.dismiss(id)` removes one early, `handle.clear()` removes all, and
`shown()` emits the identifier of each new toast. Use
`.with_corner(ToastCorner::TopRight)` (or `TopLeft` / `BottomLeft`) to move the
stack; top corners keep the newest toast at the top edge, bottom corners at the
bottom edge.

Rules for toasts:

- Show toasts from plain state changes; do not append a widget per notification.
  The host owns the queue and the cards.
- Keep toasts to status reports and at most one short action. Reach for a dialog
  or alert when the user must make a decision or fill a form.
- Invalidate paint, not layout, after `show` / `dismiss` / `clear`. The host
  computes card geometry at paint time from the live queue.
- Keep messages short. Cards wrap at 360 logical pixels and never take focus.

## 12. A split button

A `SplitButton` joins a primary action to a dropdown arrow. The left segment
runs the default action and emits `activated()`; the right segment toggles a
floating menu supplied as the widget's single child, usually a `Menu`:

```rust
use drawen::{Menu, MenuEntry, SplitButton};

let split = SplitButton::new("Save");
let activated = split.activated();
let opened = split.opened();
let split = runtime.append_child(parent, split)?;

let menu = Menu::new([
    MenuEntry::item("Save as…").with_shortcut("Ctrl+Shift+S"),
    MenuEntry::item("Save all"),
]);
let selected = menu.selected();
let menu = runtime.append_child(split, menu)?;
```

The menu floats through the same overlay layer as `Popover`, anchored below the
button and aligned to its trailing edge. It is measured only while open. Light
dismissal is on by default: an outside primary click, Escape, or window focus
loss closes the menu, and selecting a row dismisses it through the same path.

Wire the signals like any other overlay:

- `activated()` fires on a completed primary-segment click, Enter, or Space.
- `opened()` / `closed()` fire on every menu transition. On `opened`, invalidate
  layout and focus the menu after the next pass so arrow keys work immediately.
- The child menu's `selected(index)` reports the chosen row; the split button
  closes itself, so do not call `set_open(false)` from the handler.

```rust
subscriptions.push(opened.subscribe({
    let pending_layout = Rc::clone(&pending_layout);
    let pending_focus = Rc::clone(&pending_focus);
    move |()| {
        pending_layout.set(true);
        pending_focus.set(Some(menu));
    }
}));
```

Rules for split buttons:

- Give the widget exactly one child: the floating menu. The primary label is a
  string passed to `new`, not a `Text` child.
- `ArrowDown` opens the menu from the keyboard; Enter and Space always activate
  the primary segment, never the arrow.
- Style it through the `split-button` style target; padding, background, border,
  corner radius, and foreground resolve from DSS or the theme. The arrow segment
  shares the surface and is separated by a one-pixel divider.
- Call `set_open` only from plain state changes and pair it with
  `invalidate_layout`; pointer and keyboard paths request layout themselves.


## 13. Property bindings

`Signal<T>` notifies; `Property<T>` stores. A property is a value cell with a
change signal: clones share one value, and `set` emits `changed` only when the
value actually differs. `UiRuntime::bind` copies a source property into a
widget property and keeps it in sync:

```rust
use drawen::{Binding, Button, Property};

let is_valid = Property::new(false);
let button = Button::new();
let enabled = button.enabled();
let button = runtime.append_child(runtime.root(), button)?;

let _binding: Binding = runtime.bind(&enabled, &is_valid);

// Later, from a signal handler or any UI-thread code:
is_valid.set(true); // the button enables and a redraw is requested
```

The runnable version is
[`bound_app.rs`](../crates/drawen/examples/bound_app.rs): widget signals write
into state properties, property subscriptions derive validity, and the binding
drives `Button::enabled`.

Rules that keep bindings thin:

- A binding is one-way, synchronous, and UI-thread-local. It copies the current
  source value once at `bind`, then on every source change. There is no
  dependency graph and no queued delivery; `bind_two_way` / `bind_two_way_layout`
  are sugar for two opposite one-way binds (the second argument's value wins at
  setup), not a second state system. For intent-driven reverse flow, subscribe
  to the widget signal and write the state property explicitly, exactly as in
  recipe 3.
- Keep every `Binding` alive like a `Subscription`; dropping it disconnects the
  copy immediately. The target keeps its last value.
- Equal writes are silent, so chains and cycles of bindings converge instead of
  looping. Do not build observer pyramids on top of this; derive state in plain
  Rust subscriptions.
- Bound and watched properties wake the runtime themselves: the change drains
  into `take_redraw_request`, `tick`, and `paint`. An event loop whose painted
  state is all properties can drop the manual dirty flag from recipe 3.
- The state contract is uniform: state is a `Property<T>`, user intent is a
  user-only `Signal<T>`, builders are `with_*`, and `&mut` setters
  (`set_text`, `set_selected`, …) are conveniences over the same property —
  they normalize like a binding copy and emit the property's `changed()`,
  never the user-only widget signal. A mounted widget's properties are watched
  automatically (see the next rule), so a direct `set` on them invalidates by
  itself; a direct `set` on application state nobody watches or binds is
  silent — watch or bind it, or invalidate explicitly. `widget_mut` already
  invalidates layout for setters called through it, and the typed
  `widget_mut_as::<Button>(id)` does the same while handing back the concrete
  widget (`widget_as::<Button>(id)` reads without invalidating). See the AI
  guide's "State, intent, and builders" section.
- Mounted widget properties watch themselves: when a widget enters the tree
  (`append_child`, gem placement, overlay mount), the runtime calls
  `Widget::register_properties` and standard widgets declare every bindable
  property there — paint-only or layout. `enabled.set(false)` on an appended
  button repaints without a `watch` or `bind`. Drawen still does not auto-track
  dependencies: reading `prop.get()` in `paint` or `layout` subscribes nothing,
  and application state no widget declares stays explicit. Use
  `runtime.watch(&property)` for shared state a custom widget reads without
  declaring it. Use `bind_layout` / `watch_layout` when the value participates
  in layout; layout damage implies paint damage, so `watch_layout` is also
  correct for a value that affects both geometry and appearance, and the next
  paint re-runs layout automatically.
- Deduplication is exact `PartialEq`. A float property never dedups `NaN` and
  treats `0.0`/`-0.0` as equal; keep its domain sanitized with
  `Property::normalized` (as `Slider::value` does) rather than relying on
  equality to reject bad values.
- Bindable widget properties: `Button::enabled()`, `Checkbox::checked()`,
  `Checkbox::enabled()`, `Switch::checked()`, `Switch::enabled()`,
  `TextField::enabled()`, `Dropdown::enabled()`, and `Expander::expanded()`
  return `Property<bool>`;
  `Slider::value()`, `ProgressBar::progress()`, `ImageViewer::zoom()`,
  `Splitter::ratio()`, `ScrollView::offset()`, `ListView::offset()`,
  `VirtualList::offset()`, and `VirtualTable::offset()` return
  `Property<f32>`; `Spinner::progress()` returns `Property<Option<f32>>` (`None`
  is indeterminate); `TabBar::selected()`, `SegmentedControl::selected()`, and
  `Dropdown::selected()` return `Property<Option<usize>>`;
  `RadioGroup::selected()` returns `Property<Option<T>>`; `TextField::text()`,
  `TextEdit::text()`, `Autocomplete::query()`, and `CommandPalette::query()`
  return `Property<String>`; `Text::styled`/`Text::wrapping` expose
  `text() -> Option<Property<String>>` (`None` for a pre-shaped label).
  A disabled control ignores user input, skips focus, and matches `:disabled`
  in DSS. `Button`, `Checkbox`, `Switch`, `TextField`, `Dropdown`, `Slider`,
  `NumberInput`, `DatePicker`, `DateRangePicker`, `TreeView`, `TabBar`, and
  `SegmentedControl` expose `enabled() -> Property<bool>` with
  `with_enabled`/`set_enabled`; a disabled control paints muted colors from the
  theme's `disabled_foreground`.

### Binding toggles and sliders

The same shape drives every bindable control. For a checkbox, bind the checked
property and keep the user-only `toggled()` signal for the reverse direction:

```rust
use drawen::{Checkbox, Property};

let agreed = Property::new(false);
let checkbox = Checkbox::new();
let checked = checkbox.checked();
let toggled = checkbox.toggled();
let checkbox = runtime.append_child(runtime.root(), checkbox)?;

let _binding = runtime.bind(&checked, &agreed); // state -> widget
let _subscription = toggled.subscribe(move |value| {
    agreed.set(*value); // widget -> state
});
```

The two directions form a cycle that converges: a user toggle writes `agreed`,
the binding copies the same value back into `checked`, and the equal write is
silent. `Slider::value()` works the same way and clamps every copied write to
`[minimum, maximum]`, so an out-of-range source cannot push the thumb off the
track:

```rust
use drawen::{Property, Slider};

let volume = Property::new(0.5_f32);
let slider = Slider::new(0.0, 1.0);
let value = slider.value();
let slider = runtime.append_child(runtime.root(), slider)?;

let _binding = runtime.bind(&value, &volume);
volume.set(2.0); // clamped to 1.0
```

Read a scalar with `.get()`: `checkbox.is_checked()`, `slider.value().get()`.
A property's `changed()` fires on every write; the widget's `toggled()` /
`changed()` signal fires only on user interaction.

A focused `Slider` steps by 1/100 of its range with the arrow keys (holding a
key keeps stepping), by 1/10 with PageUp/PageDown, and jumps to the bounds with
Home/End. Give it an accessible name with `Slider::new(0.0, 1.0).with_label("Volume")`.

### Binding progress, expanders, and selection

`ProgressBar::progress()` is a passive clamped float, exactly like the slider
but without a user signal: bind it with `runtime.bind(&bar.progress(),
&state.fraction)` and every copy stays in `0.0..=1.0`.

Choose `bind` versus `bind_layout` by whether the value changes geometry.
`Expander::expanded()` and `TabBar::selected()` change what is laid out (the
body section, the active page), so bind them with `bind_layout`; the next paint
re-measures the tree. `SegmentedControl::selected()` and `Dropdown::selected()`
only repaint, so plain `bind` is enough:

```rust
use drawen::{Expander, Property, TabBar};

let open = Property::new(false);
let expander = Expander::new("Advanced");
let expanded = expander.expanded();
let expander = runtime.append_child(runtime.root(), expander)?;
let _binding = runtime.bind_layout(&expanded, &open); // geometry -> bind_layout

let tab = Property::new(Some(0_usize));
let tabs = TabBar::new(["Home", "Settings"]);
let selected = tabs.selected();
let tabs = runtime.append_child(runtime.root(), tabs)?;
let _binding = runtime.bind_layout(&selected, &tab);
```

Selection properties normalize against the fixed item count: a binding copy of
an out-of-range index resolves to `None` (no selection) rather than panicking,
so a stale source index cannot select a nonexistent tab. The direct setters
(`set_selected`) still panic on an invalid index, exactly as `Slider::set_value`
asserts finiteness while its normalizer stays lenient for binding copies.

The expander's height animates between the header alone and the header plus
the body over the theme's `animation_duration`, eased by its `motion_curve`;
the body keeps its natural size and the section clips it while the height
travels. Reduced motion or a zero theme duration snaps the height. The binding
drives the target state — the glide is internal animation state, not a second
property, and a settled expander schedules no frames.

### Binding spinners, radio groups, zoom, and split ratios

`Spinner::progress()` is a clamped `Property<Option<f32>>`: `None` means
indeterminate and `Some` is clamped to `0.0..=1.0`, so bind a task fraction with
`runtime.bind(&spinner.progress(), &state.fraction)`. The animation phase is
internal animation state, not a bindable property.

`RadioGroup::selected()` is a generic `Property<Option<T>>` shared by every
button in the group, so one binding drives the whole set:

```rust
use drawen::{Property, RadioGroup};

let choice = Property::new(Some("small"));
let group = RadioGroup::new();
let _binding = runtime.bind(&group.selected(), &choice);
```

Unlike the widget user signals, `RadioGroup::changed()` fires on every
`set_selected` that stores a new value, whether from a click or a programmatic
call; `clear()` stays silent on it. The property's own `changed()` fires on every
write, including binding copies.

The group is also the keyboard unit: its buttons form a **single tab stop** (the
selected member, or the first when nothing is selected), and Arrow keys move the
selection and focus between mounted members with wrap-around. Removed or hidden
members drop out automatically. Name the group for assistive technology with
`RadioGroup::new().with_label("Text size")`; each button then reports its
position-in-set and the group name.

`ImageViewer::zoom()` and `Splitter::ratio()` change geometry (the drawn image
scale and the pane sizes), so bind them with `bind_layout`; the next paint
re-measures and, for the viewer, re-clamps the pan offset. Both normalize every
copied write to their configured range. Configure the viewer's range with
`with_zoom_range` **before** binding `zoom()`: the builder rebuilds the property
with the new bounds.

```rust
use drawen::{ImageViewer, Property, SplitAxis, Splitter};

let zoom = Property::new(1.0_f32);
let viewer = ImageViewer::new(image).with_zoom_range(0.5, 8.0);
let _binding = runtime.bind_layout(&viewer.zoom(), &zoom);

let ratio = Property::new(0.5_f32);
let splitter = Splitter::new(SplitAxis::Horizontal, 0.5);
let _binding = runtime.bind_layout(&splitter.ratio(), &ratio);
```

### Binding text and scroll offsets

`TextField::text()`, `TextEdit::text()`, `Autocomplete::query()`, and
`CommandPalette::query()` are `Property<String>`. Text changes the control's
size (or the filtered rows), so bind with `bind_layout`:

```rust
use drawen::{Property, TextField};

let name = Property::new(String::new());
let field = TextField::new();
let text = field.text();
let field = runtime.append_child(runtime.root(), field)?;
let _binding = runtime.bind_layout(&text, &name);
```

The editor stays the source of truth for the caret and undo history. A user edit
syncs the property from the editor and keeps the caret; an external write (a
binding copy or a direct `set`) is reconciled into the editor at the next layout
or event, which replaces the text and resets the caret. Single-line properties
strip line breaks; `TextEdit` keeps them and folds CRLF to LF. Every write is
normalized, so a binding copy cannot inject a newline into a single-line field.
Read the scalar with `field.text().get()`. The property's `changed()` fires on
every write; the widget's user `changed()` / `query_changed()` fires only on user
edits (and, for the combobox, commits).

Because user edits update the property, `bind_two_way_layout` keeps field and
state equal in both directions: the reverse copy carries each edit into the
state property, and the forward copy of the same value is deduplicated, so
reconciliation is a no-op and the caret survives:

```rust
// Sugar for two opposite one-way binds merged into one Binding; keep it alive
// (or pass it to `runtime.retain(...)` / `runtime.retain_for(node, ...)`).
let _binding = runtime.bind_two_way_layout(&text, &name);
```

A read-only label follows state the same way. `Text::styled` and
`Text::wrapping` expose their string as `text() -> Option<Property<String>>`
(`None` for a pre-shaped `Text::new(layout)`, which is fixed). Capture the
property before appending and bind it with `bind_layout` — text changes the
label's size:

```rust
use drawen::{Property, Text, render::TextStyle};

let status = Property::new(String::from("Idle"));
let label = Text::styled("Idle", TextStyle::new(14.0, color));
let text = label.text().expect("styled text is property-driven");
let label = runtime.append_child(runtime.root(), label)?;
let _binding = runtime.bind_layout(&text, &status);
status.set(String::from("Done")); // reshapes on the next layout pass
```

The label reconciles the property at layout: a changed string reshapes
through the existing memoized request and clears any read-only selection,
while equal writes keep the cached shaping. `label.set_text("...")` writes
the same property for code holding the widget before appending it; it panics
for a pre-shaped label. Derive display strings in plain Rust subscriptions
and bind the result, as the live counter in
[`bound_app.rs`](../crates/drawen/examples/bound_app.rs) does.

`ScrollView::offset()` and `ListView::offset()` are `Property<f32>` bound with
`bind_layout` (the offset positions the child or the visible rows). Their upper
bound depends on the measured content and viewport, which are only known at
layout, so the property normalizer keeps the offset finite and non-negative and
layout re-applies the dynamic upper bound, writing the clamped value back only
when it differs. A binding copy beyond the content is clamped on the next paint:

```rust
use drawen::{Property, ScrollView};

let scroll = Property::new(0.0_f32);
let view = ScrollView::vertical();
let offset = view.offset();
let view = runtime.append_child(runtime.root(), view)?;
let _binding = runtime.bind_layout(&offset, &scroll);
scroll.set(500.0); // clamped to content - viewport on the next layout
```

Wheel scrolling is direct by default; the wheel honors the cross-axis delta
when the primary axis reports none, so a horizontal view also scrolls with a
plain vertical wheel.
`ScrollView::vertical().with_smooth_scrolling(true)` opts into an exponential
glide (120 ms time constant, snapping within half a pixel) that writes the same
offset property each frame, so bindings and `changed` subscriptions follow the
motion. A programmatic `set_offset` or a bound write jumps immediately and
retargets the glide; reduced motion scrolls directly, and a settled view
schedules no frames.

An overflowing `ScrollView` is a focus stop: arrow keys along its axis step by
one wheel notch, Page Up/Page Down step by a viewport, and Home/End jump to the
edges. An overlay scrollbar appears along the trailing edge (theme scrollbar
tokens, no layout space reserved); drag its thumb to scroll or click the track
to page. The bar press is intercepted in the capture phase, so interactive
content underneath never steals it.

`VirtualList::offset()` and `VirtualTable::offset()` are the same
`Property<f32>` bound with `bind_layout`. The data-driven list keeps its
`VirtualListHandle` command queue: `anchor_prepended`, `set_offset`, and
`scroll_to_bottom` still batch for the next layout and write the same property,
so a bound offset stays consistent with programmatic scrolling and history
anchoring. The `scroll_to_bottom` infinity sentinel is resolved against the
measured content end at layout, never stored in the property.

### Migrating from 0.3

The property conversion is a breaking-change batch for 0.4.0:

| 0.3 | 0.4 |
| --- | --- |
| `Checkbox::is_checked` / `Switch::is_checked` were `const fn` | still return `bool`, but are no longer `const` |
| `Slider::value() -> f32` (a `const fn`) | `Slider::value() -> Property<f32>`; read with `slider.value().get()` |
| `ProgressBar::progress() -> f32` (a `const fn`) | `ProgressBar::progress() -> Property<f32>`; read with `.progress().get()`; `new()` also loses `const` |
| `Expander::is_expanded` was a `const fn` | still returns `bool`, but is no longer `const`; `with_expanded` loses `const` |
| `TabBar::selected` / `SegmentedControl::selected` / `Dropdown::selected` were `const fn -> Option<usize>` | return `Property<Option<usize>>`; read with `.selected().get()` |
| `Spinner::progress() -> Option<f32>` (a `const fn`) | `Spinner::progress() -> Property<Option<f32>>`; read with `.progress().get()` |
| `RadioGroup::selected() -> Option<T>` | `RadioGroup::selected() -> Property<Option<T>>`; read with `.selected().get()` |
| `ImageViewer::zoom() -> f32` (a `const fn`) | `ImageViewer::zoom() -> Property<f32>`; read with `.zoom().get()` |
| `Splitter::ratio() -> f32` (a `const fn`) | `Splitter::ratio() -> Property<f32>`; read with `.ratio().get()` |
| `TextField::text()` / `TextEdit::text()` / `Autocomplete::query()` / `CommandPalette::query()` were `&str` | return `Property<String>`; read with `.text().get()` / `.query().get()` |
| `ScrollView::offset()` / `ListView::offset()` were `const fn -> f32` | return `Property<f32>`; read with `.offset().get()`; `ScrollView::new` / `vertical` / `horizontal` lose `const` |
| `VirtualList::offset()` was a `const fn -> f32` | returns `Property<f32>`; read with `.offset().get()`; the handle command queue is unchanged |
| `VirtualTable` had no public offset accessor | gains `offset() -> Property<f32>` and `set_offset` (additive) |
| `Checkbox::set_checked` / `Switch::set_checked` emitted nothing | emit `checked().changed()` on a real change (still not `toggled()`) |
| `Slider::set_value` emitted nothing | emits `value().changed()` on a real change (still not the user `changed()`) |
| `ProgressBar::set_progress` / `Expander::set_expanded` / the selection `set_selected` emitted nothing | emit the property's `changed()` on a real change (still not the user signal) |
| `Spinner::set_progress` / `ImageViewer::set_zoom` / `ImageViewer::reset_view` emitted nothing | emit the property's `changed()` on a real change (still not the user signal) |
| `TextField::set_text` / `TextEdit::set_text` / `Autocomplete::set_query` / `ScrollView::set_offset` / `ListView::set_offset` / `VirtualList::set_offset` emitted nothing | emit the property's `changed()` on a real change (still not the user signal); `CommandPalette` gains a `set_query` |

`Slider::minimum()` and `Slider::maximum()` stay `const fn -> f32`, as do
`ImageViewer::minimum_zoom()`, `ImageViewer::maximum_zoom()`, the viewer's pan
and checkerboard accessors, and `ListView::item_extent()`. The user-interaction
signals (`toggled()`, `changed()`, `activated()`, `zoom_changed()`, `resized()`,
`query_changed()`, `selected()`, `executed()`) are unchanged, so existing
subscription code keeps compiling; only `const` contexts and scalar reads
(`.value()`, `.progress()`, `.selected()`, `.zoom()`, `.ratio()`, `.text()`,
`.query()`, `.offset()`) need updating to `.get()`. Setter signatures are
unchanged. `RadioGroup::changed()` keeps its 0.3 semantics (fires on every
`set_selected`, silent on `clear`); only the `selected()` return type changed.

## 14. Copyable text

`Text` is decorative by default: it ignores pointer input and focus. Call
`.selectable()` to let the reader select and copy it without ever editing it:

```rust
use drawen::{Text, TextStyle};

let label = Text::styled("Build 2026.11.27", TextStyle::new(14.0, color)).selectable();
let label = runtime.append_child(parent, label)?;
```

A selectable label accepts focus and pointer input:

- Drag to select a range; the selection paints with the theme selection color.
- Double-click to select a word; Shift-click to extend from the anchor.
- Arrow keys move the selection focus: Shift extends from the anchor, a plain
  arrow collapses to the selection edge, Home/End jump to the text ends.
  Auto-repeat is honored, and steps never split a UTF-8 character.
- Ctrl+C copies the selection to the clipboard, Ctrl+A selects everything, and
  Escape clears it.

The text is read-only: there is no caret editing, undo, or paste. Reach for
`TextEdit` when the user must change the content. Accessibility reports a
focusable, read-only label whose value is the full text.

Rules for copyable text:

- Opt in per label with `.selectable()`; leave ordinary captions decorative so
  they do not steal focus or intercept clicks meant for a surrounding button.
- Selection works on any `Text` constructor (`new`, `wrapping`, `styled`); the
  byte range maps through the same shaped layout the widget paints.
- Copying uses the runtime clipboard, so a headless runtime keeps an in-memory
  clipboard and tests can assert the copied string directly.
- In a native window, forward the platform clipboard so copies reach the
  operating system: implement `WindowApplication::attach_clipboard` and call
  `runtime.set_clipboard(clipboard)`. The winit adapter supplies an OS-backed
  clipboard through that hook automatically; without the forwarding step the
  runtime keeps its in-memory clipboard and copies stay inside the app.

Typography rides on the same `TextStyle`: `with_align(TextAlign::Center)`
centers lines inside the wrap width, `with_line_height_factor(1.5)` opens up
the line box, `with_letter_spacing(0.5)` adds a gap after every cluster, and
`with_overflow(TextOverflow::Ellipsis)` (optionally `with_max_lines(2)`)
truncates with `…` while keeping the full text copyable. Defaults measure
exactly as before; non-left alignment or clip/ellipsis makes the layout occupy
the wrap width. See [FONTS.md](FONTS.md) for the measurement contract.

The application can also drive the selection programmatically, for example to
highlight a search match. After mounting, reach the label through
`widget_mut_as` so the change repaints:

```rust
let label = runtime.widget_mut_as::<Text>(label_id).expect("a Text label");
label.select(0..5);                 // clamps to whole characters, returns changed
let matched = label.selected_text(); // Option<&str>, None when empty
label.clear_selection();            // returns whether there was a selection
```

`select` clamps the range to the text, snaps it to whole UTF-8 characters,
normalizes a reversed range, and moves the anchor to the range start; an equal
write is silent. The highlight paints only for a `.selectable()` label, and an
external text change clears the selection.

For rich text, attach `TextSpan` font/color overrides and `TextLink` ranges:

```rust
let label = Text::styled("Read the docs for details", TextStyle::new(14.0, color))
    .with_spans(vec![TextSpan::colored(9..13, link_color)])
    .with_link(9..13, "https://example.com/docs");
let links = label.link_activated();
let label = runtime.append_child(parent, label)?;
let _sub = links.subscribe(|url| { /* the application navigates */ });
```

Rules for rich text:

- Spans apply on reshape, so they work on `styled`/`wrapping` labels, not a
  pre-shaped `Text::new(layout)`. With no spans the label is byte-for-byte plain.
- Spans and links are widget state, not bound properties; after mounting write
  them through `runtime.widget_mut_as::<Text>(id)`. An equal span write is silent.
- A span font varies family, weight, and style; the pixel size stays the style's
  size. Overlapping spans resolve later-wins and clamp to whole characters.
- Links underline their range in the label's base color and make the label
  hit-testable even when not selectable; color the link text with a matching span.
  A click on a link emits `link_activated` instead of starting a selection.
- Inline icons: insert `\u{FFFC}` into the text and register a `TextIcon`
  (`Arc`-shared `RasterImage` plus logical size) with `with_icons`/`set_icons`.
  Shaping reserves the icon's advance and paints no glyph there; the label blits
  the image into the slot. An equal write is silent; clearing restores plain.

## 15. A number input

`NumberInput` is a single-line numeric entry control with stacked increment and
decrement steppers. It edits through the same grapheme-aware editor as
`TextField`, but accepts only numeric characters and commits a parsed, clamped
number:

```rust
use drawen::NumberInput;

let input = NumberInput::new()
    .with_range(0.0, 100.0)
    .with_step(1.0)
    .with_value(10.0);
let value = input.value();       // Property<f64>, every write clamped
let changed = input.changed();   // user edits, steps, and commits only
let input = runtime.append_child(parent, input)?;
```

The value is a `Property<f64>`, so bind state with
`runtime.bind(&input.value(), &state.amount)` and read the scalar with
`input.value().get()`. A reversed range is swapped, NaN bounds become infinite,
and a non-positive step falls back to one.

Interaction:

- ArrowUp / ArrowDown step by `step`; PageUp / PageDown step by ten times
  `step`, and the wheel steps while the control is focused. The stacked arrows
  on the right do the same with the pointer. Every step is clamped to
  `[minimum, maximum]`.
- Type a number and press Enter to commit, or just move focus away — losing
  focus commits. Escape reverts to the last committed number.
- Typing keeps the text structurally numeric: one leading sign and one decimal
  point, so `1.2.3` or `--5` never form. A valid number is clamped into the
  range on commit. Text that is a valid prefix but not yet a number (`-`,
  `1.`, empty) stays visible and marks the control invalid instead of silently
  reverting; the committed value is unchanged until the text parses or Escape
  reverts.
- Caret movement, selection, clipboard, and undo work like `TextField`.

```rust
let _binding = runtime.bind(&value, &state.amount); // state -> widget
let _subscription = changed.subscribe(move |number| {
    state.amount.set(*number); // widget -> state
});
```

Rules for number inputs:

- Use `changed()` for user intent and `value().changed()` for every write,
  exactly like the other bindable controls. Programmatic `set_value` emits the
  property signal but not `changed()`.
- The committed number and the in-progress text are distinct: typing does not
  change `value()` until a commit or step, so a half-typed `-` or `1.` never
  pushes an invalid number into bound state.
- Style it through the `number-input` style target; padding, background, border,
  corner radius, and foreground resolve from DSS or the theme. While the text
  does not parse, the border defaults to the theme's danger color and the
  target carries the custom `:invalid` state (`number-input:invalid { … }`);
  `is_valid()` reports the same flag. The stepper column shares the surface
  and is separated by a one-pixel divider.

## 16. A range slider

`RangeSlider` selects a continuous interval with two thumbs on one track:

```rust
use drawen::RangeSlider;

let slider = RangeSlider::with_value(0.0, 100.0, 20.0, 80.0);
let value = slider.value();     // Property<(f32, f32)>, clamped and ordered
let changed = slider.changed(); // user drags and key steps only
let slider = runtime.append_child(parent, slider)?;
let _binding = runtime.bind(&value, &state.span);
```

The pair is one property, so the `lower <= upper` invariant survives every
write, including binding copies: each end is clamped to `[minimum, maximum]`
and a reversed pair is swapped. Read the ends with `slider.lower()` and
`slider.upper()`, or `slider.value().get()` for the pair.

Interaction:

- The pointer grabs the nearest thumb and drags it up to the other thumb, so
  the interval can collapse to a point but never invert. When both thumbs
  coincide, a press to their right grabs the upper one.
- `ArrowDown` / `ArrowUp` select the lower / upper thumb; `ArrowLeft` /
  `ArrowRight` step the selected thumb by one percent of the range; `Home` /
  `End` send it to the range ends, stopping at the other thumb.
- Accessibility reports a slider whose value text is the interval and whose
  numeric value is the selected thumb; `SetValue` accepts `lower,upper` or a
  single number for the selected thumb.

```rust
let _subscription = changed.subscribe(move |pair| {
    state.span.set(*pair); // widget -> state, both ends at once
});
```

Rules for range sliders:

- Bind the pair, not two scalars: one property keeps the interval ordered under
  concurrent writes, exactly like `Slider` keeps a single value in range.
- Use `changed()` for user intent and `value().changed()` for every write;
  programmatic `set_value(lower, upper)` emits only the property signal.
- Style it through the `range-slider` style target; the track, filled segment,
  and both thumbs resolve accent, background, border, and corner radius from
  DSS or the theme, like `Slider`.

## 17. A tree view

`TreeView` displays hierarchical data with expandable branches and single
selection addressed by node id:

```rust
use drawen::{TreeNode, TreeView};

let tree = TreeView::new().with_roots(vec![
    TreeNode::new("src", "Source")
        .child(TreeNode::new("main", "main.rs"))
        .child(TreeNode::new("lib", "lib.rs")),
    TreeNode::new("docs", "Docs"),
]);
let selected = tree.selected(); // Property<Option<String>>, a node id
let tree = runtime.append_child(parent, tree)?;
let _binding = runtime.bind_layout(&selected, &state.current_node);
```

Ids must be unique across the tree; they survive expanding, collapsing, and
`set_roots` (unknown ids are pruned). Labels are what the user reads.

Interaction:

- Clicking a row selects it; clicking its twisty (the disclosure triangle)
  expands or collapses the branch and emits `toggled()` with `(id, expanded)`.
- `ArrowUp`/`ArrowDown` move the selection through visible rows; `ArrowRight`
  expands a closed branch or enters an open one; `ArrowLeft` collapses an open
  branch or climbs to its parent; `PageUp`/`PageDown` page by a viewport and
  `Home`/`End` jump to the ends.
- Double-click or `Enter` emits `activated()` with the row id; `Space` expands
  or collapses a branch and activates a leaf. The tree never opens anything
  itself.
- Content taller than the control scrolls with the wheel; keyboard navigation
  keeps the cursor inside the viewport.

```rust
let _selection = tree.changed().subscribe(move |id| {
    state.current_node.set(id.clone()); // user selection only
});
let _open = tree.activated().subscribe(move |id| open_document(&id));
```

Rules for tree views:

- Bind `selected()`, not row indices: ids stay meaningful when branches expand
  or collapse, while indices shift under the user.
- Use `changed()` for user selection, `activated()` for open intent, and
  `toggled()` for disclosure intent; programmatic `set_selected`, `expand`, and
  `collapse` emit only the property signal or nothing.
- Style it through the `tree-view` style target; rows paint the theme selection
  color, and the focused cursor row gets a soft accent outline.

## 18. A date picker

`DatePicker` is a month calendar for picking a single civil date. It carries no
clock: widgets never read platform time, so the application supplies the
initial date:

```rust
use drawen::{Date, DatePicker};

let picker = DatePicker::with_month(2026, 11)
    .with_value(Date::new(2026, 11, 27).expect("valid date"));
let selected = picker.selected(); // Property<Option<Date>>
let picker = runtime.append_child(parent, picker)?;
let _binding = runtime.bind(&selected, &state.deadline);
```

`Date` is a small proleptic-Gregorian value type: `Date::new` validates month
and day (including leap years), `weekday()` returns Monday-zero weekdays, and
`add_days` crosses month and year boundaries correctly. It formats as
`YYYY-MM-DD`.

Interaction:

- Clicking a day selects it and emits `changed()`; the header arrows page
  months, as do `PageUp`/`PageDown`.
- Arrow keys move the cursor by a day or a week, crossing into the neighboring
  month when needed; `Home`/`End` jump to the month ends; Enter or Space
  selects the cursor day.
- The displayed month is its own `Property<(i32, u8)>` (`month()`), so state
  can drive the visible page; the cursor day clamps when a month is shorter.
- Weeks start on Monday; days of the neighboring months paint muted and are
  not clickable.

Rules for date pickers:

- Bind `selected()` for the value and `month()` for the visible page; use
  `changed()` for user picks only. Programmatic `set_selected` and `show_month`
  emit only property signals.
- For a dropdown field, place the picker inside a `Popover` anchored to a
  button or text field; the calendar itself is an ordinary inline widget.
- Style it through the `date-picker` style target; the selected day paints the
  theme selection color and the focused cursor day a soft accent outline.

## 19. System notifications

System notifications are the operating system's own banners — WinRT toasts on
Windows, notification center banners on macOS, and the XDG notification service
on Linux/BSD. They appear outside the application window, work while the window
is minimized, and are the right channel for "a message arrived" events. They
are not a widget: widgets never call platform APIs, so the capability follows
the clipboard pattern. The winit adapter installs an OS-backed `Notifier`
through `WindowApplication::attach_notifier`; the application stores it and
shows plain-data `SystemNotification` values from the UI thread:

```rust
use drawen::{NotificationEvent, Notifier, NoopNotifier, SystemNotification};
use std::{cell::RefCell, rc::Rc};

// In the application struct: headless default, replaced by the adapter.
let notifier: Rc<RefCell<Box<dyn Notifier>>> =
    Rc::new(RefCell::new(Box::new(NoopNotifier)));

// In WindowApplication:
fn attach_notifier(&mut self, installed: Box<dyn Notifier>) {
    *self.notifier.borrow_mut() = installed;
}

// From a signal handler when a message arrives:
notifier.borrow_mut().show(
    SystemNotification::new("Alice", "Hey, are you there?")
        .with_id("chat:alice")            // correlation id for the click
        .with_icon("avatars/alice.png"),  // optional image file
);
```

User interaction arrives back as a normal window event. On activation the
adapter already restored and focused the window, so the application only
routes the correlation id:

```rust
WindowEvent::Notification(NotificationEvent::Activated { id }) => {
    self.state.borrow_mut().opened_chat = id; // open the exact chat
    self.runtime.invalidate_paint();
    WindowAction::RequestRedraw
}
WindowEvent::Notification(NotificationEvent::Closed { .. }) => WindowAction::None,
```

Rules for system notifications:

- `show` is cheap and fire-and-forget: the adapter performs the blocking
  platform call on its own short-lived worker thread (one per shown
  notification, exiting when it resolves) and never blocks the UI thread.
  Do not spawn your own threads for it.
- Attach an id with `.with_id(...)` whenever a click should open specific
  content; the id travels back unchanged in `NotificationEvent`.
- Showing a notification does not change the widget tree: no layout or paint
  invalidation is needed for the `show` itself. Invalidate paint only when the
  resulting `Notification` event changes application state.
- Use `ToastHost` (recipe 11) for in-window status reports and system
  notifications for events the user must see outside the window. They compose:
  a messenger can toast while focused and notify the OS while minimized.
- Headless runtimes and tests keep `NoopNotifier` or `MemoryNotifier`
  (which records shown notifications for assertions). The adapter feature
  `notifications` is on by default; disable it to drop the `notify-rust`
  dependency, and `attach_notifier` is then never called.
- Platform notes: Windows toasts are attributed to the application out of the
  box — the adapter registers an `AppUserModelID` derived from the executable
  under `HKCU\SOFTWARE\Classes\AppUserModelId` with the window title as
  `DisplayName` (the same unpackaged-app mechanism Qt uses; no shortcut or
  installer needed). Override per notification with `.with_app_id(...)`.
  macOS shows the banner of the running application and needs its run loop
  (the winit adapter pumps it). Linux needs a running notification daemon;
  without one, shows degrade to no-ops.

The canonical runnable example is
[`system_notifications.rs`](../crates/drawen/examples/system_notifications.rs).

## 20. Plots and analytics widgets

`Plot`, `Sparkline`, `BarChart`, and `Histogram` cover the analytical surface:
XY curves, inline trends, categorical bars, and distributions. They are ordinary
retained widgets — data is plain Rust, updates go through handles, and colors
resolve from the theme or DSS:

```rust
use drawen::{Bar, BarChart, Histogram, Plot, PlotSeries, PlotView, Sparkline};

let plot = Plot::new()
    .with_series(PlotSeries::points(samples).with_label("samples"))
    .with_series(PlotSeries::function(|x| x.sin()).with_label("sin"))
    .with_view(PlotView::new(-6.0, 6.0, -1.5, 1.5))
    .with_x_label("x");
let view = plot.view();      // Property<PlotView>, normalized writes
let handle = plot.handle();  // replace series on the retained widget
let plot = runtime.append_child(parent, plot)?;
let _binding = runtime.bind_layout(&view, &state.window);

let sparkline = Sparkline::new(throughput).with_area(true);
let bars = BarChart::new(vec![Bar::new("paint", 58.0), Bar::new("layout", 31.0)])
    .with_values(true);
let histogram = Histogram::new(latencies, 14).with_counts(true);
```

`Plot` interaction:

- Drag pans; the wheel zooms around the pointer (Shift zooms x only, Control
  zooms y only); arrows pan, `+`/`-` zoom, and `Home` or `0` restores the home
  view set by `with_view` or `fit_to_data`.
- `view()` is a normalized `Property<PlotView>`: reversed bounds swap, zero
  spans expand, non-finite bounds fall back to the default. Bind it with
  `bind_layout` — tick labels and sampled curves are prepared during layout.
- `view_changed()` fires only on user interaction; `cursor_moved()` emits
  `Option<(f64, f64)>` data coordinates as the crosshair moves, so the
  application presents the readout in its own text.
- Function series re-sample once per pixel column over the visible window;
  large point series decimate to the minimum and maximum per pixel column so
  spikes survive. Non-finite values break the line instead of poisoning it.
- `PlotSeries` also paints `scatter` (one marker per point, `with_radius`),
  `area` / `area_function` (a fill between the curve and `with_baseline`,
  `with_fill_alpha`), and `bubble` (`(x, y, weight)` triples scaled by
  `with_radius_range`). Scatter and bubble keep every point — no decimation —
  so keep them to a few thousand markers. See
  [recipe 41](#41-pie-charts-gauges-and-heatmaps) for the chart companions.

Updating retained widgets follows the `VirtualListHandle` pattern — write
through the cloneable UI-thread handle, then wake layout once per batch:

```rust
handle.set_series(vec![PlotSeries::points(new_samples)]);
runtime.invalidate_layout();
```

`SparklineHandle::set_values`, `BarChartHandle::set_bars`, and
`HistogramHandle::set_values` (re-bins) / `set_bins` (pre-aggregated) work the
same way.

Selections on `BarChart` and `Histogram` are `Property<Option<usize>>`:

```rust
let category = bars.selected();
let bars = runtime.append_child(parent, bars)?;
let _binding = runtime.bind(&category, &state.category);
```

Clicking a bar selects it, arrows move the selection, `Home`/`End` jump to the
ends, and `changed()` fires on user picks only. A selection beyond the new data
count resolves to `None` on the next layout.

Rules for analytics widgets:

- Never shape text in paint or event handlers: the widgets prepare tick and
  category labels in layout, so anything that changes them must wake layout
  (`bind_layout`, `invalidate_layout`), not just paint.
- The crosshair readout is application text. Subscribe to `cursor_moved`,
  store the coordinates in state, and invalidate the readout's paint region;
  the plot itself paints no numeric hover text.
- Handles are UI-thread shares, not thread channels. Workers deliver plain
  sample vectors through `drawen::tasks`; the UI thread writes the handle.
- Streaming data is the application's clock (`tick` or task deliveries), never
  a widget timer. Batch the writes and invalidate layout once.
- Style targets are `plot`, `sparkline`, `bar-chart`, and `histogram`; curve
  colors default to the theme accent plus a fixed distinguishable palette.

The canonical runnable example is
[`analytics.rs`](../crates/drawen/examples/analytics.rs).

## 21. Layout primitives

`Spacer`, `Center`, `AspectRatio`, `Wrap`, and `Grid` compose children without
custom layout code. They are plain containers: no virtualization, no signals,
geometry comes from the constraints they receive. `Row` and `Column` measure
children naturally by default; `Flexible` and the flex builders opt into
free-space distribution (the contract lives in the AI guide).

```rust
use drawen::{AspectRatio, Center, Grid, Spacer, Wrap};

// Fixed gaps inside a Row or Column, whose main axis is unbounded by default.
let row = runtime.append_child(parent, drawen::Row::new())?;
runtime.append_child(row, left)?;
runtime.append_child(row, Spacer::horizontal(12.0))?;
runtime.append_child(row, right)?;
runtime.append_child(column, Spacer::vertical(12.0))?;

// A filling spacer needs bounded constraints: a Stack, Center, or grid cell.
let stack = runtime.append_child(parent, drawen::Stack::new())?;
runtime.append_child(stack, Spacer::new())?;

// Center fills bounded space and centers its child; unbounded axes shrink-wrap.
let hero = runtime.append_child(parent, Center::new())?;
runtime.append_child(hero, logo)?;

// Width-to-height ratio, Flutter-style: bounded width derives the height.
let thumb = runtime.append_child(parent, AspectRatio::new(16.0 / 9.0))?;
runtime.append_child(thumb, image)?;

// Wrap flows children into runs; Grid divides width into uniform columns.
let tags = runtime.append_child(parent, Wrap::new().with_spacing(8.0).with_run_spacing(8.0))?;
let cells = runtime.append_child(parent, Grid::new(3).with_spacing(8.0).with_run_spacing(8.0))?;
```

Flex turns a bounded `Row`/`Column` into a space distributor. Append the real
child inside a `Flexible` slot; the slot forwards constraints and reports the
child's size:

```rust
use drawen::{AlignItems, Flexible, JustifyContent, Spacer};

// A toolbar: fixed buttons, a search field that fills the middle.
let toolbar = runtime.append_child(
    parent,
    drawen::Row::new().with_gap(8.0).with_align(AlignItems::Center),
)?;
runtime.append_child(toolbar, back_button)?;
let search_slot = runtime.append_child(toolbar, Flexible::expanded())?;
runtime.append_child(search_slot, search_field)?;
runtime.append_child(toolbar, settings_button)?;

// Weighted split: one third and two thirds of the bounded width.
let split = runtime.append_child(parent, drawen::Row::new())?;
let tree_slot = runtime.append_child(split, Flexible::new().grow(1.0))?;
runtime.append_child(tree_slot, tree)?;
let editor_slot = runtime.append_child(split, Flexible::new().grow(2.0))?;
runtime.append_child(editor_slot, editor)?;

// Push siblings apart without a wrapper; justify spreads leftover space.
let bar = runtime.append_child(parent, drawen::Row::new())?;
runtime.append_child(bar, title)?;
runtime.append_child(bar, Spacer::expanded())?;
runtime.append_child(bar, close)?;
let footer = runtime.append_child(
    parent,
    drawen::Row::new().with_justify(JustifyContent::SpaceBetween),
)?;
```

Rules for layout primitives:

- `Spacer::new()` fills the bounded maximum and collapses to zero on unbounded
  axes. `Row` and `Column` measure children along an unbounded main axis by
  default, so use `Spacer::horizontal(width)` / `Spacer::vertical(height)` for
  fixed gaps there — or `Spacer::expanded()` / `Flexible::expanded()` to fill
  the remainder once the container's main axis is bounded.
- Flex is opt-in: `grow` shares positive free space proportionally, `shrink`
  absorbs overflow weighted by `shrink * basis` and **defaults to 0** (not the
  CSS 1), `basis` overrides the natural starting size. Without parameters,
  gap, justify, or align the layout is byte-for-byte the natural sum/max.
- `with_justify` places leftover space no grow consumed; `with_align` positions
  children on the cross axis (`Stretch` fills the bounded cross extent);
  `with_gap` adds fixed gaps that DSS `spacing` overrides.
- After mounting, change a slot through `runtime.widget_mut_as::<Flexible>(id)`
  (`set_grow`/`set_shrink`/`set_basis`) so the container relayouts.
- `Grid` cells are uniform and non-virtualized — every child is laid out. Long
  or growing collections belong in `VirtualList` or `VirtualTable`.
- `Wrap` aligns runs with `with_alignment` and items within a run with
  `with_cross_alignment`; both reuse the shared `Alignment` values.
- Style targets are `spacer`, `center`, `aspect-ratio`, `wrap`, `grid`, and
  `flexible`.

## 22. Custom painting with Canvas

`Canvas` runs a painter closure during paint. It is the escape hatch for
drawings the widget set does not cover — gauges, signatures, mini-maps — while
staying inside the retained tree and the damage system.

```rust
use drawen::{Canvas, Rect};
use drawen::render::PaintContext;

let canvas = Canvas::new(|context: &mut PaintContext<'_>, bounds: Rect, environment| {
    let theme = environment.theme();
    context.fill_rect(bounds, theme.surface());
    context.stroke_rect(bounds, 1.0, theme.accent());
});
let canvas = runtime.append_child(parent, canvas)?;
// Optional: a child laid out above the painting.
runtime.append_child(canvas, label)?;
```

Rules for canvases:

- The painter receives the paint context, the widget bounds, and the
  environment (theme, text shaper). It runs on the UI thread during paint;
  never capture widgets or signals in it.
- A bare canvas fills bounded space; with a child it shrink-wraps the child and
  paints behind it. `with_size`, `with_width`, and `with_height` fix the extent.
  `CustomPaint` is an alias of `Canvas` for the child-first spelling.
- Canvases are transparent to pointer hit-testing: events fall through to
  siblings and parents. Put interactive controls in children, not in paint.
- State changes that alter the drawing invalidate paint
  (`runtime.invalidate_paint_for(id)`); only geometry changes need layout.
- The style target is `canvas`.

## 23. Empty and error states

`EmptyState` and `ErrorState` center a painted glyph, a bold title, and a muted
message, with room for one optional action child below.

```rust
use drawen::{Button, EmptyState, ErrorState, Text};

let empty = EmptyState::new()
    .with_title("No results")
    .with_message("Try a different search term.");
let empty = runtime.append_child(parent, empty)?;
let action = runtime.append_child(empty, Button::new())?;
runtime.append_child(action, Text::styled("Clear filters", style))?;

let error = ErrorState::new()
    .with_title("Could not load the report")
    .with_message("The server did not respond. Check your connection.");
```

Rules for status placeholders:

- The block fills bounded space and centers itself; unbounded axes shrink-wrap.
- The first child is the action (a button, typically) and keeps its input; the
  glyph and texts are decorative and transparent to hit-testing.
- `with_icon_size` and `with_icon_color` tune the glyph; the error glyph defaults
  to the theme danger color. Style targets are `empty-state` and `error-state`.
- Swap placeholders by rebuilding the subtree from application state; they hold
  no state of their own.

## 24. Forms with FormField

`Form` stacks fields with a shared rhythm; `FormField` paints a bold label, a
required marker, and an error-or-hint line around a single input child.

```rust
use drawen::{Form, FormField, TextField};

let form = runtime.append_child(parent, Form::new().with_spacing(12.0))?;

let name_field = FormField::new()
    .with_label("Name")
    .with_required(true)
    .with_hint("As it appears on the invoice");
let error = name_field.error(); // Property<Option<String>>
let name_field = runtime.append_child(form, name_field)?;
runtime.append_child(name_field, TextField::new())?;

let _binding = runtime.bind_layout(&error, &state.name_error);
```

Rules for forms:

- `error()` is a `Property<Option<String>>`: `Some(message)` replaces the hint
  and paints in the theme danger color, `None` restores the hint. Bind it with
  `bind_layout` — the line changes the field's height.
- Validation stays in application state: subscribe to the input's `changed()`,
  validate, and write the error property. The form never validates by itself.
- `Form` fills bounded width; the field's input child receives loose width, so
  wrap it in `SizedBox::new(None, None)` to stretch it to the field.
- Required fields report the REQUIRED accessibility state, invalid ones INVALID;
  the `*` marker paints next to the label in the danger color.
- Style targets are `form` and `form-field`; DSS `gap` overrides the form spacing.

## 25. Context menus

`ContextMenu` wraps a target region and floats its menu content at the pointer
on right-click. It is a `Popover` specialized to the secondary trigger with
light dismissal.

```rust
use drawen::{ContextMenu, Menu, MenuEntry};

let menu = ContextMenu::new();
let opened = menu.opened();
let context_menu = runtime.append_child(parent, menu)?;

// First child: the target region, laid out normally.
runtime.append_child(context_menu, list_view)?;

// Second child: the floating content, measured only while open.
let entries = Menu::new([MenuEntry::item("Rename"), MenuEntry::item("Delete")]);
let _selected = entries.selected().subscribe(move |index| act_on(*index));
runtime.append_child(context_menu, entries)?;
```

Rules for context menus:

- A secondary press anywhere inside the target — including on interactive
  descendants, whose events bubble up — opens the menu anchored at the pointer.
  A primary press outside, Escape, or losing window focus closes it.
- Selectable targets (`VirtualList`, `VirtualTable`, `TreeView`, `TreeTable`,
  `LogView`) select the row under the press before the event bubbles — a press
  on an already-selected row keeps a multi-selection intact — and emit their
  own user-only `context_menu_requested(Point)`, so menu commands can act on
  the current selection.
- The wrapper only reports `opened()` and `closed()`; subscribe to the menu's
  `selected()` for commands. `open_at(point)`, `set_open`, and `close` drive it
  programmatically.
- Placement flipping, focus routing, and overlay dismissal behave exactly like
  any other floating surface; `with_placement` overrides the default placement.
- The style target is `context-menu`. For a custom trigger keep using `Popover`
  with `PopoverTrigger::Secondary` directly.

For a text input, wrap the `TextField`/`TextEdit` as the target child and drive
the edit commands from the menu's `selected()`. The input's secondary press
places the caret and bubbles up to the wrapper, so no extra trigger wiring is
needed:

```rust
use drawen::{ContextMenu, Menu, MenuEntry, Subscription, TextField, UiRuntime};

const CUT: usize = 0;
const COPY: usize = 1;
const PASTE: usize = 2;
const SELECT_ALL: usize = 3;

let wrapper = ContextMenu::new();
let wrapper = runtime.append_child(parent, wrapper)?;
let field = runtime.append_child(wrapper, TextField::new().with_placeholder("Notes"))?;

let entries = Menu::new([
    MenuEntry::item("Cut").with_shortcut("Ctrl+X"),
    MenuEntry::item("Copy").with_shortcut("Ctrl+C"),
    MenuEntry::item("Paste").with_shortcut("Ctrl+V"),
    MenuEntry::item("Select All").with_shortcut("Ctrl+A"),
]);
let selected = entries.selected();
runtime.append_child(wrapper, entries)?;
let _menu: Subscription = selected.subscribe(move |index| {
    let Some(field) = runtime.widget_mut_as::<TextField>(field) else { return };
    match *index {
        CUT => {
            if let Some(text) = field.delete_selection() {
                runtime.write_clipboard(&text);
            }
        }
        COPY => {
            if let Some(text) = field.selected_text() {
                runtime.write_clipboard(&text);
            }
        }
        PASTE => {
            if let Some(text) = runtime.read_clipboard() {
                field.insert_text(&text);
            }
        }
        SELECT_ALL => field.select_all(),
        _ => {}
    }
});
```

Rules for text-input menus:

- `selected_text()`, `select_all()`, `insert_text()`, and `delete_selection()`
  are the public editing API on both `TextField` and `TextEdit`. The mutating
  pair emits `changed()` like user edits, respects read-only, and must run
  through `widget_mut_as` so the runtime invalidates layout.
- `UiRuntime::read_clipboard()`/`write_clipboard()` share the clipboard the
  widgets use, so menu commands and Ctrl+C/Ctrl+V stay consistent.
- A read-only input still offers Copy and Select All; `insert_text` and
  `delete_selection` are no-ops there, so the same menu works for both modes.
- For a custom overlay instead of the wrapper, subscribe to the input's
  user-only `context_menu_requested(Point)` (local coordinates) and open your
  own `Menu`/`Popover`. Use the wrapper or the signal, not both — the press
  bubbles, so both would open a menu.

## 26. A data table

`VirtualTable` virtualizes rows over an application-owned `VirtualTableSource`
and adds the data-grid surface: header sorting, column resize, pinned columns,
inline editing, and row actions. The table reports intent; the application owns
row order and writes edits back.

```rust
use drawen::{TableColumn, VirtualTable};

let table = VirtualTable::new(source, vec![
    TableColumn::new("Name", 240.0).with_pinned(true),
    TableColumn::new("Size", 90.0).with_editable(true),
    TableColumn::new("Modified", 160.0).with_sortable(false),
])
.with_row_actions(vec!["Delete".to_owned()]);

let offset = table.offset(); // Property<f32>, bind_layout
let _sort = table.sort_changed().subscribe(move |sort| {
    reorder_rows(sort); // Option<TableSort>; None clears the sort
    runtime.invalidate_layout();
});
let _edit = table.cell_edited().subscribe(move |(row, column, text)| {
    write_cell(*row, *column, text);
    runtime.invalidate_layout();
});
let _action = table.row_action().subscribe(move |(row, action)| {
    delete_row(*row); // action indexes into with_row_actions
    runtime.invalidate_layout();
});
let table = runtime.append_child(parent, table)?;
let _binding = runtime.bind_layout(&offset, &state.scroll);
```

Interaction:

- Clicking a sortable header cycles ascending, descending, unsorted and paints
  a small indicator; `sort_changed()` emits `Option<TableSort>`. The table never
  reorders the source itself — subscribe, reorder, invalidate layout.
  `set_sort` restores a saved state without emitting.
- Columns scale to the table width until the user drags a header boundary (or
  the application calls `set_column_width`); widths then stay absolute and
  overflow scrolls horizontally with the wheel's horizontal axis or Shift+wheel.
  `horizontal_offset()` is a bindable property; arrow keys scroll the focused
  column into view.
- `with_pinned(true)` keeps a column fixed at the left edge while the rest
  scroll beneath it, in both the header and the body.
- Double-click or Enter on an editable cell opens an inline editor with the
  value selected: typing replaces it, arrows and Home/End move the caret,
  Ctrl+C/X/V and Ctrl+Z/Y work, Enter commits, Escape cancels. Clicking or
  scrolling away commits too. `cell_edited()` emits `(row, column, text)`;
  write it into the source and invalidate layout so the row cache refreshes.
- `with_row_actions` paints a strip of labels at the right edge of the hovered
  (or keyboard-focused) row; clicking one emits `row_action()` with the row and
  the action index without disturbing selection.
- Selection, keyboard navigation, and the pinned header work as before:
  arrows step rows (Shift extends), `PageUp`/`PageDown` page by a viewport,
  `Home`/`End` jump to the ends; `selection_changed()` emits the selected row
  set, `activated()` emits `(row, column)` on Enter on a non-editable cell.

Rules for data tables:

- The source is read-only to the widget: sorting, edits, and actions are
  requests. Keep the data in application state and invalidate layout after
  writes; the row visual cache compares cell texts and refreshes changed rows.
- Bind `offset()` and `horizontal_offset()` with `bind_layout` — they select
  which rows and columns are shaped and where they paint.
- Row keys must stay stable while a row's identity is unchanged; they drive the
  visual cache across frames.
- The style target is `virtual-table`.

## 27. Navigation: sidebar, rail, and split view

`Sidebar`, `NavigationRail`, and `NavigationSplitView` are data-driven navigation
surfaces addressed by stable ids, like `TreeView`. The application owns the
selected id and swaps the content pane when it changes.

```rust
use drawen::{NavigationItem, NavigationRail, NavigationSplitView, Sidebar};

let items = vec![
    NavigationItem::section("Library"),
    NavigationItem::new("books", "Books").with_glyph("B"),
    NavigationItem::new("authors", "Authors").with_glyph("A"),
    NavigationItem::new("settings", "Settings").with_enabled(false),
];

let sidebar = Sidebar::new().with_items(items.clone());
let selected = sidebar.selected(); // Property<Option<String>>
let _nav = sidebar.changed().subscribe(move |id| {
    show_page(id.as_deref()); // user-only signal; Option<String>
    runtime.invalidate_paint();
});

let split = NavigationSplitView::new().with_sidebar_width(240.0);
let width = split.sidebar_width(); // Property<f32>, bind_layout
let _resize = split.resized().subscribe(move |width| {
    persist_width(*width); // fires only on user resizes
});
let split = runtime.append_child(root, split)?;
let sidebar = runtime.append_child(split, sidebar)?; // child 0: master
let detail = runtime.append_child(split, detail_content)?; // child 1: detail
let _binding = runtime.bind_layout(&selected, &state.page);
```

Rules for navigation surfaces:

- `NavigationItem::new(id, label)` addresses selection by id; `section(title)`
  paints a group header, `with_glyph` sets a rail icon, `with_enabled(false)`
  dims and skips an entry. `set_items` prunes a selection whose id disappeared.
- `selected()` is a `Property<Option<String>>`; `changed()` fires only on user
  interaction. `set_selected` restores a saved page without emitting. Bind with
  `bind_layout` for `Sidebar`/`NavigationRail`: every write path, including a
  binding copy, prunes a vanished id and moves the keyboard cursor to the
  selected row during layout.
- `NavigationRail::with_labels(false)` narrows the rail to a glyph column;
  section headers are skipped in the rail. Both surfaces scroll with the wheel
  when their content overflows, and keyboard navigation (or `set_selected`)
  keeps the cursor inside the viewport.
- `NavigationSplitView` lays out exactly two children: master first, detail
  second; further children are hidden. The master width is a clamped
  `Property<f32>` bound with `bind_layout`; user resizes (pointer drag,
  Left/Right arrows on the focused split view, or accessibility) write it and
  emit `resized()`. Zero width collapses the master pane.
- The style targets are `sidebar`, `navigation-rail`, and
  `navigation-split-view`.

## 28. Breadcrumbs

`Breadcrumbs` paints a horizontal path trail: clickable ancestors leading to the
current page. The application owns the trail and truncates it after navigating.

```rust
use drawen::{BreadcrumbItem, Breadcrumbs};

let trail = Breadcrumbs::new().with_items(vec![
    BreadcrumbItem::new("home", "Home"),
    BreadcrumbItem::new("books", "Books"),
    BreadcrumbItem::new("current", "Dune"),
]);
let _nav = trail.navigated().subscribe(move |id| {
    navigate_to(id); // clicked ancestor id; the current page never emits
    runtime.invalidate_layout();
});
let _overflow = trail.overflow().subscribe(move |()| {
    show_full_trail(); // ellipsis clicked; present hidden crumbs in a Menu
});
let trail = runtime.append_child(parent, trail)?;
```

Rules for breadcrumbs:

- The last item is the current page: foreground color, never clickable.
  Ancestors are accent-colored links; `navigated()` emits the clicked id.
- When the trail is wider than the available space it collapses to
  `[first, …, current]`, or `[…, current]` when even that does not fit; a
  two-item trail collapses to `[…, current]`, hiding its only ancestor. The
  ellipsis emits `overflow()`; show the hidden crumbs yourself, for example in
  a `Menu` or `Popover`. An unbounded width never collapses.
- `with_separator` replaces the default `›` glyph; keep to characters the theme
  font covers (`/`, `»`).
- Keyboard: Left/Right move a cursor across clickable crumbs, Home/End jump to
  the ends, Enter/Space activates. Hover highlights ancestors. Keys the trail
  cannot act on (activation without a cursor, navigation without clickable
  crumbs) are left to an ancestor. Accessibility mirrors the keyboard:
  Increment/Decrement move the cursor (with `pos_in_set` among the clickable
  crumbs), Click activates it, and SetValue addresses a crumb by label.
- The style target is `breadcrumbs`.

## 29. A stepper and a wizard

`Stepper` shows step progress; `Wizard` shows one page child at a time. They
compose: bind both to the same step state and wire Back/Next buttons to a
`WizardHandle`. The application owns progression, so it can validate a step
before advancing.

```rust
use drawen::{Stepper, StepperStep, Wizard};

let stepper = Stepper::new([
    StepperStep::new("Account"),
    StepperStep::new("Profile").with_description("Name and avatar"),
    StepperStep::new("Review"),
]);
let step = stepper.current(); // Property<usize>, bind
let _jump = stepper.step_clicked().subscribe(move |index| {
    if step_is_valid(*index) {
        state.step.set(*index); // intent only; current never moves itself
    }
});

let wizard = Wizard::new();
let handle = wizard.handle(); // capture before appending
let wizard_step = wizard.current(); // Property<usize>, bind_layout
let _finished = handle.finished().subscribe(move |()| submit());
let wizard = runtime.append_child(parent, wizard)?;
runtime.append_child(wizard, page_account)?; // one child per step
runtime.append_child(wizard, page_profile)?;
runtime.append_child(wizard, page_review)?;
let _b1 = runtime.bind(&step, &state.step);
let _b2 = runtime.bind_layout(&wizard_step, &state.step);
// Back/Next buttons: handle.back(); handle.next(); runtime.invalidate_layout();
```

Rules for steppers and wizards:

- Steps before `current` paint solid accent (completed), the current step an
  accent ring, later steps muted. `StepperOrientation::Vertical` stacks steps
  with labels beside the circles.
- `step_clicked()` is navigation intent: clicking or pressing Enter/Space on a
  step emits its index but never changes `current`. Arrows/Home/End move a
  cursor; the application decides whether to allow the jump.
- `Wizard` lays out only the current page child and hides the rest, like
  `TabBar` without the strip. Bind `current()` with `bind_layout` because
  switching steps changes which page is laid out; the value clamps to the page
  count on each layout.
- `WizardHandle::next`/`back`/`go_to` move the step and emit `step_changed()`;
  `next` on the last step emits `finished()` instead. The handle does not
  request a layout pass — call `runtime.invalidate_layout()` afterwards, or
  drive `current` through a binding.
- The style targets are `stepper` and `wizard`.

## 30. Pagination

`Pagination` is a compact page navigator for non-virtualized tables and lists:
previous/next buttons around a window of page numbers. The application slices
its own data with the current page and page size.

```rust
use drawen::Pagination;

let pager = Pagination::new().with_total_items(240).with_page_size(20);
let page = pager.current(); // Property<usize>, zero-based, bind_layout
let _nav = pager.page_changed().subscribe(move |page| {
    state.page.set(*page); // user-only signal
});
let pager = runtime.append_child(parent, pager)?;
let _binding = runtime.bind_layout(&page, &state.page);
// Slice: let start = pager.current().get() * pager.page_size();
// When the data changes: pager.set_counts(total, page_size) before appending,
// or rebuild the pager; the current page clamps to the new page count.
```

Rules for pagination:

- At most seven page numbers show: the first, the last, and the neighborhood of
  the current page, with decorative ellipses for the gaps. Clicking an ellipsis
  does nothing.
- User clicks and ArrowLeft/ArrowRight/Home/End move `current` and emit
  `page_changed()`; the edge buttons disable at the bounds. Programmatic writes
  and bindings emit only the property's change signal; out-of-range values
  clamp on layout, so bind with `bind_layout`.
- User navigation requests a layout pass because the visible window can shift;
  the host relayouts before the next frame.
- `page_count()` is `total_items` rounded up by `page_size`; a zero page size
  becomes one. An empty pager paints nothing.
- The style target is `pagination`.

## 31. A status bar

`StatusBar` is the bottom status line: the first child is the left group, the
second the right group, each typically a `Row` or `Toolbar` of small controls.

```rust
use drawen::render::TextStyle;
use drawen::{Row, StatusBar, Text};

let bar = StatusBar::new();
let bar = runtime.append_child(root_column, bar)?; // last child of the column
let left = runtime.append_child(bar, Row::new())?;
runtime.append_child(left, Text::styled("Ready", TextStyle::new(13.0, color)))?;
let right = runtime.append_child(bar, Row::new())?;
runtime.append_child(right, Text::styled("Ln 12, Col 4", TextStyle::new(13.0, color)))?;
```

Rules for status bars:

- The left group hugs the left edge, the right group the right edge, both
  vertically centered. Further children are hidden, like extra
  `NavigationSplitView` panes.
- The bar fills the available width, shrinks to content when unbounded, and
  grows to fit the taller group with a 20px minimum content height. Keep groups
  narrow enough to fit side by side.
- It paints the theme surface with a top hairline (or a full DSS border when
  styled) and is hit-test transparent: its children receive all pointer events.
  Update status text by rebuilding labels from application state.
- The style target is `status-bar`.

## 32. Drawers and bottom sheets

`Drawer` presents its child as an edge-anchored modal panel; `BottomSheet` is a
drawer fixed to the bottom edge. Both use the runtime's modal overlay layer:
themed scrim, input blocking, focus trap, and focus restore, exactly like
`Modal`, but the panel hugs its edge instead of centering.

```rust
use drawen::{BottomSheet, Box, Drawer, DrawerEdge};

let drawer = Drawer::new(DrawerEdge::Left);
let handle = drawer.handle(); // capture before appending
let drawer = runtime.append_child(root, drawer)?;
let panel = runtime.append_child(drawer, Box::new())?; // child owns its surface
// ... fill the panel ...
let _closed = handle.closed().subscribe(move |()| save_state());

let sheet = BottomSheet::new();
let sheet_handle = sheet.handle();
let sheet = runtime.append_child(root, sheet)?;
runtime.append_child(sheet, sheet_content)?;

// Open from a button handler:
handle.open();
runtime.invalidate_layout();
```

Rules for drawers and sheets:

- Left and right panels span the full viewport height, top and bottom panels
  the full width; the cross-axis size is the child's natural size, capped by
  the viewport minus the margin. `with_margin` insets the panel from the edges
  (default zero, flush).
- The host paints nothing: give the child its own surface, such as a `Box` or
  `Dialog`, like `Modal` with `Dialog`.
- `DrawerHandle` mirrors `ModalHandle`: `open`/`close`/`set_open` emit
  `opened`/`closed` once per real change and do not request a layout pass — call
  `runtime.invalidate_layout()` afterwards.
- Light dismissal is the default: a scrim click, Escape, or losing window focus
  closes the panel and restores focus to the opener. `with_dismiss` accepts
  `DismissPolicy::None` for panels the application closes itself.
- The style targets are `drawer` and `bottom-sheet`.

## 33. A multi-select

`MultiSelect` is a compact control whose options carry checkboxes; several may
be selected at once. The option list is part of the widget's normal layout when
open (not a floating overlay), so it stays compatible with the retained tree's
clipping, hit testing, and focus model.

```rust
use drawen::MultiSelect;

let multi = MultiSelect::new(["Red", "Green", "Blue"]).with_placeholder("Colors");
let selected = multi.selected(); // Property<Vec<usize>>
let _pick = multi.changed().subscribe(move |indices| {
    state.colors.set(indices.clone()); // user-only signal
});
let multi = runtime.append_child(parent, multi)?;
let _binding = runtime.bind(&selected, &state.colors);
// Read the chosen labels with multi.selected_options(); query one with
// multi.is_selected(index). Replace the selection with multi.set_selected(vec).
```

Rules for multi-selects:

- Clicking the header expands or collapses the list; clicking an option toggles
  its checkbox and keeps the list open for further picks.
- `selected()` is normalized on every write, including `UiRuntime::bind` copies:
  indices are sorted, deduplicated, and out-of-range indices pruned. `changed()`
  fires only on user toggles; `set_selected` emits only the property signal.
- Keyboard: Enter/Space opens the list when closed, otherwise toggles the active
  option (Enter also closes); ArrowUp/ArrowDown open and move the active option;
  Home/End jump to the first/last; Escape closes.
- The open/closed state is transient interaction state, not a bindable property.
- The style target is `multi-select`.

## 34. Chips and a tag input

`Chip` is a small pill-shaped token. A plain chip is a static label;
`with_selectable` turns it into a filter toggle, and `with_removable` adds a
trailing × that emits `removed()`. The two combine. `TagInput` is a single-line
editor that turns typed text into removable chips.

```rust
use drawen::{Chip, TagInput};

// A selectable, removable filter chip:
let chip = Chip::new("Active").with_selectable(true).with_removable(true);
let selected = chip.selected(); // Property<bool>
let _toggle = chip.toggled().subscribe(move |on| state.active.set(*on));
let _remove = chip.removed().subscribe(move |()| remove_chip());
let chip = runtime.append_child(row, chip)?;

// A tag editor:
let input = TagInput::new().with_placeholder("Add tag…");
let tags = input.tags(); // Property<Vec<String>>, bind_layout
let _edit = input.changed().subscribe(move |tags| state.tags.set(tags.clone()));
let input = runtime.append_child(parent, input)?;
let _binding = runtime.bind_layout(&tags, &state.tags);
```

Rules for chips and tag inputs:

- A selectable chip flips `selected()` and emits `toggled()` on click or
  Space/Enter; a removable chip emits `removed()` on × click or Delete/Backspace
  while focused. The application owns the tree and drops the chip on `removed`.
- `TagInput` commits the pending text as a tag on Enter or a comma keystroke;
  Backspace on an empty editor removes the last tag; clicking a chip's × removes
  that tag. Chips and text flow on one line and scroll horizontally on overflow.
- `tags()` is normalized on every write, including bind copies: tags are trimmed,
  empties dropped, and duplicates removed. Tag changes alter the control's size,
  so bind with `bind_layout`. `changed()` fires only on user edits.
- The pending text is transient interaction state (with preedit, selection, and
  clipboard support); undo/redo cover the pending text only.
- The style targets are `chip` and `tag-input`.

## 35. A time picker

`TimePicker` is a compact `HH:MM` spinner with an active hour or minute column,
following the `NumberInput` stepper idiom. It carries no clock: widgets never
read platform time, so the application supplies the initial value.

```rust
use drawen::{Time, TimePicker};

let picker = TimePicker::with_time(Time::new(9, 30).expect("valid time"))
    .with_minute_step(5);
let time = picker.time(); // Property<Time>
let _edit = picker.changed().subscribe(move |time| state.alarm.set(*time));
let picker = runtime.append_child(parent, picker)?;
let _binding = runtime.bind(&time, &state.alarm);
```

`Time` is a small value type with hour and minute precision: `Time::new` returns
`None` for out-of-range values, `hour()`/`minute()` read the fields, and it
formats as `HH:MM`.

Rules for time pickers:

- The stacked arrows, ArrowUp/ArrowDown, and the pointer wheel step the active
  column, wrapping at 24 hours and 60 minutes. ArrowLeft/ArrowRight and clicking
  a column switch which one is active; the focused column is highlighted.
- Typing digits edits the active column: a two-digit entry commits immediately,
  and a first digit that cannot start a valid two-digit value (like `7` for
  hours) commits as a single digit. Enter commits a partial entry, Escape
  discards it, Backspace on an empty entry zeroes the column, and losing focus
  commits.
- `with_minute_step` clamps to 1 through 59; the hour column always steps by one.
- `time()` is clamped on every write, including bind copies (hours to 23, minutes
  to 59). `changed()` fires only on user interaction; `set_time` emits only the
  property signal and discards any partial entry.
- The style target is `time-picker`.

## 36. A date range picker

`DateRangePicker` is a month calendar for picking an inclusive start–end range.
The grid mirrors `DatePicker`: Monday-first weeks, header arrows and
`PageUp`/`PageDown` to page months, arrow keys to move the cursor.

```rust
use drawen::{Date, DateRangePicker};

let picker = DateRangePicker::with_month(2026, 11).with_range(
    Date::new(2026, 11, 20).expect("valid date"),
    Date::new(2026, 11, 27).expect("valid date"),
);
let range = picker.range(); // Property<Option<(Date, Date)>>
let _pick = picker.changed().subscribe(move |range| state.stay.set(*range));
let picker = runtime.append_child(parent, picker)?;
let _binding = runtime.bind(&range, &state.stay);
```

Rules for date range pickers:

- Selection takes two picks: the first click or Enter anchors the start
  (highlighted while pending, readable through `pending_start()`), the second
  completes the range and emits `changed()`. Picking the earlier day second swaps
  the ends, so the stored range is always ordered. Escape cancels a pending
  anchor.
- `range()` is normalized on every write, including bind copies, so the start
  never follows the end. `changed()` fires only when a user completes a range;
  `set_range` emits only the property signal and cancels any pending anchor.
- The displayed month is its own `Property<(i32, u8)>` (`month()`); `show_month`
  pages without changing the range, and `with_range`/`set_range` show the start's
  month.
- For a dropdown field, place the calendar inside a `Popover` anchored to a
  button or text field; the calendar itself is an ordinary inline widget.
- The style target is `date-range-picker`.

## 37. A color picker and swatch

`ColorSwatch` previews a color over a checkerboard so alpha stays visible.
`ColorPicker` is a full editor: a saturation/value square, hue and alpha strips,
an editable hex field, and a clickable palette.

```rust
use drawen::{Color, ColorPicker, ColorSwatch};

let swatch = ColorSwatch::new(Color::rgba(0.2, 0.4, 0.6, 0.5));
let tint = swatch.color(); // Property<Color>, components clamped 0..1
let swatch = runtime.append_child(row, swatch)?;

let picker = ColorPicker::new(); // opaque red, default palette
let color = picker.color(); // Property<Color>
let _edit = picker.changed().subscribe(move |color| state.tint.set(*color));
let picker = runtime.append_child(parent, picker)?;
let _binding = runtime.bind(&color, &state.tint);
```

Rules for color pickers and swatches:

- Dragging the square edits saturation (horizontal) and value (vertical); the
  hue and alpha strips are one-dimensional drags. Clicking a palette swatch
  selects that color (release outside the pressed cell cancels).
- The hex field accepts `RRGGBB` and `RRGGBBAA` digits, committing on Enter or
  focus loss and reverting on Escape. With the hex field inactive,
  ArrowLeft/ArrowRight rotate the hue and ArrowUp/ArrowDown adjust value; Enter
  activates the field.
- `color()` is normalized on every write, including bind copies: components clamp
  into `0.0..=1.0` (non-finite becomes zero). `changed()` fires only on user
  interaction; `set_color` emits only the property signal. HSV conversion
  preserves the hue of grays so a value drag does not snap the hue to zero.
- The saturation/value square is a single-entry raster cache keyed by hue with a
  64 KiB byte budget and replacement eviction; `cache_stats()` reports hits,
  misses, and bytes. The hue rainbow is a shared one-row raster.
- `ColorSwatch` is decorative and never takes focus; `with_size` and
  `with_corner_radius` configure it. Accessibility exposes the hex value, and the
  picker's `SetValue` action parses `#RRGGBB[AA]`.
- The style targets are `color-picker` and `color-swatch`.

## 38. A star rating

`Rating` is a row of stars for rating a value from zero to a maximum, with
optional half steps.

```rust
use drawen::Rating;

let rating = Rating::new().with_max(5).with_half_steps(true).with_value(3.5);
let value = rating.value(); // Property<f32>, clamped and quantized
let _rate = rating.changed().subscribe(move |value| state.score.set(*value));
let rating = runtime.append_child(row, rating)?;
let _binding = runtime.bind(&value, &state.score);
```

Rules for ratings:

- Clicking a star sets its position; with half steps, clicking the left half of a
  star sets the half value. Release outside the pressed star cancels the pick.
- Arrow keys step by one star (or half star), Home clears to zero, End fills to
  the maximum. There is no hover preview: the runtime consumes pointer-leave
  events, so a preview could never clear.
- `value()` is clamped into `0.0..=max` and quantized to the step on every write,
  including bind copies. `changed()` fires only on user interaction; `set_value`
  emits only the property signal. `with_max` clamps to 1 through 10.
- The embedded font has no star glyphs, so stars are procedural rasters (solid
  and outline rings) cached per color pair with a 32 KiB byte budget and
  replacement eviction; `cache_stats()` reports hits, misses, and bytes. Half
  stars paint the filled raster clipped over the empty one.
- The style target is `rating`.

## 39. A search field with a debounced signal

`SearchField` is a dedicated single-line search input — not a `TextField`
variant — with a magnifier icon, a clear button, and a debounce timer.

```rust
use std::time::Duration;
use drawen::SearchField;

let field = SearchField::new()
    .with_placeholder("Search…")
    .with_debounce(Duration::from_millis(300));
let query = field.query(); // Property<String>
let _type = field.changed().subscribe(move |q| state.query.set(q.clone()));
let _quiet = field.debounced().subscribe(move |q| run_search(q.clone()));
let _enter = field.submitted().subscribe(move |q| run_search(q.clone()));
let _clear = field.cleared().subscribe(move |old| log_clear(old.clone()));
let field = runtime.append_child(parent, field)?;
let _binding = runtime.bind(&query, &state.query);
```

Rules for search fields:

- Typing updates `query()` and emits `changed()` on every keystroke. After the
  query stays quiet for the debounce interval, `debounced()` emits the latest
  text. Enter emits `submitted()` immediately; the clear button or Escape empties
  the query and emits `cleared()` with the previous text. Submitting or clearing
  cancels any pending debounce.
- The debounce countdown advances through `Widget::advance_animation`, which must
  not emit application signals; the widget queues the delivery there and flushes
  it from `Widget::deliver_deferred` at a frame boundary (paint entry, and after
  `tick`/`settle_animations`), never during display-list recording. The timer
  keeps elapsing while the window is hidden, and an idle field schedules no
  frames. A zero debounce delivers at the next boundary after each edit.
- `query()` strips line breaks on every write, including bind copies. An external
  write (a binding copy or `set_query`) resets the caret and cancels any pending
  debounce; user edits keep the caret.
- The magnifier and × are drawn procedurally with transforms, so no icon raster
  or font glyph is needed. The field supports selection, clipboard, undo/redo,
  preedit, and horizontal scrolling like `TextField`.
- The style target is `search-field`.

## 40. Background gradients and patterns

`Background` is one decorative widget for both gradients and patterns, painted
behind a child with the `CustomPaint` sizing pattern and hit-test transparency.

```rust
use drawen::{Background, Color, GradientStop, PatternKind};

// A linear gradient behind a card's content:
let bg = Background::new().with_linear_gradient(
    135.0,
    GradientStop::even(&[Color::rgb(0.1, 0.2, 0.4), Color::rgb(0.4, 0.1, 0.3)]),
);
let bg = runtime.append_child(parent, bg)?;
runtime.append_child(bg, content)?; // painted on top

// A radial glow, or a tiled pattern:
let glow = Background::new()
    .with_radial_gradient(GradientStop::even(&[Color::WHITE, Color::TRANSPARENT]))
    .with_center(0.5, 0.4)
    .with_radius(0.7);
let dots = Background::new()
    .with_pattern(PatternKind::Dots, Color::rgba(1.0, 1.0, 1.0, 0.15),
                  Color::TRANSPARENT, 12.0);
```

Rules for backgrounds:

- A linear gradient runs along `angle` in degrees clockwise from the positive
  x-axis (0 is left-to-right, 90 top-to-bottom); a radial gradient spreads from a
  normalized `center` out to a normalized `radius` (a fraction of the longer
  side). Both sample a sorted list of `GradientStop`s with alpha;
  `GradientStop::even` distributes colors across `0.0..=1.0`.
- Patterns tile dots, diagonal stripes, a checkerboard, or a grid at a logical
  `spacing`. A solid color (`with_solid`) paints directly without a raster.
- Gradients are first-class paint: the widget records a
  `DisplayCommand::FillGradient` carrying a shared `drawen::render::Gradient`,
  and every backend shades it at full resolution — the software renderer
  analytically per pixel, GPU renderers through a small cached stop-list ramp
  texture. A gradient stays sharp at any size, honors the DSS/theme corner
  radius, and never touches the widget raster cache. Custom painters can record
  the same command with `PaintContext::fill_gradient` / `fill_rounded_gradient`.
- Patterns render into a single cached `RasterImage` capped at 256 pixels
  per side, so one entry always fits a 256 KiB byte budget; it is evicted by
  replacement when the quantized pattern key or size changes. `cache_stats()`
  reports hits, misses, and bytes. Moving the widget reuses the raster because the
  key ignores origin.
- Sizing follows `CustomPaint`: an explicit `with_size` wins; otherwise a
  background with a child shrink-wraps that child; otherwise it fills the bounded
  space offered and collapses on unbounded axes. The child is painted on top by
  the runtime, and the background never absorbs pointer input.
- The style target is `background`.

## 41. Pie charts, gauges, and heatmaps

The chart companions cover shares, radial readouts, and value-density grids.
They are ordinary retained widgets: values are normalized properties, data
updates go through cloneable UI-thread handles, and colors resolve from the
theme or DSS.

```rust
use drawen::{
    CalendarHeatmap, Date, Gauge, Heatmap, Legend, LegendItem, PieChart, RadialProgress, Slice,
};

// Shares as a donut with a companion legend:
let pie = PieChart::donut(vec![
    Slice::new("paint", 58.0),
    Slice::new("layout", 31.0),
    Slice::new("other", 11.0),
]);
let legend = Legend::new(vec![
    LegendItem::new("paint"),
    LegendItem::new("layout"),
    LegendItem::new("other"),
])
.with_vertical(true);
let selected = pie.selected(); // Property<Option<usize>>
let pie = runtime.append_child(parent, pie)?;
let _binding = runtime.bind(&selected, &state.slice);
// Legend defaults to the shared series palette, so item i matches slice i.

// A radial readout and a progress ring:
let gauge = Gauge::with_value(0.0, 100.0, 42.0).with_units("°C");
let ring = RadialProgress::with_value(0.62).with_percentage(true);
let _value = runtime.bind_layout(&gauge.value(), &state.temperature);
let _fraction = runtime.bind_layout(&ring.value(), &state.fraction);
let busy = RadialProgress::new(); // None = indeterminate rotating arc

// A tabular heatmap and a GitHub-style calendar:
let map = Heatmap::new(
    vec!["Mon".into(), "Tue".into()],
    vec!["00".into(), "06".into(), "12".into(), "18".into()],
    vec![vec![1.0, 4.0, 9.0, 3.0], vec![2.0, 7.0, 5.0, 1.0]],
)
.with_values(true);
let start = Date::new(2024, 1, 1).unwrap();
let end = Date::new(2024, 12, 31).unwrap();
let calendar = CalendarHeatmap::with_values(start, end, commits_per_day);
```

Rules for the chart companions:

- `PieChart` paints slices into one procedural raster capped at 256 pixels per
  side (a 256 KiB byte budget) with replacement eviction keyed by the
  quantized shares and colors; percentages are native text. `donut` is
  `with_inner_radius(0.6)`; clicking a slice selects it and `changed()` fires
  on user picks only. `Gauge` and `RadialProgress` share the same budgeted
  arc-raster technique for their track and value arcs; gauge ticks and the
  needle stay native rotated rects, sharp at any size. `cache_stats()` on each
  reports hits, misses, and bytes.
- Value properties normalize on every write including bind copies: pie shares
  clamp non-negative, `Gauge::value()` clamps into `min..=max`, and
  `RadialProgress::value()` is `Property<Option<f32>>` — `Some` clamps to
  `0.0..=1.0`, `None` is indeterminate. Center labels and readouts are shaped
  in layout, so bind them with `bind_layout`.
- `RadialProgress`'s indeterminate arc rotates through `advance_animation`:
  it freezes while hidden or offscreen and schedules no frames once
  determinate. Do not force frames for it.
- `Heatmap` and `CalendarHeatmap` paint cells as native rounded rects — one
  command per cell, no raster — so they are not virtualized: keep grids to a
  few hundred cells and calendar ranges to a few years. Each cell colors
  between a low and a high color by its value's position in the auto-derived
  or `with_range`-fixed range; `NaN` and missing cells paint as empty.
- Heatmap selections are properties: `Property<Option<(usize, usize)>>` for
  the table, `Property<Option<Date>>` for the calendar. Clicking selects,
  arrows move, `Home`/`End` jump, and `changed()` fires on user interaction
  only. The calendar never reads the platform clock — the range and values
  come from the application.
- Data updates follow the handle pattern: `PieChartHandle::set_slices`,
  `LegendHandle::set_items`, `HeatmapHandle::set_values` / `set_data`,
  `CalendarHeatmapHandle::set_values`, then `runtime.invalidate_layout()` once
  per batch. Selections beyond the new data resolve to `None` on the next
  layout.
- Style targets are `pie-chart`, `legend`, `gauge`, `radial-progress`,
  `heatmap`, and `calendar-heatmap`.

The donut and legend are shown in
[`analytics.rs`](../crates/drawen/examples/analytics.rs).

## 42. Tooling surfaces: tree tables, inspectors, logs, diffs, Markdown, code

Developer-tool surfaces are ordinary retained widgets over plain data: rows
and entries replace through cloneable UI-thread handles, selections are
properties, and user intent arrives through user-only signals. All six
virtualize or bound their caches, so long documents stay cheap.

```rust
use drawen::{
    CodeLanguage, CodeView, DiffMode, DiffView, Inspector, LogEntry, LogLevel, LogView,
    MarkdownView, PropertyEntry, PropertyValue, TableColumn, TreeTable, TreeTableRow,
};

// A hierarchical table: flat rows with parent ids, twisties expand.
let tree = TreeTable::new(
    vec![TableColumn::new("Name", 240.0), TableColumn::new("Size", 100.0)],
    vec![
        TreeTableRow::new("src", vec!["src".into(), "—".into()]),
        TreeTableRow::new("main", vec!["main.rs".into(), "4 KiB".into()]).with_parent("src"),
    ],
);
let selected = tree.selected(); // Property<Option<String>> of row ids
let tree = runtime.append_child(parent, tree)?;
let _binding = runtime.bind_layout(&selected, &state.row);
// tree.toggled() emits (id, expanded); tree.activated() on Enter/double-click.

// An inspector: typed values pick their own editors.
let grid = Inspector::new(vec![
    PropertyEntry::new("name", "Name", PropertyValue::Text("widget".into())),
    PropertyEntry::new("width", "Width", PropertyValue::Number(240.0)),
    PropertyEntry::new("visible", "Visible", PropertyValue::Bool(true)),
    PropertyEntry::new(
        "align",
        "Align",
        PropertyValue::choice(vec!["start".into(), "center".into(), "end".into()], 1),
    ),
]);
let grid = runtime.append_child(parent, grid)?;
let _subscription = grid.changed().subscribe(|(id, value)| {
    // User edits only; apply to application state, then write back
    // through PropertyGridHandle::set_value if state normalizes.
});

// A log console: push entries, filter by level and query, follow the tail.
let log = LogView::new().with_capacity(10_000);
let handle = log.handle();
let min_level = log.min_level(); // Property<LogLevel>, bind with bind_layout
let log = runtime.append_child(parent, log)?;
handle.push(LogEntry::new(LogLevel::Info, "ready").with_timestamp("12:00:01"));
runtime.invalidate_layout();
let _level = runtime.bind_layout(&min_level, &state.min_level);
// Timestamps are application-formatted strings; the widget never reads the clock.

// A diff: Myers line diff, unified or side-by-side.
let diff = DiffView::new(old_text, new_text).with_mode(DiffMode::Unified);
let mode = diff.mode(); // Property<DiffMode>, bind with bind_layout
let diff = runtime.append_child(parent, diff)?;
// diff.stats() reports added/removed/unchanged counts.

// Rendered Markdown: links emit intent, the application navigates.
let markdown = MarkdownView::new(readme_source);
let links = markdown.link_activated(); // Signal<String> of raw URLs
let markdown = runtime.append_child(parent, markdown)?;
let _subscription = links.subscribe(|url| state.open_url(url));

// Highlighted code with line numbers.
let code = CodeView::new(source).with_language(CodeLanguage::Rust);
let language = code.language(); // Property<CodeLanguage>, bind with bind_layout
let code = runtime.append_child(parent, code)?;
let _binding = runtime.bind_layout(&language, &state.language);
```

Notes:

- `TreeTable` takes flat `TreeTableRow`s with stable ids and optional
  `with_parent`; expansion state lives in the widget (`expand`, `collapse`,
  `expand_all`, `collapse_all`, `is_expanded`). `selected()` is
  `Property<Option<String>>`, `changed()` fires on user picks only,
  `activated()` on Enter or double-click, `toggled()` on twisty clicks.
  Rows replace through `TreeTableHandle::set_rows`, then
  `runtime.invalidate_layout()`. Keyboard navigation walks the visible rows:
  arrows step (auto-repeat keeps stepping), Left/Right collapse/expand,
  `PageUp`/`PageDown` page by a viewport, `Home`/`End` jump to the ends;
  Enter/Space ignore auto-repeat, and keys the table does not handle leave
  the selection untouched.
- `PropertyGrid` (alias `Inspector`) edits typed `PropertyValue`s: `Text` and
  `Number` open an inline editor (double-click or Enter; unparseable numbers
  revert), `Bool` toggles on click or Space, `Choice` cycles options. Values
  normalize on every write including handle copies. `changed()` emits
  `(id, PropertyValue)` on user edits only — the application owns the model
  and writes normalized values back through `PropertyGridHandle::set_value`.
  `with_read_only` entries never edit. Arrow keys move the cursor,
  `PageUp`/`PageDown` page by a viewport, `Home`/`End` jump to the ends.
- `LogView` (alias `ConsoleView`) stores `LogEntry { level, message,
  timestamp }` with a capacity (default 10 000) that trims the oldest entries.
  `min_level()` and `query()` are bindable filter properties applied at
  layout — compose your own controls, there is no built-in chrome.
  `follow()` (default on) sticks to the tail; scrolling up pauses it and
  returning to the bottom resumes. Selection indexes filtered rows;
  Ctrl/Cmd+C copies the message. Timestamps are application-formatted
  strings; the widget never reads the platform clock.
- `DiffView` runs an in-house Myers line diff bounded to 4000 total lines and
  1024 edits; beyond that it falls back to a whole-file replace block.
  `DiffMode::Unified`/`SideBySide` is a bindable property; side-by-side pairs
  delete/insert runs into change rows. `stats()` reports
  `DiffStats { added, removed, unchanged }`. Texts replace through
  `DiffViewHandle::set_texts`; Ctrl/Cmd+C copies the selected row. Up/Down
  move the selection, PageUp/PageDown move it by a viewport, Home/End jump.
- `MarkdownView` renders a modest subset: ATX headings, paragraphs with soft
  breaks, fenced code, single-level lists, quotes, rules, and inline bold,
  italic, code, and links with backslash escapes — no tables, nested lists,
  images, or HTML. Block heights measure once per source or width change;
  shaped blocks live in a bounded cache with `cache_stats()` that evicts down
  to the visible window. Links paint accent-colored with an underline and
  emit user-only `link_activated()` with the raw URL — the application owns
  navigation. Ctrl/Cmd+C copies the raw source; there is no text selection.
  PageUp/PageDown scroll a page and Home/End jump to the ends.
- `CodeView` tokenizes per `CodeLanguage` (Rust, Python, JavaScript, JSON,
  TOML, plain): keywords, strings, numbers, comments (block comments carry
  across lines), and capitalized type names; multi-line strings are not
  tracked. Rows are fixed-height and virtualized with a right-aligned muted
  line-number gutter and a monospace family request with fallback; long
  lines clip. The selection emits user-only `selection_changed()`, Ctrl/Cmd+C
  copies the selected line, and Up/Down/Home/End navigate; PageUp/PageDown
  scroll a page without moving the selection.
- Every scrollable body here exposes a bindable `offset()` — bind it with
  `bind_layout` because the offset selects the visible window and the upper
  bound clamps at layout.
- Style targets are `tree-table`, `property-grid`, `log-view`, `diff-view`,
  `markdown-view`, and `code-view`.

## 43. Vector icons

`Icon` paints a named procedural glyph — capsules, rings, and dots, the same
display-list primitives the control glyphs use. There are no font glyphs,
raster assets, or caches: every icon is crisp at any size and DPI on every
backend, and an idle icon costs nothing beyond its few display commands.

```rust
use drawen::{Icon, IconName};

// A toolbar button with a vector glyph instead of a text label.
let button = Button::new();
let button = runtime.append_child(parent, button)?;
let icon = Icon::new(IconName::Plus).with_size(18.0);
runtime.append_child(button, icon)?;

// Color resolves from the explicit override, then DSS `color`, then the
// theme foreground — so icons follow the cascade like text.
let danger = Icon::new(IconName::Error).with_color(theme.danger());
// Or style a whole toolbar at once: `icon { color: #6b7280; }`.

// Swap the glyph after mounting through the typed accessor.
runtime.widget_mut_as::<Icon>(icon)?.set_name(IconName::Check);
```

Notes:

- `IconName` covers `Check`, `Close`, `Plus`, `Minus`, the four chevrons, the
  four arrows, `Search`, `Menu`, `Info`, `Warning`, `Error`, and `Dot`;
  `IconName::ALL` lists them for galleries. `Check` and `ChevronDown` are
  byte-identical to the checkbox tick and dropdown arrow.
- The icon lays out as a square of `with_size` logical pixels (default 16),
  constrained like any fixed-size widget. The stroke defaults to 12% of the
  box (at least one pixel); `with_stroke` overrides it and never paints wider
  than half the box. Non-positive sizes and strokes normalize away.
- Icons are hit-test transparent and carry no signals: make them interactive
  by appending them to a `Button` or handling events on a parent.
- After mounting, `set_name`, `set_size`, `set_color`, and `set_stroke` through
  `UiRuntime::widget_mut_as::<Icon>(id)` invalidate layout and paint.
- The style target is `icon`.

## 44. A frosted modal backdrop

A modal can frost the content behind it instead of just dimming it. Override
`Theme::backdrop_blur` with a radius in logical pixels; the runtime captures the
pixels beneath the overlay, runs a Kawase blur, and composites the result back
before painting the `scrim` tint. The default `0.0` records no blur, so an
ordinary modal paints byte-identically to before.

```rust
use drawen::{Color, Theme};

struct FrostedTheme;
impl Theme for FrostedTheme {
    fn background(&self) -> Color { Color::rgb(0.07, 0.08, 0.10) }
    fn foreground(&self) -> Color { Color::rgb(0.92, 0.93, 0.95) }
    fn accent(&self) -> Color { Color::rgb(0.35, 0.55, 0.95) }
    fn spacing(&self) -> f32 { 8.0 }
    fn font_size(&self) -> f32 { 14.0 }
    fn corner_radius(&self) -> f32 { 10.0 }

    // Frost the backdrop behind every modal; the scrim still tints it.
    fn backdrop_blur(&self) -> f32 { 16.0 }
    fn scrim(&self) -> Color { Color::rgba(0.0, 0.0, 0.0, 0.25) }
}

runtime.environment_mut().set_theme(FrostedTheme);
// Open a Modal as usual — the blur applies to its scrim automatically.
```

Notes:

- The blur is a display-list effect (`PaintContext::backdrop_blur`), not a
  widget: it samples whatever was painted earlier in the same frame beneath its
  bounds, so it works under any modal host (`Modal`, `Drawer`, `BottomSheet`)
  without a second widget tree or a game loop.
- The radius drives a Kawase down/up chain — one pass per doubling of the
  physical radius, clamped to eight — rendered into pooled offscreen targets
  shared with the layer pool. The composite fades with the overlay's opacity, so
  enter and exit transitions frost in and out with the scrim.
- Backends union the blur's bounds into the frame's repaint region: a damaged
  frame must repaint the backdrop too, or it would sample the previous frame's
  finished blur and accumulate feedback. An unchanged frame still skips painting.
- Every backend (software, wgpu, Vulkan) runs the same Kawase math in
  premultiplied linear light, so the frosted result agrees within rounding. The
  targets are frugal: exact-size reuse, a byte budget with LRU eviction, and
  `cache_stats()` reporting occupancy.
- Non-finite or non-positive radii record nothing. Keep the radius modest: the
  chain cost grows with the blurred area, not the radius, once the pass count
  saturates.
