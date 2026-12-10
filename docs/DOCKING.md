# Docking, MDI and persisted workspace

## Goal

Drawen supports the practical desktop workflow associated with wxAUI: panels can
be docked to an edge, tabbed, split, floated, hidden, and restored between
launches. Documents also have an MDI-like Qt presentation: a central tabbed
document area by default, with an optional bounded free-form child-window mode
for applications that need it.

The workspace is an application-level layer on top of the retained widget tree.
It relies on the native window adapter, focus and pointer capture, clipping,
keyboard routing, and drag interaction.

## Public model

The workspace owns a **layout model**, not application panels. An application
registers a stable `PanelId` (normally an application-defined string) with a
factory that can construct the current panel widget. The model stores only that
ID and its placement. It never contains `Widget`, callbacks, or platform
handles.

The layout tree has a deliberately small set of node kinds:

- `Split { axis, ratio, first, second }` — horizontal or vertical split; the
  ratio is normalized and clamped to a sensible range during restore.
- `Tabs { items, active }` — ordered dock tabs and selected tab.
- `Panel { id }` — a registered tool panel.
- `Documents { presentation, items, active }` — the central document region.
- `Empty` — an explicit empty location, valid as the root; an empty split
  branch collapses to its surviving sibling during normalization.

Floating panels and free-form MDI documents are separate records containing a
stable ID, bounds in logical pixels, visibility, and z-order. The root tree
describes docked content only. This prevents edge cases where a floating item
is accidentally owned by two layout branches. Z-orders are normalized to dense
consecutive ranks after every mutation, so raising a window never grows the
counter without bound and the stacking order stays unambiguous.

## Runtime behavior

`DockArea` projects the model onto retained child widgets. The application keeps
a shared `WorkspaceLayout`, registers stable panel/document IDs with the area,
and appends the corresponding child widgets in the same order. A layout pass
places docked panels, selected tabs, and selected documents; inactive, hidden,
and floating items remain retained but are not painted or hit-tested in the
docked area. Unregistered IDs are rendered as placeholders.

Interactive changes are expressed as model operations: `split_panel`,
`move_to_tabs`, `move_to_tabs_at`, `reorder_tab`, `reorder_document`,
`float_panel`, `dock_panel`, `redock_panel`, `hide_panel`, `show_panel`,
`activate_panel`, `remove_panel`, `float_document`, `dock_document`,
`activate_document`, and `close_document`. Floating records have their own
transactional `move_floating_panel`, `resize_floating_panel`,
`bring_panel_to_front` operations and the corresponding document variants.
Every operation validates the tree, normalizes it, and preserves each ID at most
once. The application requests the next layout and chooses when to persist the
updated model. Transactions clone the layout, but split branches are shared
behind `Arc`: unchanged subtrees are never deep-copied, so floating drags and
z-order changes only copy the records they touch, and a dock mutation copies
just the path from the root to the edited node.

Normalization is an internal step of every successful transaction. An empty
`Split` branch is replaced by its surviving branch, and a `Tabs` group with one
item becomes a `Panel`. Ordinary operations never leave empty tab groups behind:
an empty group becomes `Empty`, which may in turn disappear during split
collapsing. `Documents` remains in place even when its item list becomes empty,
because it identifies the central document region. This keeps drag-and-drop
sequences from accumulating technical containers.

`move_floating_*` and `resize_floating_*` change bounds transactionally without
exposing the underlying records. `bring_*_to_front` raises exactly one floating
item; the transaction then renumbers both floating collections to consecutive
ranks. `remove_panel` frees a panel from docked, floating, and hidden storage,
while `close_document` frees a document from both the central area and free-form
storage. When the active tab disappears, the next tab is selected, or the
previous tab when the removed item was last.

## Interaction

`DockArea` implements the desktop docking workflow directly:

- **Tabs** activate on click and drag with a 4px threshold. While dragging, the
  strip under the pointer previews a tab join (with an insertion caret), the
  outer quarters of a panel region preview a split, and anywhere else previews
  a floating drop. Release applies exactly one workspace transaction; Escape
  cancels without touching the model. Dragging a tab within its own strip
  reorders it. Document drags reorder within the document area or float.
- **Splitters** resize live while dragged, show a 1px center line with grip
  dots over an 8–10px hit zone, highlight with the accent color on hover and
  drag, and reset to an even split on double click. The committed ratio is
  reported once on release.
- **Overflow**: tabs clamp to a 90–220px width range and shrink proportionally;
  when even the minimums overflow, a chevron menu lists every tab and the wheel
  scrolls the strip.
- **Context menu**: right-clicking a tab offers Float, Hide, Close, Split Left,
  and Split Right. Menus paint above the tree and intercept pointers until
  dismissed.
- **Keyboard**: Ctrl+Tab / Ctrl+Shift+Tab cycle tabs, arrow keys step within the
  strip, and Ctrl+W closes the active document. The area exposes the same
  accessibility role and actions as `TabBar`.
- **Close and dirty**: closeable tabs show a close button on hover (or when
  active); `mark_dirty` paints a dot instead until hovered. Closing a panel
  hides it; closing a document removes it.
- **Missing panels**: unregistered IDs render a danger-tinted placeholder with
  a Restore button; clicking it emits `restore_requested` so the application
  can construct and register the panel factory. An empty dock paints a
  "Drag a panel here" hint.

User intent is reported through user-only signals: `changed()` emits a
`DockChange` (`TabActivated`, `SplitterResized`, `PanelDropped`, `PanelClosed`,
`DocumentClosed`) after every user-driven edit, `failed()` reports transaction
errors without mutating the layout, and programmatic operations stay silent.
Subscribe to `changed()` to auto-persist. Cursor changes (resize, grab, pointer)
travel through `WindowCommand::SetCursor` to the platform adapter.

Panel presentation metadata is registered with `register_panel_with(id,
PanelMeta { title, icon, closeable, min_size })`; `register_panel` remains sugar
for the defaults. Shaped tab labels are cached behind a byte budget with FIFO
eviction and a `tab_text_cache_stats()` accessor.

## Floating windows

`FloatingHost` presents the floating side of the same `WorkspaceLayout` as
retained child windows with real z-order (`ChildLayout::with_paint_order`).
Append it after the `DockArea` with the same bounds: the host is a transparent
overlay, so the dock stays interactive underneath while window headers drag,
edges and corners resize, pressing a window raises it, double-clicking a header
redocks, and the header close button hides the panel or closes the document.
Every user edit emits `FloatingChange` through the host's own `changed()`
signal; Escape restores the pre-drag bounds.

When a document region uses `DocumentPresentation::Freeform`, the dock area
projects it empty and the host shows its docked documents as cascade windows;
dragging one persists it as a free-form document. `WorkspaceHistory` keeps
bounded undo/redo snapshots of the layout (cheap `Arc` clones), and
`WorkspaceLayout::default_ide()` provides a conventional IDE preset.

Dragging is a transaction: compute a preview target without mutating the
model, then apply exactly one operation on pointer release. Escape cancels the
transaction. This avoids intermediate invalid layouts and reduces unnecessary
persistence writes.

## Persistence contract

The on-disk representation is a versioned, human-readable JSON document.
Serialization lives in `drawen-workspace` and uses `serde` behind the default
`serde` feature; the core widget runtime stays dependency-free.

```text
WorkspaceLayout {
    version,
    root,
    floating,
    hidden,
    freeform_documents,
}
```

Restoring follows these rules:

1. Parse and validate before replacing the active layout.
2. If parsing or validation fails, retain the current/default layout and report
   a diagnostic; never crash during startup.
3. Clamp ratios and window bounds to the current monitor work area after the
   platform adapter supplies it. `clamp_floating_bounds` performs the
   model-side step while preserving at least `MIN_VISIBLE_FLOATING_EXTENT`
   logical pixels of each window. The platform layer owns monitor discovery,
   DPI conversion, and disconnected-monitor handling; the workspace model never
   queries monitors itself.
4. Preserve unknown IDs as visible “missing panel” placeholders. A later
   version of the application can replace the placeholder when that ID is
   registered again.
5. Migrate older format versions explicitly through the internal migration
   hook shared by restoration and JSON decoding. Newer, unsupported versions
   are not overwritten automatically.

The application owns file I/O and its configuration path. Drawen provides the
versioned value type plus serialization helpers, which keeps persistence policy
(autosave timing, profiles, backup files, and recovery) under application
control.

## Styling

Docking chrome consumes semantic values from `Theme`: surface/background,
foreground, accent, spacing, font size, and corner radius. Dedicated dock tokens
default to existing semantics: `dock_splitter()` → `border()`,
`dock_splitter_hover()` → `accent()`, `dock_tab_hover()` →
`control_hover_background()`, `dock_drop_preview()` → `accent()` at 18% alpha,
and `dock_missing()` → `danger()`. It does not depend on a stylesheet parser.
The `.dss` layer resolves a cascade into the same typed values, so adopting
CSS-like styles does not alter layout or persistence data.

Custom window chrome has its own semantic values: `title_bar_background`,
`title_bar_foreground`, `title_bar_hover_background`, `muted_foreground`, and
`danger`. See [WINDOW_CHROME.md](WINDOW_CHROME.md) for the title-bar contract.
