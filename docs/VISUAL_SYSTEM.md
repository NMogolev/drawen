# The visual system

Drawen's renderer is small on purpose: an antialiased SDF shape pass, analytic
shadows, linear-light compositing, and offscreen layers for clips and fades.
What a screen actually looks like is decided above it — by the theme token
scales, the typography defaults, the depth ladder, and the motion contract.
This page is the vocabulary those four things share. It explains what each
piece is for and when to reach for it; the exact syntax lives in
[`DSS.md`](DSS.md), [`FONTS.md`](FONTS.md), and the matching
[`RECIPES.md`](RECIPES.md) entries.

The operating principle is "beautiful by default": a widget that picks the
theme's tokens, paints its elevation through `draw_elevation`, and animates
through `PaintTransition` looks finished without a single hand-tuned pixel.
Defaults must also stay cheap — an idle window records no frames, and nothing
here allocates per pixel that a budget does not cover.

## Token scales

The theme keeps one base value per family and derives the rest, so a theme that
changes `spacing()` or `corner_radius()` rescales its whole vocabulary. The
bundled light and dark themes use `spacing() = 8`, `font_size() = 14`, and
`corner_radius() = 8`.

| Family | Base token | Derived steps |
| --- | --- | --- |
| Spacing | `spacing()` | `spacing_xs`/`sm`/`md`/`lg`/`xl` = 0.5/1/1.5/2/3 × base |
| Type size | `font_size()` | `font_size_sm`/`md`/`lg`/`xl`/`xxl` = base −2/base/+2/+6/+10 px |
| Radius | `corner_radius()` | `corner_radius_sm`/`md`/`lg`/`xl` = 0.5/1/1.5/2 × base, plus `corner_radius_pill()` |
| Tracking | `font_size()` | `letter_spacing_tight`/`normal`/`wide` = −2%/0/+5% of the base size |
| Motion | `animation_duration()` | `motion_fast`/`normal`/`slow` = 0.5/1/2 × base |
| Shadow | `shadow()` | `shadow_subtle`/`shadow_strong` = α × 0.5/1.5 |
| Scrollbar | `scrollbar_thickness()` 6 | `scrollbar_inset()` = base ÷ 3, `scrollbar_min_thumb()` = 4 × base; tints `scrollbar_track()` = `overlay(0.06)`, `scrollbar_thumb()` = `overlay(0.32)`, hover/active × 1.4/1.9 alpha |
| Rows | — | `row_height()` 28, `row_height_compact()` 22, `header_height()` 30 |

Rules:

- A widget reads tokens, not numbers. `theme.spacing_md()` in a layout, never
  `12.0`; `theme.corner_radius_lg()` on a surface, never `12.0`.
- Text sizes come from the type scale, and letter spacing from the tracking
  scale — an ad-hoc `letter_spacing` on a heading is a sign the scale is wrong.
- Row height is a token because lists, trees, property grids, and popup entries
  must line up across widgets.
- A stylesheet overrides the base and the family follows: `:root { gap: 6px }`
  or `:root { border-radius: 6px }` rescales every derived step. See the
  `Theme tokens` section of [`DSS.md`](DSS.md).

## Color and state

Semantic roles, not hex values: `background`, `surface`, `raised_surface`,
`foreground`, `muted_foreground`, `disabled_foreground`, `accent`,
`accent_foreground`, `border`, `control_background` with its hover and pressed
forms, `selection`, `focus_ring`, `success`, `warning`, `danger`, `shadow`,
`scrim`.

Two helpers keep interaction states from turning into a pile of literals:

- `theme.overlay(alpha)` — a translucent foreground tint. Mixing it into any
  surface brightens dark palettes and darkens light ones, so one formula serves
  both appearances. It is the building block for hover and press states.
- `theme.elevation_tint(elevation)` — the matching depth cue. `DarkTheme`
  returns a foreground overlay that grows with height (5% at 1 px to 16% at
  24 px); `LightTheme` stays transparent. Composite it with
  `tint_surface(background, tint)`; `Card` and `Dialog` already do.

Color science is explicit where it matters:

- Compositing is linear light in every backend, including glyph coverage, so
  translucent edges do not darken.
- `Color::mix` interpolates the stored sRGB values — the historical behavior
  and still the default. `Color::mix_linear` and `Color::mix_oklab`
  interpolate in linear light and OKLab, where hue and lightness stay even: a
  blue fading to white stays blue instead of passing through violet.
- `Gradient::with_space(GradientSpace::Oklab)` (and
  `Background::with_space`) applies that to gradient stops. The default stays
  sRGB so existing output is byte-identical.
- `relative_luminance` and `contrast_ratio` compute WCAG contrast; use them
  when a theme colors text on a user-chosen accent.
- Gradients are dithered with a 4×4 ordered Bayer matrix in the wgpu and Vulkan
  gradient shaders and in the software rasterizer, which also dithers shadow
  ramps. Wide, low-contrast ramps therefore do not band, at no memory cost;
  solid fills and images are not dithered.

## The desktop color scheme

`SystemTheme` is the palette that follows the operating system: it switches
between the bundled `LightTheme` and `DarkTheme` and, when the desktop reports
an accent color, overrides the palette accent and re-derives the whole accent
family — `selection`, `focus_ring`, the dock highlights, and a contrast-checked
`accent_foreground` — with the same formulas as the `Theme` defaults.

When the desktop ships a full theme, the scheme also carries a `SystemPalette`:
one optional field per semantic role, filled from the environment's own colors
— Omarchy's `colors.toml`, a Qt color scheme (qtengine, qt6ct/qt5ct), KDE's
`kdeglobals`, or the macOS system colors. Reported roles override the built-in
palettes; unreported roles keep the same derivations, and interaction states
(hover, pressed) re-derive from the palette's surfaces. The palette is the most
specific source: its mode defines the appearance and its accent wins over the
portal accent. The result is an app rendered in the desktop's own theme, not
merely its light/dark half.

The winit adapter's opt-in `system-scheme` feature feeds it; without the
feature nothing is read and the callback never fires. Every source is read
once before the first layout and re-read when the window regains focus — no
polling, no frames while idle:

- **Linux**: the XDG Settings portal (`org.freedesktop.appearance`:
  `color-scheme` and `accent-color`) plus the first available palette
  (Omarchy, then Qt, then KDE). The portal's `SettingChanged` signal is
  watched on one dedicated thread and pushes every change; a theme switch
  that touches gsettings (Omarchy does) arrives as a signal, and palette
  changes without one arrive on focus regain.
- **macOS**: the effective appearance, the control accent, and the system
  colors as a full palette, queried on the main thread.
- **Windows**: the apps light/dark preference and the DWM accent from the
  registry; the OS exposes no full UI palette through safe queries, so the
  built-in palettes supply the remaining roles.

Every delivery arrives as `WindowApplication::color_scheme_changed`:

```rust
fn color_scheme_changed(&mut self, scheme: SystemColorScheme) -> WindowAction {
    self.runtime
        .environment_mut()
        .set_theme(SystemTheme::from_scheme(&scheme));
    WindowAction::RequestRedraw
}
```

`environment_mut()` invalidates layout and paint, so the mounted tree restyles
in place; no widget is recreated. `ColorSchemePreference::NoPreference` keeps
Drawen's default dark appearance, and a desktop without a Settings portal (or
without the feature) simply never delivers a scheme. Windows and macOS report
no preference yet. Applications that also style labels through DSS regenerate
their stylesheet alongside the theme — see the `system_scheme` example.

## Typography

The bundled "Ubuntu" family ships four faces: Regular (the default), Medium
(weight 500), Bold, and the legacy Light face at weight 300. A request resolves
family, weight, and style against the bundled faces first, then registered
faces, then discovered system faces. There is no synthetic bold or oblique, so
a weight a family lacks resolves to the closest available face rather than a
smeared one.

`TextStyle` carries the refinements, all opt-in and all baked into glyph
positions at shaping time (no per-glyph storage, and they join the layout cache
key):

- `with_tracking(Tracking::Tight | Normal | Wide)` — −2%/0/+5% of the shaped
  size, added to any explicit `with_letter_spacing`. The token scales with the
  label rather than with the theme base.
- `with_cap_height_centering(true)` — raises the baseline by
  `(ascent − cap_height) / 2`, so uppercase labels (buttons, chips, badges)
  center on their ink instead of the font's accent space. The line box does not
  change.
- `with_grid_snap(true)` — rounds every positive line box to the nearest
  multiple of 4 logical pixels for a uniform vertical rhythm. Pair it with
  cap-height centering for grid-aligned labels.

The measurement contract holds: the defaults reproduce the historical
geometry byte for byte. Typography never changes what a caller already
measured unless they asked for it. Details in [`FONTS.md`](FONTS.md).

## Depth

Depth is light, not stacked rectangles. `PaintContext::draw_elevation` records
the three analytic layers of `elevation_layers(elevation)` — a broad ambient
halo, a penumbra, and a tight umbra core that rests slightly below the surface —
and each layer follows the surface's per-corner radii. The geometry is a table
of ten knots interpolated linearly and scaled above 24 px, so cost is
O(1) per pixel per layer regardless of height.

| Surface | Elevation |
| --- | --- |
| Tooltip | 4 |
| Card, menu, toast | 6 |
| Command palette, floating panel | 8 – 10 |
| Dialog | 16 |

Rules:

- Never fake depth with an offset solid rectangle. That idiom (a hard rect at
  +2 px and 35–55% alpha) is what the elevation table replaced.
- Raise with `draw_elevation` (or DSS `elevation`), tint with
  `elevation_tint`, and cast the shadow before the surface. DSS `elevation`
  reads `shadow_color()`, which follows the `:root { shadow-color }` token.
- The bundled shadow tint is blue-black, not neutral black: `rgba8(22, 30, 50,
  56)`. On dark backgrounds a neutral shadow reads as a smudge.

## Shape

Radii come from the radius scale. For per-corner control, `ShapeCorners`
carries a `CornerRadii` plus a squircle exponent: `with_squircle(4.0)` flattens
the arc toward a continuous corner (clamped to `2.0..=8.0`; `2.0` is a plain
circular arc). Every backend renders both, and the elevation shadow and focus
ring follow the same corners.

DSS `border-radius` accepts one to four lengths and feeds the same
`ShapeCorners`. A widget that clips its children (a scroll view, a list) rounds
that clip to the declared radius by compositing the children through an
offscreen layer; a widget without a declared radius keeps the plain rectangular
clip, so the default paths stay allocation-free.

## Layers, opacity, and materials

`with_opacity(n, paint)` paints a subtree into an offscreen layer and
composites it once, so overlapping children blend with each other before the
fade applies. DSS `opacity` does the same per node and multiplies with its
ancestors. The layer bounds reach past the widest elevation shadow plus the
standard effect margin, so shadows and focus rings fade with the group instead
of being clipped at the layer edge. A node at full opacity records no layer.

Rounding a clip and fading a group are the two costs worth knowing about: both
allocate an offscreen target from a byte-budgeted, LRU-evicted pool that is
reused across frames. The software renderer reports occupancy through
`layer_cache_stats()`; the GPU renderers report layer byte counters in their
`RendererStats`. Reach for a layer only when the radius or the opacity is
actually in play.

Materials build on the same machinery:

- `theme.scrim()` dims the content behind a modal (black at 40% by default).
- `theme.backdrop_blur()` frosts it: the runtime captures the pixels beneath
  the overlay, runs a Kawase blur through pooled targets, and composites the
  result before the scrim tint. This is opt-in — the default `0.0` records no
  blur, so an ordinary modal paints byte-identically to before. Recipe 44 in
  [`RECIPES.md`](RECIPES.md) shows a frosted theme.
- The renderer's damage pass unions a backdrop's bounds into the damaged
  region, so a partial repaint still samples fresh pixels instead of the
  previous frame's finished blur.

## Motion

Motion is a contract in three parts: a duration, a curve, and an integrator.

Duration comes from the motion scale (`motion_fast`/`normal`/`slow`, derived
from `animation_duration()`), and `Theme::motion_curve()` supplies the default
curve (`Easing::MICRO`, i.e. smoothstep). A node's DSS `transition` overrides
both for its own hover, press, and focus changes.

Curves (`drawen::render::Easing`):

| Curve | Role |
| --- | --- |
| `Linear` | Constant speed; used when progress is already eased |
| `Smooth` / `MICRO` | Smoothstep, the default micro-interaction curve |
| `EASE`, `EASE_IN`, `EASE_OUT`, `EASE_IN_OUT` | The CSS cubic Béziers |
| `cubic_bezier(x1, y1, x2, y2)` | An explicit curve; `y` may overshoot |
| `ENTER` / `EXIT` | Aliases of ease-out and ease-in for surfaces arriving and leaving |

Springs (`Spring` + `SpringMotion`) integrate a damped oscillator with
semi-implicit Euler in substeps of at most 1/240 s, so stiffness stays stable at
any frame rate. Presets are `SOFT`, `STANDARD`, `BOUNCY`, and
`critically_damped(stiffness, mass)`. A new target keeps the current velocity,
so retargeting mid-flight stays continuous. `Progress` is the discrete cousin:
a bounded value moving toward a target by a per-frame step, read back through
`eased(curve)`.

Widgets consume motion in two ways:

- `PaintTransition` (hover, press, focus progress on the paint context) with
  `with_curve`, plus `control_color(idle, hover, pressed)` and `focus_color`.
  The runtime advances it per node and per state, so a button does not animate
  its own colors.
- `Widget::advance_animation(delta, settle)` plus `is_animating()` for geometry
  and loops that only the widget can drive: the expander's height glide, smooth
  scrolling, `Spinner`, `Skeleton`. An animation tick must not emit application
  signals — queue the delivery and flush it from `deliver_deferred`.

Reduced motion is part of the contract, not an afterthought:
`UiEnvironment::set_animations_enabled(false)` plus `UiRuntime::settle_animations()`
snaps in-flight transitions to their targets and stops decorative loops from
scheduling frames. The winit adapter delivers the OS preference through
`WindowApplication::motion_preference_changed`; forward it. A settled UI
schedules no frames at all — motion never keeps an idle window awake.

## Focus and interaction states

One runtime indicator serves the whole tree, painted above it, so custom
widgets get an accessible marker without painting one:

- `ring` — the animated rounded outline just outside the bounds (default).
- `border` — a rounded accent border hugging the bounds, for focused panels.
- `bar` — a leading accent bar, the settings and service-list pattern.
- `underline` — an accent underline growing from the center.
- `none` — the widget paints its own cursor (rows, text inputs).

The resolved choice cascades: `UiRuntime::set_focus_style` overrides the node's
`focus-style`, which overrides `Widget::focus_style`, which overrides
`Theme::focus_style` from `:root`. The indicator's color is `focus_ring()` (or
the accent fallback); its fade follows the node's transition or the theme
duration and curve.

Built-in controls now use the same state vocabulary everywhere: hover and
pressed backgrounds come from the theme (not `lighten`/`darken` arithmetic),
selection uses `theme.selection()`, disabled controls use
`disabled_foreground()` for text and a muted surface, and checked controls put
`accent_foreground()` on the accent fill. A new widget that reaches for a
hardcoded tint is almost always one token away from matching the rest.

Scrolling surfaces share one overlay scrollbar: the plain-data
`Scrollbar`/`ScrollbarGeometry` in `drawen-ui` compute track and thumb rects
from the scrollbar tokens, handle thumb drag, track paging, and hover/active
tints, and paint through `paint_above_children`. `ScrollView`, `ListView`,
`TextEdit`, `TreeView`, `VirtualList`, `CodeView`, and `MarkdownView` all use
it; each widget keeps its own offset property and scroll signals. A widget
that needs different metrics passes a custom `ScrollbarMetrics` (TextEdit
reserves width for its bar) instead of forking the mechanism.

## Icons

`Icon::new(IconName::…)` paints one named procedural glyph from the same
display-list primitives as the checkbox tick and the dropdown arrow: rotated
capsules, rings, and dots. There are no font glyphs, raster assets, or caches,
so every icon is crisp at any size and DPI on every backend, and an idle icon
costs only its few commands. `IconName` covers `Check`, `Close`, `Plus`,
`Minus`, the four chevrons, the four arrows, `Search`, `Menu`, `Info`,
`Warning`, `Error`, and `Dot`; `ALL` lists them for galleries.

Color resolves from `with_color`, then DSS `color`, then the theme foreground,
so icons follow the cascade like text. Icons are hit-test transparent and carry
no signals: make them interactive by appending them to a `Button`. Do not
bundle an icon font for UI glyphs, and do not draw a glyph as a raw filled
rectangle — both are what this set exists to replace. For a glyph inline in a
sentence, register a `TextIcon` image at a U+FFFC placeholder instead. Recipe
43 has the full example.

## Glass surfaces, backdrop blur, and window translucency

Frosted and liquid glass effects are strictly opt-in: `DarkTheme`, `LightTheme`,
and `SystemTheme` remain opaque and record zero `BackdropBlur` commands by
default.

### In-window backdrop blur (DSS, `SurfaceStyle`, `GlassSpec`, `GlassTheme`)

- **DSS**: `backdrop-blur: <px> | none` and `backdrop-filter: blur(<px>) | none`
  (clamped to `0..=256px`, never inherited) record `DisplayCommand::BackdropBlur`
  before the node's own paint, following its `border-radius`. On `:root`, they
  also feed `DssTheme::backdrop_blur()` for modal scrim frosting. A zero or
  absent value records nothing.
- **Local surface style**: `SurfaceStyle::backdrop_blur` (and
  `with_backdrop_blur(radius)` on `Box`, `Card`, `Dialog`, `Button`) opts a
  single surface into Kawase backdrop blur without a stylesheet.
- **Theme tokens & helper**: `Theme::surface_alpha()` (default `1.0`) and
  `Theme::glass_material()` (default `GlassSpec::SOLID`) configure glass
  materials. `GlassSpec` carries `blur_radius`, `tint_alpha`, `border_highlight`,
  `specular_alpha`, `squircle`, `elevation`, `refraction`, and `chromatic`, with
  presets `SOLID`, `SUBTLE`, `FROSTED`, and `CRYSTAL`.
  `paint_glass_surface` / `paint_glass_surface_with_tint` paint the full stack
  in order: elevation shadow → backdrop blur (or liquid-glass blur) →
  elevation-tinted translucent fill → optional top-down specular sheen → thin
  inner rim highlight.
- **`GlassTheme<T>`**: wraps any `Theme` (`GlassTheme::subtle`,
  `GlassTheme::frosted`, `GlassTheme::liquid`, `GlassTheme::with_spec`, plus
  `with_background_alpha` and `with_corner_radius`). Every built-in widget
  that paints a surface — floating overlays (`Card`, `Dialog`, `ToastHost`,
  `Menu`, `DropdownPopup`, `AutocompletePopup`, `CommandPalette`, `Tooltip`,
  `FloatingHost`), chrome and containers (`Box` with non-window backgrounds,
  `TitleBar`, `WindowFrame`, `Toolbar`, `StatusBar`, `MenuBar`, `TabBar`,
  `Sidebar`, `NavigationRail`, `DockArea`, `Accordion`, `Expander`,
  `Breadcrumbs`, `Stepper`, `Pagination`), interactive controls (`Button`,
  `SplitButton`, `CopyButton`, `SegmentedControl`, `Chip`, `Badge`, `Kbd`,
  `Checkbox`, `RadioButton`, `Switch`, `Slider`, `RangeSlider`, `Knob`,
  `Dropdown`, `MultiSelect`), inputs (`TextField`, `TextEdit`,
  `PasswordField`, `SearchField`, `NumberInput`, `PinInput`, `TagInput`,
  `KeybindInput`, `Autocomplete`), pickers (`Calendar`, `DatePicker`,
  `DateRangePicker`, `TimePicker`, `ColorPicker`), data and tooling views
  (`VirtualList`, `VirtualTable`, `TreeView`, `TreeTable`, `PropertyGrid`,
  `LogView`, `DiffView`, `MarkdownView`, `CodeView`, `JsonView`, `Terminal`,
  `NodeGraph`, `MiniMap`), and feedback/charts/media (`Alert`, `DropZone`,
  `ProgressBar`, `Meter`, `Skeleton`, `Plot`, `BarChart`, `Histogram`,
  `Heatmap`, `CalendarHeatmap`, `PieChart`, `Sparkline`, `Waveform`,
  `ImageViewer`, `AudioPlayer`) — automatically switches to
  `paint_glass_surface_with_tint` when `theme.glass_material().is_glass()`.

### Liquid-glass refraction & dispersion

`PaintContext::backdrop_glass(bounds, corners, radius, refraction, chromatic)`
extends `DisplayCommand::BackdropBlur` with edge lens refraction and micro
chromatic aberration (in logical pixels; `0.0` keeps the single-sample plain
Kawase path):

- **GPU (`drawen-wgpu`, `drawen-vulkan`)**: the existing `layer` composite pass
  computes the `ShapeCorners` SDF gradient at the rim, displaces UV inward for
  lens refraction, optionally separates R/G/B along the rim normal, and adds a
  soft Fresnel/specular rim highlight — with zero extra texture allocations or
  render passes.
- **CPU (`drawen-software`)**: explicit fallback to the exact Kawase blur chain
  plus a lightweight rim highlight before `ShapeCorners` clipping.

### Transparent windows and OS-level backdrop (behind the window)

In-window `BackdropBlur` blurs content painted *inside* the Drawen window. To
blur the desktop wallpaper or underlying windows *behind* the native window:

- Enable `WindowOptions::with_transparent(true)` (configures `PreMultiplied` /
  `PostMultiplied` surface alpha in `drawen-wgpu` and `drawen-vulkan` with safe
  `Opaque` fallback).
- Return a translucent color from `WindowApplication::clear_color()` (default
  `Color::TRANSPARENT`) or paint a translucent `Theme::background()` (for
  example `GlassTheme::frosted(DarkTheme).with_background_alpha(0.65)`). Both
  GPU backends preserve real `alpha < 1.0` in premultiplied linear light.
- Optionally request an OS-level desktop blur via
  `WindowOptions::with_backdrop(WindowBackdrop::Blur | Mica | TabbedMica | Acrylic)`
  (best-effort: CoreGraphics blur on macOS, DWM Mica/Acrylic on Windows 11,
  `KWin` blur protocol on Wayland; on compositors such as Hyprland/Omarchy,
  `transparent: true` lets compositor blur rules take effect).

## The review rubric

Before a new widget is considered finished, all of these should hold:

1. Every length, duration, radius, and text size comes from a theme token.
2. Interaction colors come from the theme's control states, `overlay`, or
   `selection` — not from ad-hoc mixes of the foreground.
3. Depth goes through `draw_elevation` with `elevation_tint`, never an offset
   rectangle.
4. Hover, press, and focus animate through `PaintTransition`, not a private
   clock.
5. Animated geometry advances in `advance_animation(delta, settle)` and the
   widget reports `is_animating()` only while it moves, so `next_frame_in`
   returns `None` once everything settles.
6. Reduced motion is respected: no loops that cannot be settled.
7. Any raster or offscreen target has a byte budget, eviction, and a stats
   accessor.
8. Clips round only when a radius is declared; opacity layers appear only when
   opacity is less than one.
9. Icons are `Icon` or `TextIcon`, never an icon font or a raster glyph.
10. A stylesheet can restyle it: the node exposes a style target and the
    properties it reads map onto DSS declarations.

A widget that follows the rubric inherits the whole system — the scales, the
depth ladder, the motion curve, and the CSS surface — without adding a second
set of numbers to the codebase.

## Where to read next

- [`DSS.md`](DSS.md) — `transition`, `elevation`, `opacity`, per-corner
  `border-radius`, focus styles, and the `:root` token surface.
- [`FONTS.md`](FONTS.md) — faces, fallback, tracking, cap-height centering, and
  the 4-point grid.
- [`RECIPES.md`](RECIPES.md) — recipe 43 (vector icons) and recipe 44 (a
  frosted modal backdrop).
- [`PERFORMANCE.md`](PERFORMANCE.md) — the layer and backdrop pool budgets, the
  damage pass, and the "frugal by default" rules.
