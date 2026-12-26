use drawen_core::{Constraints, Point, Size};
use drawen_ui::{
    ChildLayout, LayoutContext, LayoutResult, Property, PropertyRegistration, StyleTarget, Widget,
};

/// Conditionally shows or hides its single child based on a [`Property<bool>`].
///
/// When `visible` is `false`, `Visibility` collapses to `Size::ZERO` and omits
/// its child from layout — so the runtime automatically skips painting,
/// hit-testing, and keyboard focus for the hidden subtree without destroying
/// or recreating any widgets. When `visible` returns to `true`, the child
/// resumes at its natural size with all local state intact.
///
/// Also exported as [`Show`].
pub struct Visibility {
    visible: Property<bool>,
}

/// Ergonomic alias for [`Visibility`].
pub type Show = Visibility;

impl Visibility {
    /// Creates a visibility wrapper with an initial boolean state.
    #[must_use]
    pub fn new(visible: bool) -> Self {
        Self {
            visible: Property::new(visible),
        }
    }

    /// Creates a visibility wrapper directly driven by an existing
    /// [`Property<bool>`] without requiring an extra binding.
    #[must_use]
    pub const fn from_property(visible: Property<bool>) -> Self {
        Self { visible }
    }

    /// Returns the bindable visibility property.
    ///
    /// Visibility changes layout geometry, so bind external state with
    /// `UiRuntime::bind_layout` or `NodeScope::bind_layout_prop`.
    pub fn visible(&self) -> Property<bool> {
        self.visible.clone()
    }

    /// Returns whether the child is currently visible.
    #[must_use]
    pub fn is_visible(&self) -> bool {
        self.visible.get()
    }

    /// Updates visibility, invalidating layout when the value changes.
    pub fn set_visible(&mut self, visible: bool) {
        self.visible.set(visible);
    }
}

impl Default for Visibility {
    fn default() -> Self {
        Self::new(true)
    }
}

impl Widget for Visibility {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.visible);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("visibility")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        if !self.visible.get() || context.child_count() == 0 {
            return LayoutResult::with_children(constraints.constrain(Size::ZERO), Vec::new());
        }
        let (id, layout) = context
            .layout_child(0, constraints)
            .expect("visibility child index 0 is valid");
        LayoutResult::with_children(
            constraints.constrain(layout.size()),
            vec![ChildLayout::new(id, Point::ZERO)],
        )
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// Displays one child subtree at a time, selected by a [`Property<usize>`].
///
/// Only the child at `active` is laid out, painted, hit-tested, and included
/// in keyboard focus order; inactive siblings remain mounted with their local
/// state preserved. When `active` is out of range (or there are no children),
/// `Switcher` collapses to `Size::ZERO`.
pub struct Switcher {
    active: Property<usize>,
}

impl Switcher {
    /// Creates a switcher showing the child at `active`.
    #[must_use]
    pub fn new(active: usize) -> Self {
        Self {
            active: Property::new(active),
        }
    }

    /// Creates a switcher directly driven by an existing [`Property<usize>`]
    /// without requiring an extra binding.
    #[must_use]
    pub const fn from_property(active: Property<usize>) -> Self {
        Self { active }
    }

    /// Returns the bindable active-index property.
    ///
    /// Switching children changes layout geometry, so bind external state with
    /// `UiRuntime::bind_layout` or `NodeScope::bind_layout_prop`.
    pub fn active(&self) -> Property<usize> {
        self.active.clone()
    }

    /// Returns the currently selected child index.
    #[must_use]
    pub fn active_index(&self) -> usize {
        self.active.get()
    }

    /// Selects the child at `index`.
    pub fn set_active(&mut self, index: usize) {
        self.active.set(index);
    }
}

impl Default for Switcher {
    fn default() -> Self {
        Self::new(0)
    }
}

impl Widget for Switcher {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.active);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("switcher")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let index = self.active.get();
        if index >= context.child_count() {
            return LayoutResult::with_children(constraints.constrain(Size::ZERO), Vec::new());
        }
        let (id, layout) = context
            .layout_child(index, constraints)
            .expect("switcher child index is within bounds");
        LayoutResult::with_children(
            constraints.constrain(layout.size()),
            vec![ChildLayout::new(id, Point::ZERO)],
        )
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use drawen_core::{Constraints, InputEvent, Key, KeyCode, KeyEvent, Modifiers, NamedKey, Point, Size};
    use drawen_render::{DisplayList, PaintContext};
    use drawen_ui::{Property, UiRuntime};

    use super::{Show, Switcher, Visibility};
    use crate::{Button, SizedBox};

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }

    fn press_tab(runtime: &mut UiRuntime) {
        let _ = runtime.dispatch_event(&InputEvent::KeyDown(KeyEvent {
            key: Key::Named(NamedKey::Tab),
            code: KeyCode::Unidentified,
            modifiers: Modifiers::NONE,
            repeat: false,
        }));
    }

    #[test]
    fn visibility_collapses_size_paint_hit_test_and_focus_when_hidden() {
        let open = Property::new(true);
        let mut button_id = None;
        let mut runtime = UiRuntime::build(Show::from_property(open.clone()), |show| {
            button_id = Some(show.add_with(Button::new(), |btn| {
                btn.add(SizedBox::new(Some(80.0), Some(30.0)));
            }));
        });
        let button_id = button_id.expect("button mounted");

        let shown_size = runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds")
            .size();
        assert!(shown_size.width() >= 80.0);
        assert!(runtime.is_visible(button_id));
        assert!(runtime.hit_test(Point::new(10.0, 10.0)).is_some());
        press_tab(&mut runtime);
        assert_eq!(runtime.focused_widget(), Some(button_id));

        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        assert!(!list.is_empty());

        // Hiding collapses geometry and excludes the child from paint, hit-test, and focus.
        runtime.clear_focus();
        let _ = runtime.take_redraw_request();
        open.set(false);
        assert!(runtime.take_redraw_request());
        let hidden = runtime
            .layout(Constraints::UNBOUNDED)
            .expect("hidden layout succeeds");
        assert_eq!(hidden.size(), Size::ZERO);
        assert!(!runtime.is_visible(button_id));
        assert_eq!(runtime.hit_test(Point::new(10.0, 10.0)), None);
        press_tab(&mut runtime);
        assert_eq!(runtime.focused_widget(), None);

        let mut hidden_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut hidden_list))
            .expect("hidden paint succeeds");
        assert!(hidden_list.is_empty());

        // Showing again restores the exact same child widget without recreating it.
        open.set(true);
        assert!(runtime.take_redraw_request());
        let restored = runtime
            .layout(Constraints::UNBOUNDED)
            .expect("restored layout succeeds");
        assert_eq!(restored.size(), shown_size);
        assert!(runtime.is_visible(button_id));
        press_tab(&mut runtime);
        assert_eq!(runtime.focused_widget(), Some(button_id));
    }

    #[test]
    fn visibility_new_and_setter_toggle_state() {
        let mut vis = Visibility::new(false);
        assert!(!vis.is_visible());
        vis.set_visible(true);
        assert!(vis.is_visible());
    }

    #[test]
    fn switcher_displays_only_the_active_child() {
        let active = Property::new(0_usize);
        let mut first = None;
        let mut second = None;
        let mut runtime = UiRuntime::build(Switcher::from_property(active.clone()), |sw| {
            first = Some(sw.add(SizedBox::new(Some(40.0), Some(20.0))));
            second = Some(sw.add(SizedBox::new(Some(120.0), Some(60.0))));
        });
        let first = first.expect("first");
        let second = second.expect("second");

        let r0 = runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout 0 succeeds");
        assert_eq!(r0.size(), size(40.0, 20.0));
        assert!(runtime.is_visible(first));
        assert!(!runtime.is_visible(second));

        let _ = runtime.take_redraw_request();
        active.set(1);
        assert!(runtime.take_redraw_request());
        let r1 = runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout 1 succeeds");
        assert_eq!(r1.size(), size(120.0, 60.0));
        assert!(!runtime.is_visible(first));
        assert!(runtime.is_visible(second));

        // Out-of-range index collapses cleanly to zero.
        active.set(99);
        assert!(runtime.take_redraw_request());
        let r_oob = runtime
            .layout(Constraints::UNBOUNDED)
            .expect("oob layout succeeds");
        assert_eq!(r_oob.size(), Size::ZERO);
        assert!(!runtime.is_visible(first));
        assert!(!runtime.is_visible(second));
    }
}
