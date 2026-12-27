//! Font requests, face metadata, and deterministic font matching.
//!
//! The types in this module mirror the parts of Qt's font model that affect
//! layout: a font is a *request* (family preferences, size, weight, and style)
//! that a [`FontDatabase`] resolves to concrete [`FontFace`] resources. Text
//! shaping consumes the resolved faces, so measuring and painting always agree
//! on which font was selected.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    fmt,
    sync::{Arc, Mutex, OnceLock},
};

use ab_glyph::{Font as AbGlyphFont, FontVec, GlyphId, PxScale};
use fontdue::{Font as FontdueFont, FontSettings};
use harfrust::{FontRef, ShaperData};

/// The logical dots per inch used when a point size is resolved without an
/// explicit DPI value.
pub const DEFAULT_DPI: f32 = 96.0;

/// Entry cap for the shared glyph raster cache. Subpixel positioning keeps up
/// to 16 quarter-pixel phase variants per glyph-size pair, so the cap leaves
/// room for a full working set; the byte budget below still bounds memory.
const GLYPH_RASTER_CACHE_CAPACITY: usize = 2048;
const GLYPH_RASTER_CACHE_BYTE_BUDGET: usize = 2 * 1024 * 1024;
const SYSTEM_FACE_CACHE_CAPACITY: usize = 24;
/// Retained system-font file budget. System faces are whole font files (a CJK
/// face can weigh tens of megabytes), so the entry cap alone cannot bound
/// memory; the byte budget evicts cold faces first.
const SYSTEM_FACE_CACHE_BYTE_BUDGET: usize = 32 * 1024 * 1024;

/// A font family name.
///
/// Families are cheap to clone because the name is shared. Matching against a
/// [`FontDatabase`] is case-insensitive.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct FontFamily(Arc<str>);

impl FontFamily {
    /// Creates a family name from any string-like value.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self(Arc::from(name.into()))
    }

    /// Returns the family name as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for FontFamily {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl From<&str> for FontFamily {
    fn from(name: &str) -> Self {
        Self::new(name)
    }
}

impl From<String> for FontFamily {
    fn from(name: String) -> Self {
        Self(Arc::from(name))
    }
}

impl From<&String> for FontFamily {
    fn from(name: &String) -> Self {
        Self::new(name.as_str())
    }
}

impl AsRef<str> for FontFamily {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

/// A CSS-compatible numeric font weight.
///
/// Common values are available as constants such as [`Self::NORMAL`] and
/// [`Self::BOLD`]. Values from 100 through 900 are the interoperable range.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct FontWeight(u16);

impl FontWeight {
    /// Weight 100.
    pub const THIN: Self = Self(100);
    /// Weight 200.
    pub const EXTRA_LIGHT: Self = Self(200);
    /// Weight 300.
    pub const LIGHT: Self = Self(300);
    /// Weight 400.
    pub const NORMAL: Self = Self(400);
    /// Weight 500.
    pub const MEDIUM: Self = Self(500);
    /// Weight 600.
    pub const SEMI_BOLD: Self = Self(600);
    /// Weight 700.
    pub const BOLD: Self = Self(700);
    /// Weight 800.
    pub const EXTRA_BOLD: Self = Self(800);
    /// Weight 900.
    pub const BLACK: Self = Self(900);

    /// Creates a weight from a numeric value.
    ///
    /// Returns `None` outside the inclusive `1..=1000` range.
    #[must_use]
    pub const fn new(weight: u16) -> Option<Self> {
        if weight >= 1 && weight <= 1000 {
            Some(Self(weight))
        } else {
            None
        }
    }

    /// Returns the numeric weight.
    #[must_use]
    pub const fn value(self) -> u16 {
        self.0
    }

    /// Returns whether this weight is at least bold.
    #[must_use]
    pub const fn is_bold(self) -> bool {
        self.0 >= Self::BOLD.0
    }
}

impl Default for FontWeight {
    fn default() -> Self {
        Self::NORMAL
    }
}

/// The slant of a font face.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum FontStyle {
    /// Upright text.
    #[default]
    Normal,
    /// Cursive text with a dedicated italic face.
    Italic,
    /// Slanted text; some families provide an oblique face distinct from italic.
    Oblique,
}

impl FontStyle {
    /// Returns whether this style is slanted.
    #[must_use]
    pub const fn is_slanted(self) -> bool {
        matches!(self, Self::Italic | Self::Oblique)
    }
}

/// A requested font size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FontSize {
    /// A size in logical pixels.
    Pixels(f32),
    /// A size in typographic points. Resolved with [`FontSize::pixels_at`].
    Points(f32),
}

impl FontSize {
    /// Creates a size in logical pixels.
    #[must_use]
    pub const fn pixels(pixels: f32) -> Self {
        Self::Pixels(pixels)
    }

    /// Creates a size in typographic points.
    #[must_use]
    pub const fn points(points: f32) -> Self {
        Self::Points(points)
    }

    /// Resolves this size to logical pixels at `dpi`.
    ///
    /// Invalid or negative values resolve to zero rather than producing NaN
    /// geometry. A non-finite or non-positive `dpi` falls back to
    /// [`DEFAULT_DPI`].
    #[must_use]
    pub fn pixels_at(self, dpi: f32) -> f32 {
        let dpi = if dpi.is_finite() && dpi > 0.0 {
            dpi
        } else {
            DEFAULT_DPI
        };
        let pixels = match self {
            Self::Pixels(pixels) => pixels,
            Self::Points(points) => points * dpi / 72.0,
        };
        if pixels.is_finite() {
            pixels.max(0.0)
        } else {
            0.0
        }
    }

    /// Returns whether this size resolves to a positive pixel value at `dpi`.
    #[must_use]
    pub fn is_visible_at(self, dpi: f32) -> bool {
        self.pixels_at(dpi) > 0.0
    }
}

/// A font request, analogous to `QFont`.
///
/// A request lists family preferences in priority order. When no registered
/// face matches a requested family, the [`FontDatabase`] uses its default face
/// and then other registered faces as character fallbacks. This mirrors Qt's
/// behavior of never failing to produce a usable font when any font exists.
#[derive(Clone, Debug, PartialEq)]
pub struct Font {
    families: Vec<FontFamily>,
    size: FontSize,
    weight: FontWeight,
    style: FontStyle,
}

impl Font {
    /// Creates a font request using the default size, weight, and style.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a font request for `family` with the default size.
    #[must_use]
    pub fn from_family(family: impl Into<FontFamily>) -> Self {
        Self::new().with_family(family)
    }

    /// Creates a font request with a size in logical pixels.
    #[must_use]
    pub fn from_pixel_size(pixels: f32) -> Self {
        Self::new().with_pixel_size(pixels)
    }

    /// Creates a font request with a size in typographic points.
    #[must_use]
    pub fn from_point_size(points: f32) -> Self {
        Self::new().with_point_size(points)
    }

    /// Returns the family preferences in priority order.
    #[must_use]
    pub fn families(&self) -> &[FontFamily] {
        &self.families
    }

    /// Returns the first family preference, if any.
    #[must_use]
    pub fn family(&self) -> Option<&FontFamily> {
        self.families.first()
    }

    /// Replaces the family preferences with a single family.
    pub fn set_family(&mut self, family: impl Into<FontFamily>) {
        self.families.clear();
        self.families.push(family.into());
    }

    /// Replaces the family preferences.
    pub fn set_families(&mut self, families: impl IntoIterator<Item = FontFamily>) {
        self.families = families.into_iter().collect();
    }

    /// Appends a family preference if it is not already present.
    pub fn add_family(&mut self, family: impl Into<FontFamily>) {
        let family = family.into();
        if !self.families.contains(&family) {
            self.families.push(family);
        }
    }

    /// Returns this request with a single family preference.
    #[must_use]
    pub fn with_family(mut self, family: impl Into<FontFamily>) -> Self {
        self.set_family(family);
        self
    }

    /// Returns this request with the supplied family preferences.
    #[must_use]
    pub fn with_families(mut self, families: impl IntoIterator<Item = FontFamily>) -> Self {
        self.set_families(families);
        self
    }

    /// Returns the requested size.
    #[must_use]
    pub const fn size(&self) -> FontSize {
        self.size
    }

    /// Replaces the requested size.
    pub fn set_size(&mut self, size: FontSize) {
        self.size = size;
    }

    /// Replaces the requested size with logical pixels.
    pub fn set_pixel_size(&mut self, pixels: f32) {
        self.size = FontSize::Pixels(pixels);
    }

    /// Replaces the requested size with typographic points.
    pub fn set_point_size(&mut self, points: f32) {
        self.size = FontSize::Points(points);
    }

    /// Returns this request with the supplied size.
    #[must_use]
    pub fn with_size(mut self, size: FontSize) -> Self {
        self.size = size;
        self
    }

    /// Returns this request with a size in logical pixels.
    #[must_use]
    pub fn with_pixel_size(mut self, pixels: f32) -> Self {
        self.set_pixel_size(pixels);
        self
    }

    /// Returns this request with a size in typographic points.
    #[must_use]
    pub fn with_point_size(mut self, points: f32) -> Self {
        self.set_point_size(points);
        self
    }

    /// Resolves the requested size to logical pixels at `dpi`.
    #[must_use]
    pub fn pixel_size(&self, dpi: f32) -> f32 {
        self.size.pixels_at(dpi)
    }

    /// Returns the requested weight.
    #[must_use]
    pub const fn weight(&self) -> FontWeight {
        self.weight
    }

    /// Replaces the requested weight.
    pub fn set_weight(&mut self, weight: FontWeight) {
        self.weight = weight;
    }

    /// Returns this request with the supplied weight.
    #[must_use]
    pub fn with_weight(mut self, weight: FontWeight) -> Self {
        self.weight = weight;
        self
    }

    /// Returns the requested style.
    #[must_use]
    pub const fn style(&self) -> FontStyle {
        self.style
    }

    /// Replaces the requested style.
    pub fn set_style(&mut self, style: FontStyle) {
        self.style = style;
    }

    /// Returns this request with the supplied style.
    #[must_use]
    pub fn with_style(mut self, style: FontStyle) -> Self {
        self.style = style;
        self
    }
}

impl Default for Font {
    fn default() -> Self {
        Self {
            families: Vec::new(),
            size: FontSize::Pixels(14.0),
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
        }
    }
}

/// Metadata used by [`FontDatabase`] to match a concrete face.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FontDescriptor {
    family: FontFamily,
    weight: FontWeight,
    style: FontStyle,
}

impl FontDescriptor {
    /// Creates a descriptor for a face.
    #[must_use]
    pub fn new(family: impl Into<FontFamily>, weight: FontWeight, style: FontStyle) -> Self {
        Self {
            family: family.into(),
            weight,
            style,
        }
    }

    /// Returns the face's family.
    #[must_use]
    pub const fn family(&self) -> &FontFamily {
        &self.family
    }

    /// Returns the face's weight.
    #[must_use]
    pub const fn weight(&self) -> FontWeight {
        self.weight
    }

    /// Returns the face's style.
    #[must_use]
    pub const fn style(&self) -> FontStyle {
        self.style
    }
}

impl Default for FontDescriptor {
    fn default() -> Self {
        Self {
            family: FontFamily::new("Sans"),
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
        }
    }
}

/// An immutable font resource used by shaped glyph runs.
#[derive(Clone)]
pub struct FontFace {
    inner: FaceBackend,
    descriptor: FontDescriptor,
    data: Arc<[u8]>,
    index: u32,
    glyph_rasters: Arc<Mutex<GlyphRasterCache>>,
    /// Lazily initialized `HarfRust` shaping tables, shared across every clone of
    /// this face so `shape_font_run` does not re-parse OpenType tables per run.
    shaper_data: Arc<OnceLock<Option<ShaperData>>>,
    /// Whether this face was loaded by the lazy system fallback scan.
    system_fallback: bool,
}

/// How a face parses and rasterizes its glyphs.
///
/// Registered faces use `fontdue`, which parses every glyph outline up front:
/// fast to draw, but a CJK face can retain hundreds of megabytes of parsed
/// outlines. System fallback faces therefore use `ab_glyph`, which keeps only
/// the file bytes and outlines one glyph at a time, so a bounded face cache
/// really bounds memory.
#[derive(Clone)]
enum FaceBackend {
    Fontdue(Arc<FontdueFont>),
    Lazy(Arc<LazyFace>),
}

/// A lazily parsed system face: file bytes plus a content hash for identity.
struct LazyFace {
    font: FontVec,
    hash: u64,
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct GlyphRasterKey {
    glyph_id: u16,
    font_size: u32,
    /// `u8::MAX` for the plain raster, otherwise the packed quarter-pixel
    /// subpixel phase (`x | y << 2`) of a positioned raster.
    variant: u8,
}

#[derive(Default)]
struct GlyphRasterCache {
    entries: HashMap<GlyphRasterKey, Arc<GlyphBitmap>>,
    subpixel_entries: HashMap<GlyphRasterKey, Arc<SubpixelGlyphBitmap>>,
    insertion_order: VecDeque<GlyphRasterKey>,
    bytes: usize,
}

impl FontFace {
    /// Parses a TrueType or OpenType font from its complete binary contents.
    ///
    /// The face family is taken from the font's full name when available, with
    /// normal weight and style. Use [`Self::from_bytes_with_descriptor`] to
    /// register a family, weight, and style explicitly.
    ///
    /// # Errors
    ///
    /// Returns [`FontError`] when `bytes` do not contain a supported font.
    pub fn from_bytes(bytes: impl Into<Vec<u8>>) -> Result<Self, FontError> {
        Self::from_bytes_with_index(bytes, 0)
    }

    /// Parses one face from a font collection and infers its family name.
    ///
    /// `index` selects a face inside a TrueType/OpenType collection (`.ttc`).
    /// Plain font files use index `0`. Use
    /// [`Self::from_bytes_with_descriptor_and_index`] to register a family,
    /// weight, and style explicitly.
    ///
    /// # Errors
    ///
    /// Returns [`FontError`] when `bytes` do not contain a supported font or
    /// the collection does not contain `index`.
    pub fn from_bytes_with_index(bytes: impl Into<Vec<u8>>, index: u32) -> Result<Self, FontError> {
        let data: Vec<u8> = bytes.into();
        let font = parse_font(&data, index)?;
        let family = font
            .name()
            .map_or_else(|| FontFamily::new("Sans"), FontFamily::new);
        let descriptor = FontDescriptor::new(family, FontWeight::NORMAL, FontStyle::Normal);
        Ok(Self::from_parts(font, descriptor, data, index))
    }

    /// Parses a font and registers it under an explicit descriptor.
    ///
    /// # Errors
    ///
    /// Returns [`FontError`] when `bytes` do not contain a supported font.
    pub fn from_bytes_with_descriptor(
        bytes: impl Into<Vec<u8>>,
        descriptor: FontDescriptor,
    ) -> Result<Self, FontError> {
        Self::from_bytes_with_descriptor_and_index(bytes, descriptor, 0)
    }

    /// Parses one face from a font collection under an explicit descriptor.
    ///
    /// # Errors
    ///
    /// Returns [`FontError`] when `bytes` do not contain a supported font or
    /// the collection does not contain `index`.
    pub fn from_bytes_with_descriptor_and_index(
        bytes: impl Into<Vec<u8>>,
        descriptor: FontDescriptor,
        index: u32,
    ) -> Result<Self, FontError> {
        let data: Vec<u8> = bytes.into();
        let font = parse_font(&data, index)?;
        Ok(Self::from_parts(font, descriptor, data, index))
    }

    fn from_parts(
        font: FontdueFont,
        descriptor: FontDescriptor,
        data: Vec<u8>,
        index: u32,
    ) -> Self {
        Self {
            inner: FaceBackend::Fontdue(Arc::new(font)),
            descriptor,
            data: Arc::from(data),
            index,
            glyph_rasters: Arc::new(Mutex::new(GlyphRasterCache::default())),
            shaper_data: Arc::new(OnceLock::new()),
            system_fallback: false,
        }
    }

    /// Parses one system fallback face without eager glyph-outline loading.
    ///
    /// The face retains only the font file bytes; outlines are parsed and
    /// rasterized one glyph at a time. This keeps whole CJK files affordable
    /// in the bounded fallback cache.
    pub(crate) fn lazy_from_bytes_with_descriptor(
        bytes: Vec<u8>,
        descriptor: FontDescriptor,
        index: u32,
    ) -> Result<Self, FontError> {
        let font = FontVec::try_from_vec_and_index(bytes, index)
            .map_err(|_| FontError("unsupported system font"))?;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hasher::write(&mut hasher, font.as_slice());
        let hash = std::hash::Hasher::finish(&hasher);
        Ok(Self {
            inner: FaceBackend::Lazy(Arc::new(LazyFace { font, hash })),
            descriptor,
            data: empty_font_data(),
            index,
            glyph_rasters: Arc::new(Mutex::new(GlyphRasterCache::default())),
            shaper_data: Arc::new(OnceLock::new()),
            system_fallback: false,
        })
    }

    /// Marks the face as loaded by the lazy system fallback scan.
    pub(crate) fn into_system_fallback(mut self) -> Self {
        self.system_fallback = true;
        self
    }

    /// Whether this face was loaded by the lazy system fallback scan.
    pub(crate) const fn is_system_fallback(&self) -> bool {
        self.system_fallback
    }

    /// Returns this face's lazily cached `HarfRust` [`ShaperData`], building it
    /// once from the underlying font bytes on first use.
    pub(crate) fn shaper_data(&self) -> Option<&ShaperData> {
        self.shaper_data
            .get_or_init(|| {
                FontRef::from_index(&self.data, self.index)
                    .ok()
                    .map(|font_ref| ShaperData::new(&font_ref))
            })
            .as_ref()
    }

    /// Returns a compact identity key `(content_hash, collection_index)`
    /// matching [`Self::same_face`] in O(1).
    fn identity_key(&self) -> (u64, u32) {
        (self.content_hash(), self.index)
    }

    /// Returns Drawen's bundled Ubuntu Light font.
    ///
    /// The font is licensed under the Ubuntu Font Licence 1.0; its full text is
    /// included alongside the font asset in this crate.
    ///
    /// # Panics
    ///
    /// Panics if the bundled font asset is corrupt. This is a build-time
    /// invariant maintained with the crate source.
    #[must_use]
    pub fn ubuntu_light() -> Self {
        static UBUNTU_LIGHT: OnceLock<FontFace> = OnceLock::new();

        UBUNTU_LIGHT
            .get_or_init(|| {
                Self::from_bytes_with_descriptor(
                    include_bytes!("../assets/Ubuntu-Light.ttf").as_slice(),
                    FontDescriptor::new("Ubuntu", FontWeight::LIGHT, FontStyle::Normal),
                )
                .expect("the bundled Ubuntu Light font must be valid")
            })
            .clone()
    }

    /// Returns Drawen's bundled Ubuntu Regular font.
    ///
    /// This is the default face of [`FontDatabase::bundled`], so unqualified
    /// text requests shape at normal weight instead of falling back to Light.
    /// The font is licensed under the Ubuntu Font Licence 1.0; its full text is
    /// included alongside the font asset in this crate.
    ///
    /// # Panics
    ///
    /// Panics if the bundled font asset is corrupt. This is a build-time
    /// invariant maintained with the crate source.
    #[must_use]
    pub fn ubuntu_regular() -> Self {
        static UBUNTU_REGULAR: OnceLock<FontFace> = OnceLock::new();

        UBUNTU_REGULAR
            .get_or_init(|| {
                Self::from_bytes_with_descriptor(
                    include_bytes!("../assets/Ubuntu-Regular.ttf").as_slice(),
                    FontDescriptor::new("Ubuntu", FontWeight::NORMAL, FontStyle::Normal),
                )
                .expect("the bundled Ubuntu Regular font must be valid")
            })
            .clone()
    }

    /// Returns Drawen's bundled Ubuntu Medium font.
    ///
    /// Registered at weight 500, it serves medium and semibold requests as the
    /// closest available face. The font is licensed under the Ubuntu Font
    /// Licence 1.0; its full text is included alongside the font asset in this
    /// crate.
    ///
    /// # Panics
    ///
    /// Panics if the bundled font asset is corrupt. This is a build-time
    /// invariant maintained with the crate source.
    #[must_use]
    pub fn ubuntu_medium() -> Self {
        static UBUNTU_MEDIUM: OnceLock<FontFace> = OnceLock::new();

        UBUNTU_MEDIUM
            .get_or_init(|| {
                Self::from_bytes_with_descriptor(
                    include_bytes!("../assets/Ubuntu-Medium.ttf").as_slice(),
                    FontDescriptor::new("Ubuntu", FontWeight::MEDIUM, FontStyle::Normal),
                )
                .expect("the bundled Ubuntu Medium font must be valid")
            })
            .clone()
    }

    /// Returns Drawen's bundled Ubuntu Bold font.
    ///
    /// The font is licensed under the Ubuntu Font Licence 1.0; its full text is
    /// included alongside the font asset in this crate.
    ///
    /// # Panics
    ///
    /// Panics if the bundled font asset is corrupt. This is a build-time
    /// invariant maintained with the crate source.
    #[must_use]
    pub fn ubuntu_bold() -> Self {
        static UBUNTU_BOLD: OnceLock<FontFace> = OnceLock::new();

        UBUNTU_BOLD
            .get_or_init(|| {
                Self::from_bytes_with_descriptor(
                    include_bytes!("../assets/Ubuntu-Bold.ttf").as_slice(),
                    FontDescriptor::new("Ubuntu", FontWeight::BOLD, FontStyle::Normal),
                )
                .expect("the bundled Ubuntu Bold font must be valid")
            })
            .clone()
    }

    /// Returns the face's registration metadata.
    #[must_use]
    pub const fn descriptor(&self) -> &FontDescriptor {
        &self.descriptor
    }

    /// Returns the face's family.
    #[must_use]
    pub const fn family(&self) -> &FontFamily {
        self.descriptor.family()
    }

    /// Returns the face's weight.
    #[must_use]
    pub const fn weight(&self) -> FontWeight {
        self.descriptor.weight()
    }

    /// Returns the face's style.
    #[must_use]
    pub const fn style(&self) -> FontStyle {
        self.descriptor.style()
    }

    /// Returns the face index inside its source font collection.
    ///
    /// This is `0` for ordinary single-face files.
    #[must_use]
    pub const fn index(&self) -> u32 {
        self.index
    }

    /// Returns the number of font file bytes this face retains.
    ///
    /// Fallback faces keep their complete source bytes so they can be
    /// re-rasterized at any size; this exposes that cost for diagnostics.
    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.data().len()
    }

    /// Returns whether this face contains a glyph for `character`.
    #[must_use]
    pub fn has_glyph(&self, character: char) -> bool {
        match &self.inner {
            FaceBackend::Fontdue(font) => font.has_glyph(character),
            FaceBackend::Lazy(lazy) => lazy.font.glyph_id(character) != GlyphId(0),
        }
    }

    /// Returns the glyph identifier for `character`, or `0` when uncovered.
    #[cfg(test)]
    pub(crate) fn lookup_glyph_index(&self, character: char) -> u16 {
        match &self.inner {
            FaceBackend::Fontdue(font) => font.lookup_glyph_index(character),
            FaceBackend::Lazy(lazy) => lazy.font.glyph_id(character).0,
        }
    }

    /// Rasterizes one glyph to an 8-bit coverage bitmap.
    #[must_use]
    pub fn rasterize(&self, glyph_id: u16, font_size: f32) -> GlyphBitmap {
        self.rasterize_cached(glyph_id, font_size).as_ref().clone()
    }

    /// Rasterizes one glyph and shares the cached coverage bitmap between
    /// repeated draws at the same physical pixel size.
    ///
    /// The cache is shared by cloned handles for this font face and retains up
    /// to 2048 glyph-size-phase variants within a 2 MiB coverage budget,
    /// whichever limit is reached first. Oldest entries are evicted so
    /// arbitrary text or scale changes cannot grow renderer memory without
    /// limit.
    #[must_use]
    pub fn rasterize_cached(&self, glyph_id: u16, font_size: f32) -> Arc<GlyphBitmap> {
        let key = GlyphRasterKey {
            glyph_id,
            font_size: font_size.to_bits(),
            variant: u8::MAX,
        };
        let mut cache = self
            .glyph_rasters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(bitmap) = cache.entries.get(&key) {
            return Arc::clone(bitmap);
        }
        let bitmap = Arc::new(self.rasterize_uncached(glyph_id, font_size));
        let bytes = bitmap.coverage.len();
        while !cache.insertion_order.is_empty()
            && (cache.entries.len() + cache.subpixel_entries.len() >= GLYPH_RASTER_CACHE_CAPACITY
                || cache.bytes.saturating_add(bytes) > GLYPH_RASTER_CACHE_BYTE_BUDGET)
        {
            if let Some(oldest) = cache.insertion_order.pop_front() {
                if let Some(evicted) = cache.entries.remove(&oldest) {
                    cache.bytes = cache.bytes.saturating_sub(evicted.coverage.len());
                }
                if let Some(evicted) = cache.subpixel_entries.remove(&oldest) {
                    cache.bytes = cache.bytes.saturating_sub(evicted.bitmap.coverage.len());
                }
            }
        }
        cache.bytes = cache.bytes.saturating_add(bytes);
        cache.insertion_order.push_back(key);
        cache.entries.insert(key, Arc::clone(&bitmap));
        bitmap
    }

    /// Rasterizes one glyph with a quarter-pixel subpixel phase baked into the
    /// coverage, for crisp text at fractional physical positions.
    ///
    /// `phase_x`/`phase_y` are in quarter-pixel units (`0..=3`); the outline is
    /// rasterized at that fractional offset, so the returned bitmap composes
    /// 1:1 onto the integer pixel grid without a second antialiasing pass.
    /// [`SubpixelGlyphBitmap::offset_x`]/[`SubpixelGlyphBitmap::offset_y`] give
    /// the bitmap's integer offset from the floored physical pen position.
    ///
    /// Both backends rasterize through `ab_glyph`, which positions outlines at
    /// subpixel accuracy; `fontdue`'s public API cannot shift an outline. For
    /// registered (`fontdue`) faces a borrowed `ab_glyph` face is parsed over
    /// the already-retained file bytes on a cache miss, so no extra font memory
    /// is retained. Entries share the bounded raster cache with
    /// [`Self::rasterize_cached`], keyed by glyph, size, and phase.
    #[must_use]
    pub fn rasterize_cached_subpixel(
        &self,
        glyph_id: u16,
        font_size: f32,
        phase_x: u8,
        phase_y: u8,
    ) -> Arc<SubpixelGlyphBitmap> {
        let key = GlyphRasterKey {
            glyph_id,
            font_size: font_size.to_bits(),
            variant: (phase_x & 3) | ((phase_y & 3) << 2),
        };
        let mut cache = self
            .glyph_rasters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(bitmap) = cache.subpixel_entries.get(&key) {
            return Arc::clone(bitmap);
        }
        let bitmap =
            Arc::new(self.rasterize_subpixel_uncached(glyph_id, font_size, phase_x, phase_y));
        let bytes = bitmap.bitmap.coverage.len();
        while !cache.insertion_order.is_empty()
            && (cache.entries.len() + cache.subpixel_entries.len() >= GLYPH_RASTER_CACHE_CAPACITY
                || cache.bytes.saturating_add(bytes) > GLYPH_RASTER_CACHE_BYTE_BUDGET)
        {
            if let Some(oldest) = cache.insertion_order.pop_front() {
                if let Some(evicted) = cache.entries.remove(&oldest) {
                    cache.bytes = cache.bytes.saturating_sub(evicted.coverage.len());
                }
                if let Some(evicted) = cache.subpixel_entries.remove(&oldest) {
                    cache.bytes = cache.bytes.saturating_sub(evicted.bitmap.coverage.len());
                }
            }
        }
        cache.bytes = cache.bytes.saturating_add(bytes);
        cache.insertion_order.push_back(key);
        cache.subpixel_entries.insert(key, Arc::clone(&bitmap));
        bitmap
    }

    /// Rasterizes one glyph at a quarter-pixel phase without touching the
    /// shared raster cache.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn rasterize_subpixel_uncached(
        &self,
        glyph_id: u16,
        font_size: f32,
        phase_x: u8,
        phase_y: u8,
    ) -> SubpixelGlyphBitmap {
        let position =
            ab_glyph::point(f32::from(phase_x & 3) * 0.25, f32::from(phase_y & 3) * 0.25);
        let outlined = match &self.inner {
            FaceBackend::Lazy(lazy) => outlined_at(&lazy.font, glyph_id, font_size, position),
            FaceBackend::Fontdue(_) => {
                ab_glyph::FontRef::try_from_slice_and_index(&self.data, self.index)
                    .ok()
                    .and_then(|font| outlined_at(&font, glyph_id, font_size, position))
            }
        };
        let Some(outlined) = outlined else {
            return SubpixelGlyphBitmap {
                bitmap: GlyphBitmap {
                    width: 0,
                    height: 0,
                    coverage: Vec::new(),
                },
                offset_x: 0,
                offset_y: 0,
            };
        };
        let bounds = outlined.px_bounds();
        let width = bounds.width() as usize;
        let height = bounds.height() as usize;
        let mut coverage = vec![0u8; width.saturating_mul(height)];
        if width > 0 && height > 0 {
            outlined.draw(|x, y, value| {
                let clamped = value.clamp(0.0, 1.0);
                let byte = (clamped * 255.0).round() as u8;
                coverage[y as usize * width + x as usize] = byte;
            });
        }
        SubpixelGlyphBitmap {
            bitmap: GlyphBitmap {
                width,
                height,
                coverage,
            },
            offset_x: bounds.min.x as i32,
            offset_y: bounds.min.y as i32,
        }
    }

    /// Rasterizes one glyph without touching the shared raster cache.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn rasterize_uncached(&self, glyph_id: u16, font_size: f32) -> GlyphBitmap {
        match &self.inner {
            FaceBackend::Fontdue(font) => {
                let (metrics, coverage) = font.rasterize_indexed(glyph_id, font_size);
                GlyphBitmap {
                    width: metrics.width,
                    height: metrics.height,
                    coverage,
                }
            }
            FaceBackend::Lazy(lazy) => {
                let Some(outlined) = lazy_outlined(&lazy.font, glyph_id, font_size) else {
                    return GlyphBitmap {
                        width: 0,
                        height: 0,
                        coverage: Vec::new(),
                    };
                };
                let bounds = outlined.px_bounds();
                let width = bounds.width() as usize;
                let height = bounds.height() as usize;
                let mut coverage = vec![0u8; width.saturating_mul(height)];
                if width > 0 && height > 0 {
                    outlined.draw(|x, y, value| {
                        let clamped = value.clamp(0.0, 1.0);
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        let byte = (clamped * 255.0).round() as u8;
                        coverage[y as usize * width + x as usize] = byte;
                    });
                }
                GlyphBitmap {
                    width,
                    height,
                    coverage,
                }
            }
        }
    }

    /// Returns the pixel bounds of one rasterized glyph in the shaper's
    /// coordinate convention: `xmin` offsets the bitmap left of the pen,
    /// `ymin` offsets its bottom below the baseline (negative upwards).
    ///
    /// The bounds always match [`Self::rasterize_cached`] for the same glyph
    /// and size, so shaping and painting place the bitmap identically. The
    /// coverage folds the fractional part of the bounds into its edge texels
    /// (`fontdue`'s internal subpixel offset, `ab_glyph`'s antialiased edges);
    /// `ink_height` exposes the true fractional ink height. Executors that
    /// compose on the physical pixel grid use
    /// [`Self::rasterize_cached_subpixel`] instead, which bakes an explicit
    /// quarter-pixel phase into the coverage.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub(crate) fn raster_bounds(&self, glyph_id: u16, font_size: f32) -> GlyphRasterBounds {
        match &self.inner {
            FaceBackend::Fontdue(font) => {
                let metrics = font.metrics_indexed(glyph_id, font_size);
                GlyphRasterBounds {
                    xmin: metrics.bounds.xmin,
                    ymin: metrics.bounds.ymin,
                    width: metrics.width,
                    height: metrics.height,
                    ink_height: metrics.bounds.height,
                }
            }
            FaceBackend::Lazy(lazy) => {
                let Some(outlined) = lazy_outlined(&lazy.font, glyph_id, font_size) else {
                    return GlyphRasterBounds {
                        xmin: 0.0,
                        ymin: 0.0,
                        width: 0,
                        height: 0,
                        ink_height: 0.0,
                    };
                };
                let bounds = outlined.px_bounds();
                GlyphRasterBounds {
                    xmin: bounds.min.x,
                    ymin: -bounds.max.y,
                    width: bounds.width() as usize,
                    height: bounds.height() as usize,
                    ink_height: bounds.height(),
                }
            }
        }
    }

    /// Returns a snapshot of this face's shared glyph raster cache.
    ///
    /// Use it to watch how many glyph-size-phase variants are retained and how
    /// many coverage bytes they cost before tuning text sizes or scale factors.
    #[must_use]
    pub fn raster_cache_stats(&self) -> GlyphRasterCacheStats {
        let cache = self
            .glyph_rasters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        GlyphRasterCacheStats {
            entries: cache.entries.len() + cache.subpixel_entries.len(),
            retained_bytes: cache.bytes,
        }
    }

    /// Returns the horizontal line metrics for `font_size` logical pixels.
    ///
    /// Returns `None` for a non-positive or non-finite size, or when the font
    /// does not provide horizontal line metrics.
    #[must_use]
    pub fn metrics(&self, font_size: f32) -> Option<FontMetrics> {
        if !font_size.is_finite() || font_size <= 0.0 {
            return None;
        }
        match &self.inner {
            FaceBackend::Fontdue(font) => {
                font.horizontal_line_metrics(font_size)
                    .map(|metrics| FontMetrics {
                        ascent: metrics.ascent,
                        descent: -metrics.descent,
                        leading: metrics.line_gap,
                        height: metrics.new_line_size,
                    })
            }
            FaceBackend::Lazy(lazy) => {
                let units = lazy.font.units_per_em()?;
                let scale = font_size / units;
                let ascent = lazy.font.ascent_unscaled() * scale;
                let descent = lazy.font.descent_unscaled() * scale;
                let leading = lazy.font.line_gap_unscaled() * scale;
                Some(FontMetrics {
                    ascent,
                    descent: -descent,
                    leading,
                    height: ascent - descent + leading,
                })
            }
        }
    }

    /// Returns the face's cap height at `font_size` logical pixels.
    ///
    /// The value is the OS/2 table's `sCapHeight` scaled from font units to
    /// the requested em size — the height of a flat uppercase letter such as
    /// `H`, without the accent space the ascent reserves. Returns `None` for
    /// a non-positive or non-finite size, when the face cannot be parsed, or
    /// when the font carries no cap height (OS/2 before version 2). Optical
    /// centering uses it; [`Self::metrics`] remains the source of the line
    /// box. Parsing is zero-copy and only runs when a caller asks.
    #[must_use]
    pub fn cap_height(&self, font_size: f32) -> Option<f32> {
        if !font_size.is_finite() || font_size <= 0.0 {
            return None;
        }
        let face = ttf_parser::Face::parse(self.data(), self.index).ok()?;
        let cap = f32::from(face.tables().os2?.capital_height()?);
        let units = f32::from(face.units_per_em());
        if cap <= 0.0 || units <= 0.0 {
            return None;
        }
        Some(cap * font_size / units)
    }

    /// Returns whether both handles refer to the same face of the same file.
    fn same_face(&self, other: &Self) -> bool {
        self.index == other.index && self.content_hash() == other.content_hash()
    }

    /// Returns a stable identity hash for this font face (file content hash
    /// mixed with collection index) suitable for keying GPU glyph-atlas entries.
    #[must_use]
    pub fn identity(&self) -> u64 {
        self.content_hash() ^ u64::from(self.index).wrapping_mul(0x9e37_79b9_7f4a_7c15)
    }

    fn content_hash(&self) -> u64 {
        match &self.inner {
            FaceBackend::Fontdue(font) => font.file_hash() as u64,
            FaceBackend::Lazy(lazy) => lazy.hash,
        }
    }

    /// Returns the raw OpenType file used to build this face.
    ///
    /// Shaping consumes the same bytes so `HarfRust` and the raster backend
    /// always agree on the face's glyph identifiers and metrics.
    pub(crate) fn data(&self) -> &[u8] {
        match &self.inner {
            FaceBackend::Fontdue(_) => &self.data,
            FaceBackend::Lazy(lazy) => lazy.font.as_slice(),
        }
    }
}

/// Pixel bounds of one rasterized glyph; see [`FontFace::raster_bounds`].
pub(crate) struct GlyphRasterBounds {
    pub xmin: f32,
    pub ymin: f32,
    pub width: usize,
    pub height: usize,
    /// True fractional ink height, before the rasterizer's internal subpixel
    /// offset is folded into the canvas height.
    pub ink_height: f32,
}

/// Outlines one glyph of a lazy face at the origin, ready to rasterize.
fn lazy_outlined(font: &FontVec, glyph_id: u16, font_size: f32) -> Option<ab_glyph::OutlinedGlyph> {
    outlined_at(font, glyph_id, font_size, ab_glyph::point(0.0, 0.0))
}

/// Outlines one glyph at `font_size` em pixels and an explicit subpixel
/// position. `ab_glyph` folds the fractional position into the coverage, so
/// rasterizing at a quarter-pixel phase yields a bitmap that composes 1:1 on
/// the integer grid.
fn outlined_at(
    font: &impl AbGlyphFont,
    glyph_id: u16,
    font_size: f32,
    position: ab_glyph::Point,
) -> Option<ab_glyph::OutlinedGlyph> {
    if !font_size.is_finite() || font_size <= 0.0 {
        return None;
    }
    let units = font.units_per_em()?;
    let height = font.height_unscaled();
    if units <= 0.0 || height <= 0.0 {
        return None;
    }
    // ab_glyph scales by the font's line-box height, not by the em square.
    // Convert so `font_size` means em pixels, matching the fontdue backend.
    let glyph = ab_glyph::Glyph {
        id: GlyphId(glyph_id),
        scale: PxScale::from(font_size * height / units),
        position,
    };
    font.outline_glyph(glyph)
}

/// The shared empty byte buffer carried by lazy faces, whose file bytes live
/// inside the `ab_glyph` handle instead.
fn empty_font_data() -> Arc<[u8]> {
    static EMPTY: OnceLock<Arc<[u8]>> = OnceLock::new();
    Arc::clone(EMPTY.get_or_init(|| Arc::from(&[] as &[u8])))
}

impl fmt::Debug for FontFace {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FontFace")
            .field("descriptor", &self.descriptor)
            .field("index", &self.index)
            .field("name", &self.backend_name())
            .finish_non_exhaustive()
    }
}

impl FontFace {
    fn backend_name(&self) -> Option<&str> {
        match &self.inner {
            FaceBackend::Fontdue(font) => font.name(),
            FaceBackend::Lazy(_) => None,
        }
    }
}

impl PartialEq for FontFace {
    fn eq(&self, other: &Self) -> bool {
        self.descriptor == other.descriptor && self.same_face(other)
    }
}

fn parse_font(data: &[u8], index: u32) -> Result<FontdueFont, FontError> {
    FontdueFont::from_bytes(
        data,
        FontSettings {
            collection_index: index,
            ..FontSettings::default()
        },
    )
    .map_err(FontError)
}

/// A font parsing failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FontError(&'static str);

impl fmt::Display for FontError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "could not parse font: {}", self.0)
    }
}

impl std::error::Error for FontError {}

/// Horizontal metrics for one line of text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontMetrics {
    ascent: f32,
    descent: f32,
    leading: f32,
    height: f32,
}

impl FontMetrics {
    /// Returns the distance above the baseline reserved by the font.
    #[must_use]
    pub const fn ascent(self) -> f32 {
        self.ascent
    }

    /// Returns the distance below the baseline reserved by the font.
    #[must_use]
    pub const fn descent(self) -> f32 {
        self.descent
    }

    /// Returns the font-recommended gap between lines.
    #[must_use]
    pub const fn leading(self) -> f32 {
        self.leading
    }

    /// Returns the total line height.
    #[must_use]
    pub const fn height(self) -> f32 {
        self.height
    }

    /// Returns ascent plus descent plus leading.
    #[must_use]
    pub fn line_spacing(self) -> f32 {
        self.ascent + self.descent + self.leading
    }
}

/// A rasterized glyph's alpha coverage, arranged in row-major order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GlyphBitmap {
    width: usize,
    height: usize,
    coverage: Vec<u8>,
}

impl GlyphBitmap {
    /// Returns the bitmap width in pixels.
    #[must_use]
    pub const fn width(&self) -> usize {
        self.width
    }

    /// Returns the bitmap height in pixels.
    #[must_use]
    pub const fn height(&self) -> usize {
        self.height
    }

    /// Returns row-major 8-bit glyph coverage, from transparent to opaque.
    #[must_use]
    pub fn coverage(&self) -> &[u8] {
        &self.coverage
    }
}

/// A glyph rasterized with its subpixel phase baked into the coverage, ready
/// to compose 1:1 onto the integer pixel grid.
///
/// The offsets place the bitmap relative to the floored physical pen position
/// the phase was derived from: blit the coverage at
/// `(floor(pen_x) + offset_x, floor(pen_y) + offset_y)` in physical pixels.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubpixelGlyphBitmap {
    bitmap: GlyphBitmap,
    offset_x: i32,
    offset_y: i32,
}

impl SubpixelGlyphBitmap {
    /// Returns the bitmap width in pixels.
    #[must_use]
    pub const fn width(&self) -> usize {
        self.bitmap.width
    }

    /// Returns the bitmap height in pixels.
    #[must_use]
    pub const fn height(&self) -> usize {
        self.bitmap.height
    }

    /// Returns row-major 8-bit glyph coverage, from transparent to opaque.
    #[must_use]
    pub fn coverage(&self) -> &[u8] {
        self.bitmap.coverage()
    }

    /// Returns the bitmap's integer horizontal offset from the floored pen.
    #[must_use]
    pub const fn offset_x(&self) -> i32 {
        self.offset_x
    }

    /// Returns the bitmap's integer vertical offset from the floored pen.
    #[must_use]
    pub const fn offset_y(&self) -> i32 {
        self.offset_y
    }
}

/// Splits a physical coordinate into an integer pixel base and a quarter-pixel
/// subpixel phase (`0..=3`), rounding the fraction to the nearest quarter.
///
/// Executors derive the phase from the fractional physical pen position, bake
/// it into the glyph raster via [`FontFace::rasterize_cached_subpixel`], and
/// blit the result at the integer base. A fraction that rounds up to a whole
/// pixel carries into the base, so the phase never wraps.
#[must_use]
pub fn quantize_subpixel(coordinate: f32) -> (f32, u8) {
    let base = coordinate.floor();
    let quarter = ((coordinate - base) * 4.0).round();
    if quarter >= 4.0 {
        (base + 1.0, 0)
    } else {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        (base, quarter as u8)
    }
}

/// A snapshot of one font face's shared glyph raster cache.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GlyphRasterCacheStats {
    /// Number of glyph-size-phase variants currently retained.
    pub entries: usize,
    /// Total coverage bytes retained by the cached bitmaps.
    pub retained_bytes: usize,
}

/// A registry of font faces with Qt-style family and style matching.
///
/// Faces are matched case-insensitively by family. Within a family the closest
/// style and weight are selected; when no family matches, the database default
/// is used. Every registered face is also available as a per-character
/// fallback.
///
/// A database can additionally keep a lazy index of the operating system's
/// installed faces. Even the index is built on demand: the system scan runs
/// only when a character actually needs fallback, and individual faces are
/// parsed only when a character needs them. See
/// [`Self::discover_system_fallbacks`].
#[derive(Clone, Debug, Default)]
pub struct FontDatabase {
    faces: Arc<Vec<FontFace>>,
    default_face: Option<usize>,
    system: Option<Arc<SystemFallback>>,
}

/// The fallback switch whose system scan is deferred until the first
/// character the registered faces do not cover. Enabling fallback must not
/// pay for enumerating every installed font up front.
#[derive(Debug, Default)]
struct SystemFallback {
    discovered: OnceLock<Option<SystemFontSet>>,
}

/// A snapshot of the lazy system fallback caches, exposed for diagnostics.
///
/// Every counter is zero until the deferred system scan has run. The loaded
/// face count and byte total describe the face cache, bounded by both an entry
/// cap and a retained-byte budget; the coverage count describes the
/// per-character answer memo.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SystemFallbackStats {
    /// Number of installed faces indexed by the system scan.
    pub discovered_faces: usize,
    /// Number of parsed system faces currently retained.
    pub loaded_faces: usize,
    /// Total font file bytes retained by the loaded system faces.
    pub loaded_bytes: usize,
    /// Number of characters with a cached coverage answer.
    pub coverage_entries: usize,
}

impl PartialEq for FontDatabase {
    fn eq(&self, other: &Self) -> bool {
        self.faces == other.faces
            && self.default_face == other.default_face
            && self.system.is_some() == other.system.is_some()
    }
}

struct SystemFontSet {
    database: fontdb::Database,
    faces: Vec<SystemFace>,
    cache: Mutex<SystemFallbackCache>,
}

impl fmt::Debug for SystemFontSet {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SystemFontSet")
            .field("faces", &self.faces.len())
            .field("cached_faces", &self.lock_cache().loaded.len())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
struct SystemFace {
    id: fontdb::ID,
    family: FontFamily,
    family_key: String,
    weight: FontWeight,
    style: FontStyle,
}

#[derive(Debug, Default)]
struct SystemFallbackCache {
    loaded: HashMap<fontdb::ID, FontFace>,
    loaded_order: VecDeque<fontdb::ID>,
    loaded_bytes: usize,
    /// Coverage answers are keyed by `(char, weight, style, han)` so requests
    /// with distinct weights, styles, or Han locale preferences resolve
    /// independently. Non-Han characters normalize to `HanPreference::Default`.
    coverage: HashMap<(char, FontWeight, FontStyle, HanPreference), Option<fontdb::ID>>,
}

impl SystemFontSet {
    fn discover() -> Option<Self> {
        let mut database = fontdb::Database::new();
        database.load_system_fonts();
        let faces: Vec<SystemFace> = database
            .faces()
            .filter_map(|face| {
                let family = face
                    .families
                    .first()
                    .map_or_else(|| face.post_script_name.clone(), |(name, _)| name.clone());
                if family.is_empty() {
                    return None;
                }
                Some(SystemFace {
                    id: face.id,
                    family: FontFamily::new(family.clone()),
                    family_key: family.to_lowercase(),
                    weight: FontWeight::new(face.weight.0).unwrap_or(FontWeight::NORMAL),
                    style: system_style(face.style),
                })
            })
            .collect();
        if faces.is_empty() {
            return None;
        }
        Some(Self {
            database,
            faces,
            cache: Mutex::new(SystemFallbackCache::default()),
        })
    }

    fn face_for_char(
        &self,
        character: char,
        weight: FontWeight,
        style: FontStyle,
        han: HanPreference,
    ) -> Option<FontFace> {
        let group = script_group(character);
        let han = if group == ScriptGroup::Han {
            han
        } else {
            HanPreference::Default
        };
        let coverage_key = (character, weight, style, han);
        let cached = self.lock_cache().coverage.get(&coverage_key).copied();
        match cached {
            Some(Some(id)) => {
                if let Some(face) = self.loaded_face(id) {
                    return Some(face);
                }
                // The parsed face was evicted; fall through and load it again.
            }
            Some(None) => return None,
            None => {}
        }

        let mut order: Vec<usize> = (0..self.faces.len()).collect();
        order.sort_by_key(|&index| {
            let face = &self.faces[index];
            (
                family_script_score_for(&face.family_key, group, han),
                style_distance(face.style, style),
                weight_distance(face.weight, weight),
                index,
            )
        });

        let mut found = None;
        for index in order {
            let face = &self.faces[index];
            if let Some(loaded) = self.loaded_face(face.id) {
                if loaded.has_glyph(character) {
                    found = Some((face.id, loaded));
                    break;
                }
                continue;
            }
            // Probe coverage on the borrowed font data first. Copying and
            // parsing a multi-megabyte face only pays off when it actually
            // covers the character, so misses stay allocation-free.
            let covers = self
                .database
                .with_face_data(face.id, |data, face_index| {
                    ttf_parser::Face::parse(data, face_index)
                        .is_ok_and(|probe| probe.glyph_index(character).is_some())
                })
                .unwrap_or(false);
            if !covers {
                continue;
            }
            let Some((bytes, face_index)) = self
                .database
                .with_face_data(face.id, |data, index| (data.to_vec(), index))
            else {
                continue;
            };
            let descriptor = FontDescriptor::new(face.family.clone(), face.weight, face.style);
            let Ok(loaded) =
                FontFace::lazy_from_bytes_with_descriptor(bytes, descriptor, face_index)
            else {
                continue;
            };
            let loaded = loaded.into_system_fallback();
            self.store_loaded(face.id, loaded.clone());
            found = Some((face.id, loaded));
            break;
        }

        let mut cache = self.lock_cache();
        cache
            .coverage
            .insert(coverage_key, found.as_ref().map(|(id, _)| *id));
        drop(cache);
        found.map(|(_, face)| face)
    }

    fn loaded_face(&self, id: fontdb::ID) -> Option<FontFace> {
        let mut cache = self.lock_cache();
        let face = cache.loaded.get(&id).cloned()?;
        // Refresh recency so the byte budget evicts cold faces, not hot ones.
        if let Some(position) = cache.loaded_order.iter().position(|entry| *entry == id) {
            cache.loaded_order.remove(position);
            cache.loaded_order.push_back(id);
        }
        Some(face)
    }

    fn store_loaded(&self, id: fontdb::ID, face: FontFace) {
        self.store_loaded_budgeted(id, face, SYSTEM_FACE_CACHE_BYTE_BUDGET);
    }

    fn store_loaded_budgeted(&self, id: fontdb::ID, face: FontFace, byte_budget: usize) {
        let mut cache = self.lock_cache();
        let bytes = face.byte_len();
        if let Some(existing) = cache.loaded.get_mut(&id) {
            let previous = existing.byte_len();
            *existing = face;
            cache.loaded_bytes = cache
                .loaded_bytes
                .saturating_sub(previous)
                .saturating_add(bytes);
            return;
        }
        // Evict oldest faces until both limits accept the newcomer. At least
        // one face always stays: a single oversized CJK file must not make
        // fallback impossible, it just owns the whole budget until evicted.
        while cache.loaded.len() >= SYSTEM_FACE_CACHE_CAPACITY
            || (!cache.loaded.is_empty() && cache.loaded_bytes.saturating_add(bytes) > byte_budget)
        {
            let Some(oldest) = cache.loaded_order.pop_front() else {
                break;
            };
            if let Some(evicted) = cache.loaded.remove(&oldest) {
                cache.loaded_bytes = cache.loaded_bytes.saturating_sub(evicted.byte_len());
            }
        }
        cache.loaded_order.push_back(id);
        cache.loaded_bytes = cache.loaded_bytes.saturating_add(bytes);
        cache.loaded.insert(id, face);
    }

    fn lock_cache(&self) -> std::sync::MutexGuard<'_, SystemFallbackCache> {
        self.cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn system_style(style: fontdb::Style) -> FontStyle {
    match style {
        fontdb::Style::Normal => FontStyle::Normal,
        fontdb::Style::Italic => FontStyle::Italic,
        fontdb::Style::Oblique => FontStyle::Oblique,
    }
}

impl FontDatabase {
    /// Creates an empty database.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a database containing Drawen's bundled Ubuntu family.
    ///
    /// Regular is the default face; Medium, Bold, and Light are registered
    /// under the same `"Ubuntu"` family, so weight requests resolve to the
    /// closest bundled face instead of silently shaping everything in Light.
    #[must_use]
    pub fn bundled() -> Self {
        let mut database = Self::new();
        database.add_face(FontFace::ubuntu_regular());
        database.add_face(FontFace::ubuntu_medium());
        database.add_face(FontFace::ubuntu_bold());
        database.add_face(FontFace::ubuntu_light());
        database
    }

    /// Creates a database containing Drawen's bundled Ubuntu family plus every
    /// optional font pack enabled via Cargo features (`fonts-sans`,
    /// `fonts-serif`, `fonts-mono`, `fonts-display`, or `fonts-all`).
    ///
    /// Ubuntu Regular remains the default face so unqualified requests keep the
    /// same baseline metrics.
    #[must_use]
    pub fn with_all_bundled_fonts() -> Self {
        let mut database = Self::bundled();
        database.add_all_bundled_fonts();
        database
    }

    /// Registers every optional bundled font pack enabled via Cargo features,
    /// preserving existing faces and the current default selection.
    pub fn add_all_bundled_fonts(&mut self) {
        #[cfg(feature = "fonts-sans")]
        self.add_sans_fonts();
        #[cfg(feature = "fonts-serif")]
        self.add_serif_fonts();
        #[cfg(feature = "fonts-mono")]
        self.add_mono_fonts();
        #[cfg(feature = "fonts-display")]
        self.add_display_fonts();
    }

    /// Registers the bundled sans-serif font pack (20 families, static TTFs).
    ///
    /// Preserves existing faces and the current default selection.
    #[cfg(feature = "fonts-sans")]
    pub fn add_sans_fonts(&mut self) {
        crate::bundled_fonts::add_sans_fonts(self);
    }

    /// Registers the bundled serif font pack (13 families, static TTFs).
    ///
    /// Preserves existing faces and the current default selection.
    #[cfg(feature = "fonts-serif")]
    pub fn add_serif_fonts(&mut self) {
        crate::bundled_fonts::add_serif_fonts(self);
    }

    /// Registers the bundled monospace font pack (11 families, static TTFs).
    ///
    /// Preserves existing faces and the current default selection.
    #[cfg(feature = "fonts-mono")]
    pub fn add_mono_fonts(&mut self) {
        crate::bundled_fonts::add_mono_fonts(self);
    }

    /// Registers the bundled display and script font pack (14 families, static TTFs).
    ///
    /// Preserves existing faces and the current default selection.
    #[cfg(feature = "fonts-display")]
    pub fn add_display_fonts(&mut self) {
        crate::bundled_fonts::add_display_fonts(self);
    }

    /// Enumerates the operating system's installed fonts and registers the
    /// faces that Drawen can shape and rasterize.
    ///
    /// Enumeration is delegated to `fontdb`, which scans the platform's
    /// standard font directories without calling into a particular windowing
    /// toolkit. Every face of a font collection is registered with its
    /// collection index.
    ///
    /// The returned database uses the first discovered face as its default.
    /// Applications that want Drawen's deterministic bundled face should call
    /// [`Self::set_default_face`] afterwards.
    #[must_use]
    pub fn load_system_fonts() -> Self {
        let mut database = Self::new();
        database.discover_system_fonts();
        database
    }

    /// Adds every suitable installed system font to this database.
    ///
    /// Existing faces and the current default selection are preserved.
    pub fn discover_system_fonts(&mut self) {
        let mut system = fontdb::Database::new();
        system.load_system_fonts();
        for face in system.faces() {
            let Some(bytes) = system.with_face_data(face.id, |data, _| data.to_vec()) else {
                continue;
            };
            let family = face
                .families
                .first()
                .map_or_else(|| face.post_script_name.clone(), |(name, _)| name.clone());
            let weight = FontWeight::new(face.weight.0).unwrap_or(FontWeight::NORMAL);
            let descriptor = FontDescriptor::new(family, weight, system_style(face.style));
            let _ = self.add_font_with_index(descriptor, bytes, face.index);
        }
    }

    /// Enables lazy per-character fallback through the operating system's
    /// installed fonts.
    ///
    /// This call itself is cheap: the system scan is deferred until the first
    /// character the registered faces do not cover. Discovery then records
    /// family, weight, style, and collection index only; font files are opened
    /// and parsed on demand. Candidates are ranked by script, then by style
    /// and weight proximity, so common scripts resolve without touching
    /// unrelated fonts.
    ///
    /// Unlike [`Self::discover_system_fonts`], this does not change the
    /// registered faces or the default face.
    pub fn discover_system_fallbacks(&mut self) {
        self.system = Some(Arc::new(SystemFallback::default()));
    }

    /// Returns whether lazy system fallback is enabled.
    #[must_use]
    pub fn has_system_fallbacks(&self) -> bool {
        self.system.is_some()
    }

    /// Returns a lazily loaded system face that covers `character`.
    ///
    /// The first call runs the deferred system scan; the face is then cached
    /// for later calls. Returns `None` when system fallback is disabled, no
    /// installed face covers the character, or the system font cannot be
    /// parsed by Drawen's rasterizer.
    #[must_use]
    pub fn fallback_face(
        &self,
        character: char,
        weight: FontWeight,
        style: FontStyle,
    ) -> Option<FontFace> {
        self.fallback_face_with_locale(character, weight, style, None)
    }

    /// Resolves a system fallback face with a locale hint.
    ///
    /// The locale's primary language subtag selects the preferred flavor of
    /// Han unification: `zh` prefers Chinese faces, `ja` Japanese, `ko` Korean.
    /// Every other script ignores the hint, and coverage answers are memoized
    /// per preference so switching locales never serves a stale flavor.
    #[must_use]
    pub fn fallback_face_with_locale(
        &self,
        character: char,
        weight: FontWeight,
        style: FontStyle,
        locale: Option<&str>,
    ) -> Option<FontFace> {
        self.system
            .as_ref()?
            .discovered
            .get_or_init(SystemFontSet::discover)
            .as_ref()?
            .face_for_char(character, weight, style, HanPreference::from_locale(locale))
    }

    /// Returns a snapshot of the system fallback caches.
    ///
    /// Every counter is zero while fallback is disabled or the deferred system
    /// scan has not run yet. Use it to watch how many installed faces were
    /// indexed and how many font bytes the loaded faces retain.
    #[must_use]
    pub fn system_fallback_stats(&self) -> SystemFallbackStats {
        let Some(system) = &self.system else {
            return SystemFallbackStats::default();
        };
        let Some(Some(set)) = system.discovered.get() else {
            return SystemFallbackStats::default();
        };
        let cache = set.lock_cache();
        SystemFallbackStats {
            discovered_faces: set.faces.len(),
            loaded_faces: cache.loaded.len(),
            loaded_bytes: cache.loaded.values().map(FontFace::byte_len).sum(),
            coverage_entries: cache.coverage.len(),
        }
    }

    /// Creates a database whose default face is `face`.
    #[must_use]
    pub fn with_default(face: FontFace) -> Self {
        let mut database = Self::new();
        database.add_face(face);
        database
    }

    /// Registers `face` and returns its index.
    ///
    /// The first registered face becomes the default.
    pub fn add_face(&mut self, face: FontFace) -> usize {
        let faces = Arc::make_mut(&mut self.faces);
        let index = faces.len();
        faces.push(face);
        if self.default_face.is_none() {
            self.default_face = Some(index);
        }
        index
    }

    /// Parses and registers a face under `descriptor`.
    ///
    /// # Errors
    ///
    /// Returns [`FontError`] when `bytes` do not contain a supported font.
    pub fn add_font(
        &mut self,
        descriptor: FontDescriptor,
        bytes: impl Into<Vec<u8>>,
    ) -> Result<FontFace, FontError> {
        self.add_font_with_index(descriptor, bytes, 0)
    }

    /// Parses and registers one face of a font collection.
    ///
    /// `index` selects the face inside a TrueType/OpenType collection (`.ttc`).
    ///
    /// # Errors
    ///
    /// Returns [`FontError`] when `bytes` do not contain a supported font or
    /// the collection does not contain `index`.
    pub fn add_font_with_index(
        &mut self,
        descriptor: FontDescriptor,
        bytes: impl Into<Vec<u8>>,
        index: u32,
    ) -> Result<FontFace, FontError> {
        let face = FontFace::from_bytes_with_descriptor_and_index(bytes, descriptor, index)?;
        self.add_face(face.clone());
        Ok(face)
    }

    /// Returns the registered faces in insertion order.
    #[must_use]
    pub fn faces(&self) -> &[FontFace] {
        &self.faces
    }

    /// Returns the unique registered family names in insertion order.
    #[must_use]
    pub fn families(&self) -> Vec<&str> {
        let mut families = Vec::new();
        for face in self.faces.iter() {
            let name = face.family().as_str();
            if !families
                .iter()
                .any(|existing: &&str| existing.eq_ignore_ascii_case(name))
            {
                families.push(name);
            }
        }
        families
    }

    /// Returns the faces registered for `family`, case-insensitively.
    pub fn faces_for_family<'a>(
        &'a self,
        family: &'a str,
    ) -> impl Iterator<Item = &'a FontFace> + 'a {
        self.faces
            .iter()
            .filter(move |face| face.family().as_str().eq_ignore_ascii_case(family))
    }

    /// Returns the default face used when no family matches.
    #[must_use]
    pub fn default_face(&self) -> Option<&FontFace> {
        self.default_face.and_then(|index| self.faces.get(index))
    }

    /// Replaces the default face by index.
    ///
    /// Returns `false` when `index` does not name a registered face.
    pub fn set_default_face(&mut self, index: usize) -> bool {
        if index < self.faces.len() {
            self.default_face = Some(index);
            true
        } else {
            false
        }
    }

    /// Returns whether no faces are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.faces.is_empty()
    }

    /// Resolves `font` to an ordered list of faces.
    ///
    /// Requested families come first. When no family matched, the default
    /// face's family is re-matched against the requested weight and style, so
    /// an unqualified bold request selects the bundled bold face instead of
    /// silently shaping in the default weight. Every other registered face
    /// follows as a per-character fallback. The returned list is never empty
    /// when the database contains a face.
    #[must_use]
    pub fn resolve(&self, font: &Font) -> Vec<FontFace> {
        let mut resolved = Vec::with_capacity(self.faces.len());
        let mut seen = HashSet::with_capacity(self.faces.len());
        for family in font.families() {
            if let Some(face) = self.best_face(family, font.weight(), font.style()) {
                push_unique(&mut resolved, &mut seen, face);
            }
        }
        if resolved.is_empty()
            && let Some(default) = self.default_face()
        {
            let face = self
                .best_face(default.family(), font.weight(), font.style())
                .unwrap_or_else(|| default.clone());
            push_unique(&mut resolved, &mut seen, face);
        }
        for face in self.faces.iter() {
            push_unique(&mut resolved, &mut seen, face.clone());
        }
        resolved
    }

    /// Resolves `font` and extends the result with system fallback faces that
    /// cover characters missing from the registered faces.
    ///
    /// This is [`Self::resolve`] plus lazy coverage-driven fallback for the
    /// characters that actually occur in `text`. Characters that no installed
    /// face covers are left to the shaper's replacement policy.
    #[must_use]
    pub fn resolve_for_text(&self, font: &Font, text: &str) -> Vec<FontFace> {
        self.resolve_for_text_with_locale(font, text, None)
    }

    /// Resolves faces for `text` with a locale hint for Han unification.
    ///
    /// Identical to [`Self::resolve_for_text`] except that uncovered Han
    /// characters prefer the locale's flavor (Chinese for `zh`, Japanese for
    /// `ja`, Korean for `ko`) when ranking system fallback faces.
    #[must_use]
    pub fn resolve_for_text_with_locale(
        &self,
        font: &Font,
        text: &str,
        locale: Option<&str>,
    ) -> Vec<FontFace> {
        let mut faces = self.resolve(font);
        if self.system.is_none() {
            return faces;
        }

        let mut seen_missing = HashSet::<char>::new();
        let mut missing = Vec::<char>::new();
        for character in text.chars() {
            if is_ignorable_for_coverage(character) || seen_missing.contains(&character) {
                continue;
            }
            if faces.iter().any(|face| face.has_glyph(character)) {
                continue;
            }
            seen_missing.insert(character);
            missing.push(character);
        }
        if missing.is_empty() {
            return faces;
        }
        let mut seen_faces: HashSet<(u64, u32)> =
            faces.iter().map(FontFace::identity_key).collect();
        for character in missing {
            if let Some(face) =
                self.fallback_face_with_locale(character, font.weight(), font.style(), locale)
            {
                push_unique(&mut faces, &mut seen_faces, face);
            }
        }
        faces
    }

    fn best_face(
        &self,
        family: &FontFamily,
        weight: FontWeight,
        style: FontStyle,
    ) -> Option<FontFace> {
        self.faces
            .iter()
            .filter(|face| face.family().as_str().eq_ignore_ascii_case(family.as_str()))
            .min_by_key(|face| {
                (
                    style_distance(face.style(), style),
                    weight_distance(face.weight(), weight),
                )
            })
            .cloned()
    }
}

fn push_unique(faces: &mut Vec<FontFace>, seen: &mut HashSet<(u64, u32)>, face: FontFace) {
    if seen.insert(face.identity_key()) {
        faces.push(face);
    }
}

/// Returns whether `character` should be ignored when checking a font's
/// coverage.
///
/// Controls, format characters, and variation selectors do not have visible
/// glyphs of their own, so requiring a face to cover them would reject the
/// fonts that shape the surrounding cluster correctly.
pub(crate) fn is_ignorable_for_coverage(character: char) -> bool {
    character.is_control()
        || matches!(
            character,
            '\u{00AD}'
                | '\u{034F}'
                | '\u{061C}'
                | '\u{115F}'..='\u{1160}'
                | '\u{17B4}'..='\u{17B5}'
                | '\u{180B}'..='\u{180F}'
                | '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{3164}'
                | '\u{FE00}'..='\u{FE0F}'
                | '\u{FEFF}'
                | '\u{FFA0}'
                | '\u{FFF0}'..='\u{FFF8}'
                | '\u{1BCA0}'..='\u{1BCA3}'
                | '\u{1D173}'..='\u{1D17A}'
                | '\u{E0000}'..='\u{E0FFF}'
        )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ScriptGroup {
    Default,
    Han,
    Japanese,
    Korean,
    Arabic,
    Hebrew,
    Indic,
    Thai,
    Emoji,
}

fn script_group(character: char) -> ScriptGroup {
    match character {
        '\u{0600}'..='\u{06FF}'
        | '\u{0750}'..='\u{077F}'
        | '\u{08A0}'..='\u{08FF}'
        | '\u{FB50}'..='\u{FDFF}'
        | '\u{FE70}'..='\u{FEFF}' => ScriptGroup::Arabic,
        '\u{0590}'..='\u{05FF}' | '\u{FB1D}'..='\u{FB4F}' => ScriptGroup::Hebrew,
        '\u{0900}'..='\u{0DFF}' | '\u{0F00}'..='\u{0FFF}' => ScriptGroup::Indic,
        '\u{0E00}'..='\u{0EFF}' => ScriptGroup::Thai,
        '\u{3040}'..='\u{309F}'
        | '\u{30A0}'..='\u{30FF}'
        | '\u{31F0}'..='\u{31FF}'
        | '\u{FF66}'..='\u{FF9D}' => ScriptGroup::Japanese,
        '\u{1100}'..='\u{11FF}'
        | '\u{3130}'..='\u{318F}'
        | '\u{A960}'..='\u{A97F}'
        | '\u{AC00}'..='\u{D7AF}' => ScriptGroup::Korean,
        '\u{3000}'..='\u{303F}'
        | '\u{3400}'..='\u{4DBF}'
        | '\u{4E00}'..='\u{9FFF}'
        | '\u{F900}'..='\u{FAFF}'
        | '\u{20000}'..='\u{2FA1F}' => ScriptGroup::Han,
        '\u{2600}'..='\u{27BF}' | '\u{1F000}'..='\u{1FAFF}' | '\u{FE0F}' => ScriptGroup::Emoji,
        _ => ScriptGroup::Default,
    }
}

fn family_script_score(family: &str, group: ScriptGroup) -> u8 {
    if group != ScriptGroup::Emoji && is_symbol_family(family) {
        return 3;
    }
    if keywords_for(group)
        .iter()
        .any(|keyword| family.contains(keyword))
    {
        return 0;
    }
    if group != ScriptGroup::Default
        && keywords_for(ScriptGroup::Default)
            .iter()
            .any(|keyword| family.contains(keyword))
    {
        return 1;
    }
    2
}

/// The locale's preferred flavor of Han unification.
///
/// Han characters share one Unicode block across Chinese, Japanese, and
/// Korean, but the expected glyph shapes differ. The locale's primary language
/// subtag picks the preferred fallback flavor; every other script ignores it.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
enum HanPreference {
    /// No locale hint: rank Han families by the generic keyword list.
    #[default]
    Default,
    Chinese,
    Japanese,
    Korean,
}

impl HanPreference {
    fn from_locale(locale: Option<&str>) -> Self {
        let Some(tag) = locale else {
            return Self::Default;
        };
        let language = tag
            .split(['-', '_'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        match language.as_str() {
            "zh" => Self::Chinese,
            "ja" => Self::Japanese,
            "ko" => Self::Korean,
            _ => Self::Default,
        }
    }

    const fn preferred_keywords(self) -> Option<&'static [&'static str]> {
        match self {
            Self::Default => None,
            Self::Chinese => Some(CHINESE_FAMILY_KEYWORDS),
            Self::Japanese => Some(JAPANESE_FAMILY_KEYWORDS),
            Self::Korean => Some(KOREAN_FAMILY_KEYWORDS),
        }
    }
}

/// Ranks a family for a script group, honoring the Han locale preference.
///
/// With a preference, the locale's own Han families rank first, other Han
/// families second, generic UI families third, and everything else last, so a
/// Japanese locale picks `Yu Gothic` over `Microsoft YaHei` for the same character.
fn family_script_score_for(family: &str, group: ScriptGroup, han: HanPreference) -> u8 {
    if group == ScriptGroup::Han
        && let Some(preferred) = han.preferred_keywords()
    {
        if is_symbol_family(family) {
            return 4;
        }
        if preferred.iter().any(|keyword| family.contains(keyword)) {
            return 0;
        }
        if HAN_FAMILY_KEYWORDS
            .iter()
            .any(|keyword| family.contains(keyword))
        {
            return 1;
        }
        if DEFAULT_FAMILY_KEYWORDS
            .iter()
            .any(|keyword| family.contains(keyword))
        {
            return 2;
        }
        return 3;
    }
    family_script_score(family, group)
}

fn is_symbol_family(family: &str) -> bool {
    [
        "emoji",
        "symbol",
        "dingbat",
        "wingdings",
        "webdings",
        "marlett",
    ]
    .iter()
    .any(|keyword| family.contains(keyword))
}

const DEFAULT_FAMILY_KEYWORDS: &[&str] = &[
    "segoe ui",
    "arial",
    "helvetica",
    "noto sans",
    "noto serif",
    "dejavu sans",
    "liberation sans",
    "ubuntu",
    "roboto",
    "cantarell",
    "inter",
    "tahoma",
    "verdana",
    "calibri",
    "system-ui",
];
const CHINESE_FAMILY_KEYWORDS: &[&str] = &[
    "yahei",
    "jhenghei",
    "simsun",
    "simhei",
    "nsimsun",
    "song",
    "ming",
    "kai",
    "fangsong",
    "wenquanyi",
    "pingfang",
    "noto sans sc",
    "noto sans tc",
    "noto sans hk",
    "noto serif sc",
    "noto serif tc",
    "source han sans sc",
    "source han sans tc",
    "source han serif sc",
    "source han serif tc",
    "cjk sc",
    "cjk tc",
    "cjk hk",
];
const HAN_FAMILY_KEYWORDS: &[&str] = &[
    "yahei",
    "jhenghei",
    "simsun",
    "simhei",
    "nsimsun",
    "song",
    "ming",
    "kai",
    "fangsong",
    "cjk",
    "source han",
    "noto sans sc",
    "noto sans tc",
    "noto sans hk",
    "wenquanyi",
    "droid sans fallback",
    "hiragino",
    "pingfang",
    "yu gothic",
    "meiryo",
    "ms gothic",
    "ms mincho",
    "malgun",
    "gulim",
    "dotum",
    "batang",
    "noto sans kr",
    "nanum",
    "apple sd gothic",
];
const JAPANESE_FAMILY_KEYWORDS: &[&str] = &[
    "yu gothic",
    "yu mincho",
    "meiryo",
    "ms gothic",
    "ms mincho",
    "hiragino",
    "osaka",
    "noto sans jp",
    "noto serif jp",
    "cjk jp",
    "pingfang",
];
const KOREAN_FAMILY_KEYWORDS: &[&str] = &[
    "malgun",
    "gulim",
    "dotum",
    "batang",
    "gungsuh",
    "apple sd gothic",
    "noto sans kr",
    "noto serif kr",
    "cjk kr",
    "nanum",
];
const ARABIC_FAMILY_KEYWORDS: &[&str] = &[
    "arabic",
    "segoe ui",
    "tahoma",
    "arial",
    "geeza",
    "amiri",
    "scheherazade",
    "noto naskh",
    "noto kufi",
    "dejavu sans",
];
const HEBREW_FAMILY_KEYWORDS: &[&str] = &[
    "hebrew",
    "segoe ui",
    "arial",
    "tahoma",
    "david",
    "gisha",
    "frankruehl",
    "noto rashi",
];
const INDIC_FAMILY_KEYWORDS: &[&str] = &[
    "devanagari",
    "bengali",
    "gurmukhi",
    "gujarati",
    "tamil",
    "telugu",
    "kannada",
    "malayalam",
    "sinhala",
    "oriya",
    "odia",
    "nirmala",
    "mangal",
    "kokila",
    "utsaah",
    "aparajita",
    "sanskrit",
    "lohit",
    "samyak",
    "noto sans",
    "noto serif",
];
const THAI_FAMILY_KEYWORDS: &[&str] = &[
    "thai",
    "leelawadee",
    "tahoma",
    "angsana",
    "browallia",
    "loma",
    "garuda",
    "norasi",
    "kinnari",
];
const EMOJI_FAMILY_KEYWORDS: &[&str] = &[
    "emoji",
    "symbola",
    "segoe ui symbol",
    "apple color emoji",
    "noto color emoji",
    "twemoji",
];

fn keywords_for(group: ScriptGroup) -> &'static [&'static str] {
    match group {
        ScriptGroup::Default => DEFAULT_FAMILY_KEYWORDS,
        ScriptGroup::Han => HAN_FAMILY_KEYWORDS,
        ScriptGroup::Japanese => JAPANESE_FAMILY_KEYWORDS,
        ScriptGroup::Korean => KOREAN_FAMILY_KEYWORDS,
        ScriptGroup::Arabic => ARABIC_FAMILY_KEYWORDS,
        ScriptGroup::Hebrew => HEBREW_FAMILY_KEYWORDS,
        ScriptGroup::Indic => INDIC_FAMILY_KEYWORDS,
        ScriptGroup::Thai => THAI_FAMILY_KEYWORDS,
        ScriptGroup::Emoji => EMOJI_FAMILY_KEYWORDS,
    }
}

const fn style_distance(face: FontStyle, requested: FontStyle) -> u8 {
    match (face, requested) {
        (FontStyle::Normal, FontStyle::Normal)
        | (FontStyle::Italic, FontStyle::Italic)
        | (FontStyle::Oblique, FontStyle::Oblique) => 0,
        (FontStyle::Italic, FontStyle::Oblique) | (FontStyle::Oblique, FontStyle::Italic) => 1,
        _ => 2,
    }
}

const fn weight_distance(face: FontWeight, requested: FontWeight) -> u16 {
    face.value().abs_diff(requested.value())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::{
        Font, FontDatabase, FontDescriptor, FontFace, FontFamily, FontSize, FontStyle, FontWeight,
        GLYPH_RASTER_CACHE_BYTE_BUDGET, HanPreference, SYSTEM_FACE_CACHE_CAPACITY, ScriptGroup,
        SubpixelGlyphBitmap, SystemFallbackCache, SystemFallbackStats, SystemFontSet,
        family_script_score, family_script_score_for, is_ignorable_for_coverage, quantize_subpixel,
        script_group,
    };

    fn database() -> FontDatabase {
        let mut database = FontDatabase::with_default(
            FontFace::from_bytes_with_descriptor(
                include_bytes!("../assets/Ubuntu-Light.ttf").as_slice(),
                FontDescriptor::new("Ubuntu", FontWeight::LIGHT, FontStyle::Normal),
            )
            .expect("bundled font is valid"),
        );
        database
            .add_font(
                FontDescriptor::new("Test Sans", FontWeight::NORMAL, FontStyle::Normal),
                include_bytes!("../assets/Ubuntu-Light.ttf").as_slice(),
            )
            .expect("test font is valid");
        database
    }

    #[test]
    fn resolves_family_weight_and_style_by_closest_match() {
        let database = database();
        let font = Font::from_family("test sans")
            .with_weight(FontWeight::BOLD)
            .with_style(FontStyle::Italic);

        let faces = database.resolve(&font);
        assert_eq!(faces[0].family().as_str(), "Test Sans");
        assert_eq!(faces[0].weight(), FontWeight::NORMAL);
    }

    #[test]
    fn bundled_family_defaults_to_regular_and_matches_weights() {
        let database = FontDatabase::bundled();
        let default = database
            .default_face()
            .expect("bundled database has a default");
        assert_eq!(default.family().as_str(), "Ubuntu");
        assert_eq!(default.weight(), FontWeight::NORMAL);

        for (requested, expected) in [
            (FontWeight::LIGHT, FontWeight::LIGHT),
            (FontWeight::NORMAL, FontWeight::NORMAL),
            (FontWeight::MEDIUM, FontWeight::MEDIUM),
            (FontWeight::SEMI_BOLD, FontWeight::MEDIUM),
            (FontWeight::BOLD, FontWeight::BOLD),
            (FontWeight::BLACK, FontWeight::BOLD),
        ] {
            // Unqualified requests re-match the default family by weight, so
            // bold text no longer silently shapes in the default face.
            let faces = database.resolve(&Font::new().with_weight(requested));
            assert_eq!(faces[0].weight(), expected, "requested {requested:?}");
            let qualified = database.resolve(&Font::from_family("Ubuntu").with_weight(requested));
            assert_eq!(qualified[0].weight(), expected, "requested {requested:?}");
        }
    }

    #[test]
    fn falls_back_to_the_default_face_for_unknown_families() {
        let database = database();
        let faces = database.resolve(&Font::from_family("Missing Family"));

        assert_eq!(faces[0].family().as_str(), "Ubuntu");
        assert_eq!(database.families(), vec!["Ubuntu", "Test Sans"]);
    }

    #[test]
    fn empty_family_list_uses_the_default_face_first() {
        let database = database();
        let faces = database.resolve(&Font::new());

        assert_eq!(faces[0].family().as_str(), "Ubuntu");
        // Both registered faces use the same physical font file, so the
        // fallback list collapses them into a single face.
        assert_eq!(faces.len(), 1);
    }

    #[test]
    fn fallback_lists_do_not_repeat_a_physical_font_file() {
        let database = database();
        let faces = database.resolve(&Font::from_family("Test Sans"));

        assert_eq!(faces[0].family().as_str(), "Test Sans");
        assert_eq!(faces.len(), 1);
    }

    #[test]
    fn converts_points_using_the_supplied_dpi() {
        assert!((FontSize::points(12.0).pixels_at(96.0) - 16.0).abs() < f32::EPSILON);
        assert!((FontSize::pixels(16.0).pixels_at(144.0) - 16.0).abs() < f32::EPSILON);
        assert!((FontSize::points(12.0).pixels_at(f32::NAN) - 16.0).abs() < f32::EPSILON);
    }

    #[test]
    fn reports_line_metrics_for_a_visible_size() {
        let face = FontFace::ubuntu_light();
        let metrics = face.metrics(16.0).expect("font exposes line metrics");

        assert!(metrics.ascent() > 0.0);
        assert!(metrics.descent() > 0.0);
        assert!(metrics.height() > 0.0);
        assert!(face.metrics(0.0).is_none());
    }

    #[test]
    fn reports_cap_height_from_the_os2_table() {
        let face = FontFace::ubuntu_light();
        let cap = face
            .cap_height(16.0)
            .expect("bundled face has OS/2 sCapHeight");
        // Ubuntu-Light: sCapHeight 693, unitsPerEm 1000.
        assert!((cap - 693.0 / 1000.0 * 16.0).abs() < 0.01);
        // Cap height scales linearly with the em size.
        let double = face.cap_height(32.0).expect("cap height at 32px");
        assert!((double - cap * 2.0).abs() < 0.01);
        // The ascent reserves accent space above the caps.
        let ascent = face.metrics(16.0).expect("line metrics").ascent();
        assert!(cap < ascent);
        assert!(face.cap_height(0.0).is_none());
        assert!(face.cap_height(f32::NAN).is_none());
    }

    #[test]
    fn caches_rasterized_glyphs_across_font_face_clones() {
        let face = FontFace::ubuntu_light();
        let clone = face.clone();
        let glyph_id = face.lookup_glyph_index('T');

        let first = face.rasterize_cached(glyph_id, 16.0);
        let second = clone.rasterize_cached(glyph_id, 16.0);

        assert!(Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn glyph_raster_cache_evicts_by_bytes_before_the_entry_cap() {
        // Use a private face: the bundled singleton's cache is shared with
        // other tests, and flooding it here would evict their entries.
        let face = FontFace::from_bytes_with_descriptor(
            include_bytes!("../assets/Ubuntu-Light.ttf").as_slice(),
            FontDescriptor::new("Ubuntu", FontWeight::LIGHT, FontStyle::Normal),
        )
        .expect("the bundled Ubuntu Light font must be valid");
        let glyph_id = face.lookup_glyph_index('W');
        // Large sizes make each coverage bitmap cost tens of kilobytes, so the
        // byte budget must evict long before the 2048-entry count cap.
        for step in 0..256u16 {
            let size = 96.0 + f32::from(step);
            let _ = face.rasterize_cached(glyph_id, size);
        }
        let stats = face.raster_cache_stats();
        assert!(stats.entries > 0);
        assert!(stats.entries < 256);
        assert!(stats.retained_bytes <= GLYPH_RASTER_CACHE_BYTE_BUDGET);
    }

    /// Coverage-weighted horizontal centroid in pen-relative coordinates.
    fn coverage_centroid(bitmap: &SubpixelGlyphBitmap) -> f32 {
        let mut weight = 0.0;
        let mut moment = 0.0;
        for (index, &coverage) in bitmap.coverage().iter().enumerate() {
            let value = f32::from(coverage);
            #[allow(clippy::cast_precision_loss)]
            let x = (index % bitmap.width()) as f32 + bitmap.offset_x() as f32;
            weight += value;
            moment += value * x;
        }
        moment / weight
    }

    #[test]
    fn subpixel_phases_shift_coverage_by_exact_quarters() {
        // A private face keeps the shared singleton cache untouched.
        let face = FontFace::from_bytes_with_descriptor(
            include_bytes!("../assets/Ubuntu-Light.ttf").as_slice(),
            FontDescriptor::new("Ubuntu", FontWeight::LIGHT, FontStyle::Normal),
        )
        .expect("the bundled Ubuntu Light font must be valid");
        let glyph_id = face.lookup_glyph_index('T');

        let zero = face.rasterize_cached_subpixel(glyph_id, 16.0, 0, 0);
        let half = face.rasterize_cached_subpixel(glyph_id, 16.0, 2, 0);
        assert!(zero.width() > 0 && zero.height() > 0);
        assert!(half.coverage().iter().any(|&value| value > 0));
        assert_ne!(zero.coverage(), half.coverage());
        // The phase is baked into the coverage: the ink moves by exactly half
        // a pixel relative to the pen, not by a resampling blur.
        assert!(
            (coverage_centroid(&half) - coverage_centroid(&zero) - 0.5).abs() < 0.02,
            "centroid shift: {} -> {}",
            coverage_centroid(&zero),
            coverage_centroid(&half)
        );

        // Distinct phases are distinct cache entries; a repeat hit shares the
        // allocation.
        let vertical = face.rasterize_cached_subpixel(glyph_id, 16.0, 0, 2);
        assert_ne!(half.coverage(), vertical.coverage());
        let again = face.rasterize_cached_subpixel(glyph_id, 16.0, 2, 0);
        assert!(Arc::ptr_eq(&half, &again));
    }

    #[test]
    #[allow(clippy::cast_possible_truncation)]
    fn lazy_subpixel_phase_zero_matches_the_plain_raster() {
        let face = FontFace::lazy_from_bytes_with_descriptor(
            include_bytes!("../assets/Ubuntu-Light.ttf").to_vec(),
            FontDescriptor::new("Ubuntu", FontWeight::LIGHT, FontStyle::Normal),
            0,
        )
        .expect("bundled font is valid");
        let glyph_id = face.lookup_glyph_index('T');

        let plain = face.rasterize_cached(glyph_id, 16.0);
        let subpixel = face.rasterize_cached_subpixel(glyph_id, 16.0, 0, 0);
        assert_eq!(plain.width(), subpixel.width());
        assert_eq!(plain.height(), subpixel.height());
        assert_eq!(plain.coverage(), subpixel.coverage());

        // The offset is the floored ink bounds, so placing the bitmap at
        // floor(pen) + offset reproduces the plain placement.
        let bounds = face.raster_bounds(glyph_id, 16.0);
        assert_eq!(subpixel.offset_x(), bounds.xmin.floor() as i32);
        assert_eq!(
            subpixel.offset_y(),
            (-(bounds.ink_height + bounds.ymin)).floor() as i32
        );
    }

    #[test]
    fn subpixel_rasters_share_the_bounded_cache() {
        let face = FontFace::from_bytes_with_descriptor(
            include_bytes!("../assets/Ubuntu-Light.ttf").as_slice(),
            FontDescriptor::new("Ubuntu", FontWeight::LIGHT, FontStyle::Normal),
        )
        .expect("the bundled Ubuntu Light font must be valid");
        let glyph_id = face.lookup_glyph_index('W');
        // 16 sizes x 16 phases of a large glyph overflow the byte budget, so
        // eviction must keep the phase variants inside it.
        for step in 0..16u16 {
            let size = 128.0 + f32::from(step) * 4.0;
            for phase in 0..16u8 {
                let _ = face.rasterize_cached_subpixel(glyph_id, size, phase & 3, phase >> 2);
            }
        }
        let stats = face.raster_cache_stats();
        assert!(stats.entries > 0);
        assert!(stats.entries < 256);
        assert!(stats.retained_bytes <= GLYPH_RASTER_CACHE_BYTE_BUDGET);
    }

    #[test]
    fn quantize_subpixel_rounds_to_quarters_and_carries() {
        assert_eq!(quantize_subpixel(3.0), (3.0, 0));
        assert_eq!(quantize_subpixel(3.125), (3.0, 1));
        assert_eq!(quantize_subpixel(3.49), (3.0, 2));
        assert_eq!(quantize_subpixel(3.625), (3.0, 3));
        // A fraction rounding up to a whole pixel carries into the base.
        assert_eq!(quantize_subpixel(3.875), (4.0, 0));
        assert_eq!(quantize_subpixel(-0.25), (-1.0, 3));
    }

    #[test]
    fn font_family_is_cheap_to_share_and_compares_by_name() {
        let family = FontFamily::new("Ubuntu");
        let copy = family.clone();

        assert_eq!(family, copy);
        assert_eq!(family.as_str(), "Ubuntu");
    }

    #[test]
    fn reports_the_collection_index_of_a_face() {
        let face = FontFace::from_bytes_with_index(
            include_bytes!("../assets/Ubuntu-Light.ttf").as_slice(),
            0,
        )
        .expect("bundled font is valid");

        assert_eq!(face.index(), 0);
        assert!(
            FontFace::from_bytes_with_index(
                include_bytes!("../assets/Ubuntu-Light.ttf").as_slice(),
                1,
            )
            .is_err()
        );
    }

    #[test]
    fn classifies_common_scripts_for_fallback_ranking() {
        assert_eq!(script_group('A'), ScriptGroup::Default);
        assert_eq!(script_group('Я'), ScriptGroup::Default);
        assert_eq!(script_group('Ω'), ScriptGroup::Default);
        assert_eq!(script_group('س'), ScriptGroup::Arabic);
        assert_eq!(script_group('ש'), ScriptGroup::Hebrew);
        assert_eq!(script_group('क'), ScriptGroup::Indic);
        assert_eq!(script_group('ก'), ScriptGroup::Thai);
        assert_eq!(script_group('あ'), ScriptGroup::Japanese);
        assert_eq!(script_group('ア'), ScriptGroup::Japanese);
        assert_eq!(script_group('한'), ScriptGroup::Korean);
        assert_eq!(script_group('日'), ScriptGroup::Han);
        assert_eq!(script_group('🦀'), ScriptGroup::Emoji);
    }

    #[test]
    fn ranks_script_specific_families_before_generic_faces() {
        assert!(
            family_script_score("microsoft yahei", ScriptGroup::Han)
                < family_script_score("arial", ScriptGroup::Han)
        );
        assert!(
            family_script_score("noto sans devanagari", ScriptGroup::Indic)
                < family_script_score("dejavu sans", ScriptGroup::Indic)
        );
        assert!(
            family_script_score("segoe ui emoji", ScriptGroup::Emoji)
                < family_script_score("segoe ui", ScriptGroup::Emoji)
        );
        assert!(
            family_script_score("wingdings", ScriptGroup::Default)
                > family_script_score("segoe ui", ScriptGroup::Default)
        );
    }

    #[test]
    fn han_preference_follows_the_locale_language_subtag() {
        assert_eq!(HanPreference::from_locale(None), HanPreference::Default);
        assert_eq!(
            HanPreference::from_locale(Some("und")),
            HanPreference::Default
        );
        assert_eq!(
            HanPreference::from_locale(Some("en-US")),
            HanPreference::Default
        );
        assert_eq!(
            HanPreference::from_locale(Some("zh-Hans-CN")),
            HanPreference::Chinese
        );
        assert_eq!(
            HanPreference::from_locale(Some("zh_TW")),
            HanPreference::Chinese
        );
        assert_eq!(
            HanPreference::from_locale(Some("ja-JP")),
            HanPreference::Japanese
        );
        assert_eq!(
            HanPreference::from_locale(Some("ko")),
            HanPreference::Korean
        );
        assert_eq!(
            HanPreference::from_locale(Some("JA")),
            HanPreference::Japanese
        );
    }

    #[test]
    fn han_locale_preference_ranks_its_own_flavor_first() {
        // A Japanese locale prefers Yu Gothic over Microsoft YaHei for the
        // same Han character; a Chinese locale reverses the order.
        assert!(
            family_script_score_for("yu gothic", ScriptGroup::Han, HanPreference::Japanese)
                < family_script_score_for(
                    "microsoft yahei",
                    ScriptGroup::Han,
                    HanPreference::Japanese
                )
        );
        assert!(
            family_script_score_for("microsoft yahei", ScriptGroup::Han, HanPreference::Chinese)
                < family_script_score_for("yu gothic", ScriptGroup::Han, HanPreference::Chinese)
        );
        // Other Han flavors still outrank generic UI families.
        assert!(
            family_script_score_for("microsoft yahei", ScriptGroup::Han, HanPreference::Japanese)
                < family_script_score_for("segoe ui", ScriptGroup::Han, HanPreference::Japanese)
        );
        // Non-Han scripts ignore the preference entirely.
        assert_eq!(
            family_script_score_for("arial", ScriptGroup::Default, HanPreference::Japanese),
            family_script_score("arial", ScriptGroup::Default)
        );
        // Without a preference the generic Han ranking is unchanged.
        assert_eq!(
            family_script_score_for("microsoft yahei", ScriptGroup::Han, HanPreference::Default),
            family_script_score("microsoft yahei", ScriptGroup::Han)
        );
    }

    #[test]
    fn ignores_format_controls_when_checking_glyph_coverage() {
        assert!(is_ignorable_for_coverage('\u{200D}'));
        assert!(is_ignorable_for_coverage('\u{FE0F}'));
        assert!(is_ignorable_for_coverage('\n'));
        assert!(!is_ignorable_for_coverage('a'));
        assert!(!is_ignorable_for_coverage('\u{0301}'));
    }

    #[test]
    fn text_resolution_is_plain_resolution_without_system_fallback() {
        let database = database();
        let font = Font::from_family("Ubuntu");
        let text = "Drawen Ελληνικά Кириллица 日本語 العربية";

        assert_eq!(
            database.resolve(&font),
            database.resolve_for_text(&font, text)
        );
    }

    #[test]
    fn system_fallback_scan_is_deferred_until_first_fallback() {
        let mut database = FontDatabase::bundled();
        database.discover_system_fallbacks();

        // Enabling fallback must not enumerate installed fonts up front.
        assert!(database.has_system_fallbacks());
        assert_eq!(
            database.system_fallback_stats(),
            SystemFallbackStats::default()
        );

        // The first fallback request runs the scan and memoizes an answer for
        // the character, whether or not an installed face covers it.
        let _ = database.fallback_face('a', FontWeight::NORMAL, FontStyle::Normal);
        let stats = database.system_fallback_stats();
        if stats.discovered_faces > 0 {
            assert!(stats.coverage_entries >= 1);
            assert!(stats.loaded_bytes >= stats.loaded_faces);
        }
    }

    #[test]
    fn font_face_byte_len_reports_retained_bytes() {
        let bytes = include_bytes!("../assets/Ubuntu-Light.ttf");
        let face = FontFace::from_bytes(bytes.as_slice()).expect("bundled font is valid");
        assert_eq!(face.byte_len(), bytes.len());
    }

    #[test]
    fn lazy_face_rasterizes_and_reports_consistent_bounds() {
        let bytes = include_bytes!("../assets/Ubuntu-Light.ttf");
        let face = FontFace::lazy_from_bytes_with_descriptor(
            bytes.to_vec(),
            FontDescriptor::new("Ubuntu", FontWeight::LIGHT, FontStyle::Normal),
            0,
        )
        .expect("bundled font is valid");
        assert_eq!(face.byte_len(), bytes.len());
        assert!(face.has_glyph('T'));
        assert!(!face.has_glyph('日'));

        let glyph = face.lookup_glyph_index('T');
        let bounds = face.raster_bounds(glyph, 16.0);
        let bitmap = face.rasterize(glyph, 16.0);
        assert_eq!(bounds.width, bitmap.width);
        assert_eq!(bounds.height, bitmap.height);
        assert!(bitmap.width > 0 && bitmap.height > 0);
        assert!(bitmap.coverage.iter().any(|&value| value > 0));

        // The eager and lazy backends must agree closely on glyph geometry so
        // mixed registered/fallback text lines up.
        let eager = FontFace::from_bytes_with_descriptor(
            bytes.as_slice(),
            FontDescriptor::new("Ubuntu", FontWeight::LIGHT, FontStyle::Normal),
        )
        .expect("bundled font is valid");
        let eager_bounds = eager.raster_bounds(glyph, 16.0);
        assert!(
            eager_bounds.width.abs_diff(bounds.width) <= 1,
            "width eager={} lazy={}",
            eager_bounds.width,
            bounds.width
        );
        assert!(
            eager_bounds.height.abs_diff(bounds.height) <= 1,
            "height eager={} lazy={}",
            eager_bounds.height,
            bounds.height
        );
        assert!((eager_bounds.xmin - bounds.xmin).abs() <= 1.0);
        assert!((eager_bounds.ymin - bounds.ymin).abs() <= 1.0);

        let metrics = face.metrics(16.0).expect("line metrics");
        assert!(metrics.ascent() > 0.0);
        assert!(metrics.height() > 0.0);
    }

    fn fallback_set_with_faces(count: usize) -> (SystemFontSet, Vec<fontdb::ID>, usize) {
        let bytes = include_bytes!("../assets/Ubuntu-Light.ttf");
        let mut database = fontdb::Database::new();
        let ids: Vec<fontdb::ID> = (0..count)
            .map(|_| {
                database.load_font_data(bytes.to_vec());
                database.faces().last().expect("loaded face is indexed").id
            })
            .collect();
        let set = SystemFontSet {
            database,
            faces: Vec::new(),
            cache: Mutex::new(SystemFallbackCache::default()),
        };
        (set, ids, bytes.len())
    }

    fn bundled_face() -> FontFace {
        FontFace::from_bytes(include_bytes!("../assets/Ubuntu-Light.ttf").as_slice())
            .expect("bundled font is valid")
    }

    #[test]
    fn system_face_cache_evicts_cold_faces_under_byte_budget() {
        let (set, ids, bytes) = fallback_set_with_faces(3);
        let budget = 2 * bytes + 1;
        for id in &ids {
            set.store_loaded_budgeted(*id, bundled_face(), budget);
        }
        let cache = set.lock_cache();
        assert_eq!(cache.loaded.len(), 2);
        assert!(!cache.loaded.contains_key(&ids[0]));
        assert!(cache.loaded.contains_key(&ids[1]));
        assert!(cache.loaded.contains_key(&ids[2]));
        assert_eq!(cache.loaded_bytes, 2 * bytes);
    }

    #[test]
    fn system_face_cache_hit_refreshes_recency() {
        let (set, ids, bytes) = fallback_set_with_faces(3);
        let budget = 2 * bytes + 1;
        set.store_loaded_budgeted(ids[0], bundled_face(), budget);
        set.store_loaded_budgeted(ids[1], bundled_face(), budget);
        assert!(set.loaded_face(ids[0]).is_some());
        set.store_loaded_budgeted(ids[2], bundled_face(), budget);
        let cache = set.lock_cache();
        assert!(cache.loaded.contains_key(&ids[0]));
        assert!(!cache.loaded.contains_key(&ids[1]));
        assert!(cache.loaded.contains_key(&ids[2]));
    }

    #[test]
    fn system_face_cache_keeps_one_oversized_face() {
        let (set, ids, bytes) = fallback_set_with_faces(2);
        let budget = bytes / 2;
        set.store_loaded_budgeted(ids[0], bundled_face(), budget);
        set.store_loaded_budgeted(ids[1], bundled_face(), budget);
        let cache = set.lock_cache();
        assert_eq!(cache.loaded.len(), 1);
        assert!(cache.loaded.contains_key(&ids[1]));
        assert_eq!(cache.loaded_bytes, bytes);
    }

    #[test]
    fn system_face_cache_still_honors_entry_cap() {
        let (set, ids, bytes) = fallback_set_with_faces(SYSTEM_FACE_CACHE_CAPACITY + 1);
        for id in &ids {
            set.store_loaded_budgeted(*id, bundled_face(), usize::MAX);
        }
        let cache = set.lock_cache();
        assert_eq!(cache.loaded.len(), SYSTEM_FACE_CACHE_CAPACITY);
        assert!(!cache.loaded.contains_key(&ids[0]));
        assert_eq!(cache.loaded_bytes, SYSTEM_FACE_CACHE_CAPACITY * bytes);
    }
}
