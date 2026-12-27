# Fonts

Drawen models fonts the way Qt does: application code describes a **font
request**, and a `FontDatabase` resolves that request to concrete **font faces**
at shaping time. Measurement and painting always use the same resolved face, so
layout and rendering cannot disagree about which font was selected.

The implementation lives in [`drawen-render`](../crates/drawen-render/src/font.rs);
the environment-level defaults live in
[`drawen-ui`](../crates/drawen-ui/src/environment.rs).

## Requests and faces

A [`Font`](../crates/drawen-render/src/font.rs) is a request, analogous to
`QFont`:

| Component | Type | Meaning |
| --- | --- | --- |
| Families | `Vec<FontFamily>` | Preferred families, highest priority first. |
| Size | `FontSize` | `Pixels` or `Points` (resolved with a logical DPI). |
| Weight | `FontWeight` | CSS-compatible 1–1000; common values are constants. |
| Style | `FontStyle` | `Normal`, `Italic`, or `Oblique`. |

```rust
use drawen::{Font, FontFamily, FontSize, FontStyle, FontWeight};

let font = Font::new()
    .with_families([
        FontFamily::new("Inter"),
        FontFamily::new("Noto Sans"),
        FontFamily::new("sans-serif"),
    ])
    .with_size(FontSize::points(12.0))
    .with_weight(FontWeight::SEMI_BOLD)
    .with_style(FontStyle::Normal);
```

A request never guarantees that a family exists. It describes intent; the
database decides what is actually available.

A [`FontFace`](../crates/drawen-render/src/font.rs) is a concrete parsed font
resource with a `FontDescriptor` (family, weight, style). Faces expose:

- `family()`, `weight()`, `style()`, and `descriptor()`;
- `has_glyph(char)` for per-character coverage;
- `rasterize(glyph_id, size)` for an 8-bit coverage bitmap;
- `metrics(size)` for ascent, descent, leading, and line height;
- `cap_height(size)` for the OS/2 uppercase cap height (or `None` when the
  face carries no cap height).

## The font database

[`FontDatabase`](../crates/drawen-render/src/font.rs) owns registered faces and
performs Qt-style matching:

1. For each requested family, in order, choose the face in that family with the
   closest style and then the closest weight. Family matching is
   case-insensitive.
2. If no requested family matched, re-match the default face's family against
   the requested weight and style, falling back to the default face itself.
3. Append every other registered face as a per-character fallback, skipping
   duplicates of the same physical font file.

`resolve` therefore returns a non-empty ordered list whenever the database has
any face. Shaping selects a face per grapheme cluster: the first face that
contains a glyph for the cluster's first printable character wins, consecutive
clusters using the same face are merged into one run, and `?` is substituted
only when no face can render the cluster.

The first face added to a database becomes its default. Drawen ships the Ubuntu
family — Regular (the default), Medium, Bold, and Light — under the `"Ubuntu"`
family, so weight requests resolve to the closest bundled face instead of
silently shaping everything in one weight:

```rust
use drawen::{FontDatabase, FontWeight};

let database = FontDatabase::bundled();
let default = database.default_face().unwrap();
assert_eq!(default.family().as_str(), "Ubuntu");
assert_eq!(default.weight(), FontWeight::NORMAL);
```

Ubuntu has no semibold cut; `FontWeight::SEMI_BOLD` requests resolve to Medium
(500), the closest registered weight. `FontFace::ubuntu_regular()`,
`ubuntu_medium()`, `ubuntu_bold()`, and `ubuntu_light()` expose the individual
faces.

### Optional bundled font packs

In addition to the always-bundled Ubuntu family, `drawen-render` (and the
`drawen` facade) ship 58 additional static TrueType families (195 faces) under
`crates/drawen-render/assets/fonts/`, gated behind additive Cargo features so
lightweight headless builds pay no binary-size cost:

| Feature | Families | Highlights |
| --- | ---: | --- |
| `fonts-sans` | 20 | Inter, Roboto, Open Sans, Lato, Montserrat, Poppins, Fira Sans, IBM Plex Sans, Source Sans 3, Work Sans, Nunito, Raleway, Rubik, PT Sans, DM Sans, Manrope, Plus Jakarta Sans, Outfit, Liberation Sans, Noto Sans |
| `fonts-serif` | 13 | Merriweather, Playfair Display, Lora, PT Serif, Libre Baskerville, IBM Plex Serif, EB Garamond, Crimson Pro, Source Serif 4, Cormorant Garamond, Bitter, Liberation Serif, Noto Serif |
| `fonts-mono` | 11 | JetBrains Mono, Fira Code, Source Code Pro, IBM Plex Mono, Space Mono, Inconsolata, Roboto Mono, Ubuntu Mono, Cousine, Liberation Mono, Noto Sans Mono |
| `fonts-display` | 14 | Oswald, Bebas Neue, Space Grotesk, Barlow, Quicksand, Comfortaa, Josefin Sans, Anton, Abril Fatface, Caveat, Pacifico, Dancing Script, Syne, Archivo |
| `fonts-all` | 58 | Enables all four packs (59 families / 199 faces including Ubuntu) |

Every asset is stored as a static `.ttf` alongside its license text (SIL OFL
1.1 or Ubuntu Font Licence 1.0) and is parsed lazily on first access through a
`OnceLock`:

```rust
use drawen::{bundled_font_catalog, FontDatabase};

// Ubuntu Regular stays the default face; all enabled packs are registered.
let database = FontDatabase::with_all_bundled_fonts();
assert_eq!(database.families().len(), 59);

// Or load packs selectively:
let mut custom = FontDatabase::bundled();
custom.add_sans_fonts();
custom.add_mono_fonts();

// Inspect compiled-in faces and licenses:
for info in bundled_font_catalog() {
    println!("{} {:?} {:?} ({})", info.family, info.category, info.weight, info.license);
}
```

Register additional faces explicitly when their family, weight, or style should
differ from the name embedded in the file:

```rust
use drawen::{FontDatabase, FontDescriptor, FontFace, FontStyle, FontWeight};

let mut database = FontDatabase::bundled();
database.add_font(
    FontDescriptor::new("Inter", FontWeight::BOLD, FontStyle::Italic),
    std::fs::read("assets/Inter-BoldItalic.ttf")?,
)?;
```

`FontFace::from_bytes` infers the family from the font's full name and assumes
normal weight and style. Prefer `from_bytes_with_descriptor` (or
`FontDatabase::add_font`) whenever the file name or metadata does not describe
the face exactly.

## System fonts

`FontDatabase::load_system_fonts()` scans the platform's standard font
directories through `fontdb`; `discover_system_fonts()` adds those faces to an
existing database while preserving its default. Both register every face of a
font collection with its collection index, so `.ttc` families work with the
same shaping and rasterization path as single-face files. This is the portable
enumeration path: it does not depend on `winit`, and applications can still
prefer Drawen's deterministic bundled face with `set_default_face`.

```rust
use drawen::FontDatabase;

let database = FontDatabase::load_system_fonts();
assert!(!database.faces().is_empty());
```

### Lazy multilingual fallback

Loading every installed font is wasteful when most text uses one family.
`discover_system_fallbacks()` only flips a switch: even the scan of installed
faces is deferred until the first character no registered face covers. The
scan then records family, weight, style, and collection index without opening
any font file. When the shaper encounters an uncovered character, the database
ranks the installed candidates, probes their coverage on the borrowed file
data, and copies and parses a face only once it actually covers the character.

Candidates are ranked by script group first — Han, Japanese kana, Hangul,
Arabic, Hebrew, Indic scripts, Thai, emoji, or the generic Latin stack — and then
by style and weight distance. A Japanese character therefore reaches
`Microsoft YaHei`, `PingFang SC`, or `Noto Sans CJK` without parsing unrelated
Latin faces. The database caches at most 24 lazily parsed faces and one
coverage answer per character (per Han locale flavor for Han characters).
Registered faces and the default face are never changed.
`FontdueTextShaper::system_fallback_stats()` reports how many faces
were indexed, how many are loaded, and how many font bytes they retain, so the
fallback cost stays visible in diagnostics.

```rust
use drawen::render::{FontdueTextShaper, TextStyle};
use drawen::Color;

// The bundled Ubuntu family for Latin, Greek, and Cyrillic; system fonts for everything else.
let shaper = FontdueTextShaper::multilingual();
let layout = shaper.layout(
    "Ελληνικά · 日本語 · العربية · हिन्दी",
    &TextStyle::new(16.0, Color::BLACK),
    None,
);
```

`FontdueTextShaper::multilingual()` enables this fallback on top of the bundled
face. For a custom base font, enable it on the database before constructing the
shaper:

```rust
use drawen::{FontDatabase, FontdueTextShaper};

let mut database = FontDatabase::bundled();
database.discover_system_fallbacks();
let shaper = FontdueTextShaper::from_database(database);
```

`FontDatabase::fallback_face(character, weight, style)` exposes the same lazy
lookup directly, and `resolve_for_text(font, text)` returns the request's faces
plus fallback faces for the characters that actually occur in `text`. The
`fallback_face_with_locale` and `resolve_for_text_with_locale` variants accept a
locale hint that selects the Han flavor (see below).

An existing environment can opt in without rebuilding its shaper:

```rust
use drawen::{LightTheme, UiEnvironment};

let mut environment = UiEnvironment::new(LightTheme);
environment.use_system_fallback_fonts();
```

The default environment remains bundled-only so headless tests and snapshots do
not depend on which fonts happen to be installed.

### Locale-aware shaping

Han characters share one Unicode block across Chinese, Japanese, and Korean,
but the expected glyph shapes differ. The application locale picks the flavor:

```rust
use drawen::{LightTheme, UiEnvironment};

let mut environment = UiEnvironment::new(LightTheme);
environment.use_system_fallback_fonts();
environment.set_locale("ja-JP"); // Yu Gothic before Microsoft YaHei for Han
```

`UiEnvironment::set_locale` forwards the tag to the installed text shaper and
bumps the shaper generation, so widgets reshape text cached under the previous
locale; an equal write is silent. A replacement shaper inherits the current
locale. On `FontdueTextShaper` directly, `set_locale` / `with_locale` / `locale`
do the same: the tag becomes the HarfRust buffer language (locale-specific
OpenType substitution) and the Han fallback preference (`zh` Chinese, `ja`
Japanese, `ko` Korean; every other script ignores it). Setting a different tag
bumps the layout generation so stale geometry is never served; `None`, an empty
string, or `und` restores locale-free shaping. The locale is one string per
shaper — it adds no per-layout or per-glyph storage, and the layout cache key is
unchanged (the generation bump invalidates it instead). Custom shapers receive
the tag through `TextShaper::set_locale`, whose default implementation ignores
it.

## Shaping

`FontdueTextShaper` wraps a `FontDatabase` and a logical DPI. It resolves the
request in a `TextStyle`, shapes each bidirectional run with HarfRust, and
records one `GlyphRun` per consecutive sequence of glyphs that share a face and
size:

```rust
use drawen::render::{FontdueTextShaper, TextStyle};
use drawen::{Color, Font, FontSize, FontWeight};

let shaper = FontdueTextShaper::bundled();
let style = TextStyle::new_with_font(
    Font::new()
        .with_family("Ubuntu")
        .with_size(FontSize::pixels(18.0))
        .with_weight(FontWeight::NORMAL),
    Color::BLACK,
);
let layout = shaper.layout("Hello, Drawen", &style, None);

for run in layout.glyph_runs() {
    println!("{} {}px", run.font().family(), run.font_size());
}
```

`TextStyle::new(size, color)` remains the concise constructor for the default
face. `TextStyle::new_with_font` carries a complete request. The selected face
is available from `TextLayout::glyph_runs()`, so callers and tests can verify
exactly which font produced the output.

### Typography and the measurement contract

`TextStyle` carries typography alongside the font and color:

- `with_align(TextAlign::{Left, Center, Right, Justify})` — horizontal
  alignment inside the wrap width. Without a wrap width every alignment is a
  no-op.
- `with_line_height(px)` / `with_line_height_factor(f)` — an explicit line box
  replaces ascent + descent + leading and centers the baseline with
  half-leading (the CSS model). `LineHeight::Normal` keeps the font metrics.
- `with_letter_spacing(px)` — an extra gap after every grapheme cluster,
  included in measurement and wrapping. Negative values tighten; marks never
  split from their base.
- `with_tracking(Tracking::{Tight, Normal, Wide})` — size-relative letter
  spacing: −2%, 0%, or +5% of the shaped font size, added to any explicit
  `with_letter_spacing`. The token keeps its proportions at every size and DPI.
- `with_cap_height_centering(bool)` — raises the baseline by
  `(ascent − cap_height) / 2` so uppercase labels center on their ink instead
  of the font's accent space. The line box height is unchanged.
- `with_grid_snap(bool)` — rounds every positive line box to the nearest
  multiple of 4 logical pixels (the 4-point grid), for a uniform vertical
  rhythm. A zero height stays zero.
- `with_overflow(TextOverflow::{Wrap, Clip, Ellipsis})` — `Wrap` is the
  historical multi-line behavior; `Clip` and `Ellipsis` keep one line per
  paragraph and drop or ellipsize the tail at the wrap width. Clipping is
  glyph-granular.
- `with_max_lines(n)` — limits visual lines across all paragraphs. Combined
  with `Ellipsis` it produces the common "n lines and an ellipsis" label; zero
  clears the limit.

The measurement contract is explicit: the defaults (`Left`, `Normal`, zero
spacing and `Tracking::Normal`, no centering or snap, `Wrap`, no limit)
reproduce the historical geometry byte-for-byte —
`TextLayout::size()` is the ink width and the natural line height. With a wrap
width, non-`Left` alignment or non-`Wrap` overflow makes `size().width()` equal
the wrap width (the alignment or clip box); an explicit line height changes
`size().height()`. Typography is baked into glyph positions and line metrics
during shaping — it adds no per-glyph storage — and participates in the layout
cache key, so restyling never serves stale geometry.

Ellipsis layouts keep the full original text for copy and caret mapping; the
ellipsis cluster collapses onto the cut point, and clusters cover only the
visible prefix. Justify widens whitespace gaps in visual order and never
stretches a paragraph's last line or a truncated line.

#### Tracking, cap-height centering, and the 4-point grid

Three opt-in refinements tune how labels sit without touching the default
measurement:

- **Tracking** is the em-relative letter-spacing table. `Tracking::Tight`,
  `Normal`, and `Wide` resolve to −2%, 0%, and +5% of the *shaped* font size
  (after DPI and point conversion), mirroring the theme's
  `letter_spacing_tight/normal/wide` tokens but scaling with the label's own
  size rather than the theme's base size. The resolved gap adds to any explicit
  `with_letter_spacing`, participates in wrapping and measurement, and joins
  the layout cache key.
- **Cap-height centering** raises the baseline by `(ascent − cap_height) / 2`.
  The cap height is the OS/2 `sCapHeight` of the primary face, read through
  `FontFace::cap_height(size)`; it is the height of a flat uppercase letter,
  without the accent space the ascent reserves. Centering on it makes
  uppercase-only labels (buttons, chips, badges) sit optically centered in a
  fixed line box instead of leaving that accent space above the caps. The line
  box height is unchanged — only the baseline moves — and both natural and
  explicit line heights are centered. A face without an OS/2 cap height
  (before version 2) keeps the historical baseline, so the option degrades
  gracefully.
- **The 4-point grid** rounds every resolved line box to the nearest multiple
  of 4 logical pixels, ties away from zero, never below 4 for a positive
  height; a zero height stays zero. It applies to natural and explicit line
  heights alike, keeping multi-line text on a uniform vertical rhythm. Pair it
  with cap-height centering for grid-aligned labels.

All three are disabled by default and are baked into glyph positions and line
metrics during shaping, so they add no per-glyph storage and never serve stale
geometry from the layout cache.

HarfRust performs complex OpenType shaping: kerning, ligatures, contextual
substitutions, mark positioning, and script-specific behavior. The shaper
splits paragraphs into bidirectional visual runs, shapes each run with the
appropriate direction, applies per-grapheme fallback across registered and
lazily discovered system faces, wraps at grapheme boundaries, and exposes caret,
hit-testing, line, and selection geometry through `TextLayout` (`caret_x`,
`caret_rect`, `byte_at_point`, `line_at`, `line_at_y`, `line_ranges`, and
`selection_rects`). Cloning a layout shares the shaped geometry behind `Arc`,
so cache hits and recoloring copy reference counts, not glyphs. The layout
cache is bounded by both 256 entries and a 4 MiB byte budget, whichever is
reached first; it reports hits, misses, evictions, and retained bytes through
`TextShaper::cache_stats()` for frame diagnostics. Each font face likewise
bounds its shared glyph raster cache to 2048 glyph-size-phase variants within
a 2 MiB coverage budget, observable through `FontFace::raster_cache_stats()`.

Text stays crisp at fractional scale factors through subpixel positioning:
shaping keeps true fractional bearings and exposes each glyph's pen position
(`PositionedGlyph::pen()`), the executors quantize the fractional physical pen
to a quarter pixel, and `FontFace::rasterize_cached_subpixel` bakes that phase
into the coverage (via `ab_glyph`, which positions outlines at subpixel
accuracy). The bitmap then composes 1:1 on the integer physical grid — no
snapping, no second antialiasing pass — so glyphs neither bounce nor blur on
HiDPI screens. The software executor samples the same placed bitmaps in
bitmap space, so untransformed text agrees with the GPU pixel-for-pixel.

Fallback selects a face for the whole grapheme cluster rather than for its first
character, so combining marks and emoji sequences are not split across fonts.
Format controls, variation selectors, and other default-ignorable characters do
not participate in coverage checks.

To install a custom database, build the shaper and give it to the environment:

```rust
use drawen::{FontdueTextShaper, FontDatabase, UiEnvironment};

let mut database = FontDatabase::bundled();
// register faces...
let shaper = FontdueTextShaper::from_database(database);

let mut environment = UiEnvironment::new(drawen::LightTheme);
environment.set_text_shaper(shaper);
```

The shaper and the environment should agree on DPI. `UiEnvironment` exposes
`logical_dpi()`/`set_logical_dpi()`, and `FontdueTextShaper` exposes
`dpi()`/`set_dpi()`. Point sizes are converted with `points * dpi / 72.0`;
pixel sizes are unaffected.

### Rich text spans

`TextSpan` is a byte range with an optional font and/or color override.
`FontdueTextShaper::layout_rich(text, style, width, &spans)` (and the
`TextShaper::layout_rich` trait method) shapes spanned text:

```rust
let red = Color::rgb(0.8, 0.1, 0.1);
let layout = shaper.layout_rich(
    "hello world",
    &TextStyle::new(16.0, Color::BLACK),
    None,
    &[TextSpan::colored(0..5, red)],
);
```

Spans are an opt-in overlay. With no spans the result is byte-for-byte the plain
layout and shares the bounded layout cache. A span font varies family, weight,
and style — the pixel size stays the style's size — and is resolved once per
distinct font, with coverage fallback still applying. Overlapping spans resolve
later-wins, and ranges clamp to whole UTF-8 characters. Typography, wrapping, and
measurement all consult the span fonts.

`TextLayout::run_colors()` returns per-run paint colors parallel to
`glyph_runs()`, or `None` for a plain single-color layout; runs split at color
boundaries as well as font boundaries. Both executors honor per-run color, so
spanned text paints identically on CPU and GPU. Rich layouts are shaped fresh and
not retained in the shared cache (span fonts may be system fallbacks and would
bloat the key); a content-hash identity keeps renderer bitmap caches stable across
repaints. `with_color` on a rich layout recolors only the base; re-shape through
`layout_rich` to change the unspanned text's color.

On the widget, `Text::styled`/`Text::wrapping` accept spans via
`with_spans`/`set_spans` and links via `with_link`/`with_links`/`set_links`; see
the AI guide's rich-text recipe.

### Inline icons

`TextIcon` fills a U+FFFC object-replacement placeholder with an image. Insert
`\u{FFFC}` into the text where the icon belongs and register it:

```rust
let icon = TextIcon::new(byte, image, Size::new(16.0, 16.0)?);
let layout = shaper.layout_rich_with_icons(text, &style, width, &spans, &[icon]);
```

`FontdueTextShaper::layout_rich_with_icons` (and the `TextShaper` trait method)
reserves the icon's width of advance for the placeholder and paints no glyph
there; the label blits the `Arc`-shared `RasterImage` into the reserved slot with
`draw_image`, vertically centered on the line. Both executors already blit
`DrawImage`, so icons need no executor changes. The placeholder keeps a cluster
carrying the slot geometry, and the reserved advance participates in wrapping and
measurement. With no spans and no icons the result is byte-for-byte the plain
cached layout; an unregistered U+FFFC still shapes an ordinary glyph. The image is
shared behind an `Arc`, so registering it never copies pixels, and the content-hash
identity hashes only the icon byte and size (not pixels) to keep renderer bitmap
caches stable. On the widget, attach icons with `with_icons`/`set_icons`.

## Application and per-node defaults

`UiEnvironment` mirrors `QApplication::font()` and the widget-level font
override:

- `default_font()` returns the application font when set, otherwise the
  theme-derived font.
- `set_default_font(font)` installs an application-wide default.
- `clear_default_font()` restores the theme-derived default.
- `font_for(style)` applies a node's DSS font values on top of the default.
- `font_from(base, style)` applies them on top of an arbitrary base request.
- `font_size_for(style)` resolves just the pixel size, including points and DPI.

The `Theme` trait supplies `font_size()`, `font_family()`, `font_weight()`, and
`font_style()`; its `font()` method combines them into a request. A custom theme
can therefore change the default family, and DSS `:root` values override the
theme through `DssTheme`.

Standard widgets shape through the environment instead of hardcoding a face.
`Text::styled(text, style)` defers shaping until layout, so per-node DSS and the
application default font both apply. `Text::wrapping` remains available when a
widget must use an explicit shaper.

## DSS font properties

DSS supports `font-family`, `font-size`, `font-weight`, and `font-style`. All
four inherit from the parent node:

```dss
:root {
    font-family: "Inter", "Noto Sans", sans-serif;
    font-size: 14px;
    font-weight: normal;
}

hint, .caption {
    font-size: 12px;
    font-style: italic;
}

strong {
    font-weight: 700;
}
```

See [`DSS.md`](DSS.md#supported-properties) for the accepted value grammar.

## Current limits

The shaper performs complex OpenType shaping, bidirectional reordering,
grapheme-aware fallback, newlines, width wrapping, eager system font
enumeration, and lazy system fallback ranked by script. It does not implement
vertical writing modes, synthetic bold or oblique, or color font layers; color
emoji are drawn from their monochrome outline when the face provides one.
Fallback is coverage-driven per grapheme and does not consult OpenType script
metadata. Paragraph and line breaking use a grapheme/whitespace heuristic rather
than the full Unicode line-breaking algorithm. These are deliberate boundaries
of the current text contract.
