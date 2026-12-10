//! Shared tab-strip geometry, label shaping, and paint helpers.
//!
//! `TabBar` and `DockArea` present the same visual language: a font-metric
//! strip height, padded labels, and an accent underline on the active tab.
//! This private module owns the constants and helpers both widgets use so the
//! two strips cannot drift apart. The shaped-label cache is frugal by default:
//! it has a byte budget, FIFO eviction, and a stats accessor.

use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};

use drawen_core::{Color, Point, Rect, Size};
use drawen_render::{Font, PaintContext, TextLayout, TextOverflow, TextStyle};
use drawen_ui::UiEnvironment;

/// Horizontal padding between a tab's edge and its label.
pub(crate) const HORIZONTAL_PADDING: f32 = 10.0;
/// Vertical offset of the label baseline box from the tab's top edge.
pub(crate) const VERTICAL_TEXT_OFFSET: f32 = 8.0;
/// Minimum strip height, matching the historical tab-bar contract.
pub(crate) const MIN_TAB_HEIGHT: f32 = 30.0;

/// Strip height derived from the resolved font size, like `TabBar`.
pub(crate) fn tab_height(font_size: f32) -> f32 {
    (font_size + 16.0).max(MIN_TAB_HEIGHT)
}

/// The accent underline rect inside an active tab: 2px inset, 3px tall.
pub(crate) fn underline_rect(tab_bounds: Rect) -> Rect {
    Rect::new(
        Point::new(
            tab_bounds.origin.x + 2.0,
            tab_bounds.origin.y + tab_bounds.size.height() - 3.0,
        ),
        Size::new((tab_bounds.size.width() - 4.0).max(0.0), 3.0)
            .expect("tab underline extents are non-negative"),
    )
}

/// Paints the shared active-tab underline.
pub(crate) fn paint_underline(context: &mut PaintContext<'_>, tab_bounds: Rect, accent: Color) {
    context.fill_rounded_rect(underline_rect(tab_bounds), 1.5, accent);
}

/// Label origin inside a tab: padded from the top-left corner.
pub(crate) fn text_origin(tab_bounds: Rect) -> Point {
    Point::new(
        tab_bounds.origin.x + HORIZONTAL_PADDING,
        tab_bounds.origin.y + VERTICAL_TEXT_OFFSET,
    )
}

/// Text style for a tab label; `ellipsis` truncates instead of wrapping.
pub(crate) fn label_style(font: Font, color: Color, ellipsis: bool) -> TextStyle {
    let style = TextStyle::new_with_font(font, color);
    if ellipsis {
        style.with_overflow(TextOverflow::Ellipsis)
    } else {
        style
    }
}

/// Distributes `available` width over natural tab widths.
///
/// Widths are already clamped to the caller's min/max. When they fit, every
/// tab keeps its natural width. Otherwise widths shrink proportionally but
/// never below `min`; if even the minimums overflow, every tab gets `min` and
/// the caller scrolls or shows an overflow menu.
pub(crate) fn distribute_widths(natural: &[f32], available: f32, min: f32) -> Vec<f32> {
    let total: f32 = natural.iter().sum();
    if total <= available || natural.is_empty() {
        return natural.to_vec();
    }
    let scale = available / total;
    let shrunk: Vec<f32> = natural
        .iter()
        .map(|width| (width * scale).max(min))
        .collect();
    if shrunk.iter().sum::<f32>() > available {
        vec![min; natural.len()]
    } else {
        shrunk
    }
}

/// Cache key: label, wrap width bits (`u32::MAX` = unbounded), color, ellipsis.
type CacheKey = (String, u32, [u32; 4], bool);

struct CacheEntry {
    layout: Arc<TextLayout>,
    cost: usize,
}

/// Observable state of a [`TabTextCache`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TabTextCacheStats {
    /// Successful lookups since creation.
    pub hits: u64,
    /// Shaping operations since creation.
    pub misses: u64,
    /// Estimated bytes held by cached layouts.
    pub bytes: usize,
    /// Byte budget before eviction starts.
    pub budget: usize,
    /// Number of cached layouts.
    pub entries: usize,
}

/// A byte-budgeted cache of shaped tab labels.
///
/// Shaping is the expensive part of painting a tab strip, and most frames
/// repaint the same labels at the same widths. Entries are keyed by label,
/// wrap width, color, and overflow mode; a font change clears the cache. The
/// byte cost is a conservative estimate of glyph-run storage, and eviction is
/// FIFO once the budget is exceeded.
pub(crate) struct TabTextCache {
    font: Option<Font>,
    entries: HashMap<CacheKey, CacheEntry>,
    order: VecDeque<CacheKey>,
    bytes: usize,
    budget: usize,
    hits: u64,
    misses: u64,
}

impl TabTextCache {
    /// Creates a cache with a 64 KiB budget.
    pub(crate) fn new() -> Self {
        Self {
            font: None,
            entries: HashMap::new(),
            order: VecDeque::new(),
            bytes: 0,
            budget: 64 * 1024,
            hits: 0,
            misses: 0,
        }
    }

    /// Returns the shaped label, shaping and caching it on a miss.
    pub(crate) fn get(
        &mut self,
        environment: &UiEnvironment,
        label: &str,
        font: &Font,
        color: Color,
        max_width: Option<f32>,
        ellipsis: bool,
    ) -> Arc<TextLayout> {
        if self.font.as_ref() != Some(font) {
            self.clear();
            self.font = Some(font.clone());
        }
        let key = (
            label.to_owned(),
            max_width.map_or(u32::MAX, f32::to_bits),
            [
                color.red.to_bits(),
                color.green.to_bits(),
                color.blue.to_bits(),
                color.alpha.to_bits(),
            ],
            ellipsis,
        );
        if let Some(entry) = self.entries.get(&key) {
            self.hits += 1;
            return Arc::clone(&entry.layout);
        }
        self.misses += 1;
        let style = label_style(font.clone(), color, ellipsis);
        let layout = Arc::new(environment.text_shaper().layout(label, &style, max_width));
        let size = layout.size();
        // Estimate: fixed overhead, per-byte label storage, and glyph runs
        // proportional to the shaped area. Exact accounting would require the
        // shaper to expose its allocation sizes.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let cost = 96 + label.len() * 4 + (size.width() * size.height() * 2.0) as usize;
        self.bytes += cost;
        self.order.push_back(key.clone());
        self.entries.insert(
            key,
            CacheEntry {
                layout: Arc::clone(&layout),
                cost,
            },
        );
        while self.bytes > self.budget && self.order.len() > 1 {
            if let Some(oldest) = self.order.pop_front()
                && let Some(entry) = self.entries.remove(&oldest)
            {
                self.bytes -= entry.cost;
            }
        }
        layout
    }

    /// Drops every cached layout.
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.bytes = 0;
    }

    /// Returns observable cache state.
    pub(crate) fn stats(&self) -> TabTextCacheStats {
        TabTextCacheStats {
            hits: self.hits,
            misses: self.misses,
            bytes: self.bytes,
            budget: self.budget,
            entries: self.entries.len(),
        }
    }
}
