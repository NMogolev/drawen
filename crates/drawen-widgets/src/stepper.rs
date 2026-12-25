//! Step progress and paged onboarding: a [`Stepper`] indicator and a [`Wizard`]
//! page container.
//!
//! The two compose: bind a [`Stepper`] to a [`Wizard`]'s current step, wire the
//! application's Back/Next buttons to [`WizardHandle::back`]/[`WizardHandle::next`],
//! and let the stepper report jump intent through [`Stepper::step_clicked`]. The
//! application owns progression, so it can validate a step before advancing.

use std::{cell::Cell, cmp::Ordering, rc::Rc};

use drawen_core::{
    Color, Constraints, InputEvent, Key, NamedKey, Point, PointerButton, Rect, Size,
};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, ChildLayout, DssStyle, EventContext, EventPhase, EventStatus,
    LayoutContext, LayoutResult, Property, PropertyRegistration, Signal, StyleTarget,
    UiEnvironment, Widget,
};

const CIRCLE: f32 = 24.0;
const PADDING: f32 = 8.0;
const LABEL_GAP: f32 = 6.0;
const DESC_GAP: f32 = 2.0;
const CONNECTOR: f32 = 2.0;
const H_MIN_SLOT: f32 = 110.0;
const V_DEFAULT_WIDTH: f32 = 240.0;
const V_STEP_GAP: f32 = 8.0;
const V_MIN_STEP: f32 = 40.0;
const DEFAULT_WIZARD_WIDTH: f32 = 640.0;
const DEFAULT_WIZARD_HEIGHT: f32 = 360.0;

/// The axis along which a [`Stepper`] lays out its steps.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum StepperOrientation {
    /// Steps left-to-right with labels beneath each circle.
    #[default]
    Horizontal,
    /// Steps top-to-bottom with labels beside each circle.
    Vertical,
}

/// One step of a [`Stepper`]: a label and an optional description.
#[derive(Clone, Debug, PartialEq)]
pub struct StepperStep {
    label: String,
    description: Option<String>,
}

impl StepperStep {
    /// Creates a step with a visible label.
    #[must_use]
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            description: None,
        }
    }

    /// Returns this step with a secondary description painted in a muted color.
    #[must_use]
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Returns the visible label.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Returns the description, if one is configured.
    #[must_use]
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }
}

/// A step-progress indicator with completed, current, and upcoming states.
///
/// The stepper is data-driven: it owns its [`StepperStep`]s and paints numbered
/// circles joined by connectors. Steps before [`Self::current`] are completed
/// (solid accent), the current step is an accent ring, and later steps are
/// muted. It does not switch content itself; pair it with a [`Wizard`] or any
/// paged surface.
///
/// [`Self::current`] is a [`Property`]: bind application state to it with
/// `runtime.bind(&stepper.current(), &state.step)`. Clicking or activating a
/// step emits [`Self::step_clicked`] with its index but does **not** change
/// `current`; the application decides whether to allow the jump, so a wizard
/// can validate before advancing.
///
/// Keyboard: arrows move a cursor across steps, `Home`/`End` jump to the ends,
/// and `Enter`/`Space` emits [`Self::step_clicked`] for the cursor step.
pub struct Stepper {
    steps: Vec<StepperStep>,
    orientation: StepperOrientation,
    current: Property<usize>,
    step_clicked: Signal<usize>,
    numbers: Vec<TextLayout>,
    labels: Vec<TextLayout>,
    descriptions: Vec<Option<TextLayout>>,
    step_bounds: Vec<Rect>,
    circles: Vec<Point>,
    hovered: Option<usize>,
    cursor: Option<usize>,
    focused: bool,
    size: Size,
}

impl Stepper {
    /// Creates a stepper displaying `steps`, with the first step current.
    #[must_use]
    pub fn new(steps: impl IntoIterator<Item = StepperStep>) -> Self {
        let steps: Vec<StepperStep> = steps.into_iter().collect();
        let count = steps.len();
        Self {
            steps,
            orientation: StepperOrientation::default(),
            current: Property::normalized(
                0,
                move |value| {
                    if count > 0 { value.min(count - 1) } else { 0 }
                },
            ),
            step_clicked: Signal::new(),
            numbers: Vec::new(),
            labels: Vec::new(),
            descriptions: Vec::new(),
            step_bounds: Vec::new(),
            circles: Vec::new(),
            hovered: None,
            cursor: None,
            focused: false,
            size: Size::ZERO,
        }
    }

    /// Returns this stepper laid out along `orientation`.
    #[must_use]
    pub const fn with_orientation(mut self, orientation: StepperOrientation) -> Self {
        self.orientation = orientation;
        self
    }

    /// Returns the layout axis.
    #[must_use]
    pub const fn orientation(&self) -> StepperOrientation {
        self.orientation
    }

    /// Returns the steps in display order.
    #[must_use]
    pub fn steps(&self) -> &[StepperStep] {
        &self.steps
    }

    /// Returns the current-step property shared with this stepper.
    ///
    /// The stored value is clamped to `0..step_count`. Bind state with
    /// `runtime.bind(&stepper.current(), &state.step)`; read it with
    /// `stepper.current().get()`. User clicks emit [`Self::step_clicked`] and
    /// leave this property untouched.
    pub fn current(&self) -> Property<usize> {
        self.current.clone()
    }

    /// Sets the current step programmatically, clamped to the step count.
    ///
    /// Emits the property's change signal but not [`Self::step_clicked`].
    pub fn set_current(&mut self, index: usize) {
        self.current.set(index);
    }

    /// Returns a signal emitted with the index of a clicked or activated step.
    ///
    /// This is navigation intent: the application decides whether to advance,
    /// so the stepper never changes [`Self::current`] on its own.
    #[must_use]
    pub fn step_clicked(&self) -> Signal<usize> {
        self.step_clicked.clone()
    }

    fn step_at(&self, point: Point) -> Option<usize> {
        self.step_bounds
            .iter()
            .position(|bounds| bounds.contains(point))
    }

    fn move_cursor(&mut self, forward: bool, context: &mut EventContext<'_>) {
        let count = self.steps.len();
        if count == 0 {
            return;
        }
        let next = match self.cursor {
            Some(cursor) => {
                if forward {
                    (cursor + 1).min(count - 1)
                } else {
                    cursor.saturating_sub(1)
                }
            }
            None => 0,
        };
        self.cursor = Some(next);
        context.request_redraw();
    }

    fn cursor_edge(&mut self, last: bool, context: &mut EventContext<'_>) {
        let count = self.steps.len();
        if count == 0 {
            return;
        }
        self.cursor = Some(if last { count - 1 } else { 0 });
        context.request_redraw();
    }
}

impl Widget for Stepper {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.paint(&self.current);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("stepper")
    }

    #[allow(clippy::cast_precision_loss, clippy::too_many_lines)]
    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        let environment = context.environment();
        let font = environment.font_for(&style);
        let foreground = style.foreground_or(environment.theme().foreground());
        let muted = environment.theme().muted_foreground();
        let text_style = TextStyle::new_with_font(font.clone(), foreground);
        let muted_style = TextStyle::new_with_font(font, muted);
        let shaper = environment.text_shaper();
        self.numbers = (0..self.steps.len())
            .map(|index| shaper.layout(&(index + 1).to_string(), &text_style, None))
            .collect();
        self.labels = self
            .steps
            .iter()
            .map(|step| shaper.layout(step.label(), &text_style, None))
            .collect();
        self.descriptions = self
            .steps
            .iter()
            .map(|step| {
                step.description()
                    .map(|description| shaper.layout(description, &muted_style, None))
            })
            .collect();

        let count = self.steps.len();
        let label_height = self
            .labels
            .iter()
            .map(|text| text.size().height())
            .fold(0.0, f32::max);
        let desc_height = self
            .descriptions
            .iter()
            .filter_map(|text| text.as_ref().map(|text| text.size().height()))
            .fold(0.0, f32::max);
        let has_desc = self.descriptions.iter().any(Option::is_some);
        let text_height = label_height
            + if has_desc {
                DESC_GAP + desc_height
            } else {
                0.0
            };
        let max = constraints.max();
        self.step_bounds.clear();
        self.circles.clear();
        match self.orientation {
            StepperOrientation::Horizontal => {
                let width = if max.width().is_finite() {
                    max.width()
                } else {
                    H_MIN_SLOT * count as f32
                };
                let content_height = CIRCLE + LABEL_GAP + text_height;
                let height = 2.0 * PADDING + content_height;
                let height = if max.height().is_finite() {
                    max.height().min(height)
                } else {
                    height
                };
                self.size = constraints.constrain(size(width, height));
                if count > 0 {
                    let slot_width = self.size.width() / count as f32;
                    let center_y = PADDING + CIRCLE / 2.0;
                    for index in 0..count {
                        let x = index as f32 * slot_width;
                        self.step_bounds.push(Rect::new(
                            Point::new(x, 0.0),
                            size(slot_width, self.size.height()),
                        ));
                        self.circles
                            .push(Point::new(x + slot_width / 2.0, center_y));
                    }
                }
            }
            StepperOrientation::Vertical => {
                let width = if max.width().is_finite() {
                    max.width()
                } else {
                    V_DEFAULT_WIDTH
                };
                let step_height = (text_height + V_STEP_GAP)
                    .max(CIRCLE + V_STEP_GAP)
                    .max(V_MIN_STEP);
                let height = 2.0 * PADDING + count as f32 * step_height;
                let height = if max.height().is_finite() {
                    max.height()
                } else {
                    height
                };
                self.size = constraints.constrain(size(width, height));
                let center_x = PADDING + CIRCLE / 2.0;
                for index in 0..count {
                    let y = PADDING + index as f32 * step_height;
                    self.step_bounds.push(Rect::new(
                        Point::new(0.0, y),
                        size(self.size.width(), step_height),
                    ));
                    self.circles
                        .push(Point::new(center_x, y + step_height / 2.0));
                }
            }
        }
        if self.cursor.is_some_and(|cursor| cursor >= self.steps.len()) {
            self.cursor = None;
        }
        LayoutResult::new(self.size)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

    #[allow(clippy::too_many_lines)]
    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let theme = environment.theme();
        let accent = style.accent_or(theme.accent());
        let foreground = style.foreground_or(theme.foreground());
        let muted = theme.muted_foreground();
        let border = theme.border();
        let accent_foreground = theme.accent_foreground();
        let radius = CIRCLE / 2.0;
        if let Some(background) = style.background
            && !crate::glass::try_paint_glass_panel(context, bounds, 0.0, background, theme)
        {
            context.fill_rect(bounds, background);
        }
        let current = self.current.get();
        let count = self.steps.len();
        context.with_clip(bounds, |context| {
            for index in 0..count.saturating_sub(1) {
                let start = offset_point(self.circles[index], bounds.origin);
                let end = offset_point(self.circles[index + 1], bounds.origin);
                let color = if index < current { accent } else { border };
                match self.orientation {
                    StepperOrientation::Horizontal => {
                        let x = start.x + radius;
                        let width = (end.x - radius) - x;
                        if width > 0.0 {
                            context.fill_rect(
                                Rect::new(
                                    Point::new(x, start.y - CONNECTOR / 2.0),
                                    size(width, CONNECTOR),
                                ),
                                color,
                            );
                        }
                    }
                    StepperOrientation::Vertical => {
                        let y = start.y + radius;
                        let height = (end.y - radius) - y;
                        if height > 0.0 {
                            context.fill_rect(
                                Rect::new(
                                    Point::new(start.x - CONNECTOR / 2.0, y),
                                    size(CONNECTOR, height),
                                ),
                                color,
                            );
                        }
                    }
                }
            }
            for index in 0..count {
                let slot = offset_rect(self.step_bounds[index], bounds.origin);
                let active =
                    self.hovered == Some(index) || (self.focused && self.cursor == Some(index));
                if active {
                    context.fill_rounded_rect(slot, 4.0, accent.with_alpha(0.08));
                }
                let center = offset_point(self.circles[index], bounds.origin);
                let circle = Rect::new(
                    Point::new(center.x - radius, center.y - radius),
                    size(CIRCLE, CIRCLE),
                );
                let number_color = match index.cmp(&current) {
                    Ordering::Less => {
                        context.fill_rounded_rect(circle, radius, accent);
                        accent_foreground
                    }
                    Ordering::Equal => {
                        context.fill_rounded_rect(circle, radius, accent.with_alpha(0.12));
                        context.stroke_rounded_rect(circle, radius, 2.0, accent);
                        accent
                    }
                    Ordering::Greater => {
                        context.stroke_rounded_rect(circle, radius, 1.5, border);
                        muted
                    }
                };
                if self.focused && self.cursor == Some(index) {
                    let ring = Rect::new(
                        Point::new(center.x - radius - 3.0, center.y - radius - 3.0),
                        size(CIRCLE + 6.0, CIRCLE + 6.0),
                    );
                    context.stroke_rounded_rect(ring, radius + 3.0, 1.5, accent);
                }
                let number = &self.numbers[index];
                context.draw_text(
                    recolor(number, number_color),
                    Point::new(
                        center.x - number.size().width() / 2.0,
                        center.y - number.size().height() / 2.0,
                    ),
                );
                let label = &self.labels[index];
                let label_color = if index <= current { foreground } else { muted };
                let label_height = label.size().height();
                match self.orientation {
                    StepperOrientation::Horizontal => {
                        let top = bounds.origin.y + PADDING + CIRCLE + LABEL_GAP;
                        context.with_clip(slot, |context| {
                            context.draw_text(
                                recolor(label, label_color),
                                Point::new(center.x - label.size().width() / 2.0, top),
                            );
                            if let Some(description) = &self.descriptions[index] {
                                context.draw_text(
                                    recolor(description, muted),
                                    Point::new(
                                        center.x - description.size().width() / 2.0,
                                        top + label_height + DESC_GAP,
                                    ),
                                );
                            }
                        });
                    }
                    StepperOrientation::Vertical => {
                        let left = bounds.origin.x + PADDING + CIRCLE + LABEL_GAP;
                        let desc_height = self.descriptions[index]
                            .as_ref()
                            .map_or(0.0, |text| text.size().height());
                        let block_height = label_height
                            + if desc_height > 0.0 {
                                DESC_GAP + desc_height
                            } else {
                                0.0
                            };
                        let top = center.y - block_height / 2.0;
                        context.with_clip(slot, |context| {
                            context.draw_text(recolor(label, label_color), Point::new(left, top));
                            if let Some(description) = &self.descriptions[index] {
                                context.draw_text(
                                    recolor(description, muted),
                                    Point::new(left, top + label_height + DESC_GAP),
                                );
                            }
                        });
                    }
                }
            }
        });
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerMove(pointer) => {
                let hovered = self.step_at(pointer.position);
                if hovered != self.hovered {
                    self.hovered = hovered;
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                let Some(index) = self.step_at(pointer.position) else {
                    return EventStatus::Ignored;
                };
                context.request_focus();
                self.cursor = Some(index);
                self.step_clicked.emit(&index);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerLeave(_) => {
                if self.hovered.is_some() {
                    self.hovered = None;
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::KeyDown(key) if !key.repeat => match key.key {
                Key::Named(NamedKey::ArrowRight | NamedKey::ArrowDown) => {
                    self.move_cursor(true, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowUp) => {
                    self.move_cursor(false, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::Home) => {
                    self.cursor_edge(false, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::End) => {
                    self.cursor_edge(true, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::Enter | NamedKey::Space) => {
                    if let Some(cursor) = self.cursor {
                        self.step_clicked.emit(&cursor);
                        context.request_redraw();
                    }
                    EventStatus::Handled
                }
                _ => EventStatus::Ignored,
            },
            InputEvent::FocusChanged(focus) => {
                self.focused = focus.focused == Some(context.current_target());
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
        let value = self
            .steps
            .get(self.current.get())
            .map(|step| step.label().to_owned())
            .unwrap_or_default();
        Accessibility::new(AccessibilityRole::List)
            .with_value(value)
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(AccessibilityActions::FOCUS | AccessibilityActions::SELECT)
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        match action {
            AccessibilityAction::Select => {
                let Some(cursor) = self.cursor else {
                    return false;
                };
                self.step_clicked.emit(&cursor);
                true
            }
            _ => false,
        }
    }

    fn accessibility_children(&self) -> Vec<Accessibility> {
        let current = self.current.get();
        self.steps
            .iter()
            .enumerate()
            .map(|(index, step)| {
                let mut child = Accessibility::new(AccessibilityRole::ListItem)
                    .with_label(step.label())
                    .with_pos_in_set(index + 1, self.steps.len())
                    .with_actions(AccessibilityActions::CLICK);
                if let Some(description) = step.description() {
                    child = child.with_description(description);
                }
                if index == current {
                    child.states |= AccessibilityState::SELECTED;
                }
                if let Some(&bounds) = self.step_bounds.get(index) {
                    child = child.with_bounds(bounds);
                }
                child
            })
            .collect()
    }

    fn accessibility_child_action(&mut self, index: usize, action: &AccessibilityAction) -> bool {
        if !matches!(action, AccessibilityAction::Click) || index >= self.steps.len() {
            return false;
        }
        // Like a pointer click: move the cursor and report jump intent; the
        // application decides whether `current` advances.
        self.cursor = Some(index);
        self.step_clicked.emit(&index);
        true
    }
}

/// A paged container that shows one step's content child at a time.
///
/// Append one page child per step; the wizard lays out only the current page
/// and hides the rest, like [`crate::TabBar`] without the tab strip. Compose a
/// [`Stepper`] above it and bind both to the same step state, then wire the
/// application's Back/Next buttons to a [`WizardHandle`].
///
/// [`Self::current`] is a [`Property`]: bind state with
/// `runtime.bind_layout(&wizard.current(), &state.step)` because switching steps
/// changes which page is laid out. Capture [`Self::handle`] before appending the
/// wizard to drive it afterwards: [`WizardHandle::next`], [`WizardHandle::back`],
/// and [`WizardHandle::go_to`] move the current step and emit
/// [`Self::step_changed`]; calling next on the last step emits [`Self::finished`]
/// instead. The handle does not request a layout pass, so call
/// `runtime.invalidate_layout()` after navigating, or drive `current` through a
/// binding.
///
/// ```text
/// wizard
/// ├── page_account   (visible when current == 0)
/// ├── page_profile   (visible when current == 1)
/// └── page_review    (visible when current == 2)
/// ```
pub struct Wizard {
    current: Property<usize>,
    step_count: Rc<Cell<usize>>,
    step_changed: Signal<usize>,
    finished: Signal<()>,
    size: Size,
}

/// A cloneable handle that navigates a [`Wizard`] after it joins the runtime.
///
/// Capture it with [`Wizard::handle`] before appending the wizard. Navigation
/// changes the shared current-step property; call
/// [`drawen_ui::UiRuntime::invalidate_layout`] afterwards so the new page is
/// laid out, or bind the property to application state and drive it there.
#[derive(Clone)]
pub struct WizardHandle {
    current: Property<usize>,
    step_count: Rc<Cell<usize>>,
    step_changed: Signal<usize>,
    finished: Signal<()>,
}

impl WizardHandle {
    /// Returns the current-step property shared with the wizard.
    pub fn current(&self) -> Property<usize> {
        self.current.clone()
    }

    /// Returns the number of pages appended to the wizard.
    #[must_use]
    pub fn step_count(&self) -> usize {
        self.step_count.get()
    }

    /// Returns a signal emitted with the new index when navigation moves the
    /// current step.
    #[must_use]
    pub fn step_changed(&self) -> Signal<usize> {
        self.step_changed.clone()
    }

    /// Returns a signal emitted when [`Self::next`] is called on the last step.
    #[must_use]
    pub fn finished(&self) -> Signal<()> {
        self.finished.clone()
    }

    /// Moves to `index`, clamped to the page count, emitting [`Self::step_changed`]
    /// when the step actually changes.
    pub fn go_to(&self, index: usize) {
        let count = self.step_count.get();
        if count == 0 {
            return;
        }
        let index = index.min(count - 1);
        if self.current.get() != index {
            self.current.set(index);
            self.step_changed.emit(&index);
        }
    }

    /// Advances to the next step, or emits [`Self::finished`] on the last step.
    pub fn next(&self) {
        let count = self.step_count.get();
        if count == 0 {
            return;
        }
        let current = self.current.get();
        if current + 1 < count {
            self.go_to(current + 1);
        } else {
            self.finished.emit(&());
        }
    }

    /// Returns to the previous step, if any.
    pub fn back(&self) {
        let current = self.current.get();
        if current > 0 {
            self.go_to(current - 1);
        }
    }

    /// Sets the current step without emitting [`Self::step_changed`].
    pub fn set_current(&self, index: usize) {
        self.current.set(index);
    }
}

impl Wizard {
    /// Creates an empty wizard at step zero.
    #[must_use]
    pub fn new() -> Self {
        Self {
            current: Property::new(0),
            step_count: Rc::new(Cell::new(0)),
            step_changed: Signal::new(),
            finished: Signal::new(),
            size: Size::ZERO,
        }
    }

    /// Returns a cloneable handle that navigates this wizard.
    #[must_use]
    pub fn handle(&self) -> WizardHandle {
        WizardHandle {
            current: self.current.clone(),
            step_count: Rc::clone(&self.step_count),
            step_changed: self.step_changed.clone(),
            finished: self.finished.clone(),
        }
    }

    /// Returns the current-step property shared with this wizard.
    ///
    /// The value is clamped to the page count on each layout. Switching steps
    /// changes which page is laid out, so bind with `bind_layout`. The
    /// property's change signal fires on every write; [`Self::step_changed`]
    /// fires only on handle navigation.
    pub fn current(&self) -> Property<usize> {
        self.current.clone()
    }

    /// Returns the number of pages appended to this wizard.
    #[must_use]
    pub fn step_count(&self) -> usize {
        self.step_count.get()
    }

    /// Returns a signal emitted with the new index when navigation moves the
    /// current step.
    #[must_use]
    pub fn step_changed(&self) -> Signal<usize> {
        self.step_changed.clone()
    }

    /// Returns a signal emitted when [`WizardHandle::next`] is called on the
    /// last step.
    #[must_use]
    pub fn finished(&self) -> Signal<()> {
        self.finished.clone()
    }
}

impl Default for Wizard {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for Wizard {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.current);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("wizard")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let count = context.child_count();
        self.step_count.set(count);
        if count > 0 {
            self.current.set(self.current.get().min(count - 1));
        }
        let max = constraints.max();
        self.size = constraints.constrain(size(
            if max.width().is_finite() {
                max.width()
            } else {
                DEFAULT_WIZARD_WIDTH
            },
            if max.height().is_finite() {
                max.height()
            } else {
                DEFAULT_WIZARD_HEIGHT
            },
        ));
        let current = self.current.get();
        let mut children = Vec::with_capacity(count);
        for index in 0..count {
            let visible = index == current;
            let (id, _) = context
                .layout_child(
                    index,
                    Constraints::tight(if visible { self.size } else { Size::ZERO })
                        .expect("wizard page size is finite"),
                )
                .expect("runtime child index is valid");
            children.push(ChildLayout::with_visibility(id, Point::ZERO, visible));
        }
        LayoutResult::with_children(self.size, children)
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
        if let Some(background) = style.background
            && !crate::glass::try_paint_glass_panel(
                context,
                bounds,
                0.0,
                background,
                environment.theme(),
            )
        {
            context.fill_rect(bounds, background);
        }
    }

    fn accessibility(&self) -> Accessibility {
        let count = self.step_count.get();
        let value = if count > 0 {
            format!("Step {} of {}", self.current.get() + 1, count)
        } else {
            String::new()
        };
        Accessibility::new(AccessibilityRole::Group).with_value(value)
    }
}

fn offset_point(point: Point, offset: Point) -> Point {
    Point::new(point.x + offset.x, point.y + offset.y)
}

fn offset_rect(rect: Rect, offset: Point) -> Rect {
    Rect::new(offset_point(rect.origin, offset), rect.size)
}

/// Reuses a shaped layout when the color matches, cloning only on a mismatch.
fn recolor(layout: &TextLayout, color: Color) -> TextLayout {
    if layout.color() == color {
        layout.clone()
    } else {
        layout.clone().with_color(color)
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("stepper sizes are non-negative and not NaN")
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // tests assert exact expected geometry by design
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{KeyCode, Modifiers, PointerButtons, PointerEvent, PointerId};
    use drawen_ui::UiRuntime;

    use crate::SizedBox;

    use super::*;

    fn steps() -> Vec<StepperStep> {
        vec![
            StepperStep::new("Account"),
            StepperStep::new("Profile"),
            StepperStep::new("Review"),
        ]
    }

    fn pointer_down(x: f32, y: f32) -> InputEvent {
        InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(x, y),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn key(named: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(named),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    #[test]
    fn click_emits_intent_without_changing_current() {
        let stepper = Stepper::new(steps());
        let current = stepper.current();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = stepper.step_clicked().subscribe({
            let observed = Rc::clone(&observed);
            move |index| observed.borrow_mut().push(*index)
        });
        let mut runtime = UiRuntime::new(stepper);
        runtime
            .layout(Constraints::loose(size(300.0, 80.0)))
            .expect("layout succeeds");
        // Three equal 100px slots; click the center of slot 1.
        assert!(
            runtime
                .dispatch_event(&pointer_down(150.0, 20.0))
                .is_handled()
        );
        assert_eq!(*observed.borrow(), vec![1]);
        assert_eq!(current.get(), 0);
    }

    #[test]
    fn keyboard_moves_cursor_and_enter_emits() {
        let stepper = Stepper::new(steps());
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = stepper.step_clicked().subscribe({
            let observed = Rc::clone(&observed);
            move |index| observed.borrow_mut().push(*index)
        });
        let mut runtime = UiRuntime::new(stepper);
        runtime
            .layout(Constraints::loose(size(300.0, 80.0)))
            .expect("layout succeeds");
        let _ = runtime.dispatch_event(&pointer_down(50.0, 20.0));
        assert!(
            runtime
                .dispatch_event(&key(NamedKey::ArrowRight))
                .is_handled()
        );
        assert!(runtime.dispatch_event(&key(NamedKey::Enter)).is_handled());
        assert!(runtime.dispatch_event(&key(NamedKey::End)).is_handled());
        assert!(runtime.dispatch_event(&key(NamedKey::Space)).is_handled());
        assert_eq!(*observed.borrow(), vec![0, 1, 2]);
    }

    #[test]
    fn steps_are_named_items_that_report_click_intent() {
        let stepper = Stepper::new(steps());
        let current = stepper.current();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = stepper.step_clicked().subscribe({
            let observed = Rc::clone(&observed);
            move |index| observed.borrow_mut().push(*index)
        });
        let mut runtime = UiRuntime::new(stepper);
        runtime
            .layout(Constraints::loose(size(300.0, 80.0)))
            .expect("layout succeeds");
        let root = runtime.root();
        let tree = runtime.semantic_tree();
        let children = tree.node(root).expect("stepper").children().to_vec();
        assert_eq!(children.len(), 3);
        let first = tree.node(children[0]).expect("step");
        assert_eq!(first.label(), Some("Account"));
        assert!(first.states().contains(AccessibilityState::SELECTED));
        assert!(
            !tree
                .node(children[2])
                .expect("step")
                .states()
                .contains(AccessibilityState::SELECTED)
        );

        // Clicking a step reports intent without advancing `current`.
        assert!(runtime.perform_accessibility_action(children[2], &AccessibilityAction::Click));
        assert_eq!(*observed.borrow(), vec![2]);
        assert_eq!(current.get(), 0);
        // Select on the container activates the cursor step, like Enter.
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Select));
        assert_eq!(*observed.borrow(), vec![2, 2]);
        // Unrelated actions are declined.
        assert!(
            !runtime.perform_accessibility_action(children[0], &AccessibilityAction::Increment)
        );
    }

    #[test]
    fn current_is_bindable_and_clamped() {
        let stepper = Stepper::new(steps());
        let current = stepper.current();
        let state = Property::new(0_usize);
        let mut runtime = UiRuntime::new(stepper);
        let _binding = runtime.bind(&current, &state);
        runtime
            .layout(Constraints::loose(size(300.0, 80.0)))
            .expect("layout succeeds");
        state.set(2);
        assert_eq!(current.get(), 2);
        state.set(99);
        assert_eq!(current.get(), 2);
    }

    #[test]
    fn vertical_orientation_stacks_steps_and_navigates() {
        let stepper = Stepper::new(steps()).with_orientation(StepperOrientation::Vertical);
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = stepper.step_clicked().subscribe({
            let observed = Rc::clone(&observed);
            move |index| observed.borrow_mut().push(*index)
        });
        let mut runtime = UiRuntime::new(stepper);
        let result = runtime
            .layout(Constraints::loose(size(240.0, 400.0)))
            .expect("layout succeeds");
        // Three rows of at least V_MIN_STEP plus padding.
        assert!(result.size().height() >= 2.0 * PADDING + 3.0 * V_MIN_STEP);
        let _ = runtime.dispatch_event(&pointer_down(20.0, 20.0));
        assert!(
            runtime
                .dispatch_event(&key(NamedKey::ArrowDown))
                .is_handled()
        );
        assert!(runtime.dispatch_event(&key(NamedKey::Enter)).is_handled());
        assert_eq!(*observed.borrow(), vec![0, 1]);
    }

    fn wizard_with_pages() -> (UiRuntime, WizardHandle, Vec<drawen_core::WidgetId>) {
        let wizard = Wizard::new();
        let handle = wizard.handle();
        let mut runtime = UiRuntime::new(wizard);
        let root = runtime.root();
        let mut pages = Vec::new();
        for _ in 0..3 {
            pages.push(
                runtime
                    .append_child(root, SizedBox::new(None, None))
                    .expect("wizard exists"),
            );
        }
        (runtime, handle, pages)
    }

    #[test]
    fn wizard_shows_one_page_and_navigates() {
        let (mut runtime, handle, pages) = wizard_with_pages();
        let current = handle.current();
        let changed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = handle.step_changed().subscribe({
            let changed = Rc::clone(&changed);
            move |index| changed.borrow_mut().push(*index)
        });
        runtime
            .layout(Constraints::loose(size(300.0, 200.0)))
            .expect("layout succeeds");
        assert_eq!(
            runtime.bounds(pages[0]).map(|bounds| bounds.size),
            Some(size(300.0, 200.0))
        );
        assert_eq!(
            runtime.bounds(pages[1]).map(|bounds| bounds.size),
            Some(Size::ZERO)
        );
        handle.next();
        runtime.invalidate_layout();
        runtime
            .layout(Constraints::loose(size(300.0, 200.0)))
            .expect("layout succeeds");
        assert_eq!(current.get(), 1);
        assert_eq!(
            runtime.bounds(pages[1]).map(|bounds| bounds.size),
            Some(size(300.0, 200.0))
        );
        handle.back();
        assert_eq!(current.get(), 0);
        assert_eq!(*changed.borrow(), vec![1, 0]);
    }

    #[test]
    fn wizard_next_on_last_step_emits_finished() {
        let (mut runtime, handle, _pages) = wizard_with_pages();
        let finished = Rc::new(RefCell::new(0));
        let _subscription = handle.finished().subscribe({
            let finished = Rc::clone(&finished);
            move |()| *finished.borrow_mut() += 1
        });
        runtime
            .layout(Constraints::loose(size(300.0, 200.0)))
            .expect("layout succeeds");
        handle.go_to(2);
        handle.next();
        assert_eq!(*finished.borrow(), 1);
        assert_eq!(handle.current().get(), 2);
    }

    #[test]
    fn wizard_go_to_clamps_to_page_count() {
        let (mut runtime, handle, _pages) = wizard_with_pages();
        runtime
            .layout(Constraints::loose(size(300.0, 200.0)))
            .expect("layout succeeds");
        handle.go_to(99);
        assert_eq!(handle.current().get(), 2);
        assert_eq!(handle.step_count(), 3);
    }
}
