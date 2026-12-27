use std::{
    collections::{HashMap, VecDeque},
    hash::{DefaultHasher, Hash, Hasher},
    num::NonZeroUsize,
    ops::Range,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

use drawen_core::{Color, Point, Rect, Size};
use harfrust::{
    BufferClusterLevel, Direction, FontRef, GlyphBuffer, Language, ShapeOptions, UnicodeBuffer,
};
use unicode_bidi::{Level, ParagraphBidiInfo};
use unicode_segmentation::UnicodeSegmentation;

use crate::font::{
    DEFAULT_DPI, Font, FontDatabase, FontDescriptor, FontError, FontFace, FontSize, FontStyle,
    FontWeight, SystemFallbackStats, is_ignorable_for_coverage,
};
use crate::image::RasterImage;

/// Entry cap for the layout cache. The byte budget below is the real memory
/// bound; this cap only stops a flood of tiny labels from growing the index
/// without limit. It is sized for a full screen of an editor or messenger, and
/// the LRU policy keeps the visible working set resident instead of thrashing.
const TEXT_LAYOUT_CACHE_CAPACITY: usize = 1024;
const TEXT_LAYOUT_CACHE_BYTE_BUDGET: usize = 4 * 1024 * 1024;
const SHAPING_FRACTION_BITS: f32 = 64.0;

/// Assigns each shaped layout a process-unique identity that survives cloning
/// and recoloring, so renderers can cache derived bitmaps by identity.
static NEXT_LAYOUT_IDENTITY: AtomicU64 = AtomicU64::new(1);

fn next_layout_identity() -> u64 {
    NEXT_LAYOUT_IDENTITY.fetch_add(1, Ordering::Relaxed)
}

/// Horizontal alignment of text lines inside the wrap width.
///
/// Alignment applies only when a wrap width is supplied to the shaper; an
/// unconstrained layout has no box to align inside and every variant behaves
/// like [`Self::Left`]. With a wrap width, [`Self::Left`] keeps the historical
/// measurement contract (the layout's width is the widest line's ink), while
/// the other variants make the layout occupy the full wrap width.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum TextAlign {
    /// Lines start at the left edge; the layout measures its ink width.
    #[default]
    Left,
    /// Lines are centered inside the wrap width.
    Center,
    /// Lines end at the right edge of the wrap width.
    Right,
    /// Full lines stretch to the wrap width by widening whitespace gaps.
    ///
    /// The last line of each paragraph keeps its natural width, and lines
    /// truncated by ellipsis or clipping are never stretched.
    Justify,
}

/// The height of one line box.
///
/// [`Self::Normal`] keeps the font-recommended metrics exactly. An explicit
/// height replaces ascent + descent + leading, and the baseline is centered
/// in the line box with half-leading, matching the CSS line-height model.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum LineHeight {
    /// Use the font's ascent + descent + leading.
    #[default]
    Normal,
    /// A fixed line box height in logical pixels.
    Pixels(f32),
    /// A multiple of the resolved font size.
    Factor(f32),
}

impl LineHeight {
    /// Resolves the line box height against the shaped font size.
    fn resolve(self, font_size: f32, natural: f32) -> f32 {
        match self {
            Self::Pixels(value) if value.is_finite() => value.max(0.0),
            Self::Factor(value) if value.is_finite() => (value * font_size).max(0.0),
            _ => natural,
        }
    }

    /// Returns whether this value overrides the font's natural line height.
    fn is_explicit(self) -> bool {
        match self {
            Self::Pixels(value) | Self::Factor(value) => value.is_finite(),
            Self::Normal => false,
        }
    }
}

impl Hash for LineHeight {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            Self::Normal => 0u8.hash(state),
            Self::Pixels(value) => {
                1u8.hash(state);
                hash_size_bits(*value, state);
            }
            Self::Factor(value) => {
                2u8.hash(state);
                hash_size_bits(*value, state);
            }
        }
    }
}

/// Size-relative letter spacing tokens.
///
/// Tracking is the em-relative counterpart of
/// [`TextStyle::with_letter_spacing`]: a token stores a fraction of the font
/// size, so the same style keeps its proportions at every size and DPI. The
/// three tokens mirror the theme's letter-spacing table — tight −2%, normal
/// 0%, wide +5% — and the resolved gap adds to any explicit letter spacing.
/// Like the rest of the typography, tracking is baked into glyph positions
/// during shaping and joins the layout cache key.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum Tracking {
    /// −2% of the font size, for dense labels.
    Tight,
    /// No extra gap between clusters.
    #[default]
    Normal,
    /// +5% of the font size, for caps and badges.
    Wide,
}

impl Tracking {
    /// Returns the fraction of the font size added after every grapheme
    /// cluster.
    #[must_use]
    pub const fn fraction(self) -> f32 {
        match self {
            Self::Tight => -0.02,
            Self::Normal => 0.0,
            Self::Wide => 0.05,
        }
    }

    /// Resolves the token against a shaped font size in logical pixels.
    #[must_use]
    pub fn offset(self, font_size: f32) -> f32 {
        self.fraction() * font_size
    }
}

/// How text behaves when it does not fit the wrap width.
///
/// [`Self::Wrap`] is the historical multi-line behavior. [`Self::Clip`] and
/// [`Self::Ellipsis`] stop wrapping: each paragraph stays one line, and the
/// overflowing tail is dropped or replaced with an ellipsis. Combined with
/// `TextStyle::with_max_lines`, wrapping stays on and only the final kept line
/// is truncated, which is the common "two lines and an ellipsis" label.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum TextOverflow {
    /// Wrap to as many lines as needed.
    #[default]
    Wrap,
    /// Keep one line per paragraph and drop glyphs beyond the wrap width.
    ///
    /// Clipping is glyph-granular: a glyph whose pen starts before the edge
    /// stays whole even when its ink crosses it.
    Clip,
    /// Keep one line per paragraph and end overflowing lines with `…`.
    ///
    /// The ellipsis is shaped in the same font and fits inside the wrap
    /// width; the layout keeps the full original text for copy and caret
    /// mapping, while clusters cover only the visible prefix.
    Ellipsis,
}

/// Styling information used by a text shaper.
///
/// A text style combines a [`Font`] request with a paint color and typography
/// (alignment, line height, letter spacing, tracking, optical centering,
/// overflow). The shaper resolves the font request through its
/// [`FontDatabase`], so family fallback, weight, and style selection are
/// identical during measurement and painting.
///
/// Typography defaults reproduce the historical measurement contract exactly:
/// left-aligned, font-natural line height, zero letter spacing and tracking,
/// no optical centering or grid snap, wrapping. Non-default values are baked
/// into glyph positions and line metrics during shaping — they add no
/// per-glyph storage — and participate in the layout cache key, so restyling
/// never serves a stale geometry.
#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    font: Font,
    color: Color,
    align: TextAlign,
    line_height: LineHeight,
    letter_spacing: f32,
    tracking: Tracking,
    cap_height_centering: bool,
    grid_snap: bool,
    overflow: TextOverflow,
    max_lines: Option<NonZeroUsize>,
}

impl TextStyle {
    /// Creates a text style with the supplied pixel size and color.
    ///
    /// The font request has no family preference, so the shaper's default face
    /// is used. This preserves the original Drawen API while the richer
    /// [`Self::new_with_font`] constructor is available for explicit fonts.
    #[must_use]
    pub fn new(font_size: f32, color: Color) -> Self {
        Self {
            font: Font::from_pixel_size(font_size),
            color,
            align: TextAlign::default(),
            line_height: LineHeight::default(),
            letter_spacing: 0.0,
            tracking: Tracking::default(),
            cap_height_centering: false,
            grid_snap: false,
            overflow: TextOverflow::default(),
            max_lines: None,
        }
    }

    /// Creates a text style from an explicit font request and color.
    #[must_use]
    pub fn new_with_font(font: Font, color: Color) -> Self {
        Self {
            font,
            color,
            align: TextAlign::default(),
            line_height: LineHeight::default(),
            letter_spacing: 0.0,
            tracking: Tracking::default(),
            cap_height_centering: false,
            grid_snap: false,
            overflow: TextOverflow::default(),
            max_lines: None,
        }
    }

    /// Returns the color used to paint the text.
    #[must_use]
    pub const fn color(&self) -> Color {
        self.color
    }

    /// Returns the font request.
    #[must_use]
    pub const fn font(&self) -> &Font {
        &self.font
    }

    /// Returns the requested size in logical pixels at [`DEFAULT_DPI`].
    #[must_use]
    pub fn font_size(&self) -> f32 {
        self.font.size().pixels_at(DEFAULT_DPI)
    }

    /// Returns the horizontal alignment inside the wrap width.
    #[must_use]
    pub const fn align(&self) -> TextAlign {
        self.align
    }

    /// Returns the line box height rule.
    #[must_use]
    pub const fn line_height(&self) -> LineHeight {
        self.line_height
    }

    /// Returns the extra gap inserted after every grapheme cluster.
    #[must_use]
    pub const fn letter_spacing(&self) -> f32 {
        self.letter_spacing
    }

    /// Returns the size-relative letter spacing token.
    #[must_use]
    pub const fn tracking(&self) -> Tracking {
        self.tracking
    }

    /// Returns whether the baseline is raised to center uppercase ink.
    #[must_use]
    pub const fn cap_height_centering(&self) -> bool {
        self.cap_height_centering
    }

    /// Returns whether line boxes snap to the 4-point grid.
    #[must_use]
    pub const fn grid_snap(&self) -> bool {
        self.grid_snap
    }

    /// Returns the overflow behavior at the wrap width.
    #[must_use]
    pub const fn overflow(&self) -> TextOverflow {
        self.overflow
    }

    /// Returns the line limit, or `None` when lines are unlimited.
    #[must_use]
    pub const fn max_lines(&self) -> Option<usize> {
        match self.max_lines {
            Some(value) => Some(value.get()),
            None => None,
        }
    }

    /// Returns this style with a different paint color.
    #[must_use]
    pub fn with_color(mut self, color: Color) -> Self {
        self.color = color;
        self
    }

    /// Returns this style with a different font request.
    #[must_use]
    pub fn with_font(mut self, font: Font) -> Self {
        self.font = font;
        self
    }

    /// Returns this style with a different font weight, keeping the rest of
    /// its font request (family, size, style) intact.
    #[must_use]
    pub fn with_weight(mut self, weight: FontWeight) -> Self {
        self.font = self.font.with_weight(weight);
        self
    }

    /// Returns this style with a different font style (normal, italic, oblique),
    /// keeping the rest of its font request intact.
    #[must_use]
    pub fn with_style(mut self, style: FontStyle) -> Self {
        self.font = self.font.with_style(style);
        self
    }

    /// Returns this style with a different horizontal alignment.
    #[must_use]
    pub const fn with_align(mut self, align: TextAlign) -> Self {
        self.align = align;
        self
    }

    /// Returns this style with a fixed line box height in logical pixels.
    #[must_use]
    pub const fn with_line_height(mut self, height: f32) -> Self {
        self.line_height = LineHeight::Pixels(height);
        self
    }

    /// Returns this style with a line height multiple of the font size.
    #[must_use]
    pub const fn with_line_height_factor(mut self, factor: f32) -> Self {
        self.line_height = LineHeight::Factor(factor);
        self
    }

    /// Returns this style with extra spacing after every grapheme cluster.
    ///
    /// The gap participates in wrapping and measurement. Negative values
    /// tighten the text; non-finite values are treated as zero.
    #[must_use]
    pub fn with_letter_spacing(mut self, spacing: f32) -> Self {
        self.letter_spacing = if spacing.is_finite() { spacing } else { 0.0 };
        self
    }

    /// Returns this style with a size-relative letter spacing token.
    ///
    /// The token resolves to a fraction of the shaped font size and adds to
    /// any explicit [`Self::with_letter_spacing`]. [`Tracking::Normal`] adds
    /// nothing, so the default measurement is unchanged.
    #[must_use]
    pub const fn with_tracking(mut self, tracking: Tracking) -> Self {
        self.tracking = tracking;
        self
    }

    /// Returns this style with optical cap-height centering enabled or not.
    ///
    /// When enabled, the baseline is raised by `(ascent − cap_height) / 2` so
    /// uppercase labels sit centered on their ink rather than leaving the
    /// font's full accent space above the caps. The cap height comes from the
    /// primary face's OS/2 table; a face without one keeps the historical
    /// baseline. The line box height is unchanged — only the baseline moves —
    /// and both natural and explicit line heights are centered. Disabled by
    /// default, so the historical baseline is byte-identical.
    #[must_use]
    pub const fn with_cap_height_centering(mut self, enabled: bool) -> Self {
        self.cap_height_centering = enabled;
        self
    }

    /// Returns this style with 4-point grid snapping enabled or not.
    ///
    /// When enabled, every resolved line box height rounds to the nearest
    /// multiple of 4 logical pixels (ties away from zero), never below 4 for a
    /// positive height; a zero height stays zero. This keeps multi-line text
    /// on a uniform vertical rhythm and pairs with cap-height centering for
    /// grid-aligned labels. Disabled by default, so line heights are
    /// byte-identical.
    #[must_use]
    pub const fn with_grid_snap(mut self, enabled: bool) -> Self {
        self.grid_snap = enabled;
        self
    }

    /// Returns this style with a different overflow behavior.
    #[must_use]
    pub const fn with_overflow(mut self, overflow: TextOverflow) -> Self {
        self.overflow = overflow;
        self
    }

    /// Returns this style limited to `lines` visual lines.
    ///
    /// With [`TextOverflow::Ellipsis`] the final kept line ends with `…`;
    /// with the other modes the remaining content is simply dropped. Zero
    /// clears the limit. The limit counts lines across all paragraphs.
    #[must_use]
    pub fn with_max_lines(mut self, lines: usize) -> Self {
        self.max_lines = NonZeroUsize::new(lines);
        self
    }
}

/// A styled range of source text for rich-text shaping.
///
/// A span overrides the font and/or paint color for the bytes in `range`.
/// Spans are an opt-in overlay: shaping with no spans reproduces the plain
/// layout byte-for-byte. Ranges are byte offsets into the source text and are
/// clamped to whole characters; when spans overlap, the later one in the slice
/// wins for the overlapping bytes. A span with neither a font nor a color is a
/// no-op.
#[derive(Clone, Debug, PartialEq)]
pub struct TextSpan {
    range: Range<usize>,
    font: Option<Font>,
    color: Option<Color>,
}

impl TextSpan {
    /// Creates a span covering `range` with no overrides yet.
    #[must_use]
    pub const fn new(range: Range<usize>) -> Self {
        Self {
            range,
            font: None,
            color: None,
        }
    }

    /// Creates a span that paints `range` in `color`.
    #[must_use]
    pub const fn colored(range: Range<usize>, color: Color) -> Self {
        Self {
            range,
            font: None,
            color: Some(color),
        }
    }

    /// Returns this span with a font override for its range.
    #[must_use]
    pub fn with_font(mut self, font: Font) -> Self {
        self.font = Some(font);
        self
    }

    /// Returns this span with a paint color override for its range.
    #[must_use]
    pub const fn with_color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    /// Returns the source bytes this span covers.
    #[must_use]
    pub fn range(&self) -> Range<usize> {
        self.range.clone()
    }

    /// Returns the font override, if any.
    #[must_use]
    pub const fn font(&self) -> Option<&Font> {
        self.font.as_ref()
    }

    /// Returns the paint color override, if any.
    #[must_use]
    pub const fn color(&self) -> Option<Color> {
        self.color
    }
}

/// An inline image placed at a U+FFFC object-replacement placeholder.
///
/// Insert `\u{FFFC}` into the text at `byte` and register the icon: shaping
/// reserves `size.width()` of advance for the placeholder and paints no glyph
/// there, and the label blits the image into the reserved slot. The image is
/// shared behind an `Arc`, so registering it never copies pixels.
#[derive(Clone, Debug)]
pub struct TextIcon {
    byte: usize,
    image: Arc<RasterImage>,
    size: Size,
}

impl TextIcon {
    /// Creates an icon for the U+FFFC placeholder at `byte`, rendered at `size`
    /// logical pixels.
    #[must_use]
    pub fn new(byte: usize, image: impl Into<Arc<RasterImage>>, size: Size) -> Self {
        Self {
            byte,
            image: image.into(),
            size,
        }
    }

    /// Returns the source byte of the placeholder this icon fills.
    #[must_use]
    pub const fn byte(&self) -> usize {
        self.byte
    }

    /// Returns the shared image.
    #[must_use]
    pub fn image(&self) -> Arc<RasterImage> {
        Arc::clone(&self.image)
    }

    /// Returns the logical size the icon occupies.
    #[must_use]
    pub const fn size(&self) -> Size {
        self.size
    }
}

/// A glyph positioned relative to the top-left layout origin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PositionedGlyph {
    glyph_id: u16,
    position: Point,
    pen: Point,
}

impl PositionedGlyph {
    /// Returns the font-local glyph identifier.
    #[must_use]
    pub const fn glyph_id(self) -> u16 {
        self.glyph_id
    }

    /// Returns the ideal fractional ink top-left relative to the layout
    /// origin, in logical pixels.
    #[must_use]
    pub const fn position(self) -> Point {
        self.position
    }

    /// Returns the pen position (horizontal pen start, vertical baseline)
    /// relative to the layout origin, in logical pixels.
    ///
    /// Executors scale the pen to physical pixels, quantize its fraction to a
    /// quarter-pixel phase, and rasterize the glyph with that phase baked in,
    /// so coverage composes 1:1 on the integer physical grid.
    #[must_use]
    pub const fn pen(self) -> Point {
        self.pen
    }
}

/// A contiguous sequence of glyphs sharing a font and font size.
#[derive(Clone, Debug, PartialEq)]
pub struct GlyphRun {
    font: FontFace,
    font_size: f32,
    glyphs: Vec<PositionedGlyph>,
}

impl GlyphRun {
    /// Returns the font selected for this run.
    #[must_use]
    pub fn font(&self) -> &FontFace {
        &self.font
    }

    /// Returns the requested font size in logical pixels.
    #[must_use]
    pub const fn font_size(&self) -> f32 {
        self.font_size
    }

    /// Returns glyphs in visual drawing order.
    #[must_use]
    pub fn glyphs(&self) -> &[PositionedGlyph] {
        &self.glyphs
    }
}

/// Metrics for one laid-out text line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineMetrics {
    baseline: f32,
    ascent: f32,
    descent: f32,
    leading: f32,
    height: f32,
}

impl LineMetrics {
    /// Returns the baseline position relative to the layout origin.
    #[must_use]
    pub const fn baseline(self) -> f32 {
        self.baseline
    }

    /// Returns the distance above the baseline reserved by the line.
    #[must_use]
    pub const fn ascent(self) -> f32 {
        self.ascent
    }

    /// Returns the distance below the baseline reserved by the line.
    #[must_use]
    pub const fn descent(self) -> f32 {
        self.descent
    }

    /// Returns the font-recommended gap before the next line.
    #[must_use]
    pub const fn leading(self) -> f32 {
        self.leading
    }

    /// Returns this line's total height.
    #[must_use]
    pub const fn height(self) -> f32 {
        self.height
    }

    /// Returns the top edge of the line relative to the layout origin.
    #[must_use]
    pub fn top(self) -> f32 {
        self.baseline - self.ascent
    }

    /// Returns the bottom edge of the line relative to the layout origin.
    #[must_use]
    pub fn bottom(self) -> f32 {
        self.baseline + self.descent
    }
}

/// A grapheme-sized unit of source text and its visual caret geometry.
///
/// Clusters are emitted in visual order within each line. `source` always uses
/// UTF-8 byte offsets into [`TextLayout::text`], so callers never have to
/// convert between character and byte indices.
#[derive(Clone, Debug, PartialEq)]
pub struct TextCluster {
    source: Range<usize>,
    bounds: Rect,
    line: usize,
    level: u8,
}

impl TextCluster {
    /// Returns the source bytes covered by this cluster.
    #[must_use]
    pub fn source(&self) -> Range<usize> {
        self.source.clone()
    }

    /// Returns the visual bounds of the cluster.
    #[must_use]
    pub const fn bounds(&self) -> Rect {
        self.bounds
    }

    /// Returns the visual line containing this cluster.
    #[must_use]
    pub const fn line(&self) -> usize {
        self.line
    }

    /// Returns the Unicode bidirectional embedding level.
    #[must_use]
    pub const fn level(&self) -> u8 {
        self.level
    }

    /// Returns whether the cluster belongs to a right-to-left run.
    #[must_use]
    pub const fn is_rtl(&self) -> bool {
        self.level % 2 == 1
    }
}

/// Precomputed text content, metrics, glyph placement, and caret geometry.
///
/// The heavy shaping results are shared behind `Arc`, so cloning a layout
/// (for example on a cache hit or to recolor it) copies only a handful of
/// reference counts instead of every glyph and cluster.
#[derive(Clone, Debug)]
pub struct TextLayout {
    identity: u64,
    text: Arc<str>,
    size: Size,
    color: Color,
    glyph_runs: Arc<Vec<GlyphRun>>,
    lines: Arc<Vec<LineMetrics>>,
    clusters: Arc<Vec<TextCluster>>,
    line_ranges: Arc<Vec<Range<usize>>>,
    /// Per-run paint colors for rich text, parallel to `glyph_runs`. `None`
    /// for plain text, where every run uses the single layout color.
    run_colors: Option<Arc<Vec<Color>>>,
}

impl PartialEq for TextLayout {
    fn eq(&self, other: &Self) -> bool {
        // Identity is a renderer cache hint, not content; two independently
        // shaped copies of the same text compare equal.
        self.text == other.text
            && self.size == other.size
            && self.color == other.color
            && self.glyph_runs == other.glyph_runs
            && self.lines == other.lines
            && self.clusters == other.clusters
            && self.line_ranges == other.line_ranges
            && self.run_colors == other.run_colors
    }
}

/// Empty shaping results shared by every deferred layout.
///
/// Widgets create empty layouts until they can query the font database, so
/// the four result arrays and the empty string live in one process-wide
/// allocation set instead of being re-allocated per layout.
struct EmptyShaping {
    text: Arc<str>,
    glyph_runs: Arc<Vec<GlyphRun>>,
    lines: Arc<Vec<LineMetrics>>,
    clusters: Arc<Vec<TextCluster>>,
    line_ranges: Arc<Vec<Range<usize>>>,
}

static EMPTY_SHAPING: OnceLock<EmptyShaping> = OnceLock::new();

fn empty_shaping() -> &'static EmptyShaping {
    EMPTY_SHAPING.get_or_init(|| EmptyShaping {
        text: Arc::from(""),
        glyph_runs: Arc::new(Vec::new()),
        lines: Arc::new(Vec::new()),
        clusters: Arc::new(Vec::new()),
        line_ranges: Arc::new(Vec::new()),
    })
}

impl TextLayout {
    /// Returns a process-unique identity stable across clones and recoloring.
    ///
    /// Renderers use this to cache derived resources (such as composed glyph
    /// bitmaps) without re-deriving them for unchanged text.
    #[must_use]
    pub const fn identity(&self) -> u64 {
        self.identity
    }

    /// Creates an empty layout that remembers `text` and `color`.
    ///
    /// This is useful for widgets that defer shaping until they can query the
    /// runtime environment's font database.
    #[must_use]
    pub fn empty(text: &str, color: Color) -> Self {
        let empty = empty_shaping();
        Self {
            identity: next_layout_identity(),
            text: if text.is_empty() {
                Arc::clone(&empty.text)
            } else {
                Arc::from(text)
            },
            size: Size::ZERO,
            color,
            glyph_runs: Arc::clone(&empty.glyph_runs),
            lines: Arc::clone(&empty.lines),
            clusters: Arc::clone(&empty.clusters),
            line_ranges: Arc::clone(&empty.line_ranges),
            run_colors: None,
        }
    }

    /// Returns the original UTF-8 text that was laid out.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Returns the measured bounds of the layout.
    #[must_use]
    pub const fn size(&self) -> Size {
        self.size
    }

    /// Returns the color selected during shaping.
    #[must_use]
    pub const fn color(&self) -> Color {
        self.color
    }

    /// Returns the same layout painted with `color`.
    ///
    /// Glyph positions and metrics are unchanged, so this is cheap compared to
    /// shaping the text again. Rich-text per-run colors ([`Self::run_colors`])
    /// are explicit content and survive recoloring; only the base layout color
    /// changes. Re-shape through `layout_rich` to change the base color of a
    /// rich layout's unspanned text.
    #[must_use]
    pub fn with_color(mut self, color: Color) -> Self {
        self.color = color;
        self
    }

    /// Returns the per-run paint colors for rich text, parallel to
    /// [`Self::glyph_runs`], or `None` for a plain single-color layout.
    #[must_use]
    pub fn run_colors(&self) -> Option<&[Color]> {
        self.run_colors.as_deref().map(Vec::as_slice)
    }

    /// Estimates the heap bytes this layout retains for cache budgeting.
    ///
    /// Font files referenced by glyph runs are shared with the font database
    /// and deliberately excluded: the layout does not own them.
    fn retained_bytes(&self) -> usize {
        let glyphs: usize = self
            .glyph_runs
            .iter()
            .map(|run| run.glyphs.capacity() * size_of::<PositionedGlyph>())
            .sum();
        self.text.len()
            + self.glyph_runs.capacity() * size_of::<GlyphRun>()
            + glyphs
            + self.lines.capacity() * size_of::<LineMetrics>()
            + self.clusters.capacity() * size_of::<TextCluster>()
            + self.line_ranges.capacity() * size_of::<Range<usize>>()
            + self
                .run_colors
                .as_ref()
                .map_or(0, |colors| colors.capacity() * size_of::<Color>())
    }

    /// Returns positioned glyph runs in drawing order.
    #[must_use]
    pub fn glyph_runs(&self) -> &[GlyphRun] {
        &self.glyph_runs
    }

    /// Returns metrics for every visual line in the layout.
    #[must_use]
    pub fn lines(&self) -> &[LineMetrics] {
        &self.lines
    }

    /// Returns visual clusters in line and visual order.
    #[must_use]
    pub fn clusters(&self) -> &[TextCluster] {
        &self.clusters
    }

    /// Returns the source byte range represented by each visual line.
    #[must_use]
    pub fn line_ranges(&self) -> &[Range<usize>] {
        &self.line_ranges
    }

    /// Returns the visual line containing `byte`.
    ///
    /// A caret at the end of a hard-broken line (the byte just before `\n` or
    /// `\r`) stays on that line; only a soft-wrap boundary advances to the next
    /// line. Hard breaks leave a gap in [`Self::line_ranges`] (the newline bytes
    /// belong to no line), while soft wraps keep adjacent ranges contiguous, so
    /// contiguity alone distinguishes the two. This is the single source of
    /// truth for the caret's line, shared with [`Self::caret_x`].
    #[must_use]
    pub fn line_at(&self, byte: usize) -> usize {
        let byte = byte.min(self.text.len());
        for (index, range) in self.line_ranges.iter().enumerate() {
            if byte < range.start {
                // `byte` sits in the gap before this line (a hard line break);
                // it belongs to the end of the previous line.
                return index.saturating_sub(1);
            }
            if byte < range.end {
                return index;
            }
            if byte == range.end {
                // A contiguous next range is a soft wrap: the caret continues
                // on the next line. A gap is a hard break: stay on this line.
                if self
                    .line_ranges
                    .get(index + 1)
                    .is_some_and(|next| next.start == byte)
                {
                    return index + 1;
                }
                return index;
            }
        }
        self.lines.len().saturating_sub(1)
    }

    /// Returns the visual line at layout-local `y`.
    #[must_use]
    pub fn line_at_y(&self, y: f32) -> usize {
        self.lines
            .iter()
            .position(|line| y < line.bottom())
            .unwrap_or_else(|| self.lines.len().saturating_sub(1))
    }

    /// Returns the caret x coordinate for a UTF-8 byte offset.
    ///
    /// The line is resolved by [`Self::line_at`] and only that line's clusters
    /// are consulted, so the x coordinate always belongs to the caret's line.
    #[must_use]
    pub fn caret_x(&self, byte: usize) -> f32 {
        self.caret_line_x(byte).1
    }

    /// Returns the caret rectangle for a UTF-8 byte offset using `width`.
    ///
    /// The line and x come from one resolution ([`Self::caret_line_x`]) so they
    /// can never disagree at a line boundary.
    #[must_use]
    pub fn caret_rect(&self, byte: usize, width: f32) -> Rect {
        let (line_index, x) = self.caret_line_x(byte);
        let Some(line) = self.lines.get(line_index) else {
            return Rect::new(Point::ZERO, Size::ZERO);
        };
        Rect::new(
            Point::new(x, line.top()),
            size(width.max(0.0), line.height()),
        )
    }

    /// Resolves the caret's visual line and x coordinate together.
    ///
    /// This is the single source of truth behind [`Self::caret_x`] and
    /// [`Self::caret_rect`]. The line comes from [`Self::line_at`]; the x is
    /// searched only among that line's clusters. A soft-wrap boundary lands on
    /// the next line's first cluster, a hard-break end stays on the current
    /// line's last cluster, and an empty line reports x = 0.
    fn caret_line_x(&self, byte: usize) -> (usize, f32) {
        let byte = byte.min(self.text.len());
        let line = self.line_at(byte);
        let clusters = self.line_clusters(line);
        let Some(first) = clusters.first() else {
            // An empty line has no clusters; the caret sits at its left edge.
            return (line, 0.0);
        };
        if byte <= first.source.start {
            return (line, caret_edge(first, true));
        }
        for (index, cluster) in clusters.iter().enumerate() {
            if byte < cluster.source.end {
                return (line, caret_edge(cluster, true));
            }
            if byte == cluster.source.end {
                if let Some(next) = clusters
                    .get(index + 1)
                    .filter(|next| next.source.start == byte)
                {
                    return (line, caret_edge(next, true));
                }
                return (line, caret_edge(cluster, false));
            }
        }
        (
            line,
            clusters
                .last()
                .map_or(0.0, |cluster| caret_edge(cluster, false)),
        )
    }

    /// Returns the contiguous run of clusters belonging to `line`.
    ///
    /// Clusters are emitted line by line, so a line's clusters form one
    /// contiguous slice; an empty line yields an empty slice.
    fn line_clusters(&self, line: usize) -> &[TextCluster] {
        let Some(start) = self
            .clusters
            .iter()
            .position(|cluster| cluster.line == line)
        else {
            return &[];
        };
        let len = self.clusters[start..]
            .iter()
            .take_while(|cluster| cluster.line == line)
            .count();
        &self.clusters[start..start + len]
    }

    /// Returns the closest source byte for a layout-local point.
    #[must_use]
    pub fn byte_at_point(&self, point: Point) -> usize {
        let line_index = self.line_at_y(point.y);
        let mut line_clusters = self
            .clusters
            .iter()
            .filter(|cluster| cluster.line == line_index)
            .peekable();
        let Some(first) = line_clusters.peek() else {
            return self
                .line_ranges
                .get(line_index)
                .map_or(0, |range| range.start);
        };
        let mut best = first.source.start;
        for cluster in line_clusters {
            let center = cluster.bounds.origin.x + cluster.bounds.size.width() / 2.0;
            if point.x < center {
                best = if cluster.is_rtl() {
                    cluster.source.end
                } else {
                    cluster.source.start
                };
                break;
            }
            best = if cluster.is_rtl() {
                cluster.source.start
            } else {
                cluster.source.end
            };
        }
        best
    }

    /// Returns one rectangle per visual line covering `selection`.
    ///
    /// Partial graphemes are intentionally expanded to whole grapheme bounds;
    /// this keeps carets and highlights aligned with user-perceived characters.
    #[must_use]
    pub fn selection_rects(&self, selection: Range<usize>) -> Vec<Rect> {
        if selection.start >= selection.end {
            return Vec::new();
        }
        let mut rects: Vec<Rect> = Vec::new();
        for cluster in self.clusters.iter() {
            if cluster.source.end <= selection.start || cluster.source.start >= selection.end {
                continue;
            }
            let Some(line) = self.lines.get(cluster.line) else {
                continue;
            };
            let rect = Rect::new(
                Point::new(cluster.bounds.origin.x, line.top()),
                size(cluster.bounds.size.width().max(1.0), line.height()),
            );
            if let Some(previous) = rects.last_mut()
                && (previous.right() - rect.origin.x).abs() <= f32::EPSILON
                && (previous.origin.y - rect.origin.y).abs() <= f32::EPSILON
            {
                previous.size = size(
                    previous.size.width() + rect.size.width(),
                    previous.size.height(),
                );
                continue;
            }
            rects.push(rect);
        }
        rects
    }
}

fn caret_edge(cluster: &TextCluster, start: bool) -> f32 {
    let at_start = start != cluster.is_rtl();
    if at_start {
        cluster.bounds.origin.x
    } else {
        cluster.bounds.right()
    }
}

/// Shapes and measures text independently from painting.
pub trait TextShaper {
    /// Shapes `text` using `style`, optionally wrapping it to `width` logical pixels.
    fn layout(&self, text: &str, style: &TextStyle, width: Option<f32>) -> TextLayout;

    /// Shapes `text` with rich-text span overrides for font and color.
    ///
    /// The default implementation ignores spans and shapes plain text, so
    /// shapers without rich-text support keep working. Implementations that
    /// honor spans must reproduce the plain layout byte-for-byte when `spans`
    /// is empty.
    fn layout_rich(
        &self,
        text: &str,
        style: &TextStyle,
        width: Option<f32>,
        _spans: &[TextSpan],
    ) -> TextLayout {
        self.layout(text, style, width)
    }

    /// Shapes `text` with span overrides and inline icons.
    ///
    /// The default implementation ignores icons and shapes with spans only, so
    /// shapers without inline-icon support keep working. Implementations that
    /// honor icons must reserve each icon's advance for its U+FFFC placeholder.
    fn layout_rich_with_icons(
        &self,
        text: &str,
        style: &TextStyle,
        width: Option<f32>,
        spans: &[TextSpan],
        _icons: &[TextIcon],
    ) -> TextLayout {
        self.layout_rich(text, style, width, spans)
    }

    /// Returns cumulative text-layout cache counters for profiling.
    ///
    /// Shapers without an internal cache return zeroed counters.
    fn cache_stats(&self) -> TextLayoutCacheStats {
        TextLayoutCacheStats::default()
    }

    /// Returns a snapshot of the shaper's lazy system font fallback caches.
    ///
    /// Shapers without system fallback return zeroed counters.
    fn system_fallback_stats(&self) -> SystemFallbackStats {
        SystemFallbackStats::default()
    }

    /// Sets the application locale tag used for locale-aware shaping.
    ///
    /// The default implementation ignores the tag: shapers without
    /// locale-sensitive behavior stay locale-free. Implementations that honor
    /// the tag must invalidate layouts shaped under a previous locale.
    fn set_locale(&mut self, _locale: Option<&str>) {}
}

/// A deterministic shaper backed by `HarfRust` and a [`FontDatabase`].
///
/// The shaper performs complex OpenType shaping, kerning, ligatures, mark
/// positioning, bidirectional reordering, per-grapheme fallback, line breaking,
/// and caret-cluster generation. The historical `Fontdue` name is retained for
/// API compatibility; `fontdue` remains the rasterizer used by renderers.
#[derive(Clone, Debug)]
pub struct FontdueTextShaper {
    database: FontDatabase,
    dpi: f32,
    layout_generation: u64,
    layouts: Arc<Mutex<TextLayoutCache>>,
    /// The application locale tag, when set; drives the `HarfRust` language and
    /// the Han fallback flavor. One string per shaper, never per layout.
    locale: Option<Box<str>>,
    language: Option<Language>,
}

#[derive(Debug)]
struct TextLayoutKey {
    text: String,
    font: Font,
    width: Option<u32>,
    dpi: u32,
    generation: u64,
    align: TextAlign,
    line_height: LineHeight,
    letter_spacing: u32,
    tracking: Tracking,
    cap_height_centering: bool,
    grid_snap: bool,
    overflow: TextOverflow,
    max_lines: Option<NonZeroUsize>,
}

impl TextLayoutKey {
    fn matches(&self, query: &TextLayoutQuery<'_>) -> bool {
        self.text == query.text
            && self.font == *query.style.font()
            && self.width == query.width
            && self.dpi == query.dpi
            && self.generation == query.generation
            && self.align == query.style.align()
            && self.line_height == query.style.line_height()
            && self.letter_spacing == query.letter_spacing
            && self.tracking == query.style.tracking()
            && self.cap_height_centering == query.style.cap_height_centering()
            && self.grid_snap == query.style.grid_snap()
            && self.overflow == query.style.overflow()
            && self.max_lines == query.style.max_lines
    }
}

/// A borrowed layout request. Hashing and comparison never copy the text, so
/// cache hits on large documents stay allocation-free.
struct TextLayoutQuery<'a> {
    text: &'a str,
    style: &'a TextStyle,
    width: Option<u32>,
    dpi: u32,
    generation: u64,
    letter_spacing: u32,
}

fn hash_layout_request<H: Hasher>(query: &TextLayoutQuery<'_>, state: &mut H) {
    query.text.hash(state);
    let font = query.style.font();
    font.families().hash(state);
    match font.size() {
        FontSize::Pixels(value) => {
            0u8.hash(state);
            hash_size_bits(value, state);
        }
        FontSize::Points(value) => {
            1u8.hash(state);
            hash_size_bits(value, state);
        }
    }
    font.weight().hash(state);
    font.style().hash(state);
    query.width.hash(state);
    query.dpi.hash(state);
    query.generation.hash(state);
    query.style.align().hash(state);
    query.style.line_height().hash(state);
    query.letter_spacing.hash(state);
    query.style.tracking().hash(state);
    query.style.cap_height_centering().hash(state);
    query.style.grid_snap().hash(state);
    query.style.overflow().hash(state);
    query.style.max_lines().hash(state);
}

/// Hashes a size consistently with `f32` equality, which treats `-0.0 == 0.0`.
fn hash_size_bits<H: Hasher>(value: f32, state: &mut H) {
    let bits = if value == 0.0 {
        0.0f32.to_bits()
    } else {
        value.to_bits()
    };
    bits.hash(state);
}

/// Normalizes letter spacing to bits consistent with `f32` equality.
fn normalized_spacing_bits(value: f32) -> u32 {
    if value == 0.0 {
        0.0f32.to_bits()
    } else {
        value.to_bits()
    }
}

fn layout_request_hash(query: &TextLayoutQuery<'_>) -> u64 {
    let mut hasher = DefaultHasher::new();
    hash_layout_request(query, &mut hasher);
    hasher.finish()
}

/// Hashes a font's shaping-relevant descriptors consistently with equality.
fn hash_font<H: Hasher>(font: &Font, state: &mut H) {
    font.families().hash(state);
    match font.size() {
        FontSize::Pixels(value) => {
            0u8.hash(state);
            hash_size_bits(value, state);
        }
        FontSize::Points(value) => {
            1u8.hash(state);
            hash_size_bits(value, state);
        }
    }
    font.weight().hash(state);
    font.style().hash(state);
}

/// Hashes a color's components consistently with `f32` equality.
fn hash_color<H: Hasher>(color: Color, state: &mut H) {
    hash_size_bits(color.red, state);
    hash_size_bits(color.green, state);
    hash_size_bits(color.blue, state);
    hash_size_bits(color.alpha, state);
}

/// Content-hash identity for an uncached rich layout, so renderer bitmap caches
/// stay stable across repaints of the same spanned text. Icon images are not
/// hashed: they paint as separate images, and only their reserved advance affects
/// the text bitmap.
fn rich_layout_hash(query: &TextLayoutQuery<'_>, spans: &[TextSpan], icons: &[TextIcon]) -> u64 {
    let mut hasher = DefaultHasher::new();
    hash_layout_request(query, &mut hasher);
    spans.len().hash(&mut hasher);
    for span in spans {
        span.range.start.hash(&mut hasher);
        span.range.end.hash(&mut hasher);
        if let Some(font) = &span.font {
            1u8.hash(&mut hasher);
            hash_font(font, &mut hasher);
        } else {
            0u8.hash(&mut hasher);
        }
        if let Some(color) = span.color {
            1u8.hash(&mut hasher);
            hash_color(color, &mut hasher);
        } else {
            0u8.hash(&mut hasher);
        }
    }
    icons.len().hash(&mut hasher);
    for icon in icons {
        icon.byte.hash(&mut hasher);
        hash_size_bits(icon.size.width(), &mut hasher);
        hash_size_bits(icon.size.height(), &mut hasher);
    }
    hasher.finish()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CacheKind {
    Plain,
    Rich,
}

#[derive(Debug)]
struct RichLayoutKey {
    base: TextLayoutKey,
    spans: Vec<TextSpan>,
    icons: Vec<(usize, u32, u32)>,
}

impl RichLayoutKey {
    fn from_query(query: &TextLayoutQuery<'_>, spans: &[TextSpan], icons: &[TextIcon]) -> Self {
        Self {
            base: TextLayoutKey {
                text: query.text.to_owned(),
                font: query.style.font().clone(),
                width: query.width,
                dpi: query.dpi,
                generation: query.generation,
                align: query.style.align(),
                line_height: query.style.line_height(),
                letter_spacing: query.letter_spacing,
                tracking: query.style.tracking(),
                cap_height_centering: query.style.cap_height_centering(),
                grid_snap: query.style.grid_snap(),
                overflow: query.style.overflow(),
                max_lines: query.style.max_lines().and_then(NonZeroUsize::new),
            },
            spans: spans.to_vec(),
            icons: icons
                .iter()
                .map(|icon| {
                    (
                        icon.byte,
                        icon.size.width().to_bits(),
                        icon.size.height().to_bits(),
                    )
                })
                .collect(),
        }
    }

    fn matches(&self, query: &TextLayoutQuery<'_>, spans: &[TextSpan], icons: &[TextIcon]) -> bool {
        self.base.matches(query)
            && self.spans == spans
            && self.icons.len() == icons.len()
            && self.icons.iter().zip(icons).all(|(&(b, w, h), icon)| {
                b == icon.byte
                    && w == icon.size.width().to_bits()
                    && h == icon.size.height().to_bits()
            })
    }

    fn retained_bytes(&self) -> usize {
        self.base.text.capacity()
            + self.spans.capacity() * std::mem::size_of::<TextSpan>()
            + self.icons.capacity() * std::mem::size_of::<(usize, u32, u32)>()
    }
}

/// Bounded layout cache: hash buckets resolve borrowed queries in O(1), and an
/// append-only recency queue drives O(1) amortized LRU eviction under the entry
/// cap and byte budget.
#[derive(Debug, Default)]
struct TextLayoutCache {
    buckets: HashMap<u64, Vec<(TextLayoutKey, Arc<TextLayout>, u64)>>,
    rich_buckets: HashMap<u64, Vec<(RichLayoutKey, Arc<TextLayout>, u64)>>,
    /// `(kind, hash, stamp)` pushed on every insert and hit; stale stamps are
    /// skipped lazily during eviction so eviction stays amortized O(1).
    lru: VecDeque<(CacheKind, u64, u64)>,
    clock: u64,
    entries: usize,
    bytes: usize,
    hits: u64,
    misses: u64,
    evictions: u64,
}

impl TextLayoutCache {
    /// Resolves a plain query and marks the matching entry most recently used.
    fn get(&mut self, hash: u64, query: &TextLayoutQuery<'_>) -> Option<&Arc<TextLayout>> {
        let bucket = self.buckets.get_mut(&hash)?;
        let idx = bucket.iter().position(|(key, _, _)| key.matches(query))?;
        self.clock = self.clock.saturating_add(1);
        let stamp = self.clock;
        bucket[idx].2 = stamp;
        self.lru.push_back((CacheKind::Plain, hash, stamp));
        self.maybe_compact_lru();
        Some(&self.buckets.get(&hash)?[idx].1)
    }

    /// Resolves a rich-text query and marks the matching entry most recently used.
    fn get_rich(
        &mut self,
        hash: u64,
        query: &TextLayoutQuery<'_>,
        spans: &[TextSpan],
        icons: &[TextIcon],
    ) -> Option<&Arc<TextLayout>> {
        let bucket = self.rich_buckets.get_mut(&hash)?;
        let idx = bucket
            .iter()
            .position(|(key, _, _)| key.matches(query, spans, icons))?;
        self.clock = self.clock.saturating_add(1);
        let stamp = self.clock;
        bucket[idx].2 = stamp;
        self.lru.push_back((CacheKind::Rich, hash, stamp));
        self.maybe_compact_lru();
        Some(&self.rich_buckets.get(&hash)?[idx].1)
    }

    fn maybe_compact_lru(&mut self) {
        let limit = self.entries.saturating_mul(4).max(64);
        if self.lru.len() <= limit {
            return;
        }
        let buckets = &self.buckets;
        let rich_buckets = &self.rich_buckets;
        self.lru.retain(|&(kind, hash, stamp)| match kind {
            CacheKind::Plain => buckets
                .get(&hash)
                .is_some_and(|b| b.iter().any(|(_, _, s)| *s == stamp)),
            CacheKind::Rich => rich_buckets
                .get(&hash)
                .is_some_and(|b| b.iter().any(|(_, _, s)| *s == stamp)),
        });
    }

    /// Evicts least-recently-used entries in amortized O(1) per eviction until
    /// both the entry count and the retained byte budget accept `incoming_bytes`.
    fn make_room(&mut self, incoming_bytes: usize) {
        while self.entries > 0
            && (self.entries >= TEXT_LAYOUT_CACHE_CAPACITY
                || self.bytes.saturating_add(incoming_bytes) > TEXT_LAYOUT_CACHE_BYTE_BUDGET)
        {
            let Some((kind, hash, stamp)) = self.lru.pop_front() else {
                break;
            };
            match kind {
                CacheKind::Plain => {
                    let Some(bucket) = self.buckets.get_mut(&hash) else {
                        continue;
                    };
                    let Some(index) = bucket.iter().position(|(_, _, s)| *s == stamp) else {
                        continue;
                    };
                    let (key, layout, _) = bucket.remove(index);
                    self.bytes = self
                        .bytes
                        .saturating_sub(key.text.capacity() + layout.retained_bytes());
                    self.entries -= 1;
                    self.evictions = self.evictions.saturating_add(1);
                    if bucket.is_empty() {
                        self.buckets.remove(&hash);
                    }
                }
                CacheKind::Rich => {
                    let Some(bucket) = self.rich_buckets.get_mut(&hash) else {
                        continue;
                    };
                    let Some(index) = bucket.iter().position(|(_, _, s)| *s == stamp) else {
                        continue;
                    };
                    let (key, layout, _) = bucket.remove(index);
                    self.bytes = self
                        .bytes
                        .saturating_sub(key.retained_bytes() + layout.retained_bytes());
                    self.entries -= 1;
                    self.evictions = self.evictions.saturating_add(1);
                    if bucket.is_empty() {
                        self.rich_buckets.remove(&hash);
                    }
                }
            }
        }
    }

    fn insert(&mut self, hash: u64, key: TextLayoutKey, layout: Arc<TextLayout>) {
        let bytes = key.text.capacity() + layout.retained_bytes();
        self.make_room(bytes);
        self.bytes = self.bytes.saturating_add(bytes);
        self.entries += 1;
        self.clock = self.clock.saturating_add(1);
        let stamp = self.clock;
        self.buckets
            .entry(hash)
            .or_default()
            .push((key, layout, stamp));
        self.lru.push_back((CacheKind::Plain, hash, stamp));
    }

    fn insert_rich(&mut self, hash: u64, key: RichLayoutKey, layout: Arc<TextLayout>) {
        let bytes = key.retained_bytes() + layout.retained_bytes();
        self.make_room(bytes);
        self.bytes = self.bytes.saturating_add(bytes);
        self.entries += 1;
        self.clock = self.clock.saturating_add(1);
        let stamp = self.clock;
        self.rich_buckets
            .entry(hash)
            .or_default()
            .push((key, layout, stamp));
        self.lru.push_back((CacheKind::Rich, hash, stamp));
    }
}

/// Cumulative text-layout cache counters exposed for frame diagnostics.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TextLayoutCacheStats {
    /// Number of cached layouts returned.
    pub hits: u64,
    /// Number of layouts shaped because no matching entry was cached.
    pub misses: u64,
    /// Number of entries evicted by the bounded cache.
    pub evictions: u64,
    /// Number of entries currently retained.
    pub entries: usize,
    /// Estimated heap bytes retained by the cached layouts and their keys.
    pub retained_bytes: usize,
}

impl PartialEq for FontdueTextShaper {
    fn eq(&self, other: &Self) -> bool {
        self.database == other.database && self.dpi == other.dpi && self.locale == other.locale
    }
}

impl FontdueTextShaper {
    /// Creates a shaper that uses `font` as its default face.
    #[must_use]
    pub fn new(font: FontFace) -> Self {
        Self {
            database: FontDatabase::with_default(font),
            dpi: DEFAULT_DPI,
            layout_generation: 0,
            layouts: Arc::new(Mutex::new(TextLayoutCache::default())),
            locale: None,
            language: None,
        }
    }

    /// Creates a shaper from an existing font database.
    ///
    /// The first face becomes the default when the database does not already
    /// select one.
    #[must_use]
    pub fn from_database(mut database: FontDatabase) -> Self {
        if database.default_face().is_none() && !database.is_empty() {
            database.set_default_face(0);
        }
        Self {
            database,
            dpi: DEFAULT_DPI,
            layout_generation: 0,
            layouts: Arc::new(Mutex::new(TextLayoutCache::default())),
            locale: None,
            language: None,
        }
    }

    /// Adds fallback faces used when the requested families lack a character.
    ///
    /// Faces are consulted in insertion order after the requested family.
    #[must_use]
    pub fn with_fallbacks(
        font: FontFace,
        fallback_fonts: impl IntoIterator<Item = FontFace>,
    ) -> Self {
        let mut database = FontDatabase::with_default(font);
        for fallback in fallback_fonts {
            database.add_face(fallback);
        }
        Self {
            database,
            dpi: DEFAULT_DPI,
            layout_generation: 0,
            layouts: Arc::new(Mutex::new(TextLayoutCache::default())),
            locale: None,
            language: None,
        }
    }

    /// Returns the shaper's font database.
    #[must_use]
    pub const fn database(&self) -> &FontDatabase {
        &self.database
    }

    /// Returns mutable access to the shaper's font database.
    pub fn database_mut(&mut self) -> &mut FontDatabase {
        self.layout_generation = self.layout_generation.saturating_add(1);
        &mut self.database
    }

    /// Parses and registers a face in the shaper's database.
    ///
    /// # Errors
    ///
    /// Returns [`FontError`] when `bytes` do not contain a supported font.
    pub fn add_font(
        &mut self,
        descriptor: FontDescriptor,
        bytes: impl Into<Vec<u8>>,
    ) -> Result<FontFace, FontError> {
        let face = self.database.add_font(descriptor, bytes)?;
        self.layout_generation = self.layout_generation.saturating_add(1);
        Ok(face)
    }

    /// Returns the default face used when no family matches.
    #[must_use]
    pub fn primary_font(&self) -> Option<&FontFace> {
        self.database.default_face()
    }

    /// Returns the logical DPI used to resolve point sizes.
    #[must_use]
    pub const fn dpi(&self) -> f32 {
        self.dpi
    }

    /// Updates the logical DPI used to resolve point sizes.
    ///
    /// # Panics
    ///
    /// Panics when `dpi` is not finite or is not positive.
    pub fn set_dpi(&mut self, dpi: f32) {
        assert!(
            dpi.is_finite() && dpi > 0.0,
            "font DPI must be finite and positive"
        );
        self.dpi = dpi;
    }

    /// Returns the application locale tag, when one is set.
    #[must_use]
    pub fn locale(&self) -> Option<&str> {
        self.locale.as_deref()
    }

    /// Sets the application locale tag (for example `"ja-JP"`).
    ///
    /// The tag drives the `HarfRust` shaping language (locale-specific glyph
    /// substitution) and the Han fallback flavor (`zh`/`ja`/`ko`). Setting a
    /// different tag bumps the layout generation so cached layouts shaped
    /// under the previous locale are never served again; an equal write is
    /// silent. `None` or an empty/invariant tag restores locale-free shaping.
    pub fn set_locale(&mut self, locale: Option<&str>) {
        let normalized = locale
            .map(str::trim)
            .filter(|tag| !tag.is_empty() && !tag.eq_ignore_ascii_case("und"));
        if normalized == self.locale.as_deref() {
            return;
        }
        self.locale = normalized.map(Into::into);
        self.language = self.locale.as_deref().and_then(Language::new);
        self.layout_generation = self.layout_generation.saturating_add(1);
    }

    /// Returns this shaper with an application locale tag.
    #[must_use]
    pub fn with_locale(mut self, locale: &str) -> Self {
        self.set_locale(Some(locale));
        self
    }

    /// Returns cumulative cache counters for profiling.
    #[must_use]
    pub fn cache_stats(&self) -> TextLayoutCacheStats {
        let cache = self
            .layouts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        TextLayoutCacheStats {
            hits: cache.hits,
            misses: cache.misses,
            evictions: cache.evictions,
            entries: cache.entries,
            retained_bytes: cache.bytes,
        }
    }

    /// Returns a snapshot of the font database's lazy system fallback caches.
    #[must_use]
    pub fn system_fallback_stats(&self) -> SystemFallbackStats {
        self.database.system_fallback_stats()
    }

    /// Creates a shaper using Drawen's bundled Ubuntu family.
    ///
    /// Regular is the default face; Medium, Bold, and Light serve weight
    /// requests through the family's closest-match selection. This is the
    /// recommended bundled constructor for application text.
    #[must_use]
    pub fn bundled() -> Self {
        static BUNDLED: OnceLock<FontdueTextShaper> = OnceLock::new();

        BUNDLED
            .get_or_init(|| Self::from_database(FontDatabase::bundled()))
            .clone()
    }

    /// Creates a shaper using only Drawen's bundled Ubuntu Light font.
    ///
    /// Every weight shapes in Light because no other face is registered.
    /// Prefer [`Self::bundled`] for application text; this constructor stays
    /// for callers that deliberately want the single-weight Light appearance.
    #[must_use]
    pub fn ubuntu_light() -> Self {
        static UBUNTU_LIGHT: OnceLock<FontdueTextShaper> = OnceLock::new();

        UBUNTU_LIGHT
            .get_or_init(|| {
                Self::from_database(FontDatabase::with_default(FontFace::ubuntu_light()))
            })
            .clone()
    }

    /// Creates a shaper with Drawen's bundled family plus lazy system fallback.
    ///
    /// Registered faces keep Drawen's deterministic typography for Latin,
    /// Greek, and Cyrillic. Characters outside their coverage are resolved from
    /// the operating system's installed fonts on demand, ranked by script,
    /// style, and weight. This is the recommended constructor for applications
    /// that display user-supplied multilingual text.
    #[must_use]
    pub fn multilingual() -> Self {
        static MULTILINGUAL: OnceLock<FontdueTextShaper> = OnceLock::new();

        MULTILINGUAL
            .get_or_init(|| {
                let mut database = FontDatabase::bundled();
                database.discover_system_fallbacks();
                Self::from_database(database)
            })
            .clone()
    }

    /// Shapes `text` using this shaper's font database.
    #[must_use]
    pub fn layout(&self, text: &str, style: &TextStyle, width: Option<f32>) -> TextLayout {
        <Self as TextShaper>::layout(self, text, style, width)
    }

    /// Shapes `text` with rich-text span overrides for font and color.
    ///
    /// With no spans this is exactly [`Self::layout`], sharing the layout cache.
    /// With spans the result is shaped fresh and not retained in the shared
    /// cache (span fonts may be system fallbacks and would bloat the key); a
    /// content-hash identity keeps renderer bitmap caches stable across
    /// repaints. Span fonts vary family, weight, and style; the pixel size stays
    /// the style's size. See [`TextSpan`].
    #[must_use]
    pub fn layout_rich(
        &self,
        text: &str,
        style: &TextStyle,
        width: Option<f32>,
        spans: &[TextSpan],
    ) -> TextLayout {
        self.layout_rich_with_icons(text, style, width, spans, &[])
    }

    /// Shapes `text` with span overrides and inline icons.
    ///
    /// Each [`TextIcon`] reserves its width of advance for the U+FFFC
    /// placeholder at its byte and paints no glyph there; the label blits the
    /// image into the reserved slot. With no spans and no icons this is exactly
    /// [`Self::layout`]. Otherwise the layout is shaped fresh and uncached, with
    /// a content-hash identity. See [`TextSpan`] and [`TextIcon`].
    #[must_use]
    pub fn layout_rich_with_icons(
        &self,
        text: &str,
        style: &TextStyle,
        width: Option<f32>,
        spans: &[TextSpan],
        icons: &[TextIcon],
    ) -> TextLayout {
        if spans.is_empty() && icons.is_empty() {
            return self.layout(text, style, width);
        }
        let width = width.filter(|value| value.is_finite() && *value >= 1.0);
        let query = TextLayoutQuery {
            text,
            style,
            width: width.map(f32::to_bits),
            dpi: self.dpi.to_bits(),
            generation: self.layout_generation,
            letter_spacing: normalized_spacing_bits(style.letter_spacing),
        };
        let hash = rich_layout_hash(&query, spans, icons);
        {
            let mut cache = self
                .layouts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(layout) = cache.get_rich(hash, &query, spans, icons).map(Arc::clone) {
                cache.hits = cache.hits.saturating_add(1);
                return layout.as_ref().clone().with_color(style.color());
            }
        }
        let mut shaped = self.shape(text, style, width, spans, icons);
        shaped.identity = hash;
        let layout = Arc::new(shaped);
        let mut cache = self
            .layouts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.misses = cache.misses.saturating_add(1);
        if let Some(existing) = cache.get_rich(hash, &query, spans, icons).map(Arc::clone) {
            cache.hits = cache.hits.saturating_add(1);
            return existing.as_ref().clone().with_color(style.color());
        }
        let key = RichLayoutKey::from_query(&query, spans, icons);
        cache.insert_rich(hash, key, Arc::clone(&layout));
        layout.as_ref().clone().with_color(style.color())
    }
}

impl FontdueTextShaper {
    fn cached_layout(&self, text: &str, style: &TextStyle, width: Option<f32>) -> TextLayout {
        // A wrap width below one pixel cannot fit any glyph. Treat it as
        // unconstrained so a hidden or collapsed widget does not degenerate into
        // one shaped line per grapheme, and so it shares the cache entry of the
        // equivalent unwrapped request instead of flooding the cache with
        // throwaway layouts during a collapse animation.
        let width = width.filter(|value| value.is_finite() && *value >= 1.0);
        let query = TextLayoutQuery {
            text,
            style,
            width: width.map(f32::to_bits),
            dpi: self.dpi.to_bits(),
            generation: self.layout_generation,
            letter_spacing: normalized_spacing_bits(style.letter_spacing),
        };
        let hash = layout_request_hash(&query);
        {
            let mut cache = self
                .layouts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(layout) = cache.get(hash, &query).map(Arc::clone) {
                cache.hits = cache.hits.saturating_add(1);
                // Cloning shares the shaped geometry; only the color differs.
                return layout.as_ref().clone().with_color(style.color());
            }
        }
        let mut shaped = self.shape(text, style, width, &[], &[]);
        if shaped
            .glyph_runs()
            .iter()
            .any(|run| run.font().is_system_fallback())
        {
            shaped.identity = hash;
        }
        let layout = Arc::new(shaped);
        let mut cache = self
            .layouts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.misses = cache.misses.saturating_add(1);
        if let Some(existing) = cache.get(hash, &query).map(Arc::clone) {
            cache.hits = cache.hits.saturating_add(1);
            return existing.as_ref().clone().with_color(style.color());
        }
        // Only a miss owns the query text; hits compare against the stored key.
        let key = TextLayoutKey {
            text: text.to_owned(),
            font: style.font().clone(),
            width: query.width,
            dpi: query.dpi,
            generation: query.generation,
            align: style.align(),
            line_height: style.line_height(),
            letter_spacing: query.letter_spacing,
            tracking: style.tracking(),
            cap_height_centering: style.cap_height_centering(),
            grid_snap: style.grid_snap(),
            overflow: style.overflow(),
            max_lines: style.max_lines,
        };
        cache.insert(hash, key, Arc::clone(&layout));
        layout.as_ref().clone().with_color(style.color())
    }

    /// Resolves span and icon overlays, appending any span fonts to `faces` so
    /// shaping can reach them.
    ///
    /// Later spans win over earlier ones for overlapping bytes. A span font is
    /// resolved once per distinct [`Font`] and its primary face becomes the
    /// preferred face for the span's bytes; coverage fallback still applies.
    /// Icons are carried through so shaping can reserve their advance.
    fn resolve_rich(
        &self,
        spans: &[TextSpan],
        icons: &[TextIcon],
        text: &str,
        faces: &mut Vec<FontFace>,
    ) -> RichSpans {
        let mut rich = RichSpans::default();
        if spans.is_empty() && icons.is_empty() {
            return rich;
        }
        if !icons.is_empty() {
            rich.icons = icons.to_vec();
            rich.active = true;
        }
        if spans.is_empty() {
            return rich;
        }
        let len = text.len();
        rich.face_index = vec![0; len];
        rich.colors = vec![None; len];
        let mut resolved: Vec<(Font, usize)> = Vec::new();
        for span in spans {
            if span.font.is_none() && span.color.is_none() {
                continue;
            }
            let mut start = span.range.start.min(len);
            let mut end = span.range.end.min(len);
            while start > 0 && !text.is_char_boundary(start) {
                start -= 1;
            }
            while end < len && !text.is_char_boundary(end) {
                end += 1;
            }
            if start >= end {
                continue;
            }
            let face_index = if let Some(font) = &span.font {
                if let Some((_, index)) = resolved.iter().find(|(known, _)| known == font) {
                    *index
                } else {
                    let span_faces = self.database.resolve_for_text_with_locale(
                        font,
                        text,
                        self.locale.as_deref(),
                    );
                    let mut primary = 0;
                    for (position, face) in span_faces.into_iter().enumerate() {
                        let index = faces
                            .iter()
                            .position(|known| known == &face)
                            .unwrap_or_else(|| {
                                faces.push(face);
                                faces.len() - 1
                            });
                        if position == 0 {
                            primary = index;
                        }
                    }
                    resolved.push((font.clone(), primary));
                    primary
                }
            } else {
                0
            };
            for byte in start..end {
                if span.font.is_some() {
                    rich.face_index[byte] = face_index;
                }
                if let Some(color) = span.color {
                    rich.colors[byte] = Some(color);
                }
            }
            rich.active = true;
        }
        rich
    }

    #[allow(clippy::too_many_lines)]
    fn shape(
        &self,
        text: &str,
        style: &TextStyle,
        width: Option<f32>,
        spans: &[TextSpan],
        icons: &[TextIcon],
    ) -> TextLayout {
        struct ParagraphPlan<'a> {
            range: Range<usize>,
            bidi: ParagraphBidiInfo<'a>,
            graphemes: Vec<Range<usize>>,
            widths: Vec<f32>,
            spans: Vec<Range<usize>>,
        }

        let font_size = style.font.pixel_size(self.dpi);
        if text.is_empty() || !font_size.is_finite() || font_size <= 0.0 {
            return TextLayout::empty(text, style.color);
        }

        let mut faces =
            self.database
                .resolve_for_text_with_locale(&style.font, text, self.locale.as_deref());
        if faces.is_empty() {
            return TextLayout::empty(text, style.color);
        }
        let language = self.language.as_ref();
        let rich = self.resolve_rich(spans, icons, text, &mut faces);
        let rich_active = !rich.is_empty();
        let rich_ref = rich_active.then_some(&rich);

        let max_width = width.filter(|value| value.is_finite() && *value >= 1.0);
        let default_metrics = faces[0].metrics(font_size);
        let (ascent, descent, leading) = default_metrics
            .map_or((font_size * 0.8, font_size * 0.2, 0.0), |metrics| {
                (metrics.ascent(), metrics.descent(), metrics.leading())
            });
        let natural_height = (ascent + descent + leading).max(1.0);
        let line_height = style.line_height.resolve(font_size, natural_height);
        // The 4-point grid rounds every positive line box to the nearest
        // multiple of four logical pixels (ties away from zero), keeping a
        // uniform vertical rhythm. A zero height stays zero.
        let line_height = if style.grid_snap && line_height > 0.0 {
            ((line_height / 4.0).round() * 4.0).max(4.0)
        } else {
            line_height
        };
        // An explicit line box centers the baseline with half-leading (the CSS
        // model); the natural path keeps the historical baseline exactly.
        let baseline_in_line = if style.line_height.is_explicit() {
            ascent + (line_height - ascent - descent) / 2.0
        } else {
            ascent
        };
        // Cap-height centering raises the baseline by (ascent − cap) / 2 so
        // uppercase ink, not the font's accent space, governs the optical
        // center. A face without an OS/2 cap height falls back to the ascent,
        // which leaves the historical baseline untouched.
        let cap_shift = if style.cap_height_centering {
            let cap = faces[0].cap_height(font_size).unwrap_or(ascent);
            ((ascent - cap) / 2.0).max(0.0)
        } else {
            0.0
        };
        let baseline_in_line = baseline_in_line - cap_shift;
        let spacing = style.letter_spacing + style.tracking.offset(font_size);
        let wrapping = style.overflow == TextOverflow::Wrap || style.max_lines.is_some();
        let max_lines = style.max_lines.map_or(usize::MAX, NonZeroUsize::get);

        let mut plans = Vec::new();
        for paragraph in paragraphs(text) {
            let paragraph_text = &text[paragraph.clone()];
            let bidi = ParagraphBidiInfo::new(paragraph_text, None);
            let graphemes = grapheme_ranges(paragraph_text);
            let needs_measure =
                max_width.is_some() && (wrapping || style.overflow != TextOverflow::Wrap);
            let widths = if needs_measure {
                measure_graphemes(
                    paragraph_text,
                    &graphemes,
                    &bidi,
                    &faces,
                    font_size,
                    spacing,
                    language,
                    rich_ref,
                    paragraph.start,
                )
            } else {
                Vec::new()
            };
            let spans = if wrapping && let Some(maximum) = max_width {
                wrap_lines(paragraph_text, &graphemes, &widths, maximum)
            } else {
                std::iter::once(0..paragraph_text.len()).collect()
            };
            plans.push(ParagraphPlan {
                range: paragraph,
                bidi,
                graphemes,
                widths,
                spans,
            });
        }
        let total_lines: usize = plans.iter().map(|plan| plan.spans.len()).sum();
        let truncated = total_lines > max_lines;

        // The ellipsis advance is measured once per shape call, in the same
        // faces and size as the text it terminates.
        let ellipsis_width = if style.overflow == TextOverflow::Ellipsis && max_width.is_some() {
            let (_, advance) = shape_level_run(
                "…",
                0.."…".len(),
                Level::ltr(),
                &faces,
                font_size,
                0.0,
                0.0,
                spacing,
                language,
                None,
                0,
            );
            Some(advance)
        } else {
            None
        };

        let mut lines = Vec::new();
        let mut glyph_runs = Vec::new();
        let mut run_colors_vec: Vec<Color> = Vec::new();
        let mut current_run_color = style.color;
        let mut clusters = Vec::new();
        let mut line_ranges = Vec::new();
        let mut y = 0.0;
        let mut emitted = 0_usize;

        'paragraphs: for plan in &plans {
            for (span_index, planned) in plan.spans.iter().enumerate() {
                if emitted >= max_lines {
                    break 'paragraphs;
                }
                let line_index = lines.len();
                let baseline = y + baseline_in_line;
                let last_of_paragraph = span_index + 1 == plan.spans.len();
                let cut = truncated && emitted + 1 == max_lines;
                let mut span = planned.clone();
                let mut ellipsized = false;

                if style.overflow == TextOverflow::Ellipsis
                    && let (Some(maximum), Some(ellipsis_advance)) = (max_width, ellipsis_width)
                {
                    let estimate: f32 = plan
                        .graphemes
                        .iter()
                        .enumerate()
                        .filter(|(_, grapheme)| {
                            grapheme.end > span.start && grapheme.start < span.end
                        })
                        .map(|(index, _)| plan.widths.get(index).copied().unwrap_or(0.0))
                        .sum();
                    if cut || estimate > maximum {
                        // Keep the longest prefix that still fits the ellipsis.
                        let budget = maximum - ellipsis_advance;
                        let mut x = 0.0;
                        let mut end = span.start;
                        for (index, grapheme) in plan.graphemes.iter().enumerate() {
                            if grapheme.end <= span.start || grapheme.start >= span.end {
                                continue;
                            }
                            let width = plan.widths.get(index).copied().unwrap_or(0.0);
                            if x + width > budget {
                                break;
                            }
                            x += width;
                            end = grapheme.end;
                        }
                        span = span.start..end;
                        ellipsized = true;
                    }
                }

                let mut line_glyphs = shape_line(
                    &text[plan.range.clone()],
                    &span,
                    &plan.bidi,
                    &plan.range,
                    &faces,
                    font_size,
                    baseline,
                    spacing,
                    language,
                    rich_ref,
                );

                if style.overflow == TextOverflow::Clip
                    && let Some(maximum) = max_width
                {
                    line_glyphs.retain(|glyph| glyph.pen_start < maximum);
                }

                let mut ink = line_ink_width(&line_glyphs);
                if style.align == TextAlign::Justify
                    && let Some(maximum) = max_width
                    && !last_of_paragraph
                    && !cut
                    && !ellipsized
                    && ink < maximum
                {
                    justify_line(text, &mut line_glyphs, maximum - ink);
                    ink = maximum;
                }
                let offset = match (max_width, style.align) {
                    (Some(maximum), TextAlign::Center) => ((maximum - ink) / 2.0).max(0.0),
                    (Some(maximum), TextAlign::Right) => (maximum - ink).max(0.0),
                    _ => 0.0,
                };
                if offset != 0.0 {
                    for glyph in &mut line_glyphs {
                        glyph.x += offset;
                        glyph.pen_start += offset;
                    }
                }

                let mut ellipsis_cluster = None;
                if ellipsized
                    && let Some(maximum) = max_width
                    && ellipsis_width.is_some_and(|advance| advance <= maximum)
                {
                    let x = line_ink_width(&line_glyphs);
                    let (mut ellipsis_glyphs, _) = shape_level_run(
                        "…",
                        0.."…".len(),
                        Level::ltr(),
                        &faces,
                        font_size,
                        x,
                        baseline,
                        spacing,
                        language,
                        None,
                        0,
                    );
                    // The ellipsis is not part of the source text; its cluster
                    // collapses onto the cut point so carets and selection map
                    // there instead of into the dropped tail.
                    let cut_point = plan.range.start + span.end;
                    let left = ellipsis_glyphs
                        .iter()
                        .map(|glyph| glyph.pen_start)
                        .fold(f32::INFINITY, f32::min);
                    let right = ellipsis_glyphs
                        .iter()
                        .map(|glyph| glyph.pen_start + glyph.advance)
                        .fold(0.0, f32::max);
                    for glyph in &mut ellipsis_glyphs {
                        glyph.source = cut_point..cut_point;
                    }
                    ellipsis_cluster = Some(TextCluster {
                        source: cut_point..cut_point,
                        bounds: Rect::new(
                            Point::new(left.min(right), y),
                            size((right - left).max(0.0), line_height),
                        ),
                        line: line_index,
                        level: 0,
                    });
                    line_glyphs.extend(ellipsis_glyphs);
                }

                let metrics = if style.line_height.is_explicit() {
                    LineMetrics {
                        baseline,
                        ascent: baseline_in_line,
                        descent: line_height - baseline_in_line,
                        leading: 0.0,
                        height: line_height,
                    }
                } else {
                    LineMetrics {
                        baseline,
                        ascent,
                        descent,
                        leading,
                        height: line_height,
                    }
                };
                lines.push(metrics);
                line_ranges.push(plan.range.start + span.start..plan.range.start + span.end);

                for glyph in &line_glyphs {
                    let font = faces[glyph.font_index].clone();
                    if glyph.glyph_id == 0
                        || glyph.rasterize_width == 0
                        || glyph.rasterize_height == 0
                    {
                        continue;
                    }
                    let positioned = PositionedGlyph {
                        glyph_id: glyph.glyph_id,
                        position: Point::new(glyph.x, glyph.y),
                        pen: Point::new(glyph.pen_start, glyph.pen_y),
                    };
                    // Rich text splits runs at color boundaries as well as font
                    // boundaries so `run_colors` stays parallel to `glyph_runs`.
                    let glyph_color = if rich_active {
                        rich.color_at(glyph.source.start).unwrap_or(style.color)
                    } else {
                        style.color
                    };
                    if let Some(run) = glyph_runs.last_mut().filter(|run: &&mut GlyphRun| {
                        run.font == font && current_run_color == glyph_color
                    }) {
                        run.glyphs.push(positioned);
                    } else {
                        glyph_runs.push(GlyphRun {
                            font,
                            font_size,
                            glyphs: vec![positioned],
                        });
                        current_run_color = glyph_color;
                        if rich_active {
                            run_colors_vec.push(glyph_color);
                        }
                    }
                }

                let mut line_clusters = line_text_clusters(
                    &line_glyphs,
                    &plan.graphemes,
                    span,
                    plan.range.start,
                    line_index,
                    metrics,
                );
                if style.overflow == TextOverflow::Clip
                    && let Some(maximum) = max_width
                {
                    // Dropped glyphs leave zero-width fallback clusters at the
                    // running cursor; remove the ones past the edge and clamp
                    // straddling clusters to the clip box.
                    line_clusters.retain(|cluster| cluster.bounds.origin.x < maximum);
                    for cluster in &mut line_clusters {
                        let right = cluster.bounds.right().min(maximum);
                        cluster.bounds = Rect::new(
                            cluster.bounds.origin,
                            size(
                                (right - cluster.bounds.origin.x).max(0.0),
                                cluster.bounds.size.height(),
                            ),
                        );
                    }
                }
                clusters.extend(line_clusters);
                if let Some(cluster) = ellipsis_cluster {
                    clusters.push(cluster);
                }
                y += line_height;
                emitted += 1;
            }
        }

        if lines.is_empty() {
            return TextLayout::empty(text, style.color);
        }

        let ink_width = clusters
            .iter()
            .map(|cluster| cluster.bounds.right())
            .fold(0.0, f32::max)
            .max(0.0);
        // Left-aligned wrapping keeps the historical ink measurement; any
        // other alignment or overflow mode occupies the full wrap box.
        let size_width = match max_width {
            Some(maximum)
                if style.align != TextAlign::Left || style.overflow != TextOverflow::Wrap =>
            {
                maximum
            }
            _ => ink_width,
        };
        let size = Size::new(size_width, y).unwrap_or(Size::ZERO);

        TextLayout {
            identity: next_layout_identity(),
            text: Arc::from(text),
            size,
            color: style.color,
            glyph_runs: Arc::new(glyph_runs),
            lines: Arc::new(lines),
            clusters: Arc::new(clusters),
            line_ranges: Arc::new(line_ranges),
            run_colors: rich_active.then(|| Arc::new(run_colors_vec)),
        }
    }
}

/// Returns the widest pen extent of a shaped line, never negative.
fn line_ink_width(glyphs: &[ShapedGlyph]) -> f32 {
    glyphs
        .iter()
        .map(|glyph| (glyph.pen_start + glyph.advance).max(glyph.pen_start))
        .fold(0.0, f32::max)
}

/// Stretches a justified line by widening its whitespace gaps in visual order.
fn justify_line(text: &str, glyphs: &mut [ShapedGlyph], extra: f32) {
    let is_gap = |glyph: &ShapedGlyph| {
        !glyph.source.is_empty() && text[glyph.source.clone()].chars().all(char::is_whitespace)
    };
    let gaps = glyphs.iter().filter(|glyph| is_gap(glyph)).count();
    if gaps == 0 {
        return;
    }
    #[allow(clippy::cast_precision_loss)]
    let add = extra / gaps as f32;
    let mut shift = 0.0;
    for glyph in glyphs.iter_mut() {
        glyph.x += shift;
        glyph.pen_start += shift;
        if is_gap(glyph) {
            glyph.advance += add;
            shift += add;
        }
    }
}

impl TextShaper for FontdueTextShaper {
    fn layout(&self, text: &str, style: &TextStyle, width: Option<f32>) -> TextLayout {
        self.cached_layout(text, style, width)
    }

    fn layout_rich(
        &self,
        text: &str,
        style: &TextStyle,
        width: Option<f32>,
        spans: &[TextSpan],
    ) -> TextLayout {
        FontdueTextShaper::layout_rich(self, text, style, width, spans)
    }

    fn layout_rich_with_icons(
        &self,
        text: &str,
        style: &TextStyle,
        width: Option<f32>,
        spans: &[TextSpan],
        icons: &[TextIcon],
    ) -> TextLayout {
        FontdueTextShaper::layout_rich_with_icons(self, text, style, width, spans, icons)
    }

    fn cache_stats(&self) -> TextLayoutCacheStats {
        self.cache_stats()
    }

    fn system_fallback_stats(&self) -> SystemFallbackStats {
        self.system_fallback_stats()
    }

    fn set_locale(&mut self, locale: Option<&str>) {
        FontdueTextShaper::set_locale(self, locale);
    }
}

fn paragraphs(text: &str) -> Vec<Range<usize>> {
    let mut result = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0;
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'\r' => {
                result.push(start..index);
                index += 1;
                if index < bytes.len() && bytes[index] == b'\n' {
                    index += 1;
                }
                start = index;
            }
            b'\n' => {
                result.push(start..index);
                index += 1;
                start = index;
            }
            _ => index += 1,
        }
    }
    result.push(start..text.len());
    result
}

fn grapheme_ranges(text: &str) -> Vec<Range<usize>> {
    text.grapheme_indices(true)
        .map(|(start, grapheme)| start..start + grapheme.len())
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn measure_graphemes(
    text: &str,
    graphemes: &[Range<usize>],
    bidi: &ParagraphBidiInfo<'_>,
    faces: &[FontFace],
    font_size: f32,
    spacing: f32,
    language: Option<&Language>,
    rich: Option<&RichSpans>,
    base_offset: usize,
) -> Vec<f32> {
    let mut widths = vec![0.0; graphemes.len()];
    if text.is_empty() {
        return widths;
    }
    let (_, runs) = bidi.visual_runs(0..text.len());
    for run in runs {
        let level = bidi.levels.get(run.start).copied().unwrap_or(Level::ltr());
        let (glyphs, _) = shape_level_run(
            text,
            run,
            level,
            faces,
            font_size,
            0.0,
            0.0,
            spacing,
            language,
            rich,
            base_offset,
        );
        for glyph in glyphs {
            let Some(index) = grapheme_index(graphemes, glyph.source.start) else {
                continue;
            };
            widths[index] += glyph.advance.abs();
        }
    }
    widths
}

fn grapheme_index(graphemes: &[Range<usize>], byte: usize) -> Option<usize> {
    graphemes
        .binary_search_by(|range| {
            if byte < range.start {
                std::cmp::Ordering::Greater
            } else if byte >= range.end {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .ok()
}

fn wrap_lines(
    text: &str,
    graphemes: &[Range<usize>],
    widths: &[f32],
    maximum: f32,
) -> Vec<Range<usize>> {
    if graphemes.is_empty() {
        return std::iter::once(0..0).collect();
    }
    let maximum = maximum.max(1.0);
    let mut lines = Vec::new();
    let mut start = 0;
    while start < graphemes.len() {
        let mut end = start;
        let mut x = 0.0;
        let mut last_break = None;
        while end < graphemes.len() {
            let width = widths.get(end).copied().unwrap_or(0.0);
            if x + width > maximum && end > start {
                end = last_break.filter(|value| *value > start).unwrap_or(end);
                break;
            }
            x += width;
            if text[graphemes[end].clone()]
                .chars()
                .any(char::is_whitespace)
            {
                last_break = Some(end + 1);
            }
            end += 1;
        }
        if end <= start {
            end = start + 1;
        }
        lines.push(graphemes[start].start..graphemes[end - 1].end);
        start = end;
    }
    lines
}

/// Resolved rich-text overlays: per-byte span face/color plus inline icons.
///
/// `face_index` gives the preferred face for each byte (0 = the base font) and
/// `colors` an optional paint override. Both stay empty for plain text, so the
/// plain shaping path never consults them. `icons` reserves advance for U+FFFC
/// placeholders.
#[derive(Default)]
struct RichSpans {
    face_index: Vec<usize>,
    colors: Vec<Option<Color>>,
    icons: Vec<TextIcon>,
    active: bool,
}

impl RichSpans {
    fn is_empty(&self) -> bool {
        !self.active
    }

    fn face_at(&self, byte: usize) -> usize {
        self.face_index.get(byte).copied().unwrap_or(0)
    }

    fn color_at(&self, byte: usize) -> Option<Color> {
        self.colors.get(byte).copied().flatten()
    }

    fn icon_at(&self, byte: usize) -> Option<&TextIcon> {
        self.icons.iter().find(|icon| icon.byte == byte)
    }
}

struct FontRun {
    font_index: usize,
    source: Range<usize>,
    text: String,
    replacement: bool,
    /// Some when this run is a U+FFFC inline-icon placeholder: shaping advances
    /// by this width and paints no glyph.
    icon_width: Option<f32>,
}

fn font_runs(
    text: &str,
    range: Range<usize>,
    faces: &[FontFace],
    rich: Option<&RichSpans>,
    base_offset: usize,
) -> Vec<FontRun> {
    let mut runs = Vec::<FontRun>::new();
    for grapheme in grapheme_ranges(&text[range.clone()]) {
        let source = range.start + grapheme.start..range.start + grapheme.end;
        let fragment = &text[source.clone()];
        // An inline icon reserves its advance for the U+FFFC placeholder and
        // paints no glyph; the label blits the image into the slot later.
        if fragment == "\u{FFFC}"
            && let Some(icon) = rich.and_then(|spans| spans.icon_at(base_offset + source.start))
        {
            runs.push(FontRun {
                font_index: 0,
                source,
                text: String::new(),
                replacement: false,
                icon_width: Some(icon.size.width()),
            });
            continue;
        }
        // A rich span prefers its own face for the grapheme; fall back to the
        // coverage scan when that face does not cover the cluster. Plain text
        // has no preference and scans exactly as before.
        let preferred = rich
            .map(|spans| spans.face_at(base_offset + source.start))
            .filter(|&index| index < faces.len() && grapheme_is_covered(&faces[index], fragment));
        let font_index = preferred
            .or_else(|| {
                faces
                    .iter()
                    .position(|face| grapheme_is_covered(face, fragment))
            })
            .or_else(|| {
                fragment
                    .chars()
                    .filter(|character| !is_ignorable_for_coverage(*character))
                    .find_map(|character| faces.iter().position(|face| face.has_glyph(character)))
            });
        let (font_index, text, replacement) = font_index.map_or_else(
            || (0, "?".repeat(fragment.chars().count()), true),
            |index| (index, fragment.to_owned(), false),
        );
        if let Some(previous) = runs.last_mut()
            && !replacement
            && !previous.replacement
            && previous.icon_width.is_none()
            && previous.font_index == font_index
            && previous.source.end == source.start
        {
            previous.source.end = source.end;
            previous.text.push_str(&text);
            continue;
        }
        runs.push(FontRun {
            font_index,
            source,
            text,
            replacement,
            icon_width: None,
        });
    }
    runs
}

/// Returns whether `face` covers every visible code point in `fragment`.
///
/// A grapheme cluster is shaped as one unit, so choosing a face that only
/// covers its first character can silently drop combining marks or split an
/// emoji sequence across fonts. Ignorable controls and variation selectors do
/// not participate in the check.
fn grapheme_is_covered(face: &FontFace, fragment: &str) -> bool {
    let mut saw_visible = false;
    for character in fragment.chars() {
        if is_ignorable_for_coverage(character) {
            continue;
        }
        saw_visible = true;
        if !face.has_glyph(character) {
            return false;
        }
    }
    saw_visible
}

#[derive(Clone, Debug)]
struct ShapedGlyph {
    font_index: usize,
    glyph_id: u16,
    x: f32,
    y: f32,
    source: Range<usize>,
    advance: f32,
    pen_start: f32,
    pen_y: f32,
    rasterize_width: usize,
    rasterize_height: usize,
    level: u8,
}

#[allow(clippy::too_many_arguments)]
fn shape_level_run(
    text: &str,
    range: Range<usize>,
    level: Level,
    faces: &[FontFace],
    font_size: f32,
    x: f32,
    baseline: f32,
    spacing: f32,
    language: Option<&Language>,
    rich: Option<&RichSpans>,
    base_offset: usize,
) -> (Vec<ShapedGlyph>, f32) {
    let rtl = level.is_rtl();
    let level = level.number();
    let runs = font_runs(text, range, faces, rich, base_offset);
    let mut result = Vec::new();
    let mut cursor = x;
    let ordered: Box<dyn Iterator<Item = &FontRun>> = if rtl {
        Box::new(runs.iter().rev())
    } else {
        Box::new(runs.iter())
    };
    for run in ordered {
        // An inline-icon placeholder advances by the icon's width and emits a
        // zero-id glyph (skipped by the run builder, kept for cluster geometry).
        if let Some(width) = run.icon_width {
            result.push(ShapedGlyph {
                font_index: 0,
                glyph_id: 0,
                x: cursor,
                y: baseline,
                source: run.source.clone(),
                advance: width,
                pen_start: cursor,
                pen_y: baseline,
                level,
                rasterize_width: 0,
                rasterize_height: 0,
            });
            cursor += width;
            continue;
        }
        let shaped = shape_font_run(
            &faces[run.font_index],
            &run.text,
            font_size,
            rtl,
            run.source.clone(),
            run.replacement,
            run.font_index,
            baseline,
            spacing,
            language,
        );
        let advance = shaped.1;
        // HarfRust returns glyphs in visual order for both directions, so a
        // reversed run still advances left to right from the current pen.
        let start = cursor;
        for glyph in shaped.0 {
            result.push(ShapedGlyph {
                x: start + glyph.x,
                y: glyph.y,
                source: glyph.source,
                advance: glyph.advance,
                pen_start: start + glyph.pen_start,
                pen_y: glyph.pen_y,
                level,
                font_index: glyph.font_index,
                glyph_id: glyph.glyph_id,
                rasterize_width: glyph.rasterize_width,
                rasterize_height: glyph.rasterize_height,
            });
        }
        cursor += advance;
    }
    (result, cursor - x)
}

struct RawShapedGlyph {
    font_index: usize,
    glyph_id: u16,
    x: f32,
    y: f32,
    source: Range<usize>,
    advance: f32,
    pen_start: f32,
    pen_y: f32,
    rasterize_width: usize,
    rasterize_height: usize,
}

#[allow(clippy::too_many_arguments)]
fn shape_font_run(
    face: &FontFace,
    text: &str,
    font_size: f32,
    rtl: bool,
    source: Range<usize>,
    replacement: bool,
    font_index: usize,
    baseline: f32,
    spacing: f32,
    language: Option<&Language>,
) -> (Vec<RawShapedGlyph>, f32) {
    let Ok(font_ref) = FontRef::from_index(face.data(), face.index()) else {
        return (Vec::new(), 0.0);
    };
    let Some(data) = face.shaper_data() else {
        return (Vec::new(), 0.0);
    };
    let shaper = data.shaper(&font_ref).build();
    let mut buffer = UnicodeBuffer::new();
    buffer.push_str(text);
    buffer.set_direction(if rtl {
        Direction::RightToLeft
    } else {
        Direction::LeftToRight
    });
    buffer.guess_segment_properties();
    buffer.set_cluster_level(BufferClusterLevel::MonotoneCharacters);
    if let Some(language) = language {
        buffer.set_language(language.clone());
    }
    let scale = (font_size * SHAPING_FRACTION_BITS).round().max(1.0);
    #[allow(clippy::cast_possible_truncation)]
    let scale = scale as i32;
    let glyphs = shaper.shape(
        buffer,
        ShapeOptions::new()
            .scale(Some(scale))
            .point_size(Some(font_size)),
    );
    shape_buffer(
        &glyphs,
        face,
        &source,
        replacement,
        font_index,
        font_size,
        baseline,
        spacing,
    )
}

#[allow(clippy::cast_precision_loss, clippy::too_many_arguments)]
fn shape_buffer(
    buffer: &GlyphBuffer,
    face: &FontFace,
    source: &Range<usize>,
    replacement: bool,
    font_index: usize,
    font_size: f32,
    baseline: f32,
    spacing: f32,
) -> (Vec<RawShapedGlyph>, f32) {
    let mut pen = 0.0;
    let mut result = Vec::new();
    let infos = buffer.glyph_infos();
    let positions = buffer.glyph_positions();
    for (index, (info, position)) in infos.iter().zip(positions).enumerate() {
        let mut advance = position.x_advance as f32 / SHAPING_FRACTION_BITS;
        // Letter spacing rides on the last glyph of each cluster, so the gap
        // follows the whole grapheme (marks never split from their base) and
        // cluster bounds, wrapping, and caret geometry all stay consistent.
        if spacing != 0.0
            && infos
                .get(index + 1)
                .is_none_or(|next| next.cluster != info.cluster)
        {
            advance += spacing;
        }
        let offset = position.x_offset as f32 / SHAPING_FRACTION_BITS;
        let glyph_id = u16::try_from(info.glyph_id).unwrap_or(0);
        let bounds = face.raster_bounds(glyph_id, font_size);
        // Keep the true fractional bearing: flooring here would lose the
        // subpixel part in logical space, and floor(s*x) != s*floor(x) at
        // fractional scale factors. Executors derive the physical pen
        // position, quantize its fraction to a quarter pixel, and bake that
        // phase into the raster (FontFace::rasterize_cached_subpixel), so the
        // bitmap composes 1:1 on the physical grid without snapping or a
        // second antialiasing pass.
        let x = pen + offset + bounds.xmin;
        let y = baseline - (bounds.ink_height + bounds.ymin);
        let glyph_source = if replacement {
            source.clone()
        } else {
            let start = source
                .start
                .saturating_add(usize::try_from(info.cluster).unwrap_or(0))
                .min(source.end);
            start..source.end
        };
        result.push(RawShapedGlyph {
            font_index,
            glyph_id,
            x,
            y,
            source: glyph_source,
            advance,
            pen_start: pen + offset,
            pen_y: baseline,
            rasterize_width: bounds.width,
            rasterize_height: bounds.height,
        });
        pen += advance;
    }
    (result, pen.abs())
}

#[allow(clippy::too_many_arguments)]
fn shape_line(
    paragraph_text: &str,
    span: &Range<usize>,
    bidi: &ParagraphBidiInfo<'_>,
    paragraph: &Range<usize>,
    faces: &[FontFace],
    font_size: f32,
    baseline: f32,
    spacing: f32,
    language: Option<&Language>,
    rich: Option<&RichSpans>,
) -> Vec<ShapedGlyph> {
    // An empty line (a blank line inside a multi-line paragraph) has no bidi
    // levels at all; `visual_runs` would index into the empty level vec. The
    // line still occupies its line box, it simply carries no glyphs.
    if span.is_empty() {
        return Vec::new();
    }
    let (_, runs) = bidi.visual_runs(span.clone());
    let mut result = Vec::new();
    let mut x = 0.0;
    for run in runs {
        let level = bidi.levels.get(run.start).copied().unwrap_or(Level::ltr());
        let (glyphs, width) = shape_level_run(
            paragraph_text,
            run,
            level,
            faces,
            font_size,
            x,
            baseline,
            spacing,
            language,
            rich,
            paragraph.start,
        );
        x += width.max(0.0);
        result.extend(glyphs.into_iter().map(|glyph| ShapedGlyph {
            source: paragraph.start + glyph.source.start..paragraph.start + glyph.source.end,
            ..glyph
        }));
    }
    result
}

fn line_text_clusters(
    glyphs: &[ShapedGlyph],
    graphemes: &[Range<usize>],
    span: Range<usize>,
    paragraph_start: usize,
    line: usize,
    metrics: LineMetrics,
) -> Vec<TextCluster> {
    let mut result = Vec::new();
    let mut cursor = 0.0;
    for grapheme in graphemes {
        if grapheme.end <= span.start || grapheme.start >= span.end {
            continue;
        }
        let start = paragraph_start + grapheme.start.max(span.start);
        let end = paragraph_start + grapheme.end.min(span.end);
        let mut left = f32::INFINITY;
        let mut right = f32::NEG_INFINITY;
        let mut level = 0_u8;
        for glyph in glyphs {
            if glyph.source.start < start || glyph.source.start >= end.max(start + 1) {
                continue;
            }
            let glyph_left = glyph.pen_start.min(glyph.pen_start + glyph.advance);
            let glyph_right = glyph.pen_start.max(glyph.pen_start + glyph.advance);
            left = left.min(glyph_left);
            right = right.max(glyph_right);
            level = glyph.level;
        }
        if !left.is_finite() || !right.is_finite() {
            left = cursor;
            right = cursor;
        }
        if right < left {
            std::mem::swap(&mut left, &mut right);
        }
        cursor = right.max(cursor);
        result.push(TextCluster {
            source: start..end,
            bounds: Rect::new(
                Point::new(left, metrics.top()),
                size((right - left).max(0.0), metrics.height),
            ),
            line,
            level,
        });
    }
    result
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("text layout sizes are finite and non-negative")
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use drawen_core::{Color, Size};

    use super::{
        FontdueTextShaper, GlyphRun, LineHeight, TEXT_LAYOUT_CACHE_BYTE_BUDGET,
        TEXT_LAYOUT_CACHE_CAPACITY, TextAlign, TextIcon, TextLayout, TextOverflow, TextSpan,
        TextStyle, Tracking,
    };
    use crate::font::{Font, FontDescriptor, FontFace, FontStyle, FontWeight};
    use crate::image::RasterImage;

    #[test]
    fn with_weight_and_with_style_update_the_embedded_font_request() {
        let style = TextStyle::new(18.0, Color::WHITE)
            .with_weight(FontWeight::BOLD)
            .with_style(FontStyle::Italic);
        assert_eq!(style.font_size(), 18.0);
        assert_eq!(style.color(), Color::WHITE);
        assert_eq!(style.font().weight(), FontWeight::BOLD);
        assert_eq!(style.font().style(), FontStyle::Italic);
    }

    #[test]
    fn empty_layouts_share_one_static_allocation_set() {
        let first = TextLayout::empty("", Color::BLACK);
        let second = TextLayout::empty("", Color::WHITE);
        assert!(Arc::ptr_eq(&first.glyph_runs, &second.glyph_runs));
        assert!(Arc::ptr_eq(&first.lines, &second.lines));
        assert!(Arc::ptr_eq(&first.clusters, &second.clusters));
        assert!(Arc::ptr_eq(&first.line_ranges, &second.line_ranges));
        assert!(Arc::ptr_eq(&first.text, &second.text));
        assert_ne!(first.identity(), second.identity());

        let remembered = TextLayout::empty("later", Color::BLACK);
        assert!(Arc::ptr_eq(&first.glyph_runs, &remembered.glyph_runs));
        assert_eq!(remembered.text(), "later");
    }

    #[test]
    fn shapes_text_into_glyphs_and_line_metrics() {
        let layout = FontdueTextShaper::ubuntu_light().layout(
            "Drawen",
            &TextStyle::new(20.0, Color::BLACK),
            None,
        );

        assert_eq!(layout.text(), "Drawen");
        assert_eq!(layout.glyph_runs().len(), 1);
        assert_eq!(layout.glyph_runs()[0].glyphs().len(), 6);
        assert_eq!(layout.lines().len(), 1);
        assert!(layout.size().width() > 0.0);
        assert!(layout.size().height() > 0.0);
        assert!(layout.lines()[0].baseline() > 0.0);
        assert_eq!(layout.clusters().len(), 6);
    }

    #[test]
    fn positioned_glyphs_expose_the_pen_and_keep_fractional_ink() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let layout = shaper.layout("AV", &TextStyle::new(16.0, Color::BLACK), None);
        let baseline = layout.lines()[0].baseline();
        let glyphs = layout.glyph_runs()[0].glyphs();
        assert!(glyphs.len() >= 2);

        // The pen carries the baseline so executors can derive the physical
        // subpixel phase without knowing logical bearings.
        for glyph in glyphs {
            assert_eq!(glyph.pen().y, baseline);
        }
        assert_eq!(glyphs[0].pen().x, 0.0);
        assert!(glyphs[1].pen().x > 0.0);
        // Ink sits above the baseline and keeps its fractional bearing.
        assert!(glyphs[0].position().y < baseline);
    }

    #[test]
    fn applies_harfr_kerning_between_adjacent_glyphs() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let av = shaper
            .layout("AV", &TextStyle::new(16.0, Color::BLACK), None)
            .size()
            .width();
        let a = shaper
            .layout("A", &TextStyle::new(16.0, Color::BLACK), None)
            .size()
            .width();
        let v = shaper
            .layout("V", &TextStyle::new(16.0, Color::BLACK), None)
            .size()
            .width();

        assert!(
            av < a + v,
            "HarfRust should kern AV more tightly: {av} < {}",
            a + v
        );
    }

    #[test]
    fn does_not_apply_kerning_across_line_breaks() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let style = TextStyle::new(16.0, Color::BLACK);
        let with_a = shaper.layout("A\nV", &style, None);
        let without_a = shaper.layout("V\nV", &style, None);

        let second_line_v = |layout: &super::TextLayout| {
            layout
                .glyph_runs()
                .iter()
                .flat_map(GlyphRun::glyphs)
                .nth(1)
                .expect("the second line contains V")
                .position()
                .x
        };

        let with_a_x = second_line_v(&with_a);
        let without_a_x = second_line_v(&without_a);
        assert!(
            (with_a_x - without_a_x).abs() < f32::EPSILON,
            "the line break must reset kerning: {with_a_x} != {without_a_x}"
        );
    }

    #[test]
    fn wraps_text_to_the_requested_width() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let layout = shaper.layout(
            "one two three",
            &TextStyle::new(16.0, Color::BLACK),
            Some(30.0),
        );

        assert!(layout.lines().len() > 1);
        assert!(layout.size().height() > 16.0);
    }

    #[test]
    fn blank_lines_keep_their_line_box_without_glyphs() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let style = TextStyle::new(16.0, Color::BLACK);
        let single = shaper.layout("a", &style, None).size().height();
        for width in [None, Some(40.0)] {
            let layout = shaper.layout("a\n\nb", &style, width);
            assert_eq!(layout.lines().len(), 3, "blank line keeps a box: {width:?}");
            assert!(
                (layout.size().height() - single * 3.0).abs() < 0.01,
                "three line boxes tall: {width:?}"
            );
            let glyphs = layout
                .glyph_runs()
                .iter()
                .flat_map(GlyphRun::glyphs)
                .count();
            assert_eq!(glyphs, 2, "the blank line carries no glyphs: {width:?}");
        }
    }

    #[test]
    fn reuses_cached_geometry_when_only_the_text_color_changes() {
        let shaper = FontdueTextShaper::new(FontFace::ubuntu_light());
        let black = shaper.layout("Drawen", &TextStyle::new(16.0, Color::BLACK), None);
        let white = shaper.layout("Drawen", &TextStyle::new(16.0, Color::WHITE), None);
        let stats = shaper.cache_stats();

        assert_eq!(black.size(), white.size());
        assert_eq!(white.color(), Color::WHITE);
        assert_eq!(stats.entries, 1);
        assert_eq!(stats.hits, 1);
        // A cache hit shares the shaped geometry instead of deep-copying it.
        assert!(Arc::ptr_eq(&black.glyph_runs, &white.glyph_runs));
        assert!(Arc::ptr_eq(&black.clusters, &white.clusters));
        assert!(stats.retained_bytes > 0);
    }

    #[test]
    fn layout_cache_resolves_long_documents_by_hash() {
        let shaper = FontdueTextShaper::new(FontFace::ubuntu_light());
        let style = TextStyle::new(16.0, Color::BLACK);
        // A large editor buffer must hit the cache without copying the query
        // text and without scanning every retained entry. The document stays
        // under the byte budget so the warm-cache checks below keep it.
        let document = "the quick brown fox jumps over the lazy dog. ".repeat(512);
        let first = shaper.layout(&document, &style, Some(240.0));
        let second = shaper.layout(&document, &style, Some(240.0));
        let stats = shaper.cache_stats();

        assert_eq!(stats.entries, 1);
        assert_eq!(stats.misses, 1);
        assert_eq!(stats.hits, 1);
        assert_eq!(first.size(), second.size());
        assert!(Arc::ptr_eq(&first.glyph_runs, &second.glyph_runs));

        // Distinct texts keep distinct entries even when the cache is warm.
        let _ = shaper.layout("a different label", &style, None);
        assert_eq!(shaper.cache_stats().entries, 2);
    }

    #[test]
    fn layout_cache_evicts_by_bytes_before_the_entry_cap() {
        let shaper = FontdueTextShaper::new(FontFace::ubuntu_light());
        let style = TextStyle::new(16.0, Color::BLACK);
        // One long wrapped paragraph costs more than the whole byte budget, so
        // the next small label must evict it while the count cap is far away.
        let paragraph = "drawen memory budget probe ".repeat(4096);
        let _ = shaper.layout(&paragraph, &style, Some(240.0));
        let big = shaper.cache_stats();
        assert_eq!(big.entries, 1);
        assert!(big.retained_bytes > TEXT_LAYOUT_CACHE_BYTE_BUDGET / 2);

        for index in 0..64 {
            let _ = shaper.layout(&format!("label {index}"), &style, None);
        }
        let stats = shaper.cache_stats();
        assert!(stats.evictions >= 1);
        assert!(stats.entries < 65);
        assert!(stats.retained_bytes <= TEXT_LAYOUT_CACHE_BYTE_BUDGET);
    }

    #[test]
    fn a_collapsed_wrap_width_does_not_degenerate_into_one_line_per_grapheme() {
        let shaper = FontdueTextShaper::new(FontFace::ubuntu_light());
        let style = TextStyle::new(16.0, Color::BLACK);
        let text = "one two three four five six";
        let unconstrained = shaper.layout(text, &style, None);

        // Hidden pages and collapse animations request zero or sub-pixel widths.
        // They must share the unwrapped layout instead of shaping a tall stack of
        // single-grapheme lines that floods the cache with throwaway entries.
        for width in [0.0, -4.0, 0.5] {
            let collapsed = shaper.layout(text, &style, Some(width));
            assert_eq!(
                collapsed.lines().len(),
                unconstrained.lines().len(),
                "width {width} must not wrap per grapheme"
            );
            assert_eq!(collapsed.size(), unconstrained.size());
        }
        assert_eq!(shaper.cache_stats().entries, 1);

        // A real wrap width still wraps and keeps its own entry.
        let wrapped = shaper.layout(text, &style, Some(30.0));
        assert!(wrapped.lines().len() > unconstrained.lines().len());
        assert_eq!(shaper.cache_stats().entries, 2);
    }

    #[test]
    fn the_layout_cache_keeps_the_recently_used_working_set_resident() {
        let shaper = FontdueTextShaper::new(FontFace::ubuntu_light());
        let style = TextStyle::new(16.0, Color::BLACK);
        // Fill the cache to its entry cap with distinct labels.
        for index in 0..TEXT_LAYOUT_CACHE_CAPACITY {
            let _ = shaper.layout(&format!("label {index}"), &style, None);
        }
        assert_eq!(shaper.cache_stats().entries, TEXT_LAYOUT_CACHE_CAPACITY);

        // Touch the oldest entry so it becomes the most recently used.
        let oldest = shaper.layout("label 0", &style, None);
        assert_eq!(shaper.cache_stats().hits, 1);

        // One more distinct label must evict the least recently used ("label 1"),
        // not the freshly touched "label 0" — a FIFO queue would drop "label 0".
        let _ = shaper.layout("newcomer", &style, None);
        let stats = shaper.cache_stats();
        assert_eq!(stats.entries, TEXT_LAYOUT_CACHE_CAPACITY);
        assert_eq!(stats.evictions, 1);

        let survivor = shaper.layout("label 0", &style, None);
        assert!(Arc::ptr_eq(&oldest.glyph_runs, &survivor.glyph_runs));

        // "label 1" was evicted, so requesting it shapes again.
        let misses = shaper.cache_stats().misses;
        let _ = shaper.layout("label 1", &style, None);
        assert_eq!(shaper.cache_stats().misses, misses + 1);
    }

    #[test]
    fn handles_explicit_line_breaks_without_emitting_notdef_glyphs() {
        let layout = FontdueTextShaper::ubuntu_light().layout(
            "first\nsecond",
            &TextStyle::new(16.0, Color::BLACK),
            None,
        );

        assert_eq!(layout.lines().len(), 2);
        assert!(
            layout
                .glyph_runs()
                .iter()
                .flat_map(GlyphRun::glyphs)
                .all(|glyph| glyph.glyph_id() != 0)
        );
    }

    #[test]
    fn assigns_global_byte_ranges_to_clusters_after_line_breaks() {
        let text = "Первая строка\nВторая строка";
        let layout = FontdueTextShaper::ubuntu_light().layout(
            text,
            &TextStyle::new(16.0, Color::BLACK),
            None,
        );
        let second_line_start = "Первая строка\n".len();

        assert_eq!(layout.lines().len(), 2);
        assert_eq!(layout.line_ranges()[1].start, second_line_start);
        assert!(
            layout
                .clusters()
                .iter()
                .any(|cluster| cluster.source().start >= second_line_start)
        );
        assert_eq!(layout.line_at(second_line_start), 1);
    }

    #[test]
    fn treats_windows_line_endings_as_single_line_breaks() {
        let layout = FontdueTextShaper::ubuntu_light().layout(
            "first\r\nsecond\rthird",
            &TextStyle::new(16.0, Color::BLACK),
            None,
        );

        assert_eq!(layout.lines().len(), 3);
    }

    #[test]
    fn replaces_unsupported_characters_instead_of_rendering_notdef_glyphs() {
        let layout = FontdueTextShaper::ubuntu_light().layout(
            "Drawen 🦀",
            &TextStyle::new(16.0, Color::BLACK),
            None,
        );

        assert!(
            layout
                .glyph_runs()
                .iter()
                .flat_map(GlyphRun::glyphs)
                .all(|glyph| glyph.glyph_id() != 0)
        );
    }

    #[test]
    fn uses_the_requested_font_weight_and_style_when_available() {
        let style = TextStyle::new_with_font(
            Font::from_family("Ubuntu")
                .with_weight(FontWeight::BOLD)
                .with_style(FontStyle::Italic),
            Color::BLACK,
        );
        let layout = FontdueTextShaper::ubuntu_light().layout("Font", &style, None);

        assert_eq!(layout.glyph_runs()[0].font().family().as_str(), "Ubuntu");
        assert_eq!(layout.glyph_runs()[0].font().weight(), FontWeight::LIGHT);
    }

    #[test]
    fn rich_with_no_spans_matches_plain_byte_for_byte() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let style = TextStyle::new(16.0, Color::BLACK);
        let plain = shaper.layout("hello world", &style, None);
        let rich = shaper.layout_rich("hello world", &style, None, &[]);
        assert_eq!(plain, rich);
        assert!(rich.run_colors().is_none());
    }

    fn icon_image() -> Arc<RasterImage> {
        Arc::new(RasterImage::new(2, 2, vec![255; 16]).expect("a valid 2x2 image"))
    }

    #[test]
    fn icon_reserves_advance_and_paints_no_glyph() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let style = TextStyle::new(16.0, Color::BLACK);
        let icon = TextIcon::new(1, icon_image(), Size::new(20.0, 16.0).expect("valid size"));
        let layout = shaper.layout_rich_with_icons("a\u{FFFC}b", &style, None, &[], &[icon]);
        // The placeholder reserves 20px of advance on top of the two letters.
        let plain = shaper.layout("ab", &style, None);
        assert!(
            (layout.size().width() - (plain.size().width() + 20.0)).abs() < 0.01,
            "icon advance is reserved: {} vs {}",
            layout.size().width(),
            plain.size().width() + 20.0
        );
        // No glyph is painted for the placeholder: only the two letters remain.
        let glyphs: usize = layout
            .glyph_runs()
            .iter()
            .map(|run| run.glyphs().len())
            .sum();
        assert_eq!(glyphs, 2);
        // The placeholder still has a cluster carrying the reserved slot geometry.
        let slot = layout
            .clusters()
            .iter()
            .find(|cluster| cluster.source() == (1..4))
            .expect("a placeholder cluster");
        assert!((slot.bounds().size.width() - 20.0).abs() < 0.01);
    }

    #[test]
    fn icons_with_no_spans_keep_plain_glyphs_byte_identical() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let style = TextStyle::new(16.0, Color::BLACK);
        let plain = shaper.layout("hello", &style, None);
        let rich = shaper.layout_rich_with_icons("hello", &style, None, &[], &[]);
        assert_eq!(plain, rich);
    }

    #[test]
    fn unregistered_fffc_still_shapes_a_glyph() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let style = TextStyle::new(16.0, Color::BLACK);
        // Without a registered icon the placeholder is ordinary text and shapes
        // a real glyph, exactly as the plain path does.
        let plain = shaper.layout("a\u{FFFC}b", &style, None);
        let rich = shaper.layout_rich_with_icons("a\u{FFFC}b", &style, None, &[], &[]);
        assert_eq!(plain, rich);
        let glyphs: usize = rich.glyph_runs().iter().map(|run| run.glyphs().len()).sum();
        assert_eq!(glyphs, 3);
    }

    #[test]
    fn icon_advance_participates_in_wrapping() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let style = TextStyle::new(16.0, Color::BLACK);
        let icon = TextIcon::new(1, icon_image(), Size::new(200.0, 16.0).expect("valid size"));
        // A 200px icon cannot share a 60px line with the letters, so it wraps.
        let layout = shaper.layout_rich_with_icons("a\u{FFFC}b", &style, Some(60.0), &[], &[icon]);
        assert!(layout.lines().len() >= 2, "the wide icon forces a wrap");
    }

    #[test]
    fn plain_layouts_carry_no_run_colors() {
        let layout = FontdueTextShaper::ubuntu_light().layout(
            "hello",
            &TextStyle::new(16.0, Color::BLACK),
            None,
        );
        assert!(layout.run_colors().is_none());
    }

    #[test]
    fn color_span_splits_runs_and_paints_per_run() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let style = TextStyle::new(16.0, Color::BLACK);
        let red = Color::rgb(1.0, 0.0, 0.0);
        let plain = shaper.layout("hello world", &style, None);
        let rich = shaper.layout_rich("hello world", &style, None, &[TextSpan::colored(0..5, red)]);
        // Color does not change shaping, so the glyph geometry is unchanged.
        let plain_glyphs: usize = plain
            .glyph_runs()
            .iter()
            .map(|run| run.glyphs().len())
            .sum();
        let rich_glyphs: usize = rich.glyph_runs().iter().map(|run| run.glyphs().len()).sum();
        assert_eq!(plain_glyphs, rich_glyphs);
        assert_eq!(plain.size(), rich.size());
        // The span splits the single plain run into a red run and a base run.
        let colors = rich.run_colors().expect("a color span produces run colors");
        assert_eq!(colors.len(), rich.glyph_runs().len());
        assert_eq!(colors[0], red);
        assert_eq!(*colors.last().expect("a trailing base run"), Color::BLACK);
        assert!(rich.glyph_runs().len() >= 2);
    }

    #[test]
    fn overlapping_color_spans_resolve_later_wins() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let style = TextStyle::new(16.0, Color::BLACK);
        let red = Color::rgb(1.0, 0.0, 0.0);
        let blue = Color::rgb(0.0, 0.0, 1.0);
        let rich = shaper.layout_rich(
            "abcdef",
            &style,
            None,
            &[TextSpan::colored(0..4, red), TextSpan::colored(2..6, blue)],
        );
        let colors = rich.run_colors().expect("run colors");
        // Bytes 0..2 stay red, 2..6 become blue (the later span wins).
        assert_eq!(colors[0], red);
        assert_eq!(*colors.last().expect("a trailing run"), blue);
        assert!(colors.iter().all(|&color| color == red || color == blue));
    }

    #[test]
    fn color_span_clamps_to_whole_characters() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let style = TextStyle::new(16.0, Color::BLACK);
        let red = Color::rgb(1.0, 0.0, 0.0);
        // "héllo": é occupies bytes 1..3; a collapsed range inside it selects
        // the whole character rather than splitting it.
        let rich = shaper.layout_rich("héllo", &style, None, &[TextSpan::colored(2..2, red)]);
        let colors = rich.run_colors().expect("run colors");
        assert!(colors.contains(&red));
        // The base color still paints the unspanned characters.
        assert!(colors.contains(&Color::BLACK));
    }

    #[test]
    fn font_span_shapes_and_keeps_the_text_measurable() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let style = TextStyle::new(16.0, Color::BLACK);
        let bold = Font::from_family("Ubuntu").with_weight(FontWeight::BOLD);
        let rich = shaper.layout_rich(
            "hello world",
            &style,
            None,
            &[TextSpan::new(0..5)
                .with_font(bold)
                .with_color(Color::rgb(1.0, 0.0, 0.0))],
        );
        let glyphs: usize = rich.glyph_runs().iter().map(|run| run.glyphs().len()).sum();
        assert_eq!(glyphs, 10);
        assert!(rich.size().width() > 0.0);
        let colors = rich.run_colors().expect("run colors");
        assert_eq!(colors.len(), rich.glyph_runs().len());
    }

    #[test]
    fn rich_layout_identity_is_stable_for_identical_content() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let style = TextStyle::new(16.0, Color::BLACK);
        let spans = [TextSpan::colored(0..5, Color::rgb(1.0, 0.0, 0.0))];
        let first = shaper.layout_rich("hello world", &style, None, &spans);
        let second = shaper.layout_rich("hello world", &style, None, &spans);
        assert_eq!(first.identity(), second.identity());
        let other = shaper.layout_rich(
            "hello world",
            &style,
            None,
            &[TextSpan::colored(0..5, Color::rgb(0.0, 1.0, 0.0))],
        );
        assert_ne!(first.identity(), other.identity());
    }

    #[test]
    fn caret_geometry_uses_utf8_byte_offsets_and_grapheme_clusters() {
        let layout = FontdueTextShaper::ubuntu_light().layout(
            "a🦀b",
            &TextStyle::new(16.0, Color::BLACK),
            None,
        );
        assert_eq!(layout.clusters().len(), 3);
        assert!(layout.caret_x(0) < layout.caret_x("a".len()));
        assert!(layout.caret_x("a".len()) < layout.caret_x("a🦀".len()));
        assert_eq!(layout.line_at(0), 0);
        assert_eq!(
            layout.byte_at_point(drawen_core::Point::new(-100.0, 1.0)),
            0
        );
    }

    #[test]
    fn caret_at_end_of_hard_broken_line_stays_on_that_line() {
        let layout = FontdueTextShaper::ubuntu_light().layout(
            "abc\ndef\nghi",
            &TextStyle::new(16.0, Color::BLACK),
            None,
        );
        // Byte 3 is just after 'c', immediately before the first '\n'.
        let end_of_line0 = 3;
        assert_eq!(layout.line_at(end_of_line0), 0);
        let caret = layout.caret_rect(end_of_line0, 1.0);
        assert_eq!(caret.origin.y, layout.lines()[0].top());
        // The x is the trailing edge of line 0's last cluster, not a coordinate
        // borrowed from line 1.
        let last0 = layout
            .clusters()
            .iter()
            .rfind(|cluster| cluster.line() == 0)
            .expect("line 0 has clusters");
        let expected_x = if last0.is_rtl() {
            last0.bounds().origin.x
        } else {
            last0.bounds().right()
        };
        assert!((caret.origin.x - expected_x).abs() < 0.01);
        // The byte after the newline starts line 1, a distinct position.
        assert_eq!(layout.line_at(4), 1);
        assert_eq!(layout.caret_rect(4, 1.0).origin.y, layout.lines()[1].top());
    }

    #[test]
    fn caret_on_empty_middle_line_sits_at_its_own_left_edge() {
        let layout = FontdueTextShaper::ubuntu_light().layout(
            "abc\n\ndef",
            &TextStyle::new(16.0, Color::BLACK),
            None,
        );
        assert_eq!(layout.lines().len(), 3);
        // Byte 4 is the second '\n', i.e. the empty middle line.
        assert_eq!(layout.line_at(4), 1);
        let caret = layout.caret_rect(4, 1.0);
        assert_eq!(caret.origin.y, layout.lines()[1].top());
        assert_eq!(caret.origin.x, 0.0);
    }

    #[test]
    fn caret_after_trailing_newline_sits_on_the_empty_last_line() {
        let layout = FontdueTextShaper::ubuntu_light().layout(
            "abc\n",
            &TextStyle::new(16.0, Color::BLACK),
            None,
        );
        assert_eq!(layout.lines().len(), 2);
        let end = layout.text().len();
        assert_eq!(layout.line_at(end), 1);
        let caret = layout.caret_rect(end, 1.0);
        assert_eq!(caret.origin.y, layout.lines()[1].top());
        assert_eq!(caret.origin.x, 0.0);
        // Just before the trailing newline the caret stays on line 0.
        assert_eq!(layout.line_at(3), 0);
        assert_eq!(layout.caret_rect(3, 1.0).origin.y, layout.lines()[0].top());
    }

    #[test]
    fn caret_at_soft_wrap_boundary_moves_to_the_next_line_start() {
        let layout = FontdueTextShaper::ubuntu_light().layout(
            "aaa bbb ccc",
            &TextStyle::new(16.0, Color::BLACK),
            Some(20.0),
        );
        assert!(layout.lines().len() >= 2, "the sample must wrap");
        let ranges = layout.line_ranges();
        let wrap = (0..ranges.len() - 1)
            .find(|&index| ranges[index].end == ranges[index + 1].start)
            .expect("a soft-wrap boundary is contiguous");
        let boundary = ranges[wrap].end;
        assert_eq!(layout.line_at(boundary), wrap + 1);
        let caret = layout.caret_rect(boundary, 1.0);
        assert_eq!(caret.origin.y, layout.lines()[wrap + 1].top());
        // The x is the leading edge of the next line's first cluster, not the
        // right edge of the wrapped line.
        let first_next = layout
            .clusters()
            .iter()
            .find(|cluster| cluster.line() == wrap + 1)
            .expect("the next line has clusters");
        let expected_x = if first_next.is_rtl() {
            first_next.bounds().right()
        } else {
            first_next.bounds().origin.x
        };
        assert!((caret.origin.x - expected_x).abs() < 0.01);
    }

    #[test]
    fn caret_at_hard_break_after_rtl_cluster_stays_on_that_line() {
        let text = "abc العربية\ndef";
        let layout = FontdueTextShaper::ubuntu_light().layout(
            text,
            &TextStyle::new(18.0, Color::BLACK),
            None,
        );
        let newline = text.find('\n').expect("the sample has a hard break");
        assert_eq!(layout.line_at(newline), 0);
        let caret = layout.caret_rect(newline, 1.0);
        assert_eq!(caret.origin.y, layout.lines()[0].top());
        // Line 0 ends in an RTL run; its logical end is the trailing edge of the
        // last logical cluster, which for RTL is the cluster's left edge.
        let last0 = layout
            .clusters()
            .iter()
            .rfind(|cluster| cluster.line() == 0)
            .expect("line 0 has clusters");
        assert!(last0.is_rtl(), "line 0 ends in an RTL cluster");
        assert!((caret.origin.x - last0.bounds().origin.x).abs() < 0.01);
    }

    #[test]
    fn shapes_arabic_with_joining_glyphs() {
        let layout = FontdueTextShaper::ubuntu_light().layout(
            "سلام",
            &TextStyle::new(18.0, Color::BLACK),
            None,
        );
        assert_ne!(layout.glyph_runs(), []);
        assert_eq!(layout.clusters().len(), 4);
    }

    #[test]
    fn places_rtl_runs_after_the_preceding_ltr_text() {
        let text = "abc العربية";
        let layout = FontdueTextShaper::ubuntu_light().layout(
            text,
            &TextStyle::new(18.0, Color::BLACK),
            None,
        );
        let arabic_start = text.find('ا').expect("the sample contains Arabic");
        let space = text[..arabic_start]
            .rfind(' ')
            .expect("a space precedes the run");
        let space_right = layout
            .clusters()
            .iter()
            .find(|cluster| cluster.source() == (space..space + 1))
            .expect("the space has a cluster")
            .bounds()
            .right();
        let arabic_left = layout
            .clusters()
            .iter()
            .filter(|cluster| cluster.source().start >= arabic_start)
            .map(|cluster| cluster.bounds().origin.x)
            .fold(f32::INFINITY, f32::min);

        assert!(
            (arabic_left - space_right).abs() < 0.01,
            "RTL run starts at {arabic_left}, expected {space_right}"
        );
    }

    #[test]
    fn system_fallback_layouts_are_cached_with_a_stable_identity() {
        let bytes = include_bytes!("../assets/Ubuntu-Light.ttf");
        let lazy = FontFace::lazy_from_bytes_with_descriptor(
            bytes.to_vec(),
            FontDescriptor::new("Lazy", FontWeight::NORMAL, FontStyle::Normal),
            0,
        )
        .expect("bundled font is valid")
        .into_system_fallback();
        let shaper = FontdueTextShaper::with_fallbacks(lazy, []);
        let style = TextStyle::new(16.0, Color::BLACK);

        // Fallback layouts are now retained in the bounded TextLayoutCache and
        // still keep a content-stable identity across repaints.
        let first = shaper.layout("Drawen", &style, None);
        let second = shaper.layout("Drawen", &style, None);
        assert_eq!(first.identity(), second.identity());
        assert_eq!(shaper.cache_stats().entries, 1);
        assert_eq!(shaper.cache_stats().hits, 1);

        let other = shaper.layout("Other text", &style, None);
        assert_ne!(first.identity(), other.identity());
        let wrapped = shaper.layout("Drawen", &style, Some(20.0));
        assert_ne!(first.identity(), wrapped.identity());
    }

    #[test]
    fn rich_text_layouts_hit_the_bounded_cache() {
        let shaper = FontdueTextShaper::bundled();
        let style = TextStyle::new(16.0, Color::BLACK);
        let spans = [TextSpan::colored(0..6, Color::rgb(1.0, 0.0, 0.0))];

        let first = shaper.layout_rich("Drawen rich", &style, None, &spans);
        let second = shaper.layout_rich("Drawen rich", &style, None, &spans);
        assert_eq!(first.identity(), second.identity());
        assert_eq!(shaper.cache_stats().entries, 1);
        assert_eq!(shaper.cache_stats().hits, 1);
    }

    #[test]
    fn registered_face_layouts_still_use_the_cache() {
        let shaper = FontdueTextShaper::new(FontFace::ubuntu_light());
        let style = TextStyle::new(16.0, Color::BLACK);
        let first = shaper.layout("Drawen", &style, None);
        let second = shaper.layout("Drawen", &style, None);
        assert_eq!(first.identity(), second.identity());
        assert_eq!(shaper.cache_stats().entries, 1);
        assert_eq!(shaper.cache_stats().hits, 1);
    }

    #[test]
    fn explicit_default_typography_equals_the_historical_style() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let plain = TextStyle::new(16.0, Color::BLACK);
        let explicit = plain
            .clone()
            .with_align(TextAlign::Left)
            .with_letter_spacing(0.0)
            .with_overflow(TextOverflow::Wrap)
            .with_max_lines(0);
        assert_eq!(
            shaper.layout("alpha beta gamma", &plain, Some(60.0)),
            shaper.layout("alpha beta gamma", &explicit, Some(60.0))
        );
        assert_eq!(explicit.max_lines(), None);
        assert_eq!(plain.line_height(), LineHeight::Normal);
    }

    #[test]
    fn center_and_right_alignment_offset_lines_inside_the_wrap_width() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let text = "aaa bbb ccc ddd eee";
        let width = 60.0;
        let left = shaper.layout(text, &TextStyle::new(16.0, Color::BLACK), Some(width));
        let center = shaper.layout(
            text,
            &TextStyle::new(16.0, Color::BLACK).with_align(TextAlign::Center),
            Some(width),
        );
        let right = shaper.layout(
            text,
            &TextStyle::new(16.0, Color::BLACK).with_align(TextAlign::Right),
            Some(width),
        );
        assert!(
            left.size().width() < width,
            "left keeps the ink measurement"
        );
        assert!((center.size().width() - width).abs() < f32::EPSILON);
        assert!((right.size().width() - width).abs() < f32::EPSILON);

        let first_line = |layout: &TextLayout| -> (f32, f32) {
            let mut left = f32::INFINITY;
            let mut right = f32::NEG_INFINITY;
            for cluster in layout.clusters().iter().filter(|c| c.line() == 0) {
                left = left.min(cluster.bounds().origin.x);
                right = right.max(cluster.bounds().right());
            }
            (left, right)
        };
        let (left_left, left_right) = first_line(&left);
        let ink = left_right - left_left;
        let (center_left, _) = first_line(&center);
        let (_, right_right) = first_line(&right);
        assert!(
            (center_left - (width - ink) / 2.0).abs() < 0.01,
            "centered line starts at {center_left}"
        );
        assert!(
            (right_right - width).abs() < 0.01,
            "right-aligned line ends at {right_right}"
        );
    }

    #[test]
    fn alignment_without_a_wrap_width_is_a_noop() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let plain = shaper.layout("align me", &TextStyle::new(16.0, Color::BLACK), None);
        for align in [TextAlign::Center, TextAlign::Right, TextAlign::Justify] {
            let aligned = shaper.layout(
                "align me",
                &TextStyle::new(16.0, Color::BLACK).with_align(align),
                None,
            );
            assert_eq!(plain, aligned, "{align:?} without width changes nothing");
        }
    }

    #[test]
    fn justify_stretches_full_lines_but_not_the_last() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let layout = shaper.layout(
            "one two three four five",
            &TextStyle::new(16.0, Color::BLACK).with_align(TextAlign::Justify),
            Some(60.0),
        );
        assert!(layout.lines().len() >= 2, "the sample wraps");
        let line_ink = |line: usize| {
            layout
                .clusters()
                .iter()
                .filter(|cluster| cluster.line() == line)
                .map(|cluster| cluster.bounds().right())
                .fold(0.0, f32::max)
        };
        let last = layout.lines().len() - 1;
        assert!(
            (line_ink(0) - 60.0).abs() < 0.5,
            "the first line fills the box: {}",
            line_ink(0)
        );
        assert!(
            line_ink(last) < 59.0,
            "the last line keeps its natural width"
        );
    }

    #[test]
    fn explicit_line_height_sets_the_box_and_centers_the_baseline() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let natural = shaper.layout("a\nb", &TextStyle::new(16.0, Color::BLACK), None);
        let fixed = shaper.layout(
            "a\nb",
            &TextStyle::new(16.0, Color::BLACK).with_line_height(40.0),
            None,
        );
        assert_eq!(fixed.lines().len(), 2);
        for line in fixed.lines() {
            assert!((line.height() - 40.0).abs() < f32::EPSILON);
        }
        assert!((fixed.size().height() - 80.0).abs() < f32::EPSILON);
        assert!(fixed.lines()[0].baseline() > natural.lines()[0].baseline());
        assert!(
            (fixed.lines()[1].baseline() - fixed.lines()[0].baseline() - 40.0).abs() < f32::EPSILON
        );

        let factor = shaper.layout(
            "a",
            &TextStyle::new(16.0, Color::BLACK).with_line_height_factor(2.0),
            None,
        );
        assert!((factor.lines()[0].height() - 32.0).abs() < 0.01);
    }

    #[test]
    fn letter_spacing_widens_measurement_and_wrapping() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let plain = shaper.layout("aaaa", &TextStyle::new(16.0, Color::BLACK), None);
        let spaced = shaper.layout(
            "aaaa",
            &TextStyle::new(16.0, Color::BLACK).with_letter_spacing(2.0),
            None,
        );
        assert!(
            (spaced.size().width() - plain.size().width() - 8.0).abs() < 0.01,
            "four clusters gain four gaps"
        );
        let wrapped_plain = shaper.layout(
            "aa aa aa aa",
            &TextStyle::new(16.0, Color::BLACK),
            Some(40.0),
        );
        let wrapped_spaced = shaper.layout(
            "aa aa aa aa",
            &TextStyle::new(16.0, Color::BLACK).with_letter_spacing(3.0),
            Some(40.0),
        );
        assert!(wrapped_spaced.lines().len() > wrapped_plain.lines().len());
    }

    #[test]
    fn tracking_tokens_scale_with_font_size() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let plain16 = shaper.layout("aaaa", &TextStyle::new(16.0, Color::BLACK), None);
        let wide16 = shaper.layout(
            "aaaa",
            &TextStyle::new(16.0, Color::BLACK).with_tracking(Tracking::Wide),
            None,
        );
        // +5% of 16 = 0.8 per cluster, four clusters gain four gaps.
        assert!(
            (wide16.size().width() - plain16.size().width() - 4.0 * 0.8).abs() < 0.01,
            "wide tracking adds half a pixel per cluster at 16px"
        );
        let tight16 = shaper.layout(
            "aaaa",
            &TextStyle::new(16.0, Color::BLACK).with_tracking(Tracking::Tight),
            None,
        );
        assert!(
            (plain16.size().width() - tight16.size().width() - 4.0 * 0.32).abs() < 0.01,
            "tight tracking removes 2% per cluster"
        );
        // The token is em-relative: doubling the size doubles the gap.
        let plain32 = shaper.layout("aaaa", &TextStyle::new(32.0, Color::BLACK), None);
        let wide32 = shaper.layout(
            "aaaa",
            &TextStyle::new(32.0, Color::BLACK).with_tracking(Tracking::Wide),
            None,
        );
        assert!(
            (wide32.size().width() - plain32.size().width() - 4.0 * 1.6).abs() < 0.01,
            "the same token widens proportionally at 32px"
        );
    }

    #[test]
    fn tracking_adds_to_explicit_letter_spacing() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let plain = shaper.layout("aaaa", &TextStyle::new(16.0, Color::BLACK), None);
        let combined = shaper.layout(
            "aaaa",
            &TextStyle::new(16.0, Color::BLACK)
                .with_letter_spacing(1.0)
                .with_tracking(Tracking::Wide),
            None,
        );
        // 1.0 absolute + 0.8 token = 1.8 per cluster.
        assert!(
            (combined.size().width() - plain.size().width() - 4.0 * 1.8).abs() < 0.01,
            "the token composes additively with explicit spacing"
        );
    }

    #[test]
    fn tracking_normal_and_disabled_options_are_byte_identical() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let plain = TextStyle::new(16.0, Color::BLACK);
        let explicit = plain
            .clone()
            .with_tracking(Tracking::Normal)
            .with_cap_height_centering(false)
            .with_grid_snap(false);
        assert_eq!(
            shaper.layout("alpha beta gamma", &plain, Some(60.0)),
            shaper.layout("alpha beta gamma", &explicit, Some(60.0))
        );
    }

    #[test]
    fn tracking_joins_the_layout_cache_key() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let text = "cache me";
        let normal = shaper.layout(text, &TextStyle::new(16.0, Color::BLACK), None);
        let wide = shaper.layout(
            text,
            &TextStyle::new(16.0, Color::BLACK).with_tracking(Tracking::Wide),
            None,
        );
        assert!(wide.size().width() > normal.size().width());
        assert_ne!(normal.identity(), wide.identity());
        // Returning to the normal token serves the original geometry, not the
        // wide entry: the token is part of the key.
        let again = shaper.layout(text, &TextStyle::new(16.0, Color::BLACK), None);
        assert_eq!(normal.identity(), again.identity());
        assert!((normal.size().width() - again.size().width()).abs() < f32::EPSILON);
    }

    #[test]
    fn cap_height_centering_raises_the_baseline_within_a_fixed_box() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let style = TextStyle::new(16.0, Color::BLACK);
        let ascent = shaper.layout("H", &style, None).lines()[0].ascent();
        let cap = FontFace::ubuntu_light()
            .cap_height(16.0)
            .expect("the bundled face carries an OS/2 cap height");
        let shift = ((ascent - cap) / 2.0).max(0.0);
        assert!(
            shift > 0.0,
            "the ascent reserves accent space above the caps"
        );

        let plain = shaper.layout("H", &style.clone().with_line_height(40.0), None);
        let centered = shaper.layout(
            "H",
            &style
                .clone()
                .with_line_height(40.0)
                .with_cap_height_centering(true),
            None,
        );
        assert!(
            (plain.lines()[0].baseline() - centered.lines()[0].baseline() - shift).abs() < 0.01,
            "the baseline rises by (ascent - cap) / 2"
        );
        // The box is unchanged; only the baseline moves.
        assert!((centered.lines()[0].height() - 40.0).abs() < f32::EPSILON);
        assert!((centered.size().height() - plain.size().height()).abs() < f32::EPSILON);
        assert!((centered.size().width() - plain.size().width()).abs() < f32::EPSILON);
    }

    #[test]
    fn cap_height_centering_also_shifts_the_natural_baseline() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let style = TextStyle::new(16.0, Color::BLACK);
        let ascent = shaper.layout("H", &style, None).lines()[0].ascent();
        let cap = FontFace::ubuntu_light()
            .cap_height(16.0)
            .expect("cap height");
        let plain = shaper.layout("H", &style, None);
        let centered = shaper.layout("H", &style.clone().with_cap_height_centering(true), None);
        let shift = ((ascent - cap) / 2.0).max(0.0);
        assert!(
            (plain.lines()[0].baseline() - centered.lines()[0].baseline() - shift).abs() < 0.01
        );
        // The natural line height is unchanged.
        assert!((centered.lines()[0].height() - plain.lines()[0].height()).abs() < f32::EPSILON);
    }

    #[test]
    fn grid_snap_rounds_line_boxes_to_the_four_pixel_grid() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let snap = |height: f32| -> f32 {
            shaper
                .layout(
                    "a",
                    &TextStyle::new(16.0, Color::BLACK)
                        .with_line_height(height)
                        .with_grid_snap(true),
                    None,
                )
                .lines()[0]
                .height()
        };
        assert!(
            (snap(30.0) - 32.0).abs() < f32::EPSILON,
            "ties round away from zero"
        );
        assert!((snap(33.0) - 32.0).abs() < f32::EPSILON);
        assert!((snap(35.0) - 36.0).abs() < f32::EPSILON);
        assert!(
            (snap(1.0) - 4.0).abs() < f32::EPSILON,
            "positive never below four"
        );
        assert!((snap(0.0) - 0.0).abs() < f32::EPSILON, "zero stays zero");
    }

    #[test]
    fn grid_snap_rounds_the_natural_line_height() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let style = TextStyle::new(16.0, Color::BLACK);
        let natural = shaper.layout("a", &style, None).lines()[0].height();
        let snapped = shaper
            .layout("a", &style.clone().with_grid_snap(true), None)
            .lines()[0]
            .height();
        let expected = ((natural / 4.0).round() * 4.0).max(4.0);
        assert!((snapped - expected).abs() < f32::EPSILON);
        assert!((snapped % 4.0).abs() < f32::EPSILON);
    }

    #[test]
    fn grid_snap_keeps_multi_line_rhythm_uniform() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let layout = shaper.layout(
            "a\nb\nc",
            &TextStyle::new(16.0, Color::BLACK)
                .with_line_height(30.0)
                .with_grid_snap(true),
            None,
        );
        for line in layout.lines() {
            assert!((line.height() - 32.0).abs() < f32::EPSILON);
        }
        assert!((layout.size().height() - 96.0).abs() < f32::EPSILON);
    }

    #[test]
    fn ellipsis_truncates_the_line_and_keeps_the_full_text() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let text = "abcdefghijklmnop";
        let layout = shaper.layout(
            text,
            &TextStyle::new(16.0, Color::BLACK).with_overflow(TextOverflow::Ellipsis),
            Some(60.0),
        );
        assert_eq!(
            layout.text(),
            text,
            "the source survives for copy and caret"
        );
        assert_eq!(layout.lines().len(), 1, "ellipsis stops wrapping");
        assert!((layout.size().width() - 60.0).abs() < f32::EPSILON);
        let last = layout.clusters().last().expect("visible clusters");
        assert!(
            last.source().is_empty(),
            "the ellipsis collapses onto the cut"
        );
        assert!(last.bounds().right() <= 60.01);
        assert!(layout.line_ranges()[0].end < text.len());
    }

    #[test]
    fn clip_drops_glyphs_beyond_the_wrap_width() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let layout = shaper.layout(
            "abcdefghijklmnop",
            &TextStyle::new(16.0, Color::BLACK).with_overflow(TextOverflow::Clip),
            Some(60.0),
        );
        assert_eq!(layout.lines().len(), 1);
        for run in layout.glyph_runs() {
            for glyph in run.glyphs() {
                assert!(glyph.pen().x < 60.0, "clipped glyph survived");
            }
        }
        for cluster in layout.clusters() {
            assert!(cluster.bounds().origin.x < 60.0);
        }
        assert!(layout.clusters().len() < 16, "the tail is dropped");
    }

    #[test]
    fn max_lines_limits_wrapping_and_ellipsizes_the_cut_line() {
        let shaper = FontdueTextShaper::ubuntu_light();
        let text = "one two three four five six seven";
        let style = TextStyle::new(16.0, Color::BLACK)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(2);
        let layout = shaper.layout(text, &style, Some(60.0));
        assert_eq!(layout.lines().len(), 2);
        assert!(
            layout
                .clusters()
                .iter()
                .any(|cluster| cluster.source().is_empty()),
            "the cut line ends with an ellipsis"
        );
        assert!(layout.line_ranges().last().expect("two lines").end < text.len());

        let clipped = shaper.layout(
            text,
            &TextStyle::new(16.0, Color::BLACK).with_max_lines(1),
            Some(60.0),
        );
        assert_eq!(clipped.lines().len(), 1);
        assert!(
            !clipped
                .clusters()
                .iter()
                .any(|cluster| cluster.source().is_empty()),
            "wrap mode cuts without a marker"
        );
    }

    #[test]
    fn typography_participates_in_the_cache_key() {
        let shaper = FontdueTextShaper::new(FontFace::ubuntu_light());
        let base = TextStyle::new(16.0, Color::BLACK);
        let left = shaper.layout("cache key", &base, Some(80.0));
        let center = shaper.layout(
            "cache key",
            &base.clone().with_align(TextAlign::Center),
            Some(80.0),
        );
        assert_ne!(left.identity(), center.identity());
        assert_eq!(shaper.cache_stats().entries, 2);
        let again = shaper.layout("cache key", &base.with_align(TextAlign::Center), Some(80.0));
        assert_eq!(center.identity(), again.identity());
        assert_eq!(shaper.cache_stats().hits, 1);
    }

    #[test]
    fn locale_changes_invalidate_cached_layouts_and_equal_writes_are_silent() {
        let mut shaper = FontdueTextShaper::new(FontFace::ubuntu_light());
        let style = TextStyle::new(16.0, Color::BLACK);
        assert_eq!(shaper.locale(), None);
        let before = shaper.layout("locale", &style, None);

        shaper.set_locale(Some("ja-JP"));
        assert_eq!(shaper.locale(), Some("ja-JP"));
        let japanese = shaper.layout("locale", &style, None);
        assert_ne!(
            before.identity(),
            japanese.identity(),
            "a locale change must not serve the previous geometry"
        );

        // Equal writes keep the cached layout and add no generation churn.
        let hits = shaper.cache_stats().hits;
        shaper.set_locale(Some("ja-JP"));
        let again = shaper.layout("locale", &style, None);
        assert_eq!(japanese.identity(), again.identity());
        assert_eq!(shaper.cache_stats().hits, hits + 1);

        // The invariant tag and empty strings restore locale-free shaping.
        shaper.set_locale(Some("und"));
        assert_eq!(shaper.locale(), None);
        shaper.set_locale(Some("  "));
        assert_eq!(shaper.locale(), None);
        shaper.set_locale(None);
        assert_eq!(shaper.locale(), None);
    }

    #[test]
    fn with_locale_builder_and_default_shaping_stay_consistent() {
        let style = TextStyle::new(16.0, Color::BLACK);
        let plain = FontdueTextShaper::ubuntu_light();
        let localized = FontdueTextShaper::ubuntu_light().with_locale("ja-JP");
        assert_eq!(localized.locale(), Some("ja-JP"));
        // Latin text without locale-sensitive features shapes identically;
        // the locale only opts into language-specific substitution.
        assert_eq!(
            plain.layout("Drawen", &style, None),
            localized.layout("Drawen", &style, None)
        );
        assert_ne!(plain, localized);
    }
}
