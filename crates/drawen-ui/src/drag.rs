use std::{any::Any, borrow::Cow, fmt, rc::Rc};

use drawen_core::{Modifiers, Point, PointerId, Rect, Size, WidgetId};
use drawen_render::{PaintContext, TextStyle};

use crate::UiEnvironment;

/// Typed, UI-thread-only payload carried by an internal drag-and-drop session.
///
/// Payloads are shared behind [`Rc`] so dragging heavy data (tree nodes, kanban
/// cards, document tabs) never clones it. Drop targets check [`Self::kind`]
/// first and downcast with [`Self::downcast_ref`].
#[derive(Clone)]
pub struct DragPayload {
    kind: Cow<'static, str>,
    data: Rc<dyn Any>,
}

impl DragPayload {
    /// Creates a new payload tagged with `kind` and carrying `data`.
    #[must_use]
    pub fn new<T: 'static>(kind: impl Into<Cow<'static, str>>, data: T) -> Self {
        Self {
            kind: kind.into(),
            data: Rc::new(data),
        }
    }

    /// Returns the application-defined payload kind (for example `"kanban/card"`).
    #[must_use]
    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// Returns whether this payload's kind matches `kind`.
    #[must_use]
    pub fn is_kind(&self, kind: &str) -> bool {
        self.kind == kind
    }

    /// Returns a typed reference to the carried value, if the type matches.
    #[must_use]
    pub fn downcast_ref<T: 'static>(&self) -> Option<&T> {
        self.data.downcast_ref::<T>()
    }

    /// Returns the underlying shared `Rc<dyn Any>` handle.
    #[must_use]
    pub const fn data(&self) -> &Rc<dyn Any> {
        &self.data
    }
}

impl fmt::Debug for DragPayload {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DragPayload")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

/// The drop operation accepted by a target widget.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DropEffect {
    /// The target rejects this payload.
    #[default]
    None,
    /// Dropping copies the payload into the target.
    Copy,
    /// Dropping moves the payload to the target.
    Move,
    /// Dropping links the payload to the target.
    Link,
}

impl DropEffect {
    /// Returns whether the target accepts the drag.
    #[must_use]
    pub const fn is_accepted(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// Event delivered to candidate drop targets during an internal drag.
#[derive(Clone, Debug)]
pub struct DragEvent {
    /// The payload carried by the active drag.
    pub payload: DragPayload,
    /// Widget that initiated the drag.
    pub source: WidgetId,
    /// Pointer position relative to the target widget's origin.
    pub position: Point,
    /// Pointer position in window coordinates.
    pub window_position: Point,
    /// Pointer position where the drag started, in window coordinates.
    pub origin: Point,
    /// Keyboard modifiers pressed at the time of the event.
    pub modifiers: Modifiers,
}

/// Outcome delivered to the drag source widget when a drag ends.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DragEnd {
    /// The drop effect reported by the target, or [`DropEffect::None`] if cancelled.
    pub effect: DropEffect,
    /// The widget that accepted the drop, if any.
    pub target: Option<WidgetId>,
    /// Whether the drag ended without being dropped on an accepting target.
    pub cancelled: bool,
}

/// Read-only snapshot of the runtime's active internal drag session.
#[derive(Clone, Debug)]
pub struct DragSnapshot {
    /// Widget that initiated the drag.
    pub source: WidgetId,
    /// Current accepting drop target under the pointer, if any.
    pub target: Option<WidgetId>,
    /// Effect reported by `target`.
    pub effect: DropEffect,
    /// Current pointer position in window coordinates.
    pub position: Point,
    /// Pointer position where the drag started, in window coordinates.
    pub origin: Point,
    /// The payload being dragged.
    pub payload: DragPayload,
}

type DragPreviewPainter = Rc<dyn Fn(&mut PaintContext<'_>, &UiEnvironment, Point)>;

const DEFAULT_PREVIEW_OFFSET: Point = Point::new(12.0, 12.0);
const PREVIEW_PAD_X: f32 = 10.0;
const PREVIEW_PAD_Y: f32 = 6.0;

#[derive(Clone)]
enum DragPreviewKind {
    Label(String),
    Custom(DragPreviewPainter),
}

/// Visual preview painted above the widget tree while an internal drag is active.
#[derive(Clone)]
pub struct DragPreview {
    kind: DragPreviewKind,
    offset: Point,
}

impl DragPreview {
    /// Creates a theme-aware floating pill containing `text`.
    #[must_use]
    pub fn label(text: impl Into<String>) -> Self {
        Self {
            kind: DragPreviewKind::Label(text.into()),
            offset: DEFAULT_PREVIEW_OFFSET,
        }
    }

    /// Creates a preview painted by a custom closure receiving the anchor position.
    #[must_use]
    pub fn custom(
        painter: impl Fn(&mut PaintContext<'_>, &UiEnvironment, Point) + 'static,
    ) -> Self {
        Self {
            kind: DragPreviewKind::Custom(Rc::new(painter)),
            offset: Point::ZERO,
        }
    }

    /// Sets the offset from the pointer position to the preview's top-left anchor.
    #[must_use]
    pub const fn with_offset(mut self, offset: Point) -> Self {
        self.offset = offset;
        self
    }

    pub(crate) fn paint(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        pointer: Point,
        accepted: bool,
    ) {
        let anchor = Point::new(pointer.x + self.offset.x, pointer.y + self.offset.y);
        match &self.kind {
            DragPreviewKind::Label(text) => {
                let theme = environment.theme();
                let font = environment.font_for(&crate::DssStyle::default());
                let layout = environment.text_shaper().layout(
                    text,
                    &TextStyle::new_with_font(font, theme.foreground()),
                    None,
                );
                let text_size = layout.size();
                let width = text_size.width() + PREVIEW_PAD_X * 2.0;
                let height = text_size.height() + PREVIEW_PAD_Y * 2.0;
                let Ok(box_size) = Size::new(width.max(0.0), height.max(0.0)) else {
                    return;
                };
                let bounds = Rect::new(anchor, box_size);
                let radius = theme.corner_radius_md();
                let border = if accepted {
                    theme.accent()
                } else {
                    theme.border()
                };
                context.with_opacity(0.92, |context| {
                    context.fill_rounded_rect(bounds, radius, theme.surface());
                    context.stroke_rounded_rect(bounds, radius, 1.0, border);
                    context.draw_text(
                        layout,
                        Point::new(anchor.x + PREVIEW_PAD_X, anchor.y + PREVIEW_PAD_Y),
                    );
                });
            }
            DragPreviewKind::Custom(render) => {
                render(context, environment, anchor);
            }
        }
    }
}

impl fmt::Debug for DragPreview {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            DragPreviewKind::Label(text) => formatter
                .debug_struct("DragPreview::Label")
                .field("text", text)
                .field("offset", &self.offset)
                .finish(),
            DragPreviewKind::Custom(_) => formatter
                .debug_struct("DragPreview::Custom")
                .field("offset", &self.offset)
                .finish_non_exhaustive(),
        }
    }
}

pub(crate) struct DragRequest {
    pub(crate) source: WidgetId,
    pub(crate) pointer_id: PointerId,
    pub(crate) payload: DragPayload,
    pub(crate) preview: Option<DragPreview>,
}

pub(crate) struct DragSession {
    pub(crate) source: WidgetId,
    pub(crate) pointer_id: PointerId,
    pub(crate) payload: DragPayload,
    pub(crate) preview: Option<DragPreview>,
    pub(crate) origin: Point,
    pub(crate) position: Point,
    pub(crate) hovered_target: Option<WidgetId>,
    pub(crate) effect: DropEffect,
}

impl DragSession {
    pub(crate) fn snapshot(&self) -> DragSnapshot {
        DragSnapshot {
            source: self.source,
            target: self.hovered_target,
            effect: self.effect,
            position: self.position,
            origin: self.origin,
            payload: self.payload.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{any::Any, cell::RefCell, rc::Rc};

    use drawen_core::{
        Constraints, InputEvent, Key, KeyCode, KeyEvent, Modifiers, NamedKey, Point, PointerButton,
        PointerButtons, PointerEvent, PointerId, Rect, Size,
    };
    use drawen_render::{DisplayList, PaintContext};

    use super::{DragEnd, DragEvent, DragPayload, DragPreview, DropEffect};
    use crate::{
        ChildLayout, EventContext, EventPhase, EventStatus, LayoutContext, LayoutResult,
        UiEnvironment, UiRuntime, Widget,
    };

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }

    fn pointer_event(position: Point, button: Option<PointerButton>) -> PointerEvent {
        PointerEvent {
            pointer_id: PointerId(1),
            position,
            button,
            buttons: if button.is_some() {
                PointerButtons::PRIMARY
            } else {
                PointerButtons::NONE
            },
            modifiers: Modifiers::NONE,
            ..Default::default()
        }
    }

    struct DragSourceWidget {
        ended: Rc<RefCell<Option<DragEnd>>>,
    }

    impl Widget for DragSourceWidget {
        fn as_any(&self) -> &dyn Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(size(80.0, 40.0)))
        }

        fn handle_event(
            &mut self,
            context: &mut EventContext<'_>,
            event: &InputEvent,
        ) -> EventStatus {
            if context.phase() != EventPhase::Target {
                return EventStatus::Ignored;
            }
            if let InputEvent::PointerDown(pointer) = event {
                context.capture_pointer(pointer.pointer_id);
                context.start_drag_with_preview(
                    pointer.pointer_id,
                    DragPayload::new("kanban/card", 42_u32),
                    DragPreview::label("Card #42"),
                );
                return EventStatus::Handled;
            }
            EventStatus::Ignored
        }

        fn on_drag_end(&mut self, result: DragEnd) {
            *self.ended.borrow_mut() = Some(result);
        }
    }

    struct DropTargetWidget {
        accept_kind: &'static str,
        dropped: Rc<RefCell<Vec<u32>>>,
        leaves: Rc<RefCell<usize>>,
    }

    impl Widget for DropTargetWidget {
        fn as_any(&self) -> &dyn Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(size(100.0, 80.0)))
        }

        fn on_drag_over(&mut self, event: &DragEvent) -> DropEffect {
            if event.payload.is_kind(self.accept_kind) {
                DropEffect::Move
            } else {
                DropEffect::None
            }
        }

        fn on_drag_leave(&mut self, _payload: &DragPayload) {
            *self.leaves.borrow_mut() += 1;
        }

        fn on_drop(&mut self, event: &DragEvent) -> bool {
            if let Some(id) = event.payload.downcast_ref::<u32>() {
                self.dropped.borrow_mut().push(*id);
                return true;
            }
            false
        }
    }

    struct Board;

    impl Widget for Board {
        fn as_any(&self) -> &dyn Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn Any {
            self
        }

        fn layout(
            &mut self,
            context: &mut LayoutContext<'_>,
            constraints: Constraints,
        ) -> LayoutResult {
            let (src, _) = context
                .layout_child(0, Constraints::tight(size(80.0, 40.0)).expect("tight"))
                .expect("source child");
            let (dst, _) = context
                .layout_child(1, Constraints::tight(size(100.0, 80.0)).expect("tight"))
                .expect("target child");
            LayoutResult::with_children(
                constraints.constrain(size(240.0, 100.0)),
                vec![
                    ChildLayout::new(src, Point::new(10.0, 10.0)),
                    ChildLayout::new(dst, Point::new(120.0, 10.0)),
                ],
            )
        }

        fn paint(&self, _: &mut PaintContext<'_>, _: &UiEnvironment, _: Rect) {}
    }

    #[test]
    fn internal_drag_delivers_payload_and_paints_preview() {
        let ended = Rc::new(RefCell::new(None));
        let dropped = Rc::new(RefCell::new(Vec::new()));
        let leaves = Rc::new(RefCell::new(0_usize));

        let mut runtime = UiRuntime::new(Board);
        let root = runtime.root();
        let _source = runtime
            .append_child(
                root,
                DragSourceWidget {
                    ended: Rc::clone(&ended),
                },
            )
            .expect("source attaches");
        let target = runtime
            .append_child(
                root,
                DropTargetWidget {
                    accept_kind: "kanban/card",
                    dropped: Rc::clone(&dropped),
                    leaves: Rc::clone(&leaves),
                },
            )
            .expect("target attaches");

        runtime
            .layout(Constraints::tight(size(240.0, 100.0)).expect("tight"))
            .expect("layout succeeds");

        // Start drag inside source
        assert_eq!(
            runtime.dispatch_event(&InputEvent::PointerDown(pointer_event(
                Point::new(20.0, 20.0),
                Some(PointerButton::Primary),
            ))),
            EventStatus::Handled
        );
        let snapshot = runtime.active_drag().expect("drag is active");
        assert_eq!(snapshot.payload.kind(), "kanban/card");
        assert_eq!(snapshot.payload.downcast_ref::<u32>(), Some(&42));
        assert_eq!(snapshot.target, None);

        // Move over target
        assert_eq!(
            runtime.dispatch_event(&InputEvent::PointerMove(pointer_event(
                Point::new(150.0, 40.0),
                None,
            ))),
            EventStatus::Handled
        );
        let snapshot = runtime.active_drag().expect("drag remains active");
        assert_eq!(snapshot.target, Some(target));
        assert_eq!(snapshot.effect, DropEffect::Move);

        // Painting emits preview commands
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");
        assert_ne!(display_list.commands(), []);

        // Move away -> leaves previous target
        assert_eq!(
            runtime.dispatch_event(&InputEvent::PointerMove(pointer_event(
                Point::new(235.0, 95.0),
                None,
            ))),
            EventStatus::Handled
        );
        assert_eq!(*leaves.borrow(), 1);
        assert_eq!(runtime.active_drag().expect("active").target, None);

        // Move back over target and drop
        assert_eq!(
            runtime.dispatch_event(&InputEvent::PointerMove(pointer_event(
                Point::new(150.0, 40.0),
                None,
            ))),
            EventStatus::Handled
        );
        assert_eq!(
            runtime.dispatch_event(&InputEvent::PointerUp(pointer_event(
                Point::new(150.0, 40.0),
                Some(PointerButton::Primary),
            ))),
            EventStatus::Handled
        );
        assert!(runtime.active_drag().is_none());
        assert_eq!(*dropped.borrow(), vec![42]);
        assert_eq!(
            *ended.borrow(),
            Some(DragEnd {
                effect: DropEffect::Move,
                target: Some(target),
                cancelled: false,
            })
        );
    }

    #[test]
    fn escape_cancels_active_drag_and_notifies_source_and_target() {
        let ended = Rc::new(RefCell::new(None));
        let dropped = Rc::new(RefCell::new(Vec::new()));
        let leaves = Rc::new(RefCell::new(0_usize));

        let mut runtime = UiRuntime::new(Board);
        let root = runtime.root();
        let _source = runtime
            .append_child(
                root,
                DragSourceWidget {
                    ended: Rc::clone(&ended),
                },
            )
            .expect("source attaches");
        let _target = runtime
            .append_child(
                root,
                DropTargetWidget {
                    accept_kind: "kanban/card",
                    dropped: Rc::clone(&dropped),
                    leaves: Rc::clone(&leaves),
                },
            )
            .expect("target attaches");

        runtime
            .layout(Constraints::tight(size(240.0, 100.0)).expect("tight"))
            .expect("layout succeeds");

        runtime.dispatch_event(&InputEvent::PointerDown(pointer_event(
            Point::new(20.0, 20.0),
            Some(PointerButton::Primary),
        )));
        runtime.dispatch_event(&InputEvent::PointerMove(pointer_event(
            Point::new(150.0, 40.0),
            None,
        )));
        assert_eq!(
            runtime.dispatch_event(&InputEvent::KeyDown(KeyEvent {
                key: Key::Named(NamedKey::Escape),
                code: KeyCode::Unidentified,
                repeat: false,
                modifiers: Modifiers::NONE,
            })),
            EventStatus::Handled
        );
        assert!(runtime.active_drag().is_none());
        assert_eq!(*leaves.borrow(), 1);
        assert!(dropped.borrow().is_empty());
        assert_eq!(
            *ended.borrow(),
            Some(DragEnd {
                effect: DropEffect::None,
                target: None,
                cancelled: true,
            })
        );
    }
}
