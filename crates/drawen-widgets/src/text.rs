use std::{
    ops::Range,
    time::{Duration, Instant},
};

use drawen_core::{
    Color, Constraints, InputEvent, Key, Modifiers, NamedKey, Point, PointerButton, PointerId,
    Rect, Size,
};
use drawen_render::{
    Font, FontWeight, FontdueTextShaper, LineHeight, PaintContext, TextAlign, TextIcon, TextLayout,
    TextOverflow, TextShaper, TextSpan, TextStyle, Tracking,
};
use drawen_ui::{
    Accessibility, AccessibilityRole, AccessibilityState, DssStyle, EventContext, EventPhase,
    EventStatus, LayoutContext, LayoutResult, Property, PropertyRegistration, Signal, StyleTarget,
    Theme, ThemeColor, UiEnvironment, Widget,
};

const DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(400);

/// A clickable hyperlink over a byte range of a [`Text`] label.
///
/// The label underlines the range and emits user-only [`Text::link_activated`]
/// with the URL when the reader clicks it; the application owns navigation.
/// Ranges are byte offsets into the label's text.
#[derive(Clone, Debug, PartialEq)]
pub struct TextLink {
    range: Range<usize>,
    url: String,
}

impl TextLink {
    /// Creates a link covering `range` that activates `url`.
    #[must_use]
    pub fn new(range: Range<usize>, url: impl Into<String>) -> Self {
        Self {
            range,
            url: url.into(),
        }
    }

    /// Returns the source bytes this link covers.
    #[must_use]
    pub fn range(&self) -> Range<usize> {
        self.range.clone()
    }

    /// Returns the URL emitted when the link is activated.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }
}

/// Semantic typography role resolved against the active [`Theme`] during
/// layout and paint.
///
/// Use the semantic constructors on [`Text`] — [`Text::body`], [`Text::label`],
/// [`Text::heading`], [`Text::caption`], and [`Text::muted`] — so text
/// automatically follows [`LightTheme`](drawen_ui::LightTheme),
/// [`DarkTheme`](drawen_ui::DarkTheme), and
/// [`SystemTheme`](drawen_ui::SystemTheme) switches without hardcoding colors
/// or pixel sizes. Per-node DSS rules (`color`, `font-size`, `font-weight`,
/// `font-family`) and builder overrides ([`Text::with_color`],
/// [`Text::with_theme_color`], [`Text::with_font_size`], [`Text::with_weight`])
/// layer cleanly on top.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum TextRole {
    /// Standard body copy: `theme.font_size_md()` and `theme.foreground()`.
    #[default]
    Body,
    /// Control and form label: `theme.font_size_md()` and `theme.foreground()`.
    Label,
    /// Section heading: `theme.font_size_xl()`, `FontWeight::BOLD`, and
    /// `theme.foreground()`.
    Heading,
    /// Secondary caption or helper text: `theme.font_size_sm()` and
    /// `theme.muted_foreground()`.
    Caption,
    /// Body-sized de-emphasized text: `theme.font_size_md()` and
    /// `theme.muted_foreground()`.
    Muted,
}

impl TextRole {
    /// Returns the semantic theme color slot for this role.
    #[must_use]
    pub const fn color(self) -> ThemeColor {
        match self {
            Self::Body | Self::Label | Self::Heading => ThemeColor::Foreground,
            Self::Caption | Self::Muted => ThemeColor::MutedForeground,
        }
    }

    /// Resolves this role's pixel size against `theme`.
    #[must_use]
    pub fn font_size(self, theme: &dyn Theme) -> f32 {
        match self {
            Self::Body | Self::Label | Self::Muted => theme.font_size_md(),
            Self::Heading => theme.font_size_xl(),
            Self::Caption => theme.font_size_sm(),
        }
    }

    /// Returns the explicit font weight for this role, or `None` to inherit the
    /// environment's default font weight.
    #[must_use]
    pub const fn font_weight(self) -> Option<FontWeight> {
        match self {
            Self::Heading => Some(FontWeight::BOLD),
            Self::Body | Self::Label | Self::Caption | Self::Muted => None,
        }
    }
}

/// A widget that paints text.
///
/// Prefer the semantic constructors ([`Self::body`], [`Self::label`],
/// [`Self::heading`], [`Self::caption`], [`Self::muted`]) for ordinary UI
/// labels: they resolve color, size, and weight from the active [`Theme`] and
/// follow live theme switches without DSS overrides. Use [`Self::styled`] or
/// [`Self::wrapping`] for full manual [`TextStyle`] control, or [`Self::new`]
/// for a pre-shaped fixed-size layout.
///
/// By default the text is decorative: it ignores pointer input and focus. Call
/// [`Self::selectable`] to let the reader drag a selection, double-click a word,
/// extend it with Shift and the arrow keys, and copy it with Ctrl+C (Ctrl+A
/// selects everything). A selectable label still never edits its text.
///
/// The string of a label is a [`Property`]: bind application state to it with
/// `runtime.bind(&label.text(), &state.label)` or `node.bind_prop(Text::text,
/// &state.label)`. A binding copy reshapes on the next layout pass and clears
/// any read-only selection; equal writes keep the memoized shaping. A label
/// built from a pre-shaped layout ([`Self::new`]) keeps that layout until a
/// different string is written, at which point it reshapes automatically.
pub struct Text {
    layout: TextLayout,
    source: Option<TextSource>,
    content: Property<String>,
    selectable: bool,
    selection: Range<usize>,
    anchor: usize,
    dragging: Option<PointerId>,
    last_click: Option<(Instant, Point)>,
    spans: Vec<TextSpan>,
    links: Vec<TextLink>,
    icons: Vec<TextIcon>,
    link_activated: Signal<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum TextColorSource {
    Explicit(Color),
    Theme(ThemeColor),
}

struct TextSource {
    text: String,
    shaper: Option<FontdueTextShaper>,
    style: TextStyle,
    role: Option<TextRole>,
    color: TextColorSource,
    font_size: Option<f32>,
    font_weight: Option<FontWeight>,
    last_layout: Option<TextLayoutRequest>,
}

impl TextSource {
    fn resolve_color(&self, theme: &dyn Theme) -> Color {
        match self.color {
            TextColorSource::Explicit(color) => color,
            TextColorSource::Theme(slot) => slot.resolve(theme),
        }
    }

    fn resolve_font(&self, environment: &UiEnvironment, dss: &DssStyle) -> Font {
        let mut base = if let Some(role) = self.role {
            let theme = environment.theme();
            let mut font = environment.default_font();
            let role_size = role.font_size(theme);
            if !matches!(role, TextRole::Body | TextRole::Label | TextRole::Muted)
                || (role_size - theme.font_size()).abs() > f32::EPSILON
            {
                font.set_pixel_size(role_size);
            }
            if let Some(weight) = role.font_weight() {
                font.set_weight(weight);
            }
            font
        } else {
            self.style.font().clone()
        };
        if let Some(size) = self.font_size {
            base.set_pixel_size(size);
        }
        if let Some(weight) = self.font_weight {
            base.set_weight(weight);
        }
        environment.font_from(&base, dss)
    }
}

#[derive(PartialEq)]
struct TextLayoutRequest {
    font: Font,
    width: Option<f32>,
    text_shaper_generation: Option<u64>,
    align: TextAlign,
    line_height: LineHeight,
    letter_spacing: f32,
    tracking: Tracking,
    cap_height_centering: bool,
    grid_snap: bool,
    overflow: TextOverflow,
    max_lines: Option<usize>,
}

impl Text {
    /// Creates a text widget from a pre-shaped layout.
    #[must_use]
    pub fn new(layout: TextLayout) -> Self {
        let content = Property::new(layout.text().to_owned());
        Self {
            layout,
            source: None,
            content,
            selectable: false,
            selection: 0..0,
            anchor: 0,
            dragging: None,
            last_click: None,
            spans: Vec::new(),
            links: Vec::new(),
            icons: Vec::new(),
            link_activated: Signal::new(),
        }
    }

    /// Creates text with a semantic [`TextRole`] resolved against the active
    /// [`Theme`] during layout and paint.
    ///
    /// Color, size, and weight follow live theme switches automatically without
    /// rebuilding the widget or installing DSS rules. Per-node DSS properties
    /// and builder overrides ([`Self::with_color`], [`Self::with_theme_color`],
    /// [`Self::with_font_size`], [`Self::with_weight`]) layer on top.
    #[must_use]
    pub fn themed(text: impl Into<String>, role: TextRole) -> Self {
        let text = text.into();
        let layout = TextLayout::empty(&text, Color::TRANSPARENT);
        Self {
            layout,
            source: Some(TextSource {
                text: text.clone(),
                shaper: None,
                style: TextStyle::new(14.0, Color::TRANSPARENT),
                role: Some(role),
                color: TextColorSource::Theme(role.color()),
                font_size: None,
                font_weight: None,
                last_layout: None,
            }),
            content: Property::new(text),
            selectable: false,
            selection: 0..0,
            anchor: 0,
            dragging: None,
            last_click: None,
            spans: Vec::new(),
            links: Vec::new(),
            icons: Vec::new(),
            link_activated: Signal::new(),
        }
    }

    /// Creates body text (`theme.font_size_md()`, `theme.foreground()`).
    #[must_use]
    pub fn body(text: impl Into<String>) -> Self {
        Self::themed(text, TextRole::Body)
    }

    /// Creates a control or form label (`theme.font_size_md()`,
    /// `theme.foreground()`).
    #[must_use]
    pub fn label(text: impl Into<String>) -> Self {
        Self::themed(text, TextRole::Label)
    }

    /// Creates a section heading (`theme.font_size_xl()`, `FontWeight::BOLD`,
    /// `theme.foreground()`).
    #[must_use]
    pub fn heading(text: impl Into<String>) -> Self {
        Self::themed(text, TextRole::Heading)
    }

    /// Creates secondary caption or helper text (`theme.font_size_sm()`,
    /// `theme.muted_foreground()`).
    #[must_use]
    pub fn caption(text: impl Into<String>) -> Self {
        Self::themed(text, TextRole::Caption)
    }

    /// Creates body-sized de-emphasized text (`theme.font_size_md()`,
    /// `theme.muted_foreground()`).
    #[must_use]
    pub fn muted(text: impl Into<String>) -> Self {
        Self::themed(text, TextRole::Muted)
    }

    /// Creates text that reshapes and wraps to its available width during layout
    /// using the runtime environment's text shaper.
    ///
    /// Equivalent to [`Self::styled`]. Use [`Self::wrapping_with`] to supply an
    /// explicit [`FontdueTextShaper`] instead of the runtime's font database.
    #[must_use]
    pub fn wrapping(text: impl Into<String>, style: TextStyle) -> Self {
        Self::styled(text, style)
    }

    /// Creates text that reshapes and wraps to its available width during layout
    /// using an explicit [`FontdueTextShaper`].
    ///
    /// Use [`Self::wrapping`] or [`Self::styled`] when the runtime environment's
    /// font database should be used instead.
    #[must_use]
    pub fn wrapping_with(
        text: impl Into<String>,
        shaper: FontdueTextShaper,
        style: TextStyle,
    ) -> Self {
        let text = text.into();
        let color = style.color();
        let layout = shaper.layout(&text, &style, None);
        Self {
            layout,
            source: Some(TextSource {
                text: text.clone(),
                shaper: Some(shaper),
                style,
                role: None,
                color: TextColorSource::Explicit(color),
                font_size: None,
                font_weight: None,
                last_layout: None,
            }),
            content: Property::new(text),
            selectable: false,
            selection: 0..0,
            anchor: 0,
            dragging: None,
            last_click: None,
            spans: Vec::new(),
            links: Vec::new(),
            icons: Vec::new(),
            link_activated: Signal::new(),
        }
    }

    /// Creates text that reshapes and wraps with the runtime's text shaper.
    ///
    /// The style supplies the base font request and color. Per-node DSS font
    /// properties and the application default font are applied on top during
    /// layout, matching the behavior of standard controls.
    #[must_use]
    pub fn styled(text: impl Into<String>, style: TextStyle) -> Self {
        let text = text.into();
        let color = style.color();
        let layout = TextLayout::empty(&text, color);
        Self {
            layout,
            source: Some(TextSource {
                text: text.clone(),
                shaper: None,
                style,
                role: None,
                color: TextColorSource::Explicit(color),
                font_size: None,
                font_weight: None,
                last_layout: None,
            }),
            content: Property::new(text),
            selectable: false,
            selection: 0..0,
            anchor: 0,
            dragging: None,
            last_click: None,
            spans: Vec::new(),
            links: Vec::new(),
            icons: Vec::new(),
            link_activated: Signal::new(),
        }
    }

    /// Returns the semantic [`TextRole`] when constructed with a themed
    /// constructor, or `None` for manually styled / pre-shaped text.
    #[must_use]
    pub fn role(&self) -> Option<TextRole> {
        self.source.as_ref().and_then(|source| source.role)
    }

    /// Overrides the text color with a semantic [`ThemeColor`] slot resolved
    /// against the active theme at layout and paint time.
    ///
    /// Works on both themed and [`Self::styled`] labels; pre-shaped
    /// [`Self::new`] labels keep their fixed layout.
    #[must_use]
    pub fn with_theme_color(mut self, color: ThemeColor) -> Self {
        if let Some(source) = &mut self.source {
            source.color = TextColorSource::Theme(color);
        }
        self
    }

    /// Overrides the text color with an explicit static [`Color`].
    #[must_use]
    pub fn with_color(mut self, color: Color) -> Self {
        if let Some(source) = &mut self.source {
            source.color = TextColorSource::Explicit(color);
            source.style = source.style.clone().with_color(color);
        } else {
            self.layout = self.layout.with_color(color);
        }
        self
    }

    /// Overrides the font size in logical pixels while preserving the role's
    /// theme color and weight.
    #[must_use]
    pub fn with_font_size(mut self, font_size: f32) -> Self {
        if let Some(source) = &mut self.source {
            source.font_size = Some(font_size);
            source.last_layout = None;
        }
        self
    }

    /// Overrides the font weight while preserving the role's theme color and
    /// size.
    #[must_use]
    pub fn with_weight(mut self, weight: FontWeight) -> Self {
        if let Some(source) = &mut self.source {
            source.font_weight = Some(weight);
            source.last_layout = None;
        }
        self
    }

    /// Overrides horizontal text alignment inside the wrap width.
    #[must_use]
    pub fn with_align(mut self, align: TextAlign) -> Self {
        if let Some(source) = &mut self.source {
            source.style = source.style.clone().with_align(align);
            source.last_layout = None;
        }
        self
    }

    /// Overrides text overflow behavior at the wrap width.
    #[must_use]
    pub fn with_overflow(mut self, overflow: TextOverflow) -> Self {
        if let Some(source) = &mut self.source {
            source.style = source.style.clone().with_overflow(overflow);
            source.last_layout = None;
        }
        self
    }

    /// Limits the label to `lines` visual lines (zero clears the limit).
    #[must_use]
    pub fn with_max_lines(mut self, lines: usize) -> Self {
        if let Some(source) = &mut self.source {
            source.style = source.style.clone().with_max_lines(lines);
            source.last_layout = None;
        }
        self
    }

    /// Returns the bindable text property shared with this label.
    ///
    /// Pass `Text::text` directly to `NodeScope::bind_prop` /
    /// `NodeScope::bind_mapped`, or bind it with `runtime.bind(&label.text(),
    /// &state)`. The property's `changed()` fires on every write. A label built
    /// from a pre-shaped [`TextLayout`] ([`Self::new`]) keeps that layout until
    /// a different string is written, at which point it reshapes automatically.
    pub fn text(&self) -> Property<String> {
        self.content.clone()
    }

    /// Replaces the text of this label.
    ///
    /// Writes the shared [`Self::text`] property; the new string is shaped on
    /// the next layout pass. Emits `text().changed()` when the value differs
    /// and clears any read-only selection when it does.
    pub fn set_text(&mut self, text: impl Into<String>) {
        self.content.set(text.into());
    }

    /// Returns the pre-shaped text layout.
    #[must_use]
    pub const fn text_layout(&self) -> &TextLayout {
        &self.layout
    }

    /// Makes the text selectable so the reader can copy it.
    ///
    /// A selectable label accepts focus and pointer input: drag to select a
    /// range, double-click to select a word, Shift-click to extend, Ctrl+C to
    /// copy, Ctrl+A to select everything, and Escape to clear. Arrow keys move
    /// the selection focus (Shift extends, Home/End jump to the text ends),
    /// honoring auto-repeat. The text itself is never edited.
    #[must_use]
    pub const fn selectable(mut self) -> Self {
        self.selectable = true;
        self
    }

    /// Returns the currently selected byte range, empty when nothing is selected.
    #[must_use]
    pub fn selection(&self) -> Range<usize> {
        self.selection.clone()
    }

    /// Selects a byte range programmatically.
    ///
    /// The range is clamped to the text and snapped to whole UTF-8 characters:
    /// a start inside a multi-byte character floors to its first byte and an
    /// end ceils to the next boundary, so the selection never splits a
    /// character. A reversed range is normalized. The anchor moves to the
    /// range start so a later Shift-click extends from there. Returns whether
    /// the selection changed; an equal write is silent.
    ///
    /// The highlight paints only for a [`Self::selectable`] label. After
    /// mounting, call through `runtime.widget_mut_as::<Text>(id)` so the change
    /// repaints; the selection is widget state, not a bound property.
    pub fn select(&mut self, range: Range<usize>) -> bool {
        let text = self.layout.text();
        let len = text.len();
        let mut start = range.start.min(len);
        let mut end = range.end.min(len);
        while start > 0 && !text.is_char_boundary(start) {
            start -= 1;
        }
        while end < len && !text.is_char_boundary(end) {
            end += 1;
        }
        if start > end {
            std::mem::swap(&mut start, &mut end);
        }
        let changed = self.selection != (start..end) || self.anchor != start;
        self.set_selection(start, end);
        changed
    }

    /// Clears any selection, returning whether there was one to clear.
    ///
    /// After mounting, call through `runtime.widget_mut_as::<Text>(id)` so the
    /// removed highlight repaints.
    pub fn clear_selection(&mut self) -> bool {
        let changed = !self.selection.is_empty() || self.anchor != 0;
        self.set_selection(0, 0);
        changed
    }

    /// Returns the selected text, or `None` when nothing is selected.
    #[must_use]
    pub fn selected_text(&self) -> Option<&str> {
        (!self.selection.is_empty()).then(|| &self.layout.text()[self.selection.clone()])
    }

    /// Returns this label with rich-text span overrides for font and color.
    ///
    /// Spans apply to [`Self::styled`] and [`Self::wrapping`] labels, which
    /// reshape during layout; a pre-shaped [`Self::new`] label keeps its fixed
    /// layout. With no spans the label shapes exactly as before. See
    /// [`TextSpan`].
    #[must_use]
    pub fn with_spans(mut self, spans: Vec<TextSpan>) -> Self {
        self.spans = spans;
        if let Some(source) = &mut self.source {
            source.last_layout = None;
        }
        self
    }

    /// Replaces the rich-text spans, forcing a reshape on the next layout pass.
    ///
    /// An equal write is silent. After mounting, call through
    /// `runtime.widget_mut_as::<Text>(id)` so the change relayouts and repaints.
    /// Spans are widget state, not a bound property.
    pub fn set_spans(&mut self, spans: Vec<TextSpan>) {
        if self.spans != spans {
            self.spans = spans;
            if let Some(source) = &mut self.source {
                source.last_layout = None;
            }
        }
    }

    /// Returns the rich-text spans.
    #[must_use]
    pub fn spans(&self) -> &[TextSpan] {
        &self.spans
    }

    /// Returns this label with inline icons filling U+FFFC placeholders.
    ///
    /// Insert `\u{FFFC}` into the text where each icon belongs; shaping reserves
    /// the icon's advance and the label blits the image into the slot. Icons work
    /// on [`Self::styled`] and [`Self::wrapping`] labels, which reshape during
    /// layout. See [`TextIcon`].
    #[must_use]
    pub fn with_icons(mut self, icons: Vec<TextIcon>) -> Self {
        self.icons = icons;
        if let Some(source) = &mut self.source {
            source.last_layout = None;
        }
        self
    }

    /// Replaces the inline icons, forcing a reshape on the next layout pass.
    ///
    /// An equal write is silent. After mounting, call through
    /// `runtime.widget_mut_as::<Text>(id)` so the change relayouts and repaints.
    /// Icons are widget state, not a bound property.
    pub fn set_icons(&mut self, icons: Vec<TextIcon>) {
        if self.icons.len() != icons.len()
            || self.icons.iter().zip(&icons).any(|(a, b)| {
                a.byte() != b.byte()
                    || a.size() != b.size()
                    || !std::sync::Arc::ptr_eq(&a.image(), &b.image())
            })
        {
            self.icons = icons;
            if let Some(source) = &mut self.source {
                source.last_layout = None;
            }
        }
    }

    /// Returns the inline icons.
    #[must_use]
    pub fn icons(&self) -> &[TextIcon] {
        &self.icons
    }

    /// Returns this label with a clickable link over `range`.
    ///
    /// The label underlines the range and emits [`Self::link_activated`] with
    /// the URL on click. Color the link text with a matching [`TextSpan`].
    #[must_use]
    pub fn with_link(mut self, range: Range<usize>, url: impl Into<String>) -> Self {
        self.links.push(TextLink::new(range, url));
        self
    }

    /// Returns this label with the given clickable links.
    #[must_use]
    pub fn with_links(mut self, links: Vec<TextLink>) -> Self {
        self.links = links;
        self
    }

    /// Replaces the clickable links.
    ///
    /// Links affect painting and hit testing, not shaping. After mounting, call
    /// through `runtime.widget_mut_as::<Text>(id)` so the underlines repaint.
    pub fn set_links(&mut self, links: Vec<TextLink>) {
        self.links = links;
    }

    /// Returns the clickable links.
    #[must_use]
    pub fn links(&self) -> &[TextLink] {
        &self.links
    }

    /// Returns the user-only signal emitted with a link's URL when the reader
    /// clicks it. The application owns navigation.
    #[must_use]
    pub fn link_activated(&self) -> Signal<String> {
        self.link_activated.clone()
    }

    fn link_at(&self, position: Point) -> Option<&str> {
        let byte = self.byte_at(position);
        self.links
            .iter()
            .find(|link| link.range.contains(&byte))
            .map(TextLink::url)
    }

    fn byte_at(&self, position: Point) -> usize {
        self.layout.byte_at_point(position)
    }

    /// Applies an external property write (for example a binding copy) to the
    /// shaped text. Equal values keep the memoized layout; a changed string
    /// reshapes on this pass and clears any read-only selection.
    fn reconcile_text(&mut self) {
        if let Some(source) = &mut self.source {
            // Compare without cloning; only an external write diverges from the
            // shaped source, and only then do we clone and reshape.
            if self.content.with(|stored| stored != &source.text) {
                source.text = self.content.get();
                source.last_layout = None;
                self.selection = 0..0;
                self.anchor = 0;
            }
        } else if self.content.with(|stored| stored != self.layout.text()) {
            let color = self.layout.color();
            self.source = Some(TextSource {
                text: self.content.get(),
                shaper: None,
                style: TextStyle::new(14.0, color),
                role: Some(TextRole::Body),
                color: TextColorSource::Explicit(color),
                font_size: None,
                font_weight: None,
                last_layout: None,
            });
            self.selection = 0..0;
            self.anchor = 0;
        }
    }

    fn set_selection(&mut self, anchor: usize, focus: usize) {
        self.anchor = anchor;
        self.selection = if anchor <= focus {
            anchor..focus
        } else {
            focus..anchor
        };
    }

    /// The moving end of the selection; the anchor stays fixed while extending.
    fn selection_focus(&self) -> usize {
        if self.selection.start == self.anchor {
            self.selection.end
        } else {
            self.selection.start
        }
    }

    /// Moves the selection focus with an arrow, Home, or End. Shift extends
    /// from the anchor; a plain arrow first collapses an existing selection to
    /// the edge it points at, matching text editors.
    fn move_selection(&mut self, key: NamedKey, extend: bool) {
        let text = self.layout.text();
        let target = match key {
            NamedKey::Home => 0,
            NamedKey::End => text.len(),
            NamedKey::ArrowLeft | NamedKey::ArrowRight => {
                let forward = key == NamedKey::ArrowRight;
                if !extend && !self.selection.is_empty() {
                    let edge = if forward {
                        self.selection.end
                    } else {
                        self.selection.start
                    };
                    self.set_selection(edge, edge);
                    return;
                }
                let focus = self.selection_focus();
                if forward {
                    next_boundary(text, focus)
                } else {
                    previous_boundary(text, focus)
                }
            }
            _ => return,
        };
        if extend {
            self.set_selection(self.anchor, target);
        } else {
            self.set_selection(target, target);
        }
    }

    fn select_word_at(&mut self, byte: usize) {
        let text = self.layout.text();
        let mut start = byte;
        let mut end = byte;
        while start > 0 {
            let previous = previous_boundary(text, start);
            if !text[previous..start].chars().all(is_word_character) {
                break;
            }
            start = previous;
        }
        while end < text.len() {
            let next = next_boundary(text, end);
            if !text[end..next].chars().all(is_word_character) {
                break;
            }
            end = next;
        }
        self.set_selection(start, end);
    }
}

fn is_word_character(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

fn previous_boundary(text: &str, byte: usize) -> usize {
    let mut boundary = byte.saturating_sub(1);
    while boundary > 0 && !text.is_char_boundary(boundary) {
        boundary -= 1;
    }
    boundary
}

fn next_boundary(text: &str, byte: usize) -> usize {
    let mut boundary = (byte + 1).min(text.len());
    while boundary < text.len() && !text.is_char_boundary(boundary) {
        boundary += 1;
    }
    boundary
}

impl Widget for Text {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.content);
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        self.reconcile_text();
        let style = context.style();
        if let Some(source) = &mut self.source {
            let max_width = constraints.max().width();
            let width = max_width.is_finite().then_some(max_width.max(0.0));
            let font = source.resolve_font(context.environment(), &style);
            let color = style
                .foreground
                .unwrap_or_else(|| source.resolve_color(context.environment().theme()));
            let line_height = if source.style.line_height() == LineHeight::Normal {
                style.line_height.unwrap_or(LineHeight::Normal)
            } else {
                source.style.line_height()
            };
            let letter_spacing = if source.style.letter_spacing().abs() <= f32::EPSILON {
                style.letter_spacing.unwrap_or(0.0)
            } else {
                source.style.letter_spacing()
            };
            let tracking = if source.style.tracking() == Tracking::Normal {
                style.tracking.unwrap_or(Tracking::Normal)
            } else {
                source.style.tracking()
            };
            let cap_height_centering = if source.style.cap_height_centering() {
                true
            } else {
                style.cap_height_centering.unwrap_or(false)
            };
            let grid_snap = if source.style.grid_snap() {
                true
            } else {
                style.grid_snap.unwrap_or(false)
            };
            let request = TextLayoutRequest {
                font,
                width,
                text_shaper_generation: source
                    .shaper
                    .is_none()
                    .then(|| context.environment().text_shaper_generation()),
                align: source.style.align(),
                line_height,
                letter_spacing,
                tracking,
                cap_height_centering,
                grid_snap,
                overflow: source.style.overflow(),
                max_lines: source.style.max_lines(),
            };
            if source.last_layout.as_ref() != Some(&request) {
                let shaper: &dyn TextShaper = match &source.shaper {
                    Some(shaper) => shaper,
                    None => context.environment().text_shaper(),
                };
                let mut text_style = source
                    .style
                    .clone()
                    .with_font(request.font.clone())
                    .with_color(color)
                    .with_letter_spacing(request.letter_spacing)
                    .with_tracking(request.tracking)
                    .with_cap_height_centering(request.cap_height_centering)
                    .with_grid_snap(request.grid_snap);
                text_style = match request.line_height {
                    LineHeight::Normal => text_style,
                    LineHeight::Pixels(px) => text_style.with_line_height(px),
                    LineHeight::Factor(factor) => text_style.with_line_height_factor(factor),
                };
                self.layout = shaper.layout_rich_with_icons(
                    &source.text,
                    &text_style,
                    request.width,
                    &self.spans,
                    &self.icons,
                );
                source.last_layout = Some(request);
            } else if self.layout.color() != color {
                self.layout = self.layout.clone().with_color(color);
            }
        } else if let Some(color) = style.foreground
            && self.layout.color() != color
        {
            self.layout = self.layout.clone().with_color(color);
        }
        LayoutResult::new(constraints.constrain(self.layout.size()))
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("text")
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let effective_color = style.foreground.or_else(|| {
            self.source
                .as_ref()
                .map(|source| source.resolve_color(environment.theme()))
        });
        let layout = match effective_color {
            Some(color) if color != self.layout.color() => self.layout.clone().with_color(color),
            _ => self.layout.clone(),
        };
        if self.selectable && !self.selection.is_empty() {
            let selection_color = environment.theme().selection();
            for rect in layout.selection_rects(self.selection.clone()) {
                context.fill_rect(
                    Rect::new(
                        Point::new(
                            rect.origin.x + bounds.origin.x,
                            rect.origin.y + bounds.origin.y,
                        ),
                        rect.size,
                    ),
                    selection_color,
                );
            }
        }
        // Underline each link range in the label's base color; the link text
        // itself is usually colored with a matching span.
        if !self.links.is_empty() {
            let underline_color = layout.color();
            for link in &self.links {
                for rect in layout.selection_rects(link.range.clone()) {
                    let Ok(size) = Size::new(rect.size.width(), 1.0) else {
                        continue;
                    };
                    let y = rect.origin.y + rect.size.height() - 1.0;
                    context.fill_rect(
                        Rect::new(
                            Point::new(rect.origin.x + bounds.origin.x, y + bounds.origin.y),
                            size,
                        ),
                        underline_color,
                    );
                }
            }
        }
        // Blit each inline icon into the slot shaping reserved for its U+FFFC
        // placeholder, vertically centered on the line.
        for icon in &self.icons {
            let Some(cluster) = layout
                .clusters()
                .iter()
                .find(|cluster| cluster.source().start == icon.byte())
            else {
                continue;
            };
            let slot = cluster.bounds();
            let size = icon.size();
            let y = slot.origin.y + (slot.size.height() - size.height()) / 2.0;
            context.draw_image(
                icon.image(),
                Rect::new(
                    Point::new(slot.origin.x + bounds.origin.x, y + bounds.origin.y),
                    size,
                ),
            );
        }
        context.draw_text(layout, bounds.origin);
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        // Link activation works whether or not the label is selectable, and a
        // click on a link activates it instead of starting a selection.
        if let InputEvent::PointerDown(pointer) = event
            && pointer.button == Some(PointerButton::Primary)
            && let Some(url) = self.link_at(pointer.position)
        {
            let url = url.to_string();
            self.link_activated.emit(&url);
            return EventStatus::Handled;
        }
        if !self.selectable {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.request_focus();
                context.capture_pointer(pointer.pointer_id);
                let now = Instant::now();
                let double_click = self.last_click.is_some_and(|(time, last)| {
                    now.duration_since(time) <= DOUBLE_CLICK_INTERVAL
                        && (last.x - pointer.position.x).abs() <= 4.0
                        && (last.y - pointer.position.y).abs() <= 4.0
                });
                self.last_click = Some((now, pointer.position));
                let byte = self.byte_at(pointer.position);
                if double_click {
                    self.select_word_at(byte);
                } else if pointer.modifiers.contains(Modifiers::SHIFT) {
                    self.set_selection(self.anchor, byte);
                } else {
                    self.set_selection(byte, byte);
                }
                self.dragging = Some(pointer.pointer_id);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer) if self.dragging == Some(pointer.pointer_id) => {
                let byte = self.byte_at(pointer.position);
                self.set_selection(self.anchor, byte);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerUp(pointer) if self.dragging == Some(pointer.pointer_id) => {
                self.dragging = None;
                context.release_pointer(pointer.pointer_id);
                EventStatus::Handled
            }
            InputEvent::PointerCancel(pointer) if self.dragging == Some(pointer.pointer_id) => {
                self.dragging = None;
                context.release_pointer(pointer.pointer_id);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::KeyDown(key) => {
                let command = key.modifiers.contains(Modifiers::CONTROL)
                    || key.modifiers.contains(Modifiers::META);
                let extend = key.modifiers.contains(Modifiers::SHIFT);
                match &key.key {
                    // Selection movement honors auto-repeat like other
                    // navigational keys; clipboard commands stay one-shot.
                    Key::Named(
                        named @ (NamedKey::ArrowLeft
                        | NamedKey::ArrowRight
                        | NamedKey::Home
                        | NamedKey::End),
                    ) if !command => {
                        self.move_selection(*named, extend);
                        context.request_redraw();
                        EventStatus::Handled
                    }
                    Key::Character(character)
                        if !key.repeat && command && character.eq_ignore_ascii_case("c") =>
                    {
                        if let Some(selection) = self.selected_text() {
                            context.write_clipboard(selection);
                        }
                        EventStatus::Handled
                    }
                    Key::Character(character)
                        if !key.repeat && command && character.eq_ignore_ascii_case("a") =>
                    {
                        self.set_selection(0, self.layout.text().len());
                        context.request_redraw();
                        EventStatus::Handled
                    }
                    Key::Named(NamedKey::Escape) if !key.repeat => {
                        self.set_selection(0, 0);
                        context.request_redraw();
                        EventStatus::Handled
                    }
                    _ => EventStatus::Ignored,
                }
            }
            _ => EventStatus::Ignored,
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        self.selectable || !self.links.is_empty()
    }

    fn accepts_focus(&self) -> bool {
        self.selectable
    }

    fn accessibility(&self) -> Accessibility {
        let accessibility =
            Accessibility::new(AccessibilityRole::Label).with_value(self.layout.text());
        if self.selectable {
            accessibility.with_states(AccessibilityState::FOCUSABLE | AccessibilityState::READ_ONLY)
        } else {
            accessibility
        }
    }

    fn accessible_text(&self) -> Option<String> {
        Some(self.layout.text().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc, sync::Arc};

    use drawen_core::{Color, Constraints, Point, Size};
    use drawen_render::{
        DisplayCommand, DisplayList, FontdueTextShaper, PaintContext, TextAlign, TextLayout,
        TextOverflow, TextShaper, TextStyle, Tracking,
    };
    use drawen_ui::{Property, UiEnvironment, UiRuntime};

    use super::Text;

    struct CountingTextShaper {
        calls: Rc<Cell<usize>>,
        inner: FontdueTextShaper,
    }

    impl TextShaper for CountingTextShaper {
        fn layout(&self, text: &str, style: &TextStyle, width: Option<f32>) -> TextLayout {
            self.calls.set(self.calls.get() + 1);
            self.inner.layout(text, style, width)
        }
    }

    #[test]
    fn uses_its_text_layout_for_layout_and_paint() {
        let layout = FontdueTextShaper::ubuntu_light().layout(
            "Text",
            &TextStyle::new(12.0, Color::BLACK),
            None,
        );
        let mut runtime = UiRuntime::new(Text::new(layout.clone()));
        let mut list = DisplayList::new();

        assert_eq!(
            runtime
                .layout(Constraints::UNBOUNDED)
                .expect("text layout succeeds")
                .size(),
            layout.size()
        );
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("text paint succeeds");

        assert_eq!(
            list.commands(),
            &[DisplayCommand::DrawText {
                layout: Arc::new(layout),
                origin: Point::ZERO,
            }]
        );
    }

    #[test]
    fn wraps_to_the_available_width() {
        let mut runtime = UiRuntime::new(Text::wrapping(
            "one two three",
            TextStyle::new(16.0, Color::BLACK),
        ));

        let result = runtime
            .layout(Constraints::loose(
                drawen_core::Size::new(30.0, 200.0).expect("valid text constraints"),
            ))
            .expect("wrapping text layout succeeds");

        assert!(result.size().height() > 16.0);
        assert!(result.size().width() <= 30.0);
    }

    #[test]
    fn typography_survives_the_dss_font_merge() {
        let mut runtime = UiRuntime::new(Text::styled(
            "one two three four",
            TextStyle::new(16.0, Color::BLACK)
                .with_align(TextAlign::Center)
                .with_line_height(30.0)
                .with_letter_spacing(1.0),
        ));
        let result = runtime
            .layout(Constraints::loose(
                Size::new(60.0, 200.0).expect("valid text constraints"),
            ))
            .expect("styled layout succeeds");
        assert!(
            (result.size().width() - 60.0).abs() < f32::EPSILON,
            "centered text occupies the wrap box"
        );
        let label = runtime
            .widget_as::<Text>(runtime.root())
            .expect("the root is the label");
        let layout = label.text_layout();
        assert!(layout.lines().len() >= 2, "letter spacing keeps wrapping");
        for line in layout.lines() {
            assert!((line.height() - 30.0).abs() < f32::EPSILON);
        }
    }

    #[test]
    fn dss_typography_properties_flow_into_text_layout() {
        let env = UiEnvironment::from_dss(
            drawen_ui::LightTheme,
            r"
                text {
                    line-height: 28px;
                    letter-spacing: 1px;
                    tracking: wide;
                    cap-height-centering: true;
                    grid-snap: true;
                }
            ",
        )
        .expect("valid DSS");
        let mut runtime = UiRuntime::with_environment(Text::body("UPPER"), env);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let label = runtime
            .widget_as::<Text>(runtime.root())
            .expect("root is Text");
        let line = label.text_layout().lines().first().expect("one line");
        // `line-height: 28px` + `grid-snap: true` snaps to 28px on the 4px grid.
        assert!((line.height() - 28.0).abs() < f32::EPSILON);
    }

    #[test]
    fn optical_typography_survives_the_dss_font_merge() {
        let mut runtime = UiRuntime::new(Text::styled(
            "UPPER LABEL",
            TextStyle::new(16.0, Color::BLACK)
                .with_tracking(Tracking::Wide)
                .with_line_height(30.0)
                .with_grid_snap(true)
                .with_cap_height_centering(true),
        ));
        runtime
            .layout(Constraints::loose(
                Size::new(200.0, 200.0).expect("valid text constraints"),
            ))
            .expect("styled layout succeeds");
        let label = runtime
            .widget_as::<Text>(runtime.root())
            .expect("the root is the label");
        let layout = label.text_layout();
        // Grid snap rounds the 30px box to 32 even after the DSS font merge.
        for line in layout.lines() {
            assert!((line.height() - 32.0).abs() < f32::EPSILON);
        }
        // Wide tracking widens the ink beyond the untracked measurement.
        let plain = FontdueTextShaper::ubuntu_light().layout(
            "UPPER LABEL",
            &TextStyle::new(16.0, Color::BLACK),
            None,
        );
        assert!(layout.size().width() > plain.size().width());
    }

    #[test]
    fn ellipsis_style_truncates_a_styled_label() {
        let mut runtime = UiRuntime::new(Text::styled(
            "a very long label that will not fit",
            TextStyle::new(16.0, Color::BLACK).with_overflow(TextOverflow::Ellipsis),
        ));
        runtime
            .layout(Constraints::loose(
                Size::new(50.0, 200.0).expect("valid text constraints"),
            ))
            .expect("styled layout succeeds");
        let label = runtime
            .widget_as::<Text>(runtime.root())
            .expect("the root is the label");
        let layout = label.text_layout();
        assert_eq!(layout.lines().len(), 1);
        assert!(
            layout
                .clusters()
                .iter()
                .any(|cluster| cluster.source().is_empty()),
            "the label ends with an ellipsis"
        );
        assert_eq!(layout.text(), "a very long label that will not fit");
    }

    #[test]
    fn avoids_reshaping_when_the_text_request_is_unchanged() {
        let calls = Rc::new(Cell::new(0));
        let mut environment = UiEnvironment::default();
        environment.set_text_shaper(CountingTextShaper {
            calls: Rc::clone(&calls),
            inner: FontdueTextShaper::ubuntu_light(),
        });
        let mut runtime = UiRuntime::with_environment(
            Text::styled("cached", TextStyle::new(16.0, Color::BLACK)),
            environment,
        );

        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("first layout succeeds");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("unchanged layout succeeds");
        assert_eq!(calls.get(), 1);

        runtime
            .layout(Constraints::loose(
                Size::new(40.0, 40.0).expect("valid constraints"),
            ))
            .expect("resized layout succeeds");
        assert_eq!(calls.get(), 2);
    }

    fn painted_text(runtime: &mut UiRuntime) -> String {
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("text paint succeeds");
        let DisplayCommand::DrawText { layout, .. } = &list.commands()[0] else {
            panic!("text paints a DrawText command");
        };
        layout.text().to_owned()
    }

    #[test]
    fn a_watched_text_property_reshapes_on_the_next_frame() {
        let label = Text::styled("short", TextStyle::new(16.0, Color::BLACK));
        let text = label.text();
        let mut runtime = UiRuntime::new(label);
        runtime.watch_layout(&text);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("first layout succeeds");
        assert_eq!(painted_text(&mut runtime), "short");

        assert!(text.set("a much longer label".to_owned()));
        assert!(runtime.take_redraw_request());
        assert_eq!(painted_text(&mut runtime), "a much longer label");
    }

    #[test]
    fn a_mounted_label_reshapes_without_an_explicit_watch() {
        let label = Text::styled("short", TextStyle::new(16.0, Color::BLACK));
        let text = label.text();
        let mut runtime = UiRuntime::new(label);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("first layout succeeds");
        assert_eq!(painted_text(&mut runtime), "short");
        let _ = runtime.take_redraw_request();

        // Mounting registered the property: a direct write invalidates layout
        // without an explicit watch or bind.
        assert!(text.set("a much longer label".to_owned()));
        assert!(runtime.take_redraw_request());
        assert_eq!(painted_text(&mut runtime), "a much longer label");
    }

    #[test]
    fn a_binding_copies_state_into_the_label() {
        let state = Property::new(String::from("idle"));
        let label = Text::styled("idle", TextStyle::new(16.0, Color::BLACK));
        let text = label.text();
        let mut runtime = UiRuntime::new(label);
        let _binding = runtime.bind_layout(&text, &state);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("first layout succeeds");

        assert!(state.set(String::from("busy")));
        assert!(runtime.take_redraw_request());
        assert_eq!(painted_text(&mut runtime), "busy");
        // The paint above re-ran layout, which raises its own redraw request.
        let _ = runtime.take_redraw_request();

        // An equal source write is silent and keeps the shaped label.
        assert!(!state.set(String::from("busy")));
        assert!(!runtime.take_redraw_request());
    }

    #[test]
    fn equal_text_writes_do_not_reshape() {
        let calls = Rc::new(Cell::new(0));
        let mut environment = UiEnvironment::default();
        environment.set_text_shaper(CountingTextShaper {
            calls: Rc::clone(&calls),
            inner: FontdueTextShaper::ubuntu_light(),
        });
        let label = Text::styled("cached", TextStyle::new(16.0, Color::BLACK));
        let text = label.text();
        let mut runtime = UiRuntime::with_environment(label, environment);
        runtime.watch_layout(&text);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("first layout succeeds");
        assert_eq!(calls.get(), 1);

        assert!(!text.set(String::from("cached")));
        let _ = painted_text(&mut runtime);
        assert_eq!(calls.get(), 1);

        assert!(text.set(String::from("changed")));
        assert_eq!(painted_text(&mut runtime), "changed");
        assert_eq!(calls.get(), 2);

        assert!(!text.set(String::from("changed")));
        let _ = painted_text(&mut runtime);
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn pre_shaped_text_exposes_property_and_reshapes_on_update() {
        let layout = FontdueTextShaper::ubuntu_light().layout(
            "fixed",
            &TextStyle::new(12.0, Color::BLACK),
            None,
        );
        let label = Text::new(layout);
        let prop = label.text();
        assert_eq!(prop.get(), "fixed");

        let mut runtime = UiRuntime::new(label);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        assert_eq!(painted_text(&mut runtime), "fixed");

        prop.set("updated".to_owned());
        assert_eq!(painted_text(&mut runtime), "updated");
    }

    #[test]
    fn set_text_updates_pre_shaped_text_without_panicking() {
        let layout = FontdueTextShaper::ubuntu_light().layout(
            "fixed",
            &TextStyle::new(12.0, Color::BLACK),
            None,
        );
        let mut label = Text::new(layout);
        label.set_text("changed");
        assert_eq!(label.text().get(), "changed");
    }
}

#[cfg(test)]
mod selection_tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{
        Clipboard, Color, Constraints, InputEvent, Key, KeyCode, Modifiers, NamedKey, Point,
        PointerButton, PointerButtons, PointerEvent, PointerId, Size,
    };
    use drawen_render::{
        DisplayCommand, DisplayList, FontdueTextShaper, PaintContext, TextLayout, TextStyle,
    };
    use drawen_ui::UiRuntime;

    use super::Text;

    #[derive(Clone, Default)]
    struct SharedClipboard(Rc<RefCell<String>>);

    impl Clipboard for SharedClipboard {
        fn read_text(&mut self) -> Option<String> {
            let text = self.0.borrow();
            (!text.is_empty()).then(|| text.clone())
        }

        fn write_text(&mut self, text: &str) {
            text.clone_into(&mut self.0.borrow_mut());
        }
    }

    fn pointer(position: Point, up: bool) -> InputEvent {
        let event = PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: Some(PointerButton::Primary),
            buttons: if up {
                PointerButtons::NONE
            } else {
                PointerButtons::PRIMARY
            },
            modifiers: Modifiers::NONE,
            ..Default::default()
        };
        if up {
            InputEvent::PointerUp(event)
        } else {
            InputEvent::PointerDown(event)
        }
    }

    fn drag(position: Point) -> InputEvent {
        InputEvent::PointerMove(PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: None,
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn command(character: &str) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Character(character.to_string()),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::CONTROL,
        })
    }

    fn named(key: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(key),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    fn shifted(key: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(key),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::SHIFT,
        })
    }

    fn sample() -> (TextLayout, UiRuntime, SharedClipboard) {
        let layout = FontdueTextShaper::ubuntu_light().layout(
            "hello world",
            &TextStyle::new(16.0, Color::BLACK),
            None,
        );
        let mut runtime = UiRuntime::new(Text::new(layout.clone()).selectable());
        let clipboard = SharedClipboard::default();
        runtime.set_clipboard(clipboard.clone());
        runtime
            .layout(Constraints::loose(
                Size::new(400.0, 100.0).expect("valid constraints"),
            ))
            .expect("layout succeeds");
        (layout, runtime, clipboard)
    }

    fn middle_y(layout: &TextLayout) -> f32 {
        layout.size().height() / 2.0
    }

    #[test]
    fn dragging_across_the_text_selects_and_copies_everything() {
        let (layout, mut runtime, clipboard) = sample();
        let y = middle_y(&layout);
        let _ = runtime.dispatch_event(&pointer(Point::new(0.0, y), false));
        let _ = runtime.dispatch_event(&drag(Point::new(layout.size().width() + 50.0, y)));
        let _ = runtime.dispatch_event(&pointer(Point::new(layout.size().width() + 50.0, y), true));
        let _ = runtime.dispatch_event(&command("c"));
        assert_eq!(*clipboard.0.borrow(), "hello world");
    }

    #[test]
    fn double_click_selects_a_word_and_copies_it() {
        let (layout, mut runtime, clipboard) = sample();
        let point = Point::new(layout.caret_x(8) + 1.0, middle_y(&layout));
        let _ = runtime.dispatch_event(&pointer(point, false));
        let _ = runtime.dispatch_event(&pointer(point, true));
        let _ = runtime.dispatch_event(&pointer(point, false));
        let _ = runtime.dispatch_event(&pointer(point, true));
        let _ = runtime.dispatch_event(&command("c"));
        assert_eq!(*clipboard.0.borrow(), "world");
    }

    #[test]
    fn ctrl_a_selects_all_and_escape_clears() {
        let (_layout, mut runtime, clipboard) = sample();
        runtime
            .focus_widget(runtime.root())
            .expect("selectable text accepts focus");
        let _ = runtime.dispatch_event(&command("a"));
        let _ = runtime.dispatch_event(&command("c"));
        assert_eq!(*clipboard.0.borrow(), "hello world");

        clipboard.0.borrow_mut().clear();
        let _ = runtime.dispatch_event(&named(NamedKey::Escape));
        let _ = runtime.dispatch_event(&command("c"));
        assert!(clipboard.0.borrow().is_empty());
    }

    #[test]
    fn shift_arrows_extend_the_selection_from_the_caret() {
        let (_layout, mut runtime, clipboard) = sample();
        runtime
            .focus_widget(runtime.root())
            .expect("selectable text accepts focus");
        for _ in 0..5 {
            assert!(
                runtime
                    .dispatch_event(&shifted(NamedKey::ArrowRight))
                    .is_handled()
            );
        }
        let _ = runtime.dispatch_event(&command("c"));
        assert_eq!(*clipboard.0.borrow(), "hello");

        // Shift+Left shrinks the selection back toward the anchor.
        clipboard.0.borrow_mut().clear();
        let _ = runtime.dispatch_event(&shifted(NamedKey::ArrowLeft));
        let _ = runtime.dispatch_event(&command("c"));
        assert_eq!(*clipboard.0.borrow(), "hell");
    }

    #[test]
    fn plain_arrows_collapse_to_the_selection_edge() {
        let (_layout, mut runtime, clipboard) = sample();
        runtime
            .focus_widget(runtime.root())
            .expect("selectable text accepts focus");
        let _ = runtime.dispatch_event(&command("a"));
        let _ = runtime.dispatch_event(&named(NamedKey::ArrowLeft));
        for _ in 0..5 {
            let _ = runtime.dispatch_event(&shifted(NamedKey::ArrowRight));
        }
        let _ = runtime.dispatch_event(&command("c"));
        assert_eq!(*clipboard.0.borrow(), "hello");

        // ArrowRight from a full selection lands at the end, so Shift+Left
        // grows the selection backward from there.
        clipboard.0.borrow_mut().clear();
        let _ = runtime.dispatch_event(&command("a"));
        let _ = runtime.dispatch_event(&named(NamedKey::ArrowRight));
        for _ in 0..5 {
            let _ = runtime.dispatch_event(&shifted(NamedKey::ArrowLeft));
        }
        let _ = runtime.dispatch_event(&command("c"));
        assert_eq!(*clipboard.0.borrow(), "world");
    }

    #[test]
    fn home_and_end_jump_and_shift_extends_to_the_ends() {
        let (_layout, mut runtime, clipboard) = sample();
        runtime
            .focus_widget(runtime.root())
            .expect("selectable text accepts focus");
        let _ = runtime.dispatch_event(&command("a"));
        let _ = runtime.dispatch_event(&named(NamedKey::Home));
        assert!(
            runtime
                .widget_as::<Text>(runtime.root())
                .expect("root is the label")
                .selection()
                .is_empty()
        );
        let _ = runtime.dispatch_event(&shifted(NamedKey::End));
        let _ = runtime.dispatch_event(&command("c"));
        assert_eq!(*clipboard.0.borrow(), "hello world");
    }

    #[test]
    fn repeated_shift_arrows_step_whole_utf8_characters() {
        let layout = FontdueTextShaper::ubuntu_light().layout(
            "héllo",
            &TextStyle::new(16.0, Color::BLACK),
            None,
        );
        let mut runtime = UiRuntime::new(Text::new(layout).selectable());
        runtime
            .layout(Constraints::loose(
                Size::new(400.0, 100.0).expect("valid constraints"),
            ))
            .expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("selectable text accepts focus");
        let _ = runtime.dispatch_event(&shifted(NamedKey::ArrowRight));
        // An auto-repeated press steps one more whole character: "é" is two
        // bytes, so the selection covers three.
        let repeated = InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(NamedKey::ArrowRight),
            code: KeyCode::Unidentified,
            repeat: true,
            modifiers: Modifiers::SHIFT,
        });
        assert!(runtime.dispatch_event(&repeated).is_handled());
        let label = runtime
            .widget_as::<Text>(runtime.root())
            .expect("root is the label");
        assert_eq!(label.selection(), 0..3);
        assert_eq!(label.selected_text(), Some("hé"));
    }

    #[test]
    fn an_external_text_change_clears_the_selection() {
        let label = Text::styled("hello world", TextStyle::new(16.0, Color::BLACK)).selectable();
        let text = label.text();
        let mut runtime = UiRuntime::new(label);
        runtime.watch_layout(&text);
        runtime
            .layout(Constraints::loose(
                Size::new(400.0, 100.0).expect("valid constraints"),
            ))
            .expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("selectable text accepts focus");
        let _ = runtime.dispatch_event(&command("a"));
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        assert!(
            list.commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::FillRect { .. })),
            "the selection paints highlight rects"
        );

        assert!(text.set(String::from("bye")));
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        assert!(
            !list
                .commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::FillRect { .. })),
            "an external text change clears the selection"
        );
    }

    #[test]
    fn plain_text_is_not_selectable() {
        let layout = FontdueTextShaper::ubuntu_light().layout(
            "hello world",
            &TextStyle::new(16.0, Color::BLACK),
            None,
        );
        let mut runtime = UiRuntime::new(Text::new(layout));
        let clipboard = SharedClipboard::default();
        runtime.set_clipboard(clipboard.clone());
        runtime
            .layout(Constraints::loose(
                Size::new(400.0, 100.0).expect("valid constraints"),
            ))
            .expect("layout succeeds");
        assert!(runtime.focus_widget(runtime.root()).is_ok());
        assert!(runtime.focused_widget().is_none());
        let _ = runtime.dispatch_event(&command("a"));
        let _ = runtime.dispatch_event(&command("c"));
        assert!(clipboard.0.borrow().is_empty());
    }

    #[test]
    fn programmatic_select_paints_a_highlight_and_copies_the_range() {
        let (_layout, mut runtime, clipboard) = sample();
        runtime
            .focus_widget(runtime.root())
            .expect("selectable text accepts focus");
        assert!(
            runtime
                .widget_mut_as::<Text>(runtime.root())
                .expect("the root is the label")
                .select(0..5)
        );
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        assert!(
            list.commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::FillRect { .. })),
            "a programmatic selection paints highlight rects"
        );
        let _ = runtime.dispatch_event(&command("c"));
        assert_eq!(*clipboard.0.borrow(), "hello");
    }

    #[test]
    fn select_clamps_to_whole_characters_and_the_text_length() {
        // "héllo": h=0, é=1..3, l=3, l=4, o=5; six bytes total.
        let layout = FontdueTextShaper::ubuntu_light().layout(
            "héllo",
            &TextStyle::new(16.0, Color::BLACK),
            None,
        );
        let mut runtime = UiRuntime::new(Text::new(layout).selectable());
        runtime
            .layout(Constraints::loose(
                Size::new(400.0, 100.0).expect("valid constraints"),
            ))
            .expect("layout succeeds");
        let label = runtime
            .widget_mut_as::<Text>(runtime.root())
            .expect("the root is the label");
        // A collapsed range inside é floors its start and ceils its end, so the
        // whole character is selected instead of splitting it.
        assert!(label.select(2..2));
        assert_eq!(label.selection(), 1..3);
        assert_eq!(label.selected_text(), Some("é"));
        // An out-of-range end clamps to the text length.
        assert!(label.select(0..999));
        assert_eq!(label.selection(), 0..6);
        assert_eq!(label.selected_text(), Some("héllo"));
    }

    #[test]
    // The reversed range is deliberate: select() must normalize it.
    #[allow(clippy::reversed_empty_ranges)]
    fn select_normalizes_reversed_ranges_and_equal_writes_are_silent() {
        let (_layout, mut runtime, _clipboard) = sample();
        let label = runtime
            .widget_mut_as::<Text>(runtime.root())
            .expect("the root is the label");
        assert!(label.select(5..0));
        assert_eq!(label.selection(), 0..5);
        assert!(!label.select(0..5), "an equal selection write is silent");
        assert!(label.select(6..11));
        assert_eq!(label.selected_text(), Some("world"));
    }

    #[test]
    fn clear_selection_removes_the_highlight() {
        let (_layout, mut runtime, _clipboard) = sample();
        runtime
            .widget_mut_as::<Text>(runtime.root())
            .expect("the root is the label")
            .select(0..5);
        assert!(
            runtime
                .widget_mut_as::<Text>(runtime.root())
                .expect("the root is the label")
                .clear_selection()
        );
        assert!(
            !runtime
                .widget_mut_as::<Text>(runtime.root())
                .expect("the root is the label")
                .clear_selection(),
            "clearing an empty selection is silent"
        );
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        assert!(
            !list
                .commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::FillRect { .. })),
            "a cleared selection paints no highlight"
        );
    }

    #[test]
    fn select_on_decorative_text_stores_but_does_not_paint() {
        let layout = FontdueTextShaper::ubuntu_light().layout(
            "hello world",
            &TextStyle::new(16.0, Color::BLACK),
            None,
        );
        let mut runtime = UiRuntime::new(Text::new(layout));
        runtime
            .layout(Constraints::loose(
                Size::new(400.0, 100.0).expect("valid constraints"),
            ))
            .expect("layout succeeds");
        let label = runtime
            .widget_mut_as::<Text>(runtime.root())
            .expect("the root is the label");
        assert!(label.select(0..5));
        assert_eq!(label.selected_text(), Some("hello"));
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        assert!(
            !list
                .commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::FillRect { .. })),
            "a decorative label never paints a selection highlight"
        );
    }
}

#[cfg(test)]
mod rich_text_tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{
        Color, Constraints, InputEvent, Modifiers, Point, PointerButton, PointerButtons,
        PointerEvent, PointerId, Size,
    };
    use drawen_render::{
        DisplayCommand, DisplayList, PaintContext, RasterImage, TextIcon, TextSpan, TextStyle,
    };
    use drawen_ui::UiRuntime;

    use super::{Text, TextLink};

    fn pointer_down(position: Point) -> InputEvent {
        InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn mount(widget: Text) -> UiRuntime {
        let mut runtime = UiRuntime::new(widget);
        runtime
            .layout(Constraints::loose(
                Size::new(400.0, 100.0).expect("valid constraints"),
            ))
            .expect("layout succeeds");
        runtime
    }

    fn relayout(runtime: &mut UiRuntime) {
        runtime
            .layout(Constraints::loose(
                Size::new(400.0, 100.0).expect("valid constraints"),
            ))
            .expect("layout succeeds");
    }

    #[test]
    fn spans_recolor_the_shaped_label() {
        let red = Color::rgb(1.0, 0.0, 0.0);
        let runtime = mount(
            Text::styled("hello world", TextStyle::new(16.0, Color::BLACK))
                .with_spans(vec![TextSpan::colored(0..5, red)]),
        );
        let label = runtime
            .widget_as::<Text>(runtime.root())
            .expect("the root is the label");
        let colors = label
            .text_layout()
            .run_colors()
            .expect("spans produce run colors");
        assert_eq!(colors[0], red);
        assert_eq!(*colors.last().expect("a trailing base run"), Color::BLACK);
    }

    #[test]
    fn set_spans_reshapes_and_clearing_removes_run_colors() {
        let mut runtime = mount(Text::styled(
            "hello world",
            TextStyle::new(16.0, Color::BLACK),
        ));
        assert!(
            runtime
                .widget_as::<Text>(runtime.root())
                .expect("label")
                .text_layout()
                .run_colors()
                .is_none()
        );
        runtime
            .widget_mut_as::<Text>(runtime.root())
            .expect("label")
            .set_spans(vec![TextSpan::colored(0..5, Color::rgb(1.0, 0.0, 0.0))]);
        relayout(&mut runtime);
        assert!(
            runtime
                .widget_as::<Text>(runtime.root())
                .expect("label")
                .text_layout()
                .run_colors()
                .is_some()
        );
        runtime
            .widget_mut_as::<Text>(runtime.root())
            .expect("label")
            .set_spans(Vec::new());
        relayout(&mut runtime);
        assert!(
            runtime
                .widget_as::<Text>(runtime.root())
                .expect("label")
                .text_layout()
                .run_colors()
                .is_none()
        );
    }

    #[test]
    fn link_click_emits_the_url_without_selectable() {
        let mut runtime = mount(
            Text::styled("hello world", TextStyle::new(16.0, Color::BLACK))
                .with_link(0..5, "https://example.com"),
        );
        let emitted = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = Rc::clone(&emitted);
        let _subscription = runtime
            .widget_as::<Text>(runtime.root())
            .expect("label")
            .link_activated()
            .subscribe(move |url| sink.borrow_mut().push(url.clone()));
        let bounds = runtime
            .widget_as::<Text>(runtime.root())
            .expect("label")
            .text_layout()
            .clusters()[0]
            .bounds();
        let point = Point::new(
            bounds.origin.x + bounds.size.width() / 2.0,
            bounds.origin.y + bounds.size.height() / 2.0,
        );
        let _ = runtime.dispatch_event(&pointer_down(point));
        assert_eq!(*emitted.borrow(), vec!["https://example.com".to_string()]);
    }

    #[test]
    fn click_outside_a_link_does_not_emit() {
        let mut runtime = mount(
            Text::styled("hello world", TextStyle::new(16.0, Color::BLACK))
                .with_link(0..5, "https://example.com"),
        );
        let emitted = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = Rc::clone(&emitted);
        let _subscription = runtime
            .widget_as::<Text>(runtime.root())
            .expect("label")
            .link_activated()
            .subscribe(move |url| sink.borrow_mut().push(url.clone()));
        // The last cluster sits in "world", outside the linked range.
        let label = runtime.widget_as::<Text>(runtime.root()).expect("label");
        let clusters = label.text_layout().clusters();
        let bounds = clusters.last().expect("a trailing cluster").bounds();
        let point = Point::new(
            bounds.origin.x + bounds.size.width() / 2.0,
            bounds.origin.y + bounds.size.height() / 2.0,
        );
        let _ = runtime.dispatch_event(&pointer_down(point));
        assert!(emitted.borrow().is_empty());
    }

    #[test]
    fn links_paint_an_underline() {
        let mut runtime = mount(
            Text::styled("hello world", TextStyle::new(16.0, Color::BLACK))
                .with_link(0..5, "https://example.com"),
        );
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        assert!(
            list.commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::FillRect { .. })),
            "a link paints an underline rect"
        );
        assert!(
            list.commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::DrawText { .. })),
            "the label still paints its text"
        );
    }

    #[test]
    fn set_links_replaces_the_link_set() {
        let mut runtime = mount(Text::styled(
            "hello world",
            TextStyle::new(16.0, Color::BLACK),
        ));
        runtime
            .widget_mut_as::<Text>(runtime.root())
            .expect("label")
            .set_links(vec![TextLink::new(6..11, "https://world.example")]);
        let label = runtime.widget_as::<Text>(runtime.root()).expect("label");
        assert_eq!(label.links().len(), 1);
        assert_eq!(label.links()[0].url(), "https://world.example");
        assert_eq!(label.links()[0].range(), 6..11);
    }

    fn icon_image() -> std::sync::Arc<RasterImage> {
        std::sync::Arc::new(RasterImage::new(2, 2, vec![255; 16]).expect("a valid 2x2 image"))
    }

    #[test]
    fn icon_blits_an_image_into_the_reserved_slot() {
        let icon = TextIcon::new(1, icon_image(), Size::new(20.0, 16.0).expect("valid size"));
        let mut runtime = mount(
            Text::styled("a\u{FFFC}b", TextStyle::new(16.0, Color::BLACK)).with_icons(vec![icon]),
        );
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        assert!(
            list.commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::DrawImage { .. })),
            "an inline icon paints a DrawImage command"
        );
        assert!(
            list.commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::DrawText { .. })),
            "the label still paints its text"
        );
    }

    #[test]
    fn icon_reserves_advance_in_the_label_size() {
        let plain = mount(Text::styled("ab", TextStyle::new(16.0, Color::BLACK)));
        let plain_width = plain
            .widget_as::<Text>(plain.root())
            .expect("label")
            .text_layout()
            .size()
            .width();
        let icon = TextIcon::new(1, icon_image(), Size::new(20.0, 16.0).expect("valid size"));
        let with_icon = mount(
            Text::styled("a\u{FFFC}b", TextStyle::new(16.0, Color::BLACK)).with_icons(vec![icon]),
        );
        let icon_width = with_icon
            .widget_as::<Text>(with_icon.root())
            .expect("label")
            .text_layout()
            .size()
            .width();
        assert!(
            (icon_width - (plain_width + 20.0)).abs() < 0.01,
            "the icon reserves its advance: {icon_width} vs {}",
            plain_width + 20.0
        );
    }

    #[test]
    fn set_icons_reshapes_and_clearing_restores_plain() {
        let mut runtime = mount(Text::styled(
            "a\u{FFFC}b",
            TextStyle::new(16.0, Color::BLACK),
        ));
        let before = runtime
            .widget_as::<Text>(runtime.root())
            .expect("label")
            .text_layout()
            .size()
            .width();
        runtime
            .widget_mut_as::<Text>(runtime.root())
            .expect("label")
            .set_icons(vec![TextIcon::new(
                1,
                icon_image(),
                Size::new(40.0, 16.0).expect("valid size"),
            )]);
        relayout(&mut runtime);
        let after = runtime
            .widget_as::<Text>(runtime.root())
            .expect("label")
            .text_layout()
            .size()
            .width();
        assert!(after > before, "registering an icon widens the label");
        runtime
            .widget_mut_as::<Text>(runtime.root())
            .expect("label")
            .set_icons(Vec::new());
        relayout(&mut runtime);
        let cleared = runtime
            .widget_as::<Text>(runtime.root())
            .expect("label")
            .text_layout()
            .size()
            .width();
        assert!(
            (cleared - before).abs() < 0.01,
            "clearing icons restores the plain shaping"
        );
    }
}

#[cfg(test)]
mod themed_text_tests {
    use std::{cell::Cell, rc::Rc};

    use drawen_core::{Color, Constraints, Point, Rect, Size};
    use drawen_render::{
        DisplayCommand, DisplayList, FontWeight, FontdueTextShaper, PaintContext, TextLayout,
        TextShaper, TextStyle,
    };
    use drawen_ui::{
        DarkTheme, DssStyle, LightTheme, Property, StyleSheet, Theme, ThemeColor, UiEnvironment,
        UiRuntime, Widget,
    };

    use super::{Text, TextRole};

    struct CountingShaper {
        calls: Rc<Cell<usize>>,
        inner: FontdueTextShaper,
    }

    impl TextShaper for CountingShaper {
        fn layout(&self, text: &str, style: &TextStyle, width: Option<f32>) -> TextLayout {
            self.calls.set(self.calls.get() + 1);
            self.inner.layout(text, style, width)
        }
    }

    fn mount(text: Text) -> UiRuntime {
        let mut runtime = UiRuntime::new(text);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        runtime
    }

    #[test]
    fn semantic_roles_resolve_color_and_size_from_active_theme() {
        let light = LightTheme;
        let body = mount(Text::body("Sample"));
        let label = mount(Text::label("Sample"));
        let heading = mount(Text::heading("Sample"));
        let caption = mount(Text::caption("Sample"));
        let muted = mount(Text::muted("Sample"));

        let body_layout = body
            .widget_as::<Text>(body.root())
            .expect("body")
            .text_layout();
        let label_layout = label
            .widget_as::<Text>(label.root())
            .expect("label")
            .text_layout();
        let heading_layout = heading
            .widget_as::<Text>(heading.root())
            .expect("heading")
            .text_layout();
        let caption_layout = caption
            .widget_as::<Text>(caption.root())
            .expect("caption")
            .text_layout();
        let muted_layout = muted
            .widget_as::<Text>(muted.root())
            .expect("muted")
            .text_layout();

        assert_eq!(body_layout.color(), light.foreground());
        assert_eq!(label_layout.color(), light.foreground());
        assert_eq!(heading_layout.color(), light.foreground());
        assert_eq!(caption_layout.color(), light.muted_foreground());
        assert_eq!(muted_layout.color(), light.muted_foreground());

        assert_eq!(body_layout.size(), label_layout.size());
        assert_eq!(body_layout.size(), muted_layout.size());
        assert!(
            heading_layout.size().height() > body_layout.size().height(),
            "heading uses font_size_xl"
        );
        assert!(
            caption_layout.size().height() < body_layout.size().height(),
            "caption uses font_size_sm"
        );
    }

    #[test]
    fn themed_text_follows_live_theme_switches_without_reshaping() {
        let calls = Rc::new(Cell::new(0));
        let mut environment = UiEnvironment::new(DarkTheme);
        environment.set_text_shaper(CountingShaper {
            calls: Rc::clone(&calls),
            inner: FontdueTextShaper::ubuntu_light(),
        });
        let mut runtime = UiRuntime::with_environment(Text::label("Submit"), environment);

        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("dark layout succeeds");
        assert_eq!(calls.get(), 1);
        assert_eq!(
            runtime
                .widget_as::<Text>(runtime.root())
                .expect("label")
                .text_layout()
                .color(),
            DarkTheme.foreground()
        );

        runtime.environment_mut().set_theme(LightTheme);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("light layout succeeds");
        assert_eq!(
            calls.get(),
            1,
            "switching between themes with the same font metrics updates color without reshaping"
        );
        assert_eq!(
            runtime
                .widget_as::<Text>(runtime.root())
                .expect("label")
                .text_layout()
                .color(),
            LightTheme.foreground()
        );

        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        match &list.commands()[0] {
            DisplayCommand::DrawText { layout, .. } => {
                assert_eq!(layout.color(), LightTheme.foreground());
            }
            other => panic!("expected DrawText, got {other:?}"),
        }
    }

    #[test]
    fn themed_text_respects_dss_and_builder_overrides() {
        let sheet =
            StyleSheet::parse("text { color: #ff0000; font-size: 24px; }").expect("valid DSS");
        let mut environment = UiEnvironment::new(DarkTheme);
        environment.set_stylesheet(Some(sheet));
        let mut runtime = UiRuntime::with_environment(Text::body("Alert"), environment);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let dss_layout = runtime
            .widget_as::<Text>(runtime.root())
            .expect("label")
            .text_layout();
        assert_eq!(dss_layout.color(), Color::rgba8(255, 0, 0, 255));
        let plain = mount(Text::body("Alert"));
        assert!(
            dss_layout.size().height()
                > plain
                    .widget_as::<Text>(plain.root())
                    .expect("plain")
                    .text_layout()
                    .size()
                    .height(),
            "DSS font-size overrides role size"
        );

        // Builder overrides: semantic theme color follows live theme switches.
        let mut accent_runtime = UiRuntime::with_environment(
            Text::body("Accent")
                .with_theme_color(ThemeColor::Accent)
                .with_font_size(22.0)
                .with_weight(FontWeight::BOLD),
            UiEnvironment::new(DarkTheme),
        );
        accent_runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        assert_eq!(
            accent_runtime
                .widget_as::<Text>(accent_runtime.root())
                .expect("label")
                .text_layout()
                .color(),
            DarkTheme.accent()
        );
        accent_runtime.environment_mut().set_theme(LightTheme);
        accent_runtime
            .layout(Constraints::UNBOUNDED)
            .expect("light layout succeeds");
        assert_eq!(
            accent_runtime
                .widget_as::<Text>(accent_runtime.root())
                .expect("label")
                .text_layout()
                .color(),
            LightTheme.accent()
        );
    }

    #[test]
    fn paint_styled_resolves_theme_color_against_passed_environment() {
        let runtime = mount(Text::muted("Hint"));
        let label = runtime.widget_as::<Text>(runtime.root()).expect("label");
        let dark_env = UiEnvironment::new(DarkTheme);
        let mut list = DisplayList::new();
        label.paint_styled(
            &mut PaintContext::new(&mut list),
            &dark_env,
            Rect::new(Point::ZERO, Size::new(100.0, 20.0).expect("valid size")),
            &DssStyle::default(),
        );
        match &list.commands()[0] {
            DisplayCommand::DrawText { layout, .. } => {
                assert_eq!(layout.color(), DarkTheme.muted_foreground());
            }
            other => panic!("expected DrawText, got {other:?}"),
        }
    }

    #[test]
    fn themed_text_exposes_bindable_property_and_role() {
        let label = Text::caption("Initial");
        assert_eq!(label.role(), Some(TextRole::Caption));
        let prop = label.text();
        let state = Property::new(String::from("Updated"));
        let mut runtime = UiRuntime::new(label);
        let _binding = runtime.bind_layout(&prop, &state);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        assert_eq!(
            runtime
                .widget_as::<Text>(runtime.root())
                .expect("label")
                .text_layout()
                .text(),
            "Updated"
        );
    }
}
