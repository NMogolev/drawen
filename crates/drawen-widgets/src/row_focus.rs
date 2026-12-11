//! Shared keyboard-focus painting for row-based widgets.
//!
//! Lists, tables, and code-like views paint their own row cursor instead of
//! the runtime focus ring: a soft tint plus a leading accent bar, the pattern
//! used by settings and service panels. The tint stays below the row text and
//! the bar hugs the leading edge, so neither covers content.

use drawen_core::{Color, Point, Rect, Size};
use drawen_render::PaintContext;
use drawen_ui::Theme;

/// Returns a tint weaker than [`Theme::selection`] for the keyboard-focused
/// row, so focus reads as a hint while selection stays the stronger state.
pub(crate) fn focus_tint(theme: &dyn Theme) -> Color {
    let selection = theme.selection();
    selection.with_alpha(selection.alpha * 0.6)
}

/// Paints the leading accent bar marking the keyboard-focused row.
///
/// The bar is inset from the top and bottom by a fifth of the row height
/// (clamped to 2..6 logical pixels) and rounded into a capsule.
pub(crate) fn paint_focus_bar(context: &mut PaintContext<'_>, row: Rect, accent: Color) {
    let height = row.size.height();
    let inset = (height * 0.2).clamp(2.0, 6.0);
    let bar = Rect::new(
        Point::new(row.origin.x + 2.0, row.origin.y + inset),
        Size::new(3.0, (height - inset * 2.0).max(1.0)).expect("row focus bar stays finite"),
    );
    context.fill_rounded_rect(bar, 1.5, accent);
}
