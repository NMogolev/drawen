//! Edge-anchored overlay panels: a [`Drawer`] sliding from any window edge and
//! a [`BottomSheet`] rising from the bottom.
//!
//! Both are one-child hosts on the runtime's modal overlay layer, like
//! [`crate::Modal`]: the child is measured only while open, painted above the
//! tree over a themed scrim, blocks pointer input behind it, and traps
//! sequential focus. The panel hugs its edge instead of centering.

use std::{cell::Cell, cell::OnceCell, rc::Rc, time::Duration};

use drawen_core::{Affine, Constraints, Point, Rect, Size};
use drawen_ui::{
    ChildLayout, DismissPolicy, LayoutContext, LayoutResult, PropertyDamage, PropertyRegistration,
    Signal, StyleTarget, Widget,
};

/// The window edge a [`Drawer`] panel hugs.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DrawerEdge {
    /// Left edge, full height; the classic navigation drawer.
    #[default]
    Left,
    /// Right edge, full height; an inspector or details panel.
    Right,
    /// Top edge, full width; a notification or search banner.
    Top,
    /// Bottom edge, full width; a bottom sheet.
    Bottom,
}

/// Shared open state for a [`Drawer`] or [`BottomSheet`].
///
/// A handle lets application code open or close the panel after the widget has
/// been appended to the runtime. Changing the state does not request a layout
/// pass; call [`drawen_ui::UiRuntime::invalidate_layout`] afterwards, or set the
/// application's own dirty flag and invalidate once per event.
#[derive(Clone)]
pub struct DrawerHandle {
    open: Rc<Cell<bool>>,
    opened: Signal<()>,
    closed: Signal<()>,
}

impl DrawerHandle {
    /// Returns whether the panel is open.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.open.get()
    }

    /// Opens or closes the panel and emits `opened` or `closed` when the state
    /// actually changes. Returns whether it changed.
    #[must_use]
    pub fn set_open(&self, open: bool) -> bool {
        if self.open.get() == open {
            return false;
        }
        self.open.set(open);
        if open {
            self.opened.emit(&());
        } else {
            self.closed.emit(&());
        }
        true
    }

    /// Opens the panel.
    pub fn open(&self) {
        let _ = self.set_open(true);
    }

    /// Closes the panel.
    pub fn close(&self) {
        let _ = self.set_open(false);
    }

    /// Returns a signal emitted whenever the panel opens.
    #[must_use]
    pub fn opened(&self) -> Signal<()> {
        self.opened.clone()
    }

    /// Returns a signal emitted whenever the panel closes.
    #[must_use]
    pub fn closed(&self) -> Signal<()> {
        self.closed.clone()
    }
}

/// A one-child host that presents its child as an edge-anchored modal panel.
///
/// The child is measured only while the drawer is open. The runtime paints a
/// themed scrim behind it, blocks pointer input to the rest of the tree, and
/// traps sequential focus inside the panel, exactly like [`crate::Modal`];
/// the panel hugs the chosen [`DrawerEdge`] instead of centering. Left and
/// right panels span the full viewport height, top and bottom panels the full
/// width; the cross-axis size is the child's natural size, capped by the
/// viewport minus the margin.
///
/// ```text
/// drawer
/// └── panel           (edge-anchored modal overlay root)
///     └── column      (title, body, actions)
/// ```
///
/// Give the child its own surface, such as a [`crate::Container`] or
/// [`crate::Dialog`]; the drawer host itself paints nothing. Use
/// [`Self::handle`] to open and close it from application code:
///
/// ```rust,ignore
/// let drawer = Drawer::new(DrawerEdge::Left);
/// let handle = drawer.handle();
/// let drawer = runtime.append_child(root, drawer)?;
/// let panel = runtime.append_child(drawer, Container::new())?;
/// // ...
/// handle.open();
/// runtime.invalidate_layout();
/// ```
///
/// Light dismissal is enabled by default: a primary click on the scrim, Escape,
/// or losing window focus closes the drawer through [`Widget::dismiss_overlay`].
/// Use [`DismissPolicy::None`] for panels the application closes itself.
pub struct Drawer {
    open: Rc<Cell<bool>>,
    edge: DrawerEdge,
    dismiss: DismissPolicy,
    margin: f32,
    opened: Signal<()>,
    closed: Signal<()>,
    progress: f32,
    animation: Duration,
    reduced_motion: bool,
    damage: OnceCell<Rc<PropertyDamage>>,
}

impl Drawer {
    /// Creates a closed drawer hugging `edge`, with light dismissal.
    #[must_use]
    pub fn new(edge: DrawerEdge) -> Self {
        Self {
            open: Rc::new(Cell::new(false)),
            edge,
            dismiss: DismissPolicy::Light,
            margin: 0.0,
            opened: Signal::new(),
            closed: Signal::new(),
            progress: 0.0,
            animation: Duration::ZERO,
            reduced_motion: false,
            damage: OnceCell::new(),
        }
    }

    /// Returns this drawer with an initial open state.
    ///
    /// This does not emit `opened`; it configures the first layout.
    #[must_use]
    pub fn with_open(mut self, open: bool) -> Self {
        self.open.set(open);
        self.progress = if open { 1.0 } else { 0.0 };
        self
    }

    /// Returns this drawer with an explicit dismissal policy.
    #[must_use]
    pub const fn with_dismiss(mut self, dismiss: DismissPolicy) -> Self {
        self.dismiss = dismiss;
        self
    }

    /// Returns this drawer inset from the window edges by `margin`.
    ///
    /// The default is zero, so the panel sits flush against its edge.
    #[must_use]
    pub fn with_margin(mut self, margin: f32) -> Self {
        self.margin = margin.max(0.0);
        self
    }

    /// Returns the edge this drawer hugs.
    #[must_use]
    pub const fn edge(&self) -> DrawerEdge {
        self.edge
    }

    /// Returns whether the panel is open.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.open.get()
    }

    /// Returns a cloneable handle that can open and close this drawer.
    #[must_use]
    pub fn handle(&self) -> DrawerHandle {
        DrawerHandle {
            open: Rc::clone(&self.open),
            opened: self.opened.clone(),
            closed: self.closed.clone(),
        }
    }

    /// Returns a signal emitted whenever the panel opens.
    #[must_use]
    pub fn opened(&self) -> Signal<()> {
        self.opened.clone()
    }

    /// Returns a signal emitted whenever the panel closes.
    #[must_use]
    pub fn closed(&self) -> Signal<()> {
        self.closed.clone()
    }

    /// Opens or closes the panel and emits the matching signal.
    pub fn set_open(&mut self, open: bool) {
        if self.open.get() == open {
            return;
        }
        self.open.set(open);
        if open {
            self.opened.emit(&());
        } else {
            self.closed.emit(&());
        }
    }
}

impl Default for Drawer {
    fn default() -> Self {
        Self::new(DrawerEdge::default())
    }
}

impl Widget for Drawer {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        let _ = self.damage.set(properties.damage());
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let environment = context.environment();
        self.animation = environment.theme().animation_duration();
        self.reduced_motion = !environment.animations_enabled() || self.animation.is_zero();
        // Keep the panel mounted through the exit fade; the animation marks
        // layout damage when it settles closed so the next layout drops it.
        if context.child_count() == 0 || (!self.open.get() && self.progress <= 0.0) {
            return LayoutResult::new(Size::ZERO);
        }
        let viewport = context.viewport();
        let area = viewport.unwrap_or(Rect::new(Point::ZERO, constraints.max()));
        let max_width = (area.size.width() - 2.0 * self.margin).max(0.0);
        let max_height = (area.size.height() - 2.0 * self.margin).max(0.0);
        let edge = self.edge;
        let margin = self.margin;
        let (panel, _, relative) = context
            .layout_child_modal_at(
                0,
                panel_constraints(edge, max_width, max_height),
                self.dismiss,
                move |panel_size, viewport| {
                    let area = viewport.unwrap_or(Rect::new(Point::ZERO, constraints.max()));
                    edge_origin(edge, area, panel_size, margin)
                },
            )
            .expect("runtime child index is valid");
        LayoutResult::with_children(Size::ZERO, vec![ChildLayout::new(panel, relative)])
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("drawer")
    }

    // Exact comparison is intentional: progress only moves between exact
    // targets or by clamped arithmetic, so equality marks a settled fade.
    #[allow(clippy::float_cmp)]
    fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
        let target = if self.open.get() { 1.0 } else { 0.0 };
        let previous = self.progress;
        if settle || self.reduced_motion || self.animation.is_zero() {
            self.progress = target;
        } else {
            let step = (delta.as_secs_f32() / self.animation.as_secs_f32()).clamp(0.0, 1.0);
            if (self.progress - target).abs() <= step {
                self.progress = target;
            } else if self.progress < target {
                self.progress += step;
            } else {
                self.progress -= step;
            }
        }
        if self.progress != previous {
            if self.progress <= 0.0 && !self.open.get() {
                // The exit fade finished: drop the panel from the tree.
                if let Some(damage) = self.damage.get() {
                    damage.mark_layout();
                }
            }
            return true;
        }
        false
    }

    fn is_animating(&self) -> bool {
        let target = if self.open.get() { 1.0 } else { 0.0 };
        (self.progress - target).abs() > f32::EPSILON
    }

    fn subtree_opacity(&self) -> f32 {
        self.progress.clamp(0.0, 1.0)
    }

    fn subtree_transform(&self, _bounds: Rect) -> Affine {
        let progress = self.progress.clamp(0.0, 1.0);
        if progress >= 1.0 {
            return Affine::IDENTITY;
        }
        // The panel drifts 6 logical pixels toward its own edge while fading.
        let shift = (1.0 - progress) * 6.0;
        match self.edge {
            DrawerEdge::Left => Affine::translate(-shift, 0.0),
            DrawerEdge::Right => Affine::translate(shift, 0.0),
            DrawerEdge::Top => Affine::translate(0.0, -shift),
            DrawerEdge::Bottom => Affine::translate(0.0, shift),
        }
    }

    fn dismiss_overlay(&mut self) -> bool {
        if !self.open.get() {
            return false;
        }
        self.set_open(false);
        true
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// A bottom sheet: a [`Drawer`] fixed to the bottom edge, full width.
///
/// The child rises from the bottom of the window over a themed scrim, with the
/// same modal input blocking, focus trap, and light dismissal as a drawer.
/// Give the child its own surface, such as a [`crate::Container`] or
/// [`crate::Dialog`], and drive it with a [`DrawerHandle`].
pub struct BottomSheet {
    drawer: Drawer,
}

impl BottomSheet {
    /// Creates a closed bottom sheet with light dismissal.
    #[must_use]
    pub fn new() -> Self {
        Self {
            drawer: Drawer::new(DrawerEdge::Bottom),
        }
    }

    /// Returns this sheet with an initial open state.
    ///
    /// This does not emit `opened`; it configures the first layout.
    #[must_use]
    pub fn with_open(mut self, open: bool) -> Self {
        self.drawer = self.drawer.with_open(open);
        self
    }

    /// Returns this sheet with an explicit dismissal policy.
    #[must_use]
    pub fn with_dismiss(mut self, dismiss: DismissPolicy) -> Self {
        self.drawer = self.drawer.with_dismiss(dismiss);
        self
    }

    /// Returns this sheet inset from the window edges by `margin`.
    #[must_use]
    pub fn with_margin(mut self, margin: f32) -> Self {
        self.drawer = self.drawer.with_margin(margin);
        self
    }

    /// Returns whether the sheet is open.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.drawer.is_open()
    }

    /// Returns a cloneable handle that can open and close this sheet.
    #[must_use]
    pub fn handle(&self) -> DrawerHandle {
        self.drawer.handle()
    }

    /// Returns a signal emitted whenever the sheet opens.
    #[must_use]
    pub fn opened(&self) -> Signal<()> {
        self.drawer.opened()
    }

    /// Returns a signal emitted whenever the sheet closes.
    #[must_use]
    pub fn closed(&self) -> Signal<()> {
        self.drawer.closed()
    }

    /// Opens or closes the sheet and emits the matching signal.
    pub fn set_open(&mut self, open: bool) {
        self.drawer.set_open(open);
    }
}

impl Default for BottomSheet {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for BottomSheet {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        self.drawer.layout(context, constraints)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("bottom-sheet")
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        self.drawer.register_properties(properties);
    }

    fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
        self.drawer.advance_animation(delta, settle)
    }

    fn is_animating(&self) -> bool {
        self.drawer.is_animating()
    }

    fn subtree_opacity(&self) -> f32 {
        self.drawer.subtree_opacity()
    }

    fn subtree_transform(&self, bounds: Rect) -> Affine {
        self.drawer.subtree_transform(bounds)
    }

    fn dismiss_overlay(&mut self) -> bool {
        self.drawer.dismiss_overlay()
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// Forces the edge-parallel axis to span the viewport while the cross axis
/// stays natural, capped by `max_width`/`max_height`.
fn panel_constraints(edge: DrawerEdge, max_width: f32, max_height: f32) -> Constraints {
    let max = size(max_width, max_height);
    let min = match edge {
        DrawerEdge::Left | DrawerEdge::Right => size(
            0.0,
            if max_height.is_finite() {
                max_height
            } else {
                0.0
            },
        ),
        DrawerEdge::Top | DrawerEdge::Bottom => size(
            if max_width.is_finite() {
                max_width
            } else {
                0.0
            },
            0.0,
        ),
    };
    Constraints::new(min, max).unwrap_or_else(|_| Constraints::loose(max))
}

/// Absolute origin of the panel flush against its edge, inset by `margin`.
fn edge_origin(edge: DrawerEdge, area: Rect, panel: Size, margin: f32) -> Point {
    let x = match edge {
        DrawerEdge::Right if area.size.width().is_finite() => {
            area.origin.x + area.size.width() - margin - panel.width()
        }
        _ => area.origin.x + margin,
    };
    let y = match edge {
        DrawerEdge::Bottom if area.size.height().is_finite() => {
            area.origin.y + area.size.height() - margin - panel.height()
        }
        _ => area.origin.y + margin,
    };
    Point::new(x, y)
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("drawer sizes are non-negative and not NaN")
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // tests assert exact expected geometry by design
mod tests {
    use drawen_core::{Key, KeyCode, Modifiers, NamedKey};
    use drawen_ui::UiRuntime;

    use crate::SizedBox;

    use super::*;

    fn escape() -> drawen_core::InputEvent {
        drawen_core::InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(NamedKey::Escape),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    fn has_fade(runtime: &mut UiRuntime) -> bool {
        let mut list = drawen_render::DisplayList::new();
        runtime
            .paint(&mut drawen_render::PaintContext::new(&mut list))
            .expect("drawer paint succeeds");
        list.commands().iter().any(|command| {
            matches!(
                command,
                drawen_render::DisplayCommand::PushOpacity { opacity } if *opacity < 1.0
            )
        })
    }

    #[test]
    fn panel_fades_in_and_out_at_the_edge() {
        let drawer = Drawer::new(DrawerEdge::Left);
        let handle = drawer.handle();
        let mut runtime = UiRuntime::new(drawer);
        let root = runtime.root();
        runtime
            .append_child(root, SizedBox::new(Some(200.0), None))
            .expect("panel appends");
        let constraints = Constraints::tight(size(800.0, 600.0)).expect("tight size is finite");
        runtime.layout(constraints).expect("closed layout succeeds");

        handle.open();
        runtime.invalidate_layout();
        runtime.layout(constraints).expect("open layout succeeds");
        runtime.advance_animations(Duration::from_millis(70));
        assert!(has_fade(&mut runtime), "enter fade is in flight");
        runtime.advance_animations(Duration::from_millis(300));
        assert!(!has_fade(&mut runtime), "settled panel is fully opaque");

        handle.close();
        runtime.invalidate_layout();
        runtime
            .layout(constraints)
            .expect("closing layout succeeds");
        runtime.advance_animations(Duration::from_millis(70));
        assert!(has_fade(&mut runtime), "exit fade keeps the panel painted");
        runtime.advance_animations(Duration::from_millis(300));
        assert!(!has_fade(&mut runtime), "settled exit drops the fade");
    }

    fn open_runtime(
        host: impl Widget + 'static,
        handle: &DrawerHandle,
        panel_width: Option<f32>,
        panel_height: Option<f32>,
    ) -> (UiRuntime, drawen_core::WidgetId) {
        let mut runtime = UiRuntime::new(host);
        let root = runtime.root();
        let panel = runtime
            .append_child(root, SizedBox::new(panel_width, panel_height))
            .expect("panel appends");
        handle.open();
        runtime
            .layout(Constraints::tight(size(800.0, 600.0)).expect("tight size is finite"))
            .expect("layout succeeds");
        (runtime, panel)
    }

    #[test]
    fn left_drawer_spans_full_height_at_the_edge() {
        let drawer = Drawer::new(DrawerEdge::Left);
        let handle = drawer.handle();
        let (runtime, panel) = open_runtime(drawer, &handle, Some(200.0), None);
        let bounds = runtime.bounds(panel).expect("panel has bounds");
        assert_eq!(bounds.origin, Point::ZERO);
        assert_eq!(bounds.size, size(200.0, 600.0));
    }

    #[test]
    fn right_drawer_hugs_the_right_edge() {
        let drawer = Drawer::new(DrawerEdge::Right);
        let handle = drawer.handle();
        let (runtime, panel) = open_runtime(drawer, &handle, Some(200.0), None);
        let bounds = runtime.bounds(panel).expect("panel has bounds");
        assert_eq!(bounds.origin, Point::new(600.0, 0.0));
        assert_eq!(bounds.size, size(200.0, 600.0));
    }

    #[test]
    fn bottom_sheet_spans_width_at_the_bottom() {
        let sheet = BottomSheet::new();
        let handle = sheet.handle();
        let (runtime, panel) = open_runtime(sheet, &handle, None, Some(150.0));
        let bounds = runtime.bounds(panel).expect("panel has bounds");
        assert_eq!(bounds.origin, Point::new(0.0, 450.0));
        assert_eq!(bounds.size, size(800.0, 150.0));
    }

    #[test]
    fn top_drawer_hugs_the_top_edge() {
        let drawer = Drawer::new(DrawerEdge::Top);
        let handle = drawer.handle();
        let (runtime, panel) = open_runtime(drawer, &handle, None, Some(80.0));
        let bounds = runtime.bounds(panel).expect("panel has bounds");
        assert_eq!(bounds.origin, Point::ZERO);
        assert_eq!(bounds.size, size(800.0, 80.0));
    }

    #[test]
    fn margin_insets_the_panel_from_the_edges() {
        let drawer = Drawer::new(DrawerEdge::Left).with_margin(16.0);
        let handle = drawer.handle();
        let (runtime, panel) = open_runtime(drawer, &handle, Some(200.0), None);
        let bounds = runtime.bounds(panel).expect("panel has bounds");
        assert_eq!(bounds.origin, Point::new(16.0, 16.0));
        assert_eq!(bounds.size, size(200.0, 568.0));
    }

    #[test]
    fn escape_closes_a_light_drawer_and_bottom_sheet() {
        let drawer = Drawer::new(DrawerEdge::Left);
        let handle = drawer.handle();
        let (mut runtime, _panel) = open_runtime(drawer, &handle, Some(200.0), None);
        let _ = runtime.dispatch_event(&escape());
        assert!(!handle.is_open());

        let sheet = BottomSheet::new();
        let handle = sheet.handle();
        let (mut runtime, _panel) = open_runtime(sheet, &handle, None, Some(150.0));
        let _ = runtime.dispatch_event(&escape());
        assert!(!handle.is_open());
    }

    #[test]
    fn closed_drawer_hides_the_panel() {
        let drawer = Drawer::new(DrawerEdge::Left);
        let handle = drawer.handle();
        let mut runtime = UiRuntime::new(drawer);
        let root = runtime.root();
        runtime
            .append_child(root, SizedBox::new(Some(200.0), None))
            .expect("panel appends");
        runtime
            .layout(Constraints::tight(size(800.0, 600.0)).expect("tight size is finite"))
            .expect("layout succeeds");
        assert!(!handle.is_open());
        assert_eq!(runtime.tab_order(), [] as [drawen_core::WidgetId; 0]);
    }

    #[test]
    fn handle_emits_opened_and_closed_once() {
        let drawer = Drawer::new(DrawerEdge::Right);
        let opened = Rc::new(Cell::new(0));
        let closed = Rc::new(Cell::new(0));
        let _opened = drawer.opened().subscribe({
            let opened = Rc::clone(&opened);
            move |()| opened.set(opened.get() + 1)
        });
        let _closed = drawer.closed().subscribe({
            let closed = Rc::clone(&closed);
            move |()| closed.set(closed.get() + 1)
        });
        let handle = drawer.handle();
        handle.open();
        handle.open();
        assert_eq!(opened.get(), 1);
        handle.close();
        handle.close();
        assert_eq!(closed.get(), 1);
        assert!(!handle.is_open());
    }
}
