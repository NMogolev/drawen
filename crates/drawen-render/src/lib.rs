//! Backend-neutral display-list, paint, image, and text contracts for Drawen.
//!
//! Widgets paint into a [`PaintContext`], which records a [`DisplayList`] of
//! filled and rounded rectangles, borders, gradients, clips, transforms,
//! images, and pre-shaped text. Renderers execute that list without depending
//! on the widget tree.
//!
//! Text measurement and painting share one [`TextLayout`]: [`FontdueTextShaper`]
//! resolves [`Font`] requests through a [`FontDatabase`], shapes text with
//! `HarfRust`, applies bidirectional reordering and grapheme fallback, and exposes
//! line, caret, hit-testing, and selection geometry. The crate has no platform
//! or window dependency, so the same contracts work in headless tests.

mod bundled_fonts;
mod display_list;
mod easing;
mod elevation;
mod font;
mod gradient;
mod image;
mod paint;
mod path;
mod tessellate;
mod text;
mod text_bitmap;

pub use bundled_fonts::{BundledFontInfo, FontCategory, bundled_font_catalog};
pub use display_list::{
    BACKDROP_MAX_PASSES, BackdropFilter, BufferTransform, DamageRegion, DisplayCommand,
    DisplayList, DisplayListStats, FrameDamage, InsetShadow, MAX_DAMAGE_RECTS, TextureDrawOptions,
    TextureId, backdrop_passes,
};
pub use easing::{Easing, Progress, Spring, SpringMotion};
pub use elevation::{ShadowLayer, elevation_layers, elevation_reach};
pub use font::{
    DEFAULT_DPI, Font, FontDatabase, FontDescriptor, FontError, FontFace, FontFamily, FontMetrics,
    FontSize, FontStyle, FontWeight, GlyphBitmap, GlyphRasterCacheStats, SubpixelGlyphBitmap,
    SystemFallbackStats, quantize_subpixel,
};
pub use gradient::{Gradient, GradientKind, GradientSampler, GradientSpace, GradientStop};
pub use image::{RasterImage, RasterImageError};
pub use paint::{PaintContext, PaintTransition};
pub use path::{FillRule, ImageFilter, LineCap, LineJoin, Path, PathCommand, StrokeStyle};
pub use tessellate::{
    PATH_TESSELLATION_CACHE_BYTES, PathTessellationCache, PathTessellationCacheStats,
    TessellatedPath, tessellate_fill, tessellate_stroke,
};
pub use text::{
    FontdueTextShaper, GlyphRun, LineHeight, LineMetrics, PositionedGlyph, TextAlign, TextIcon,
    TextLayout, TextLayoutCacheStats, TextOverflow, TextShaper, TextSpan, TextStyle, Tracking,
};
pub use text_bitmap::{TextBitmapError, compose_text_bitmap};
