//! A read-only rendered Markdown document with links and scrolling.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use drawen_core::{
    Color, Constraints, InputEvent, Key, Modifiers, NamedKey, Point, PointerButton, PointerEvent,
    Rect, Size, WheelDelta,
};
use drawen_render::{Font, FontFamily, FontStyle, FontWeight, PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityRole, AccessibilityState, DssStyle, EventContext, EventPhase,
    EventStatus, LayoutContext, LayoutResult, Property, PropertyRegistration, Scrollbar,
    ScrollbarAxis, ScrollbarGeometry, ScrollbarMetrics, ScrollbarPress, Signal, StyleTarget,
    UiEnvironment, Widget,
};

const DEFAULT_WIDTH: f32 = 480.0;
const DEFAULT_HEIGHT: f32 = 320.0;
const PADDING: f32 = 12.0;
const BLOCK_GAP: f32 = 10.0;
const HEADING_TOP: f32 = 6.0;
const CODE_PAD: f32 = 6.0;
const LIST_INDENT: f32 = 26.0;
const ITEM_GAP: f32 = 2.0;
const QUOTE_INDENT: f32 = 14.0;
const QUOTE_BAR: f32 = 3.0;
const OVERSCAN: usize = 1;
const CACHE_LIMIT: usize = 512;
const HEADING_SCALES: [f32; 6] = [1.6, 1.4, 1.25, 1.1, 1.0, 0.9];

/// One inline run of a Markdown paragraph.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct Span {
    text: String,
    kind: SpanKind,
}

/// The inline markup of a [`Span`].
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
enum SpanKind {
    Plain,
    Bold,
    Italic,
    Code,
    Link(String),
}

/// One parsed Markdown block.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
enum Block {
    Heading {
        level: u8,
        spans: Vec<Span>,
    },
    Paragraph {
        spans: Vec<Span>,
    },
    Code {
        lines: Vec<String>,
    },
    List {
        ordered: bool,
        items: Vec<Vec<Span>>,
    },
    Quote {
        spans: Vec<Span>,
    },
    Rule,
}

/// The source shared between a [`MarkdownView`] and its [`MarkdownViewHandle`].
struct MarkdownData {
    source: String,
    revision: u64,
}

/// A UI-thread handle for replacing the source of a retained [`MarkdownView`].
///
/// Write through the handle and call `UiRuntime::invalidate_layout`; the
/// document reparses on the next layout and the scroll offset clamps to the
/// new content height.
#[derive(Clone)]
pub struct MarkdownViewHandle {
    data: Rc<RefCell<MarkdownData>>,
}

impl MarkdownViewHandle {
    /// Replaces the Markdown source.
    pub fn set_source(&self, source: impl Into<String>) {
        let mut data = self.data.borrow_mut();
        data.source = source.into();
        data.revision += 1;
    }
}

/// Statistics for the shaped-block cache.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MarkdownCacheStats {
    /// Shape requests served from the cache.
    pub hits: u64,
    /// Shape requests that shaped the block again.
    pub misses: u64,
    /// Blocks currently retained in the cache.
    pub blocks: usize,
}

/// One shaped fragment of a visual line.
struct Fragment {
    layout: Arc<TextLayout>,
    x: f32,
    link: Option<String>,
}

/// One shaped visual line of a block.
struct ShapedLine {
    fragments: Vec<Fragment>,
    height: f32,
    indent: f32,
    prefix: Option<Arc<TextLayout>>,
}

/// A shaped block ready to paint.
struct ShapedBlock {
    lines: Vec<ShapedLine>,
    height: f32,
    content_height: f32,
    top_pad: f32,
}

/// A visible block positioned for paint.
struct VisibleBlock {
    index: usize,
    shaped: Arc<ShapedBlock>,
    y: f32,
}

/// A clickable link region in content coordinates.
struct LinkTarget {
    rect: Rect,
    url: String,
}

/// The fonts derived once per layout pass.
struct BlockFonts {
    base: Font,
    bold: Font,
    italic: Font,
    mono: Font,
    base_size: f32,
}

/// A read-only rendered Markdown document.
///
/// The source is plain text parsed into a modest Markdown subset: ATX
/// headings, paragraphs with soft line breaks, fenced code blocks, bullet
/// and numbered lists, block quotes, horizontal rules, and inline bold,
/// italic, code, and links (with backslash escapes). Tables, nested lists,
/// images, and HTML are not supported. Replace the source through the
/// cloneable [`MarkdownViewHandle`] followed by
/// `runtime.invalidate_layout()`.
///
/// Block heights are measured once per source or width change; only the
/// visible window is painted, and shaped blocks live in a bounded cache
/// ([`Self::cache_stats`]) that evicts down to the visible window. Code
/// blocks use a monospace family request with fallback and clip
/// horizontally; quotes paint a native bar; links paint in the accent color
/// with an underline and emit user-only [`Self::link_activated`] on click —
/// the application owns navigation.
///
/// The wheel scrolls a bindable `offset()` (bind it with `bind_layout`),
/// PageUp/PageDown scroll a page, Home/End jump, and Ctrl/Cmd+C copies the
/// raw source to the clipboard. There is no text selection. When the
/// document overflows, an overlay scrollbar appears along the trailing edge:
/// drag its thumb to scroll or click the track to page by a viewport.
pub struct MarkdownView {
    data: Rc<RefCell<MarkdownData>>,
    blocks: Vec<Block>,
    blocks_revision: Option<u64>,
    heights: Vec<Option<f32>>,
    heights_key: Option<(u64, u32)>,
    tops: Vec<f32>,
    total_height: f32,
    offset: Property<f32>,
    viewport: Size,
    visible: Vec<VisibleBlock>,
    link_targets: Vec<LinkTarget>,
    cache: HashMap<u64, Arc<ShapedBlock>>,
    hits: u64,
    misses: u64,
    link_activated: Signal<String>,
    label: Option<String>,
    bar: Scrollbar,
    bar_metrics: Option<ScrollbarMetrics>,
}

impl MarkdownView {
    /// Creates a view rendering `source`.
    #[must_use]
    pub fn new(source: impl Into<String>) -> Self {
        let mut view = Self {
            data: Rc::new(RefCell::new(MarkdownData {
                source: source.into(),
                revision: 0,
            })),
            blocks: Vec::new(),
            blocks_revision: None,
            heights: Vec::new(),
            heights_key: None,
            tops: Vec::new(),
            total_height: 0.0,
            offset: Property::normalized(0.0, normalize_offset),
            viewport: Size::ZERO,
            visible: Vec::new(),
            link_targets: Vec::new(),
            cache: HashMap::new(),
            hits: 0,
            misses: 0,
            link_activated: Signal::new(),
            label: None,
            bar: Scrollbar::new(),
            bar_metrics: None,
        };
        view.rebuild_blocks();
        view
    }

    /// Returns this view with an accessible name.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns the scroll offset property shared with this view.
    ///
    /// The stored value is finite and non-negative; the upper bound depends
    /// on the content height and viewport and is applied on the next layout.
    /// The offset selects the visible blocks, so bind state with
    /// `bind_layout`.
    pub fn offset(&self) -> Property<f32> {
        self.offset.clone()
    }

    /// Returns a signal emitted when the user clicks a link.
    ///
    /// The payload is the raw URL; the application owns navigation.
    #[must_use]
    pub fn link_activated(&self) -> Signal<String> {
        self.link_activated.clone()
    }

    /// Returns a handle for replacing the source on the retained widget.
    #[must_use]
    pub fn handle(&self) -> MarkdownViewHandle {
        MarkdownViewHandle {
            data: Rc::clone(&self.data),
        }
    }

    /// Replaces the Markdown source and reparses. Invalidate layout
    /// afterwards when the widget is retained by a runtime.
    pub fn set_source(&mut self, source: impl Into<String>) {
        self.handle().set_source(source);
        self.rebuild_blocks();
    }

    /// Returns a clone of the raw Markdown source.
    #[must_use]
    pub fn source(&self) -> String {
        self.data.borrow().source.clone()
    }

    /// Returns the number of parsed blocks.
    #[must_use]
    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }

    /// Returns the number of blocks painted for the current viewport.
    #[must_use]
    pub fn visible_block_count(&self) -> usize {
        self.visible.len()
    }

    /// Returns the number of shaped blocks retained for key-based reuse.
    #[must_use]
    pub fn cached_block_count(&self) -> usize {
        self.cache.len()
    }

    /// Returns the shaped-block cache statistics.
    #[must_use]
    pub fn cache_stats(&self) -> MarkdownCacheStats {
        MarkdownCacheStats {
            hits: self.hits,
            misses: self.misses,
            blocks: self.cache.len(),
        }
    }

    /// Returns the total measured content height.
    #[must_use]
    pub fn content_height(&self) -> f32 {
        self.total_height
    }

    /// Reparses the source when it changed.
    fn rebuild_blocks(&mut self) {
        let revision = self.data.borrow().revision;
        if self.blocks_revision == Some(revision) {
            return;
        }
        let data = self.data.borrow();
        self.blocks = parse_blocks(&data.source);
        self.blocks_revision = Some(revision);
        self.heights_key = None;
    }

    fn max_scroll(&self) -> f32 {
        (self.total_height - self.viewport.height()).max(0.0)
    }

    /// Returns the shaped block, reusing the cache when possible.
    fn shaped(
        &mut self,
        index: usize,
        environment: &UiEnvironment,
        fonts: &BlockFonts,
        width: f32,
        foreground: Color,
    ) -> Arc<ShapedBlock> {
        let key = block_key(&self.blocks[index], width);
        if let Some(shaped) = self.cache.get(&key) {
            self.hits += 1;
            return Arc::clone(shaped);
        }
        self.misses += 1;
        let shaped = Arc::new(shape_block(
            &self.blocks[index],
            environment,
            fonts,
            width,
            foreground,
        ));
        self.cache.insert(key, Arc::clone(&shaped));
        shaped
    }

    /// Measures every block once per source or width change.
    fn measure(
        &mut self,
        environment: &UiEnvironment,
        fonts: &BlockFonts,
        width: f32,
        foreground: Color,
    ) {
        let revision = self.data.borrow().revision;
        let key = (revision, width.to_bits());
        if self.heights_key != Some(key) {
            self.heights = vec![None; self.blocks.len()];
            self.heights_key = Some(key);
            self.cache.clear();
        }
        for index in 0..self.blocks.len() {
            if self.heights[index].is_none() {
                let shaped = self.shaped(index, environment, fonts, width, foreground);
                self.heights[index] = Some(shaped.height);
            }
        }
        self.tops.clear();
        self.tops.push(0.0);
        let mut total = 0.0;
        for height in &self.heights {
            total += height.unwrap_or(0.0);
            self.tops.push(total);
        }
        self.total_height = total;
    }

    /// Collects the visible blocks and their link regions.
    fn refresh_visible(
        &mut self,
        environment: &UiEnvironment,
        fonts: &BlockFonts,
        width: f32,
        foreground: Color,
    ) {
        self.visible.clear();
        self.link_targets.clear();
        let offset = self.offset.get();
        let bottom = offset + self.viewport.height();
        let first = self
            .tops
            .partition_point(|&top| top <= offset)
            .saturating_sub(1 + OVERSCAN);
        let last =
            (self.tops.partition_point(|&top| top < bottom) + OVERSCAN).min(self.blocks.len());
        for index in first..last {
            let shaped = self.shaped(index, environment, fonts, width, foreground);
            let y = self.tops[index] - offset;
            let mut line_y = shaped.top_pad;
            for line in &shaped.lines {
                for fragment in &line.fragments {
                    if let Some(url) = &fragment.link {
                        let x = PADDING + line.indent + fragment.x;
                        self.link_targets.push(LinkTarget {
                            rect: Rect::new(
                                Point::new(x, self.tops[index] + line_y),
                                size(fragment.layout.size().width(), line.height),
                            ),
                            url: url.clone(),
                        });
                    }
                }
                line_y += line.height;
            }
            self.visible.push(VisibleBlock { index, shaped, y });
        }
        if self.cache.len() > CACHE_LIMIT {
            let visible: HashSet<u64> = self
                .visible
                .iter()
                .map(|block| block_key(&self.blocks[block.index], width))
                .collect();
            evict_cache(&mut self.cache, &visible);
        }
    }

    fn link_at(&self, position: Point) -> Option<&str> {
        let y = position.y + self.offset.get();
        self.link_targets.iter().find_map(|target| {
            let rect = target.rect;
            (position.x >= rect.origin.x
                && position.x < rect.origin.x + rect.size.width()
                && y >= rect.origin.y
                && y < rect.origin.y + rect.size.height())
            .then_some(target.url.as_str())
        })
    }

    fn scroll_to(&mut self, target: f32, context: &mut EventContext<'_>) -> EventStatus {
        let old = self.offset.get();
        self.offset.set(target.clamp(0.0, self.max_scroll()));
        if (self.offset.get() - old).abs() <= f32::EPSILON {
            return EventStatus::Ignored;
        }
        context.request_layout();
        EventStatus::Handled
    }

    /// The shared scrollbar geometry along the trailing edge, in local
    /// coordinates, present only while the document overflows.
    fn bar_geometry(&self) -> Option<ScrollbarGeometry> {
        ScrollbarGeometry::new(
            Rect::new(Point::ZERO, self.viewport),
            ScrollbarAxis::Vertical,
            self.bar_metrics?,
            self.offset.get(),
            self.max_scroll(),
            self.viewport.height(),
            self.total_height,
        )
    }

    /// Moves the offset with a captured thumb drag.
    fn drag_bar(&mut self, pointer: &PointerEvent, context: &mut EventContext<'_>) {
        if !pointer.buttons.contains_button(PointerButton::Primary) {
            self.bar.release(pointer.pointer_id);
            context.release_pointer(pointer.pointer_id);
            context.request_redraw();
            return;
        }
        let Some(geometry) = self.bar_geometry() else {
            return;
        };
        if let Some(offset) = self.bar.drag_offset(
            pointer,
            &geometry,
            ScrollbarAxis::Vertical,
            self.max_scroll(),
        ) {
            self.scroll_to(offset, context);
        }
    }

    fn handle_key(
        &mut self,
        context: &mut EventContext<'_>,
        key: &drawen_core::KeyEvent,
    ) -> EventStatus {
        let command =
            key.modifiers.contains(Modifiers::CONTROL) || key.modifiers.contains(Modifiers::META);
        if let Key::Character(character) = &key.key
            && command
            && character.eq_ignore_ascii_case("c")
        {
            let source = self.data.borrow().source.clone();
            context.write_clipboard(&source);
            return EventStatus::Handled;
        }
        match key.key {
            Key::Named(NamedKey::PageUp) => {
                self.scroll_to(self.offset.get() - self.viewport.height(), context)
            }
            Key::Named(NamedKey::PageDown) => {
                self.scroll_to(self.offset.get() + self.viewport.height(), context)
            }
            Key::Named(NamedKey::Home) => self.scroll_to(0.0, context),
            Key::Named(NamedKey::End) => self.scroll_to(self.max_scroll(), context),
            _ => EventStatus::Ignored,
        }
    }
}

impl Widget for MarkdownView {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.offset);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("markdown-view")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        let environment = context.environment();
        self.bar_metrics = Some(ScrollbarMetrics::from_theme(environment.theme()));
        self.rebuild_blocks();

        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width()
        } else {
            DEFAULT_WIDTH
        };
        let height = if max.height().is_finite() {
            max.height()
        } else {
            DEFAULT_HEIGHT
        };
        self.viewport = constraints.constrain(size(width, height));
        let content_width = (self.viewport.width() - 2.0 * PADDING).max(1.0);

        let base = environment.font_for(&style);
        let base_size = environment.font_size_for(&style);
        let mut bold = base.clone();
        bold.set_weight(FontWeight::BOLD);
        let mut italic = base.clone();
        italic.set_style(FontStyle::Italic);
        let mut mono = base.clone();
        mono.set_families([
            FontFamily::new("Consolas"),
            FontFamily::new("Menlo"),
            FontFamily::new("DejaVu Sans Mono"),
            FontFamily::new("monospace"),
        ]);
        let fonts = BlockFonts {
            base,
            bold,
            italic,
            mono,
            base_size,
        };
        let foreground = style.foreground_or(environment.theme().foreground());
        self.measure(environment, &fonts, content_width, foreground);
        self.offset.set(self.offset.get().min(self.max_scroll()));
        self.refresh_visible(environment, &fonts, content_width, foreground);
        LayoutResult::new(self.viewport)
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
        let theme = environment.theme();
        let foreground = style.foreground_or(theme.foreground());
        let accent = style.accent_or(theme.accent());
        let radius = style.corner_radius_or(theme.corner_radius());
        let bg = style.background_or(theme.surface());
        if !crate::glass::try_paint_glass_panel(context, bounds, radius, bg, theme) {
            context.fill_rounded_rect(bounds, radius, bg);
        }
        let content_width = (bounds.size.width() - 2.0 * PADDING).max(0.0);
        context.with_clip(bounds, |context| {
            for block in &self.visible {
                let block_y = bounds.origin.y + block.y;
                let area = Rect::new(
                    Point::new(bounds.origin.x + PADDING, block_y),
                    size(content_width, block.shaped.content_height),
                );
                match &self.blocks[block.index] {
                    Block::Code { .. } => {
                        context.fill_rect(
                            area,
                            crate::glass::glass_tint(theme.control_background(), theme),
                        );
                    }
                    Block::Quote { .. } => {
                        context.fill_rect(
                            Rect::new(area.origin, size(QUOTE_BAR, area.size.height())),
                            theme.border(),
                        );
                    }
                    Block::Rule => {
                        context.fill_rect(
                            Rect::new(area.origin, size(content_width, 1.0)),
                            theme.border(),
                        );
                    }
                    _ => {}
                }
                let mut line_y = block.shaped.top_pad;
                for line in &block.shaped.lines {
                    let y = block_y + line_y;
                    if let Some(prefix) = &line.prefix {
                        context.draw_text(
                            tinted(prefix, foreground),
                            Point::new(bounds.origin.x + PADDING, y),
                        );
                    }
                    for fragment in &line.fragments {
                        let x = bounds.origin.x + PADDING + line.indent + fragment.x;
                        let color = if fragment.link.is_some() {
                            accent
                        } else if matches!(self.blocks[block.index], Block::Quote { .. }) {
                            theme.muted_foreground()
                        } else {
                            foreground
                        };
                        context.draw_text(tinted(&fragment.layout, color), Point::new(x, y));
                        if fragment.link.is_some() {
                            context.fill_rect(
                                Rect::new(
                                    Point::new(x, y + line.height - 1.0),
                                    size(fragment.layout.size().width(), 1.0),
                                ),
                                accent,
                            );
                        }
                    }
                    line_y += line.height;
                }
            }
        });
    }

    fn paint_above_children(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
    ) {
        if let Some(geometry) = self.bar_geometry() {
            self.bar
                .paint(context, bounds.origin, &geometry, environment.theme());
        }
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        // The bar sits above the document: a press on it scrolls instead of
        // activating a link underneath.
        if let InputEvent::PointerDown(pointer) = event
            && let Some(geometry) = self.bar_geometry()
            && let Some(press) = self.bar.press(
                pointer,
                &geometry,
                ScrollbarAxis::Vertical,
                self.max_scroll(),
            )
        {
            context.request_focus();
            match press {
                ScrollbarPress::Grab => {
                    context.capture_pointer(pointer.pointer_id);
                }
                ScrollbarPress::Track { direction, .. } => {
                    // A track click pages toward the click; the drag armed
                    // by the press is dropped because paging does not grab.
                    self.bar.cancel();
                    self.scroll_to(
                        self.offset.get() + direction * self.viewport.height(),
                        context,
                    );
                }
            }
            context.stop_propagation();
            return EventStatus::Handled;
        }
        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.request_focus();
                if let Some(url) = self.link_at(pointer.position) {
                    let url = url.to_string();
                    self.link_activated.emit(&url);
                    return EventStatus::Handled;
                }
                EventStatus::Ignored
            }
            InputEvent::PointerMove(pointer) => {
                if self.bar.dragging_pointer() == Some(pointer.pointer_id) {
                    self.drag_bar(pointer, context);
                    return EventStatus::Handled;
                }
                if self
                    .bar
                    .update_hover(Some(pointer.position), self.bar_geometry().as_ref())
                {
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerLeave(_) => {
                if self.bar.update_hover(None, None) {
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerUp(pointer) | InputEvent::PointerCancel(pointer)
                if self.bar.dragging_pointer() == Some(pointer.pointer_id) =>
            {
                self.bar.release(pointer.pointer_id);
                context.release_pointer(pointer.pointer_id);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::Wheel(wheel) => {
                let vertical = match wheel.delta {
                    WheelDelta::Pixels(delta) => delta.y,
                    WheelDelta::Lines(delta) => delta.y * 20.0 * 3.0,
                };
                let status = self.scroll_to(self.offset.get() - vertical, context);
                if status == EventStatus::Handled {
                    // Consumed the scroll; do not also scroll an ancestor.
                    context.stop_propagation();
                }
                status
            }
            InputEvent::KeyDown(key) => self.handle_key(context, key),
            InputEvent::FocusChanged(_) => {
                context.request_redraw();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn accessibility(&self) -> Accessibility {
        let accessibility = Accessibility::new(AccessibilityRole::Label)
            .with_value(format!("{} blocks", self.blocks.len()))
            .with_states(AccessibilityState::FOCUSABLE);
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility,
        }
    }
}

/// Returns the layout recolored when needed; recoloring clones cheaply.
fn tinted(layout: &Arc<TextLayout>, color: Color) -> Arc<TextLayout> {
    if layout.color() == color {
        Arc::clone(layout)
    } else {
        Arc::new((**layout).clone().with_color(color))
    }
}

/// Evicts the cache down to the visible window once it exceeds the cap.
fn evict_cache(cache: &mut HashMap<u64, Arc<ShapedBlock>>, visible: &HashSet<u64>) {
    if cache.len() > CACHE_LIMIT {
        cache.retain(|key, _| visible.contains(key));
    }
}

/// Hashes the painted identity of a block at a wrap width.
fn block_key(block: &Block, width: f32) -> u64 {
    let mut hasher = DefaultHasher::new();
    block.hash(&mut hasher);
    width.to_bits().hash(&mut hasher);
    hasher.finish()
}

/// Shapes one block into positioned fragments.
#[allow(clippy::cast_precision_loss)]
fn shape_block(
    block: &Block,
    environment: &UiEnvironment,
    fonts: &BlockFonts,
    width: f32,
    foreground: Color,
) -> ShapedBlock {
    match block {
        Block::Heading { level, spans } => {
            let scale = HEADING_SCALES[(level - 1) as usize];
            let mut font = fonts.bold.clone();
            font.set_pixel_size(fonts.base_size * scale);
            let (lines, height) = shape_spans(
                spans,
                environment,
                &font,
                &font,
                &font,
                &font,
                width,
                foreground,
            );
            ShapedBlock {
                lines,
                height: height + HEADING_TOP + BLOCK_GAP,
                content_height: height + HEADING_TOP,
                top_pad: HEADING_TOP,
            }
        }
        Block::Paragraph { spans } => {
            let (lines, height) = shape_spans(
                spans,
                environment,
                &fonts.base,
                &fonts.bold,
                &fonts.italic,
                &fonts.mono,
                width,
                foreground,
            );
            ShapedBlock {
                lines,
                height: height + BLOCK_GAP,
                content_height: height,
                top_pad: 0.0,
            }
        }
        Block::Code { lines } => shape_code(lines, environment, fonts, foreground),
        Block::List { ordered, items } => {
            shape_list(*ordered, items, environment, fonts, width, foreground)
        }
        Block::Quote { spans } => {
            let (mut lines, height) = shape_spans(
                spans,
                environment,
                &fonts.base,
                &fonts.bold,
                &fonts.italic,
                &fonts.mono,
                (width - QUOTE_INDENT).max(1.0),
                foreground,
            );
            for line in &mut lines {
                line.indent = QUOTE_INDENT;
            }
            ShapedBlock {
                lines,
                height: height + BLOCK_GAP,
                content_height: height,
                top_pad: 0.0,
            }
        }
        Block::Rule => ShapedBlock {
            lines: Vec::new(),
            height: 1.0 + BLOCK_GAP,
            content_height: 1.0,
            top_pad: 0.0,
        },
    }
}

/// Shapes a fenced code block: unwrapped monospace lines on a tint.
#[allow(clippy::cast_precision_loss)]
fn shape_code(
    lines: &[String],
    environment: &UiEnvironment,
    fonts: &BlockFonts,
    foreground: Color,
) -> ShapedBlock {
    let style = TextStyle::new_with_font(fonts.mono.clone(), foreground);
    let shaper = environment.text_shaper();
    let probe = shaper.layout("x", &style, None).size().height();
    let mut shaped_lines = Vec::with_capacity(lines.len());
    for line in lines {
        let layout = Arc::new(shaper.layout(line, &style, None));
        shaped_lines.push(ShapedLine {
            fragments: vec![Fragment {
                layout,
                x: 0.0,
                link: None,
            }],
            height: probe,
            indent: CODE_PAD,
            prefix: None,
        });
    }
    let height = shaped_lines.len() as f32 * probe + 2.0 * CODE_PAD;
    ShapedBlock {
        lines: shaped_lines,
        height: height + BLOCK_GAP,
        content_height: height,
        top_pad: CODE_PAD,
    }
}

/// Shapes a list: a marker prefix on the first line of each indented item.
fn shape_list(
    ordered: bool,
    items: &[Vec<Span>],
    environment: &UiEnvironment,
    fonts: &BlockFonts,
    width: f32,
    foreground: Color,
) -> ShapedBlock {
    let style = TextStyle::new_with_font(fonts.base.clone(), foreground);
    let shaper = environment.text_shaper();
    let mut shaped_lines = Vec::new();
    let mut height = 0.0;
    for (index, item) in items.iter().enumerate() {
        let marker = if ordered {
            format!("{}.", index + 1)
        } else {
            "•".to_string()
        };
        let prefix = Arc::new(shaper.layout(&marker, &style, None));
        let (mut lines, item_height) = shape_spans(
            item,
            environment,
            &fonts.base,
            &fonts.bold,
            &fonts.italic,
            &fonts.mono,
            (width - LIST_INDENT).max(1.0),
            foreground,
        );
        for line in &mut lines {
            line.indent = LIST_INDENT;
        }
        if let Some(first) = lines.first_mut() {
            first.prefix = Some(prefix);
        }
        if let Some(last) = lines.last_mut() {
            last.height += ITEM_GAP;
        }
        height += item_height + ITEM_GAP;
        shaped_lines.extend(lines);
    }
    ShapedBlock {
        lines: shaped_lines,
        height: height + BLOCK_GAP,
        content_height: height,
        top_pad: 0.0,
    }
}

/// Shapes spans into wrapped visual lines with per-span fonts.
///
/// The whole plain text is shaped once at the wrap width to find the visual
/// line breaks; each line is then split into span fragments shaped with
/// their own fonts and placed sequentially.
#[allow(clippy::too_many_arguments)]
fn shape_spans(
    spans: &[Span],
    environment: &UiEnvironment,
    base: &Font,
    bold: &Font,
    italic: &Font,
    mono: &Font,
    width: f32,
    foreground: Color,
) -> (Vec<ShapedLine>, f32) {
    let mut plain = String::new();
    let mut ranges: Vec<(Range<usize>, &SpanKind)> = Vec::new();
    for span in spans {
        let start = plain.len();
        plain.push_str(&span.text);
        ranges.push((start..plain.len(), &span.kind));
    }
    let shaper = environment.text_shaper();
    let base_style = TextStyle::new_with_font(base.clone(), foreground);
    let probe = shaper.layout("x", &base_style, None).size().height();
    if plain.is_empty() {
        return (
            vec![ShapedLine {
                fragments: Vec::new(),
                height: probe,
                indent: 0.0,
                prefix: None,
            }],
            probe,
        );
    }
    let whole = shaper.layout(&plain, &base_style, Some(width));
    let mut lines = Vec::new();
    let mut height = 0.0;
    for range in whole.line_ranges() {
        let mut fragments = Vec::new();
        let mut x = 0.0;
        let mut line_height: f32 = 0.0;
        for (span_range, kind) in &ranges {
            let start = range.start.max(span_range.start);
            let end = range.end.min(span_range.end);
            if start >= end {
                continue;
            }
            let font = match kind {
                SpanKind::Bold => bold,
                SpanKind::Italic => italic,
                SpanKind::Code => mono,
                _ => base,
            };
            let style = TextStyle::new_with_font(font.clone(), foreground);
            let layout = shaper.layout(&plain[start..end], &style, None);
            let fragment_width = layout.size().width();
            line_height = line_height.max(layout.size().height());
            let link = match kind {
                SpanKind::Link(url) => Some(url.clone()),
                _ => None,
            };
            fragments.push(Fragment {
                layout: Arc::new(layout),
                x,
                link,
            });
            x += fragment_width;
        }
        let line_height = line_height.max(probe);
        height += line_height;
        lines.push(ShapedLine {
            fragments,
            height: line_height,
            indent: 0.0,
            prefix: None,
        });
    }
    (lines, height)
}

/// Parses the supported Markdown subset into blocks.
fn parse_blocks(source: &str) -> Vec<Block> {
    let lines: Vec<&str> = source.lines().collect();
    let mut blocks = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let trimmed = lines[index].trim_start();
        if trimmed.is_empty() {
            index += 1;
            continue;
        }
        if let Some(fence) = fence_marker(trimmed) {
            let mut code = Vec::new();
            index += 1;
            while index < lines.len() {
                if lines[index].trim_start().starts_with(fence) {
                    index += 1;
                    break;
                }
                code.push(lines[index].to_string());
                index += 1;
            }
            blocks.push(Block::Code { lines: code });
            continue;
        }
        if let Some(level) = heading_level(trimmed) {
            let rest = trimmed[usize::from(level)..].trim();
            blocks.push(Block::Heading {
                level,
                spans: parse_inline(rest),
            });
            index += 1;
            continue;
        }
        if is_rule(trimmed) {
            blocks.push(Block::Rule);
            index += 1;
            continue;
        }
        if trimmed.starts_with('>') {
            let mut text = String::new();
            while index < lines.len() {
                let quote = lines[index].trim_start();
                if !quote.starts_with('>') {
                    break;
                }
                let rest = quote[1..].strip_prefix(' ').unwrap_or(&quote[1..]);
                if !text.is_empty() {
                    text.push(' ');
                }
                text.push_str(rest);
                index += 1;
            }
            blocks.push(Block::Quote {
                spans: parse_inline(&text),
            });
            continue;
        }
        if let Some(ordered) = list_marker(trimmed) {
            blocks.push(parse_list(&lines, &mut index, ordered));
            continue;
        }
        let mut text = String::new();
        while index < lines.len() {
            let paragraph = lines[index].trim_start();
            if paragraph.is_empty()
                || fence_marker(paragraph).is_some()
                || heading_level(paragraph).is_some()
                || is_rule(paragraph)
                || paragraph.starts_with('>')
                || list_marker(paragraph).is_some()
            {
                break;
            }
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(paragraph);
            index += 1;
        }
        blocks.push(Block::Paragraph {
            spans: parse_inline(&text),
        });
    }
    blocks
}

/// Collects consecutive list items of one kind, folding indented
/// continuation lines into the current item.
fn parse_list(lines: &[&str], index: &mut usize, ordered: bool) -> Block {
    let mut items: Vec<String> = Vec::new();
    while *index < lines.len() {
        let item = lines[*index].trim_start();
        if list_marker(item) == Some(ordered) {
            items.push(strip_marker(item).to_string());
        } else if !item.is_empty() && lines[*index].starts_with("  ") && !items.is_empty() {
            if let Some(last) = items.last_mut() {
                last.push(' ');
                last.push_str(item);
            }
        } else {
            break;
        }
        *index += 1;
    }
    Block::List {
        ordered,
        items: items.iter().map(|item| parse_inline(item)).collect(),
    }
}

/// Returns the fence string when the line opens a fenced code block.
fn fence_marker(trimmed: &str) -> Option<&'static str> {
    if trimmed.starts_with("```") {
        Some("```")
    } else if trimmed.starts_with("~~~") {
        Some("~~~")
    } else {
        None
    }
}

/// Returns the ATX heading level when the line is a heading.
fn heading_level(trimmed: &str) -> Option<u8> {
    let hashes = trimmed.bytes().take_while(|&byte| byte == b'#').count();
    if (1..=6).contains(&hashes) && trimmed[hashes..].starts_with([' ', '\t']) {
        u8::try_from(hashes).ok()
    } else {
        None
    }
}

/// Returns whether the line is a horizontal rule.
fn is_rule(trimmed: &str) -> bool {
    let mut symbol: Option<char> = None;
    let mut count = 0;
    for character in trimmed.chars() {
        if character == ' ' || character == '\t' {
            continue;
        }
        if !matches!(character, '-' | '*' | '_') {
            return false;
        }
        if symbol.is_some_and(|symbol| symbol != character) {
            return false;
        }
        symbol = Some(character);
        count += 1;
    }
    count >= 3
}

/// Returns whether the line starts a list item, and whether it is ordered.
fn list_marker(trimmed: &str) -> Option<bool> {
    let mut chars = trimmed.chars();
    match chars.next() {
        Some('-' | '*' | '+') if chars.next() == Some(' ') => Some(false),
        Some(digit) if digit.is_ascii_digit() => {
            let rest: String = chars.collect();
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            let after = &rest[digits..];
            (after.starts_with(". ") || after.starts_with(") ")).then_some(true)
        }
        _ => None,
    }
}

/// Strips the list marker from an item line.
fn strip_marker(trimmed: &str) -> &str {
    trimmed
        .find(' ')
        .map_or(trimmed, |space| &trimmed[space + 1..])
}

/// Parses inline markup: bold, italic, code, links, and escapes.
fn parse_inline(text: &str) -> Vec<Span> {
    let chars: Vec<char> = text.chars().collect();
    let mut spans: Vec<Span> = Vec::new();
    let mut plain = String::new();
    let mut index = 0;
    while index < chars.len() {
        let character = chars[index];
        if character == '\\' && index + 1 < chars.len() && chars[index + 1].is_ascii_punctuation() {
            plain.push(chars[index + 1]);
            index += 2;
            continue;
        }
        if character == '`'
            && let Some(end) = find_char(&chars, index + 1, '`')
        {
            flush_plain(&mut spans, &mut plain);
            spans.push(Span {
                text: chars[index + 1..end].iter().collect(),
                kind: SpanKind::Code,
            });
            index = end + 1;
            continue;
        }
        if character == '*'
            && chars.get(index + 1) == Some(&'*')
            && let Some(end) = find_pair(&chars, index + 2, '*')
            && end > index + 2
        {
            flush_plain(&mut spans, &mut plain);
            spans.push(Span {
                text: chars[index + 2..end].iter().collect(),
                kind: SpanKind::Bold,
            });
            index = end + 2;
            continue;
        }
        if (character == '*' || character == '_')
            && let Some(end) = find_char(&chars, index + 1, character)
            && end > index + 1
        {
            flush_plain(&mut spans, &mut plain);
            spans.push(Span {
                text: chars[index + 1..end].iter().collect(),
                kind: SpanKind::Italic,
            });
            index = end + 1;
            continue;
        }
        if character == '['
            && let Some(close) = find_char(&chars, index + 1, ']')
            && chars.get(close + 1) == Some(&'(')
            && let Some(paren) = find_char(&chars, close + 2, ')')
        {
            flush_plain(&mut spans, &mut plain);
            spans.push(Span {
                text: chars[index + 1..close].iter().collect(),
                kind: SpanKind::Link(chars[close + 2..paren].iter().collect()),
            });
            index = paren + 1;
            continue;
        }
        plain.push(character);
        index += 1;
    }
    flush_plain(&mut spans, &mut plain);
    spans
}

/// Pushes the accumulated plain text as a span when non-empty.
fn flush_plain(spans: &mut Vec<Span>, plain: &mut String) {
    if !plain.is_empty() {
        spans.push(Span {
            text: std::mem::take(plain),
            kind: SpanKind::Plain,
        });
    }
}

/// Finds the next occurrence of `target` at or after `from`.
fn find_char(chars: &[char], from: usize, target: char) -> Option<usize> {
    (from..chars.len()).find(|&index| chars[index] == target)
}

/// Finds the next doubled `target` at or after `from`.
fn find_pair(chars: &[char], from: usize, target: char) -> Option<usize> {
    (from..chars.len().saturating_sub(1))
        .find(|&index| chars[index] == target && chars[index + 1] == target)
}

/// Keeps a scroll offset finite and non-negative; the dynamic upper bound is
/// applied at layout once the content and viewport are measured.
fn normalize_offset(offset: f32) -> f32 {
    if offset.is_finite() {
        offset.max(0.0)
    } else {
        0.0
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0))
        .expect("markdown view sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use drawen_core::{Clipboard, KeyCode, Modifiers, PointerButtons, PointerEvent, WheelEvent};
    use drawen_render::{DisplayCommand, DisplayList};
    use drawen_ui::UiRuntime;

    use super::*;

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

    fn viewport(width: f32, height: f32) -> Constraints {
        Constraints::tight(size(width, height)).expect("valid viewport constraints")
    }

    fn key_event(key: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(key),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    fn painted(view: MarkdownView, width: f32, height: f32) -> (UiRuntime, DisplayList) {
        let mut runtime = UiRuntime::new(view);
        runtime
            .layout(viewport(width, height))
            .expect("markdown view layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("markdown view paint succeeds");
        (runtime, list)
    }

    fn painted_texts(list: &DisplayList) -> Vec<String> {
        list.commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::DrawText { layout, .. } => Some(layout.text().to_string()),
                _ => None,
            })
            .collect()
    }

    fn long_document(paragraphs: usize) -> String {
        use std::fmt::Write;
        let mut source = String::new();
        for index in 0..paragraphs {
            let _ = write!(source, "Paragraph number {index} with some words.\n\n");
        }
        source
    }

    fn bar_pointer(kind: fn(PointerEvent) -> InputEvent, x: f32, y: f32) -> InputEvent {
        kind(PointerEvent {
            pointer_id: drawen_core::PointerId(1),
            position: Point::new(x, y),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn scrolling_document() -> UiRuntime {
        let mut runtime = UiRuntime::new(MarkdownView::new(long_document(40)));
        runtime
            .layout(viewport(480.0, 120.0))
            .expect("layout succeeds");
        runtime
    }

    #[test]
    fn scrollbar_thumb_drag_scrolls_to_the_pointer() {
        let mut runtime = scrolling_document();
        let links = Rc::new(RefCell::new(Vec::new()));
        let _subscription = runtime
            .widget_as::<MarkdownView>(runtime.root())
            .expect("root is the view")
            .link_activated()
            .subscribe({
                let links = Rc::clone(&links);
                move |url| links.borrow_mut().push(url.clone())
            });
        let max = runtime
            .widget_as::<MarkdownView>(runtime.root())
            .unwrap()
            .max_scroll();
        assert!(
            max > 120.0,
            "the document must overflow by more than a page"
        );

        // Press the thumb (strip x 472..480, thumb starts at y 2) and drag
        // to the viewport bottom: the ratio clamps to the full scroll.
        assert!(
            runtime
                .dispatch_event(&bar_pointer(InputEvent::PointerDown, 475.0, 5.0))
                .is_handled()
        );
        assert!(
            runtime
                .dispatch_event(&bar_pointer(InputEvent::PointerMove, 475.0, 118.0))
                .is_handled()
        );
        let offset = runtime
            .widget_as::<MarkdownView>(runtime.root())
            .unwrap()
            .offset();
        assert!((offset.get() - max).abs() <= f32::EPSILON);
        assert!(
            runtime
                .dispatch_event(&bar_pointer(InputEvent::PointerUp, 475.0, 118.0))
                .is_handled()
        );
        assert!(links.borrow().is_empty(), "the bar must not activate links");
    }

    #[test]
    fn track_click_pages_toward_the_click() {
        let mut runtime = scrolling_document();

        // Click below the thumb: page down by a viewport.
        assert!(
            runtime
                .dispatch_event(&bar_pointer(InputEvent::PointerDown, 475.0, 110.0))
                .is_handled()
        );
        let offset = runtime
            .widget_as::<MarkdownView>(runtime.root())
            .unwrap()
            .offset();
        assert!((offset.get() - 120.0).abs() <= f32::EPSILON);
        // Click above the moved thumb: page back up.
        runtime
            .layout(viewport(480.0, 120.0))
            .expect("relayout succeeds");
        assert!(
            runtime
                .dispatch_event(&bar_pointer(InputEvent::PointerDown, 475.0, 5.0))
                .is_handled()
        );
        assert!(offset.get().abs() <= f32::EPSILON);
    }

    #[test]
    fn scrollbar_paints_only_when_the_document_overflows() {
        let (_, list) = painted(MarkdownView::new(long_document(40)), 480.0, 120.0);
        let bars = list
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::FillRoundedRect { .. }))
            .count();
        assert_eq!(bars, 3, "the background, the track, and the thumb");

        let (_, list) = painted(MarkdownView::new("Hello"), 480.0, 320.0);
        let bars = list
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::FillRoundedRect { .. }))
            .count();
        assert_eq!(bars, 1, "only the background without overflow");
    }

    #[test]
    fn parses_and_paints_headings_and_inline_markup() {
        let view = MarkdownView::new("# Title\n\nHello **world** and *friends*.");
        assert_eq!(view.block_count(), 2);
        let (_, list) = painted(view, 480.0, 320.0);
        let texts = painted_texts(&list);
        assert!(texts.contains(&"Title".to_string()));
        assert!(texts.contains(&"world".to_string()));
        assert!(texts.contains(&"friends".to_string()));
    }

    #[test]
    fn inline_code_and_links_shape_their_text() {
        let view = MarkdownView::new("Use `code` and [site](https://example.com).");
        let (_, list) = painted(view, 480.0, 320.0);
        let texts = painted_texts(&list);
        assert!(texts.contains(&"code".to_string()));
        assert!(texts.contains(&"site".to_string()));
    }

    #[test]
    fn code_blocks_paint_verbatim_lines() {
        let view = MarkdownView::new("```\nfn main() {}\nlet x = 1;\n```");
        assert_eq!(view.block_count(), 1);
        let (_, list) = painted(view, 480.0, 320.0);
        let texts = painted_texts(&list);
        assert!(texts.contains(&"fn main() {}".to_string()));
        assert!(texts.contains(&"let x = 1;".to_string()));
    }

    #[test]
    fn lists_paint_markers_and_items() {
        let view = MarkdownView::new("- one\n- two\n\n1. first\n2. second");
        assert_eq!(view.block_count(), 2);
        let (_, list) = painted(view, 480.0, 320.0);
        let texts = painted_texts(&list);
        assert!(texts.contains(&"•".to_string()));
        assert!(texts.contains(&"one".to_string()));
        assert!(texts.contains(&"1.".to_string()));
        assert!(texts.contains(&"second".to_string()));
    }

    #[test]
    fn quotes_and_rules_parse_into_blocks() {
        let view = MarkdownView::new("> quoted text\n\n---");
        assert_eq!(view.block_count(), 2);
        let (_, list) = painted(view, 480.0, 320.0);
        assert!(painted_texts(&list).contains(&"quoted text".to_string()));
    }

    #[test]
    fn escapes_keep_markup_literal() {
        let view = MarkdownView::new(r"\*not italic\* and \`not code\`");
        let (_, list) = painted(view, 480.0, 320.0);
        let texts = painted_texts(&list);
        assert!(texts.iter().any(|text| text.contains("*not italic*")));
        assert!(texts.iter().any(|text| text.contains("`not code`")));
    }

    #[test]
    fn clicking_a_link_emits_the_url() {
        let view = MarkdownView::new("[site](https://example.com)");
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = view.link_activated().subscribe({
            let observed = Rc::clone(&observed);
            move |url| observed.borrow_mut().push(url.clone())
        });
        let (mut runtime, _) = painted(view, 480.0, 320.0);
        let down = InputEvent::PointerDown(PointerEvent {
            pointer_id: drawen_core::PointerId(1),
            position: Point::new(PADDING + 2.0, 5.0),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        });
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
        assert_eq!(*observed.borrow(), vec!["https://example.com".to_string()]);
    }

    #[test]
    fn wheel_scrolls_and_clamps_at_the_ends() {
        let view = MarkdownView::new(long_document(100));
        let offset = view.offset();
        let (mut runtime, _) = painted(view, 480.0, 120.0);
        let down = InputEvent::Wheel(WheelEvent {
            position: Point::new(200.0, 50.0),
            delta: WheelDelta::Pixels(Point::new(0.0, -1_000_000.0)),
            modifiers: Modifiers::NONE,
        });
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
        assert!(offset.get() > 0.0);
        runtime
            .layout(viewport(480.0, 120.0))
            .expect("markdown view relayout succeeds");
        let up = InputEvent::Wheel(WheelEvent {
            position: Point::new(200.0, 50.0),
            delta: WheelDelta::Pixels(Point::new(0.0, 1_000_000.0)),
            modifiers: Modifiers::NONE,
        });
        runtime.dispatch_event(&up);
        assert_eq!(offset.get(), 0.0);
    }

    #[test]
    fn home_and_end_jump_the_scroll() {
        let view = MarkdownView::new(long_document(100));
        let offset = view.offset();
        let (mut runtime, _) = painted(view, 480.0, 120.0);
        runtime
            .focus_widget(runtime.root())
            .expect("markdown view accepts focus");
        runtime.dispatch_event(&key_event(NamedKey::End));
        assert!(offset.get() > 0.0);
        runtime
            .layout(viewport(480.0, 120.0))
            .expect("markdown view relayout succeeds");
        runtime.dispatch_event(&key_event(NamedKey::Home));
        assert_eq!(offset.get(), 0.0);
    }

    #[test]
    fn page_keys_scroll_by_a_viewport() {
        let view = MarkdownView::new(long_document(100));
        let offset = view.offset();
        let (mut runtime, _) = painted(view, 480.0, 120.0);
        runtime
            .focus_widget(runtime.root())
            .expect("markdown view accepts focus");
        assert_eq!(
            runtime.dispatch_event(&key_event(NamedKey::PageDown)),
            EventStatus::Handled
        );
        assert!((offset.get() - 120.0).abs() < f32::EPSILON);
        runtime
            .layout(viewport(480.0, 120.0))
            .expect("markdown view relayout succeeds");
        assert_eq!(
            runtime.dispatch_event(&key_event(NamedKey::PageDown)),
            EventStatus::Handled
        );
        assert!((offset.get() - 240.0).abs() < f32::EPSILON);
        runtime
            .layout(viewport(480.0, 120.0))
            .expect("markdown view relayout succeeds");
        assert_eq!(
            runtime.dispatch_event(&key_event(NamedKey::PageUp)),
            EventStatus::Handled
        );
        assert!((offset.get() - 120.0).abs() < f32::EPSILON);
    }

    #[test]
    fn ctrl_c_copies_the_raw_source() {
        let source = "# Title\n\nBody text.";
        let view = MarkdownView::new(source);
        let mut runtime = UiRuntime::new(view);
        let mut clipboard = SharedClipboard::default();
        runtime.set_clipboard(clipboard.clone());
        runtime
            .layout(viewport(480.0, 320.0))
            .expect("markdown view layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("markdown view accepts focus");
        let copy = InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Character("c".into()),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::CONTROL,
        });
        assert_eq!(runtime.dispatch_event(&copy), EventStatus::Handled);
        assert_eq!(clipboard.read_text().as_deref(), Some(source));
    }

    #[test]
    fn handle_replacement_reparses_the_document() {
        let view = MarkdownView::new("# Old");
        let handle = view.handle();
        let (mut runtime, _) = painted(view, 480.0, 320.0);
        handle.set_source("# New\n\nFresh body.");
        runtime.invalidate_layout();
        runtime
            .layout(viewport(480.0, 320.0))
            .expect("markdown view relayout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("markdown view repaint succeeds");
        let texts = painted_texts(&list);
        assert!(texts.contains(&"New".to_string()));
        assert!(!texts.contains(&"Old".to_string()));
    }

    #[test]
    fn narrow_widths_wrap_paragraphs_taller() {
        let text = "A long paragraph with many words that must wrap across several visual lines when the width is narrow.";
        let scroll_range = |width: f32| {
            let view = MarkdownView::new(text);
            let offset = view.offset();
            let (mut runtime, _) = painted(view, width, 50.0);
            runtime
                .focus_widget(runtime.root())
                .expect("markdown view accepts focus");
            runtime.dispatch_event(&key_event(NamedKey::End));
            offset.get()
        };
        assert!(scroll_range(200.0) > scroll_range(600.0));
    }

    #[test]
    fn virtualization_paints_only_the_visible_window() {
        let view = MarkdownView::new(long_document(1000));
        let (_, list) = painted(view, 480.0, 120.0);
        let texts = painted_texts(&list);
        assert!(texts.len() < 40, "only the visible window is painted");
        assert!(texts.contains(&"Paragraph number 0 with some words.".to_string()));
        assert!(!texts.iter().any(|text| text.contains("number 999")));
    }

    #[test]
    fn cache_evicts_down_to_the_visible_window() {
        let empty = || {
            Arc::new(ShapedBlock {
                lines: Vec::new(),
                height: 1.0,
                content_height: 1.0,
                top_pad: 0.0,
            })
        };
        let mut cache: HashMap<u64, Arc<ShapedBlock>> = HashMap::new();
        for key in 0..(CACHE_LIMIT as u64 + 10) {
            cache.insert(key, empty());
        }
        let visible: HashSet<u64> = [0, 1].into_iter().collect();
        evict_cache(&mut cache, &visible);
        assert_eq!(cache.len(), 2);
        assert!(cache.contains_key(&0));
        assert!(cache.contains_key(&1));
        // Below the cap nothing is evicted.
        evict_cache(&mut cache, &HashSet::new());
        assert_eq!(cache.len(), 2);
    }

    #[test]
    fn accessibility_reports_the_block_count() {
        let view = MarkdownView::new("# Title\n\nBody.").with_label("Readme");
        let accessibility = view.accessibility();
        assert_eq!(accessibility.label.as_deref(), Some("Readme"));
        assert_eq!(accessibility.value.as_deref(), Some("2 blocks"));
    }
}
