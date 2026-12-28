# Drawen Style Sheets (DSS)

DSS is Drawen's CSS-inspired stylesheet format. It resolves visual declarations
into Drawen's typed style values; it does not expose stringly typed CSS concepts
to widgets or renderers.

The runtime applies DSS per retained node. Every node resolves a `StyleTarget`
built from its widget type, id, classes, and interaction state, then receives a
typed `DssStyle` before layout and again before paint. Widgets consume that
style directly, and inheritable text properties flow to descendants.

## Using a stylesheet

Pass source directly to `UiEnvironment::from_dss`, with an existing semantic
theme as a fallback:

```rust
use drawen::{DarkTheme, UiEnvironment};

let environment = UiEnvironment::from_dss(
    DarkTheme,
    r#"
        :root {
            background: #101820;
            color: #f1f3f5;
            accent-color: #2edcb3;
            gap: 12px;
            font-family: "Inter", "Noto Sans", sans-serif;
            font-size: 15px;
            font-weight: normal;
            border-radius: 6px;
            surface-color: #16202b;
            animation-duration: 160ms;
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
        .danger { color: #ff6b6b; }
    "#,
)?;
```

The semantic theme remains the fallback for every value the stylesheet does not
supply. `:root` declarations become global theme tokens and the inheritance
root; type, id, class, and state rules stay as per-node styles. Adding DSS does
not require copying a complete palette, and a `button` rule no longer rewrites
the theme value used by unrelated widgets.

Inheritance covers text properties and `accent-color`; a `background` on
`:root` is a token, not a paint command for the window surface. Give the root
`Box` its own background (or style `box`) when the window should be filled.

For an end-to-end button example with `Styled`, `UiEnvironment::from_dss`, and
runtime-owned `:hover`/`:focus`, see
[RECIPES.md](RECIPES.md#4-a-stylesheet-with-dss).

## Supported selectors and cascade

DSS accepts a complex selector per rule, or a comma-separated list of them:

```dss
button { background: #243447; }
.primary { background: #336699; }
#save.primary:hover { background: rgba(12, 34, 56, 0.5); }
toolbar > button { padding: 2px 8px; }
.card .label { color: #8899aa; }
button:first-child { border-radius: 8px 0 0 8px; }
.panel > *:not(.spacer) { gap: 8px; }
button:hover, .preview { border: 2px solid #abcdef; }
```

A selector is a chain of compounds joined by combinators. The rightmost compound
matches the styled node; the others match its ancestors.

| Part | Meaning |
| --- | --- |
| `*` | Any non-root target. |
| `button` | A widget type name. |
| `#save` | A target id. |
| `.primary` | A target class. |
| `A B` | `B` with an ancestor matching `A`, at any depth. |
| `A > B` | `B` whose direct parent matches `A`. |
| `:hover`, `:pressed`, `:focus` | Runtime interaction state. |
| `:disabled`, `:checked`, `:selected` | Semantic state mirrored from accessibility. |
| `:invalid`, `:dirty`, any other name | Application-defined custom state (`PseudoClass::custom`). |
| `:first-child`, `:last-child`, `:only-child` | The node's position among its siblings. |
| `:nth-child(An+B)` | A position, accepting `odd`, `even`, `2`, `2n+1`, `-n+2`, and similar. |
| `:not(...)`, `:is(...)` | Compound argument lists, matched negatively or positively. |
| `:root` | The stylesheet root and global theme values. |

Matching declarations are merged by CSS specificity (id, then class/state, then
type) and source order. Combinators add the specificity of the compounds they
join, and `:not()`/`:is()` contribute the specificity of their strongest
argument. Rules are sorted once during parsing, so resolving a target does not
allocate or sort a per-node rule list.

Structural pseudo-classes need ancestor and sibling information, which the
runtime records while walking the tree: each node resolves its target with its
nearest-first parent chain and its one-based child position. Detached targets
have neither, so structural selectors do not match them.

Any other pseudo-class name is an application-defined state: `field:invalid`
parses as `PseudoClass::custom("invalid")` and matches a target carrying that
state through `StyleTarget::with_state` or, on a mounted node,
`UiRuntime::set_state`. Custom names are case-insensitive,
count as class-level specificity, and work inside `:not()`/`:is()`. The names
`:root`, `:not`, `:is`, and `:nth-child` stay reserved — a bare use is a parse
error, and unknown functional forms like `:foo(...)` are rejected.

Sibling combinators (`+` and `~`) are deliberately absent. They would require
per-node sibling metadata for every style pass, which does not pay for itself in
Drawen's retained tree.

## Custom properties, `calc()`, and `!important`

Rules may define custom properties and use them through `var()`:

```dss
:root {
    --space: 8px;
    --brand: #2edcb3;
    --line: 1px solid var(--brand);
}

button {
    padding: calc(var(--space) * 0.75) var(--space);
    border: var(--line);
    border-radius: var(--radius, 4px);
}
```

Custom properties (`--*`) support both `:root` defaults and per-selector
scoping with inheritance down the widget tree:

```dss
:root { --accent: #3b82f6; }
.dock { --accent: #22c55e; }
.urgent { --accent: #ef4444; }
button { background: var(--accent); }
```

A `button` inside `.dock` inherits `--accent: #22c55e`, while `.urgent`
overrides it locally. Stylesheets that only declare `:root` custom properties
keep the zero-overhead parse-time expansion path. `var()` accepts a fallback
after a comma, fallbacks may themselves contain `var()`, and a missing token
without a fallback is a parse error. Cycles are rejected at parse time through
a 32-level cap.

## `@media` queries

Rules and `:root` tokens may be guarded by `@media` conditions combined with
`and`:

```dss
@media (prefers-color-scheme: light) {
    :root { --surface: #f8fafc; --fg: #0f172a; }
}
@media (prefers-reduced-motion: reduce) {
    button { transition: 0ms; }
}
@media (max-width: 720px) {
    .sidebar { width: 56px; }
}
```

Supported features: `prefers-color-scheme` (`light` | `dark`, automatically
derived from the active theme's background luminance unless overridden via
`UiEnvironment::set_media_color_scheme`), `prefers-reduced-motion` (`reduce` |
`no-preference`, mirrored from `!animations_enabled()`), `min-width`, and
`max-width` (updated automatically from the root layout viewport width).

`calc()` accepts `+`, `-`, `*`, `/`, parentheses, `px` lengths, and unitless
numbers. Percentages, `em`, `vh`, and other units are rejected rather than
guessed at. A `calc()` used where a length is expected must produce a length;
numbers are only valid where a number is expected.

Declarations ending in `!important` form a second cascade layer. All important
declarations are applied after every normal declaration, so an important rule
beats a more specific normal rule, and important declarations among themselves
still resolve by specificity and source order.

## Per-node styling

Widgets identify themselves through `Widget::style_target()`:

```rust
use drawen::{PseudoClass, StyleTarget};

fn style_target(&self) -> StyleTarget {
    let target = StyleTarget::new("button");
    if self.pressed {
        target.with_state(PseudoClass::Pressed)
    } else {
        target
    }
}
```

The runtime augments that target with `:hover` and `:focus` from retained
input state. Standard widgets publish their `:pressed` or selection state where
relevant, and the accessibility flags `disabled`, `checked`/`mixed`, and
`selected` surface automatically as `:disabled`, `:checked`, and `:selected`.
During the style pass the runtime resolves each node's target,
inherits `color`, `font-family`, `font-size`, `font-weight`, `font-style`, and
`accent-color` from its parent, and stores the result on the node.
`LayoutContext::style()` exposes it while laying out; `paint_styled` receives it
while painting.

Use `Styled<W>` to add selectors without changing a widget's API:

```rust
use drawen::{Button, Styled};

let save = Styled::new(Button::new())
    .with_id("save")
    .with_class("primary")
    .with_class("danger");
```

`Styled` forwards layout, painting, events, and focus behavior while preserving
the wrapped widget's type name, so the button above matches `button`,
`#save`, `.primary`, and `.danger`.

`Styled` metadata is construction-time. For "state → styling" on a mounted
node, the runtime owns additive setters that restyle without rebuilding the
widget:

```rust
// .error / .done rules apply while the classes are present:
runtime.add_class(field, "error")?;
runtime.remove_class(field, "error")?;
runtime.set_classes(field, ["done"])?; // replaces the runtime side only
runtime.set_style_id(field, Some("save".to_owned()))?; // #save rules
runtime.set_state(field, PseudoClass::custom("invalid"), true)?; // :invalid
runtime.set_style_target(field, &StyleTarget::new("link").with_class("x"))?;
```

Runtime classes and states merge with the widget's own target; the singular
fields (type name, id) replace the widget's values while set. Child position
and ancestry stay runtime-owned, so structural selectors keep matching the
real tree. Every setter returns `Ok(false)` for an equal write — no
invalidation — and `Ok(true)` plus a layout invalidation for a real change,
because DSS rules may size widgets. Overrides live on the node, so they
survive `move_child` and disappear with `remove_subtree`.

Custom widgets can resolve a style through the same contract with
`UiEnvironment::style_for(&target)`, or read `LayoutContext::style()` for the
node currently being laid out. There is no separate path that silently drops a
declaration.

Standard widget type names include `box`, `text`, `button`, `checkbox`,
`radio`, `slider`, `text-field`, `progress-bar`, `menu-bar`, `toolbar`,
`tab-bar`, `dropdown`, `splitter`, `dock-area`, `list-view`, `scroll-view`,
`padding`, `align`, `sized-box`, `image`, and `stack`.

## Supported properties

| Property | Value | Applied to |
| --- | --- | --- |
| `background`, `background-color`, `background-image` | `transparent`, a CSS Color Level 4 name, `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, `rgb(...)`, `rgba(...)`, `hsl(...)`, `hsla(...)`, `linear-gradient([<angle> \| to <side>] [in srgb\|oklab], <stop>+)`, or `radial-gradient([[circle\|ellipse] [<radius%>\|<extent>] [at <pos>] [in srgb\|oklab],] <stop>+)`. | Surfaces such as boxes, cards, buttons, bars, windows, and sidebars. |
| `color` | A supported color. | Text and glyphs; inherits to descendants. |
| `accent-color` | A supported color. | Focus, selection, caret, divider, and filled-control values; inherits to descendants. |
| `border`, `border-top`, `border-right`, `border-bottom`, `border-left` | `none` or `<length> solid <color>`. | Uniform or per-side surface outlines (mitered cleanly around rounded and squircle corners). |
| `padding` | One to four lengths. | Inner spacing of boxes, buttons, fields, toolbars, and similar containers. |
| `margin`, `margin-top`, `margin-right`, `margin-bottom`, `margin-left` | One to four non-negative lengths (shorthand) or one length (per side). | Outer spacing around any node, applied by the runtime during layout. |
| `gap` | A non-negative length. | Spacing between labels and controls or toolbar items. |
| `font-family` | A comma-separated list of family names, optionally quoted. | Text shaped during layout; inherits to descendants. |
| `font-size` | A non-negative `px` or `pt` length. | Text shaped during layout; inherits to descendants. |
| `font-weight` | `normal`, `bold`, or an integer from 100 through 900. | Text shaped during layout; inherits to descendants. |
| `font-style` | `normal`, `italic`, or `oblique`. | Text shaped during layout; inherits to descendants. |
| `line-height` | `normal`, a positive factor (e.g. `1.4`), or a `px`/`calc()` length. | Line box height of `Text`; inherits to descendants. |
| `letter-spacing` | `normal` or a signed `px`/`calc()` length. | Extra horizontal spacing between clusters in `Text`; inherits to descendants. |
| `tracking` | `tight`, `normal`, or `wide`. | Size-relative letter-spacing token for `Text`; inherits to descendants. |
| `cap-height-centering` | `true` or `false` (`on`/`off`). | Centers uppercase ink inside a fixed line box; inherits to descendants. |
| `grid-snap` | `true` or `false` (`on`/`off`). | Rounds line boxes to the 4 px baseline grid; inherits to descendants. |
| `border-radius` | One to four non-negative lengths. | Rounded surfaces, per corner. |
| `border-squircle` | `round` (`2`), `squircle` (`4`), or a number in `2..=8`. | Superellipse corner exponent (`ShapeCorners::with_squircle`) for fills, borders, clips, shadows, and backdrops. |
| `focus-style` | `ring`, `border`, `bar`, `underline`, or `none`. | The keyboard focus indicator for the node; on `:root` it also sets the theme-wide default. |
| `width`, `height` | A non-negative length. | The node's own size, clamped to what the parent offers. |
| `min-width`, `min-height`, `max-width`, `max-height` | A non-negative length. | Bounds on the node's size; minimums win over maximums. |
| `surface-color`, `raised-color` | A supported color. | `:root` theme tokens for panel and floating surfaces. |
| `shadow-color`, `scrim-color` | A supported color. | `:root` theme tokens for drop shadows and modal backdrops. |
| `selection-color`, `muted-color`, `disabled-color` | A supported color. | `:root` theme tokens for selection tints and secondary or disabled text. |
| `accent-foreground-color`, `focus-ring-color` | A supported color. | `:root` theme tokens for content on accent fills and the keyboard focus ring. |
| `control-color`, `control-hover-color`, `control-pressed-color` | A supported color. | `:root` theme tokens for the neutral control surface and its interaction states. |
| `success-color`, `warning-color`, `danger-color` | A supported color. | `:root` theme tokens for semantic state colors. |
| `control-padding` | One to four lengths. | `:root` theme token for the control content inset. |
| `animation-duration` | A non-negative `ms` or `s` value, or `0`. | `:root` theme token for hover, press, and focus transition length. |
| `transition` | A non-negative `ms` or `s` duration, or `0`, with an optional curve: `linear`, `smooth`, `ease`, `ease-in`, `ease-out`, `ease-in-out`, `micro`, `enter`, `exit`, or `cubic-bezier(x1, y1, x2, y2)`. | The node's own hover, press, focus, and property (`opacity`, `elevation`, `backdrop-blur`, `transform`) transitions. |
| `transform` | `none` or a space-separated chain of `translate(<x>[, <y>])`, `translateX(<x>)`, `translateY(<y>)`, `scale(<s\|sx, sy>)`, `scaleX(<s>)`, `scaleY(<s>)`, `rotate(<angle>)`. | Visual 2D subtree transform around `transform-origin` (paint-time only; layout and hit-test stay stable). |
| `transform-origin` | One or two positions (`left`/`center`/`right`/`top`/`bottom` or `<0..100>%`, default `50% 50%`). | Pivot point for `transform`. |
| `animation` | `none` or `<name> <duration> [curve] [delay] [<count>\|infinite] [normal\|reverse\|alternate\|alternate-reverse] [forwards\|backwards\|both]`. | Plays a named `@keyframes <name> { ... }` sequence on the node (interpolating `opacity`, `elevation`, `backdrop-blur`, `transform`, `background`, `color`, `border`). |
| `elevation` | A non-negative length, clamped to `64px`. | A drop shadow behind the node, in the `:root` `shadow-color`. |
| `box-shadow` | `none` or comma-separated `[inset] <offset-x> <offset-y> [blur [spread]] [color]`. | Multi-layer outer drop shadows, colored glows, and analytic `inset` rim highlights. |
| `backdrop-blur`, `backdrop-filter` | `none`, a length (for `backdrop-blur`), or a chain of `blur(<length>)`, `saturate(<number\|%>)`, `brightness(<number\|%>)`. | Filtered backdrop behind the node; `:root` `backdrop-blur` also feeds modal scrim blur. |
| `backdrop-refraction`, `backdrop-chromatic` | `none` or a non-negative length (clamped to `64px` / `32px`). | Liquid-glass rim lens refraction and chromatic dispersion for the node's backdrop pass. |
| `opacity` | A number or a percentage, clamped to `0` through `1`. | The node and its descendants, painted as one group. |

Non-zero lengths require the `px` unit. DSS accepts `0` without a unit. Any
length also accepts `calc(...)`.

`border-radius` follows the CSS shorthand: one value rounds every corner, two
pair the diagonals (top-left/bottom-right, then top-right/bottom-left), three
set top-left, the horizontal pair, and bottom-right, and four set each corner
in clockwise order from the top-left. The node's elevation shadow and keyboard
focus ring follow the same per-corner radii. A per-corner `:root` radius
collapses to its largest corner for the scalar `Theme::corner_radius` token;
widgets that consume DSS directly keep all four. A widget that clips its
children (a scroll view or list) rounds that clip to the declared
`border-radius` by compositing the children through an offscreen layer; the
theme's default radius shapes only the widget's own surface, so a clipping
widget without a declared `border-radius` keeps the plain rectangular clip.

Colors accept the CSS Color Level 4 palette, so `rebeccapurple`, `tomato`, or
`steelblue` work alongside hex and functional forms. `rgb()` and `hsl()` take
either comma-separated channels or the modern space-separated form with an
optional `/ alpha`:

```dss
.panel { background: rgb(12 34 56 / 0.5); }
.badge { background: hsl(168 76% 52%); }
```

RGB channels are numbers from `0` through `255` or percentages. Hue is a number
of degrees, optionally suffixed with `deg`, while saturation and lightness are
percentages. The
alpha component is a number from `0` through `1` or a percentage. Comments use
the familiar `/* comment */` form.

Size properties are applied by the runtime while laying out the parent: it
tightens or clamps the constraints it offers the child, so `width: 320px` never
asks for geometry the parent cannot grant. `min-*` takes precedence over `max-*`
and over an explicit `width`/`height` when the parent's range makes them
conflict. Widgets remain unaware of DSS and simply receive a tighter range.

### Transition, elevation, and opacity

`transition` sets how long a node's own hover, press, and focus change takes
and which curve it follows. The duration comes in `ms` or `s`, the curve may
come before or after it, and a duration on its own uses `smooth`. Without a
`transition`, a node follows `animation-duration` and the theme's motion curve
(`Theme::motion_curve`, smoothstep for the bundled themes).

```dss
.card { elevation: 2px; transition: 80ms ease-out; }
.card:hover { elevation: 8px; }
.sidebar { opacity: 0.6; }
```

- `transition` applies per state: `.card:hover { transition: 40ms; }` takes
  effect on the frame after the pointer arrives, because the runtime advances
  with the style resolved by the previous frame. A transition already in
  progress is never restarted: it continues from its current value, and
  `transition: 0` snaps to the target.
- `elevation` paints the three-layer elevation shadow tinted with
  `shadow-color`: a broad ambient halo, a penumbra, and a tight umbra core
  that rests a little below the node, all following the node's
  `border-radius`. The layer geometry comes from the render crate's
  elevation table (`drawen::render::elevation_layers`), interpolated between
  knots and scaled above 24 px; `elevation: 0` paints nothing.
- `opacity` fades the node and everything under it as one group: the subtree
  paints into an offscreen layer composited once at the group opacity, so
  overlapping children blend with each other first and the fade applies to the
  composed result rather than to each draw separately. A child's own `opacity`
  multiplies with its ancestors'. The layer reaches past the subtree's widest
  elevation shadow plus the standard effect margin, so shadows and focus rings
  fade with the group instead of being clipped. A node at `opacity: 1` records
  no group at all.

When a node declares `transition`, changes to `opacity`, `elevation`,
`backdrop-blur`, and `transform` (from `:hover`, `:pressed`, `:focus`, class
toggles, or custom states) smoothly interpolate over that duration and curve
with seamless mid-flight retargeting. Initial mount snaps immediately.

### Transforms and `@keyframes` animations

```dss
@keyframes urgent-pulse {
    0%, 100% { opacity: 0.75; transform: scale(1); }
    50% { opacity: 1; transform: scale(1.04); }
}

button { transition: 120ms ease-out; }
button:pressed { transform: scale(0.96); }
.urgent { animation: urgent-pulse 1.2s ease-in-out infinite alternate; }
```

- `transform` composes with any widget-owned `subtree_transform` at paint time
  around `transform-origin` (center `50% 50%` by default), so layout and
  hit-testing stay stable during tactile press or hover scaling.
- `@keyframes` stops accept `from`, `to`, or `0%..100%` (including
  comma-separated lists and `var()` tokens). Unknown `@keyframes` names are
  rejected at parse time.
- Animations freeze automatically while the window is hidden or the node is
  collapsed/offscreen, and respect `animations_enabled(false)` (reduced motion
  snaps finite animations and stops decorative infinite loops so idle trees
  schedule no frames).

Font properties feed Drawen's Qt-style font model: `font-family` becomes an
ordered family preference list, `font-size` keeps its unit so point sizes can be
resolved at the environment's logical DPI, and weight/style participate in face
selection. See [`FONTS.md`](FONTS.md) for the request/face model, fallback rules,
and how to register additional faces.

### Theme tokens

Token properties are global theme values consumed from `:root` through
`DssTheme`; they do not style individual nodes and never inherit. Explicit
tokens win over derived values: `surface-color` overrides the `background`
fallback, `selection-color` overrides the tint derived from `accent-color`, and
`focus-ring-color` overrides the accent fallback. Without a `color` declaration
the fallback theme's muted and disabled colors apply; with one, they derive from
it unless `muted-color`/`disabled-color` say otherwise.

The `Theme` scale steps are default methods derived from the base tokens, so
overriding `gap`, `font-size`, `border-radius`, or `animation-duration` in
`:root` rescales the whole family:

- Spacing: `spacing_xs`/`sm`/`md`/`lg`/`xl` = 0.5/1/1.5/2/3 × `spacing()`.
- Type: `font_size_sm`/`md`/`lg`/`xl`/`xxl` = base −2/base/+2/+6/+10 px.
- Radius: `corner_radius_sm`/`md`/`lg`/`xl` = 0.5/1/1.5/2 × `corner_radius()`,
  plus `corner_radius_pill()` for capsules.
- Tracking: `letter_spacing_tight`/`normal`/`wide` = −2%/0/+5% of the font size.
- Motion: `motion_fast`/`normal`/`slow` = 0.5/1/2 × `animation_duration()`.
- Elevation: `shadow_subtle()`/`shadow()`/`shadow_strong()` scale the shadow
  alpha by 0.5/1/1.5.

`Theme::overlay(alpha)` returns a translucent foreground tint for interaction
states: mixing it into a surface brightens dark palettes and darkens light ones,
so one formula serves both appearances.

`Theme::elevation_tint(elevation)` is the matching depth cue for surfaces:
`DarkTheme` returns a foreground overlay that grows with height (5% at 1 px
to 16% at 24 px), while `LightTheme` and the trait default stay transparent.
Composite it over a surface background with `tint_surface(background, tint)`;
`Card` and `Dialog` do this for their raised surfaces, so depth reads even
where a shadow falls on nothing.

### Focus indicators

The runtime paints one focus indicator above the whole tree for the focused
control, so custom widgets gain an accessible marker without painting it
themselves. `focus-style` chooses its shape:

- `ring` — the animated rounded outline just outside the control bounds
  (the default).
- `border` — a rounded accent border hugging the control bounds from the
  inside, following the node's corner radius: the focused-panel pattern for
  file trees and code views. Row widgets keep their own cursor tint below it.
- `bar` — an accent bar on the leading edge inside the bounds, the settings
  and service-list pattern.
- `underline` — an accent underline along the bottom edge, growing from the
  center.
- `none` — no runtime indicator, for widgets that paint their own focus state
  such as a tinted input border.

The indicator color is `focus-ring-color` (or the accent fallback), and its
fade-in follows `animation-duration` (or the focused node's `transition`) and
the theme's motion curve. The resolved choice cascades: a
`UiRuntime::set_focus_style` override wins over the node's `focus-style`
declaration, which wins over the widget's own opinion
(`Widget::focus_style`), which wins over the theme default
(`Theme::focus_style`, fed by `:root { focus-style: ...; }`). Row-based widgets
(lists, tables, tree tables, code and log views) declare `border` so keyboard
focus stays visible even with no focused row; the focused row keeps its soft
tint plus leading accent bar beneath it. Text inputs declare `none` because
their border already tints toward the accent on focus.

```dss
:root { focus-style: bar; }          /* whole app prefers the leading bar */
button { focus-style: ring; }        /* buttons keep the outline */
code-view { focus-style: border; }   /* focused panel hugs an accent border */
virtual-table { focus-style: none; } /* rows paint their own cursor */
```

Unknown properties, undefined custom properties, and unsupported syntax produce
`DssError`; Drawen never silently drops a style declaration. Selectors must be a
valid sequence of compounds and combinators: `*button` is rejected rather than
silently treated as `button`, while `*.primary` remains valid, and a trailing
combinator such as `box >` is an error.

## Out of scope

The parser has no sibling combinators, percentage lengths, media queries,
keyframes, animations, or full browser-CSS compatibility. Inheritance covers
`color`, `font-family`, `font-size`, `font-weight`, `font-style`, and
`accent-color`; surface properties, `transition`, `elevation`, and `opacity`
do not inherit. Drawen keeps this deliberately small typed
subset rather than emulating a browser engine: every declaration is validated
and converted into typed values before a widget sees it.
