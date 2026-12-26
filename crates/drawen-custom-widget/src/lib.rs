//! Safe custom-widget abstractions and typed stratagem components for Drawen.
//!
//! Drawen's raw [`drawen_ui::Widget`] trait exposes every hook of the retained
//! runtime, along with invariants that are easy to violate by hand: registering
//! bindable properties, keeping pointer capture balanced, sanitizing layout
//! sizes, honoring resolved DSS styles, and never emitting application signals
//! from `advance_animation`.
//!
//! This crate wraps those invariants into a small, UI-thread-only layer with
//! zero `unsafe` code and no extra runtime or second widget tree:
//!
//! - Implement [`CustomWidget`] and mount it with [`CustomWidget::into_widget`]
//!   (or [`CustomWidgetHost::new`]). `CustomWidgetHost` exposes typed access
//!   via [`custom_widget_as`] / [`custom_widget_mut_as`], registers properties,
//!   tracks bounds, balances pointer capture on `PointerCancel`, and flushes
//!   deferred animation callbacks safely inside `deliver_deferred`.
//! - Use [`PressTracker`] for safe click/hover/press state on custom controls.
//! - Use [`ComponentBuilder`] / [`Component`] / [`PlacedComponent`] over
//!   [`Stratagem`] to get compile-time-checked typed outputs and automatic
//!   [`BindingBag`] lifetime management so bindings never drop silently.
//!
//! # Rules preserved
//!
//! - Everything in this crate is UI-thread-only (`Rc` / non-`Send`).
//! - Custom widgets never spawn threads, timers, or call platform APIs.
//! - Emitting signals from [`CustomWidget::animate`] goes through
//!   [`AnimationCtx::defer`], which runs at the next frame boundary.

mod component;
mod context;
mod state;
mod widget;

pub use component::{
    BindingBag, Component, ComponentBuilder, ComponentGem, ComponentScope, PlacedComponent,
};
pub use context::{
    AnimationCtx, EventCtx, LayoutCtx, PaintCtx, PaintTokens, constrain_size, safe_size,
};
pub use state::{PressOutcome, PressTracker};
pub use widget::{CustomWidget, CustomWidgetHost, custom_widget_as, custom_widget_mut_as};

pub use drawen_core::{
    Affine, Clipboard, Color, Constraints, CornerRadii, CursorIcon, InputEvent, Insets, Key,
    KeyCode, Modifiers, NamedKey, Point, PointerButton, PointerButtons, PointerEvent, PointerId,
    Rect, ShapeCorners, Size, WidgetId,
};
pub use drawen_render::{
    Easing, PaintContext, PaintTransition, Progress, Spring, SpringMotion, TextLayout, TextStyle,
};
pub use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, Binding, Border, ChildLayout, DragEnd, DragEvent, DragPayload, DragPreview,
    DropEffect, DssStyle, EventPhase, EventStatus, FlexParams, FocusStyle, Gem, GemContext,
    GlassSpec, GlassTheme, LayoutResult, PlacedGem, Property, PropertyDamage, PropertyRegistration,
    PseudoClass, ResizeEdge, Signal, SlotInfo, SlotKey, SlotRef, Slots, Stratagem, StratagemError,
    StyleTarget, Subscription, SurfaceStyle, Theme, ThemeColor, UiEnvironment, UiRuntime,
    UiRuntimeError, Widget, WindowCommand, paint_glass_surface, paint_glass_surface_with_tint,
};

/// Common imports for authoring custom widgets and stratagem components.
pub mod prelude {
    pub use crate::{
        Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
        AccessibilityState, AnimationCtx, Binding, BindingBag, Border, ChildLayout, Color,
        Component, ComponentBuilder, ComponentGem, ComponentScope, Constraints, CornerRadii,
        CursorIcon, CustomWidget, CustomWidgetHost, DssStyle, Easing, EventCtx, EventPhase,
        EventStatus, FlexParams, FocusStyle, GlassSpec, GlassTheme, InputEvent, Insets, LayoutCtx,
        LayoutResult, NamedKey, PaintCtx, PaintTokens, PlacedComponent, Point, PointerButton,
        PointerEvent,
        PointerId, PressOutcome, PressTracker, Property, PropertyRegistration, PseudoClass, Rect,
        ShapeCorners, Signal, Size, SlotKey, Slots, StratagemError, StyleTarget, Subscription,
        Theme, ThemeColor, UiEnvironment, UiRuntime, Widget, WidgetId, constrain_size,
        custom_widget_as, custom_widget_mut_as, paint_glass_surface, paint_glass_surface_with_tint,
        safe_size,
    };
}
