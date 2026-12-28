//! Retained widget tree, layout lifecycle, routing, and invalidation for Drawen.
//!
//! [`UiRuntime`] owns the widget nodes, resolves the style of each node, drives
//! measure/layout, routes input through capture, target, and bubble phases, and
//! retains a [`DisplayList`](drawen_render::DisplayList) until something
//! invalidates it. [`Widget`] implementations own only their state and
//! behavior; parent links, bounds, focus, hover, pointer capture, and dirty
//! flags live in the runtime.
//!
//! [`UiEnvironment`] carries the theme, logical DPI, locale, default font, and
//! text shaper. [`Signal`] and [`Subscription`] provide typed, UI-thread-local
//! notifications without a global event bus; [`Property`] adds a stored value
//! that [`UiRuntime::bind`] copies into widget properties.

mod accessibility;
mod column;
mod command;
mod drag;
mod dss;
mod embedded;
mod environment;
mod event;
mod flex;
mod layout;
mod overlay;
mod row;
mod runtime;
mod scrollbar;
mod stratagem;
mod style;
mod styled;
mod theme;
mod widget;

pub use drawen_render::{
    BackdropFilter, DEFAULT_DPI, Font, FontDatabase, FontDescriptor, FontFamily, FontMetrics,
    FontSize, FontStyle, FontWeight, LineHeight, Tracking,
};

pub(crate) use accessibility::SemanticsBuilder;
pub use accessibility::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, AccessibilityTextSelection, SemanticNode, SemanticTree,
    accessibility_action_from_accesskit, widget_id_from_accesskit,
};
pub use column::Column;
pub use command::{KeyChord, KeyboardCommand, ParseKeyChordError};
pub use drag::{DragEnd, DragEvent, DragPayload, DragPreview, DragSnapshot, DropEffect};
pub use drawen_signals::{
    Binding, Property, PropertyDamage, Signal, Subscription, SubscriptionGroup, batch,
};
pub use dss::{
    Ancestors, AnimationDirection, AnimationFillMode, AnimationIterations, AnimationStyle,
    ChildPosition, DssError, DssStyle, DssTheme, DssTokens, Keyframe, Keyframes, MediaColorScheme,
    MediaCondition, MediaContext, PseudoClass, Selector, StyleRule, StyleSheet, StyleTarget,
    TransformStyle, TransitionStyle,
};
pub use embedded::{EmbeddedFrame, EmbeddedHost};
pub use environment::{SharedUiContext, StyleCacheStats, UiEnvironment};
pub use event::{EventContext, EventPhase, EventStatus, ResizeEdge, WindowCommand};
pub use flex::{AlignItems, FlexParams, JustifyContent};
pub use layout::{ChildLayout, LayoutResult};
pub use overlay::{
    DismissPolicy, OverlayAlign, OverlayOptions, OverlayPlacement, OverlaySide, ResolvedOverlay,
    place_overlay,
};
pub use row::Row;
pub use runtime::{
    ChildBuilder, FrameDiagnostics, LayoutContext, NodeScope, RuntimeStats, UiRuntime,
    UiRuntimeError, ValueControl,
};
pub use scrollbar::{
    Scrollbar, ScrollbarAxis, ScrollbarGeometry, ScrollbarMetrics, ScrollbarPress,
};
pub use stratagem::{
    Gem, GemContext, MAX_EXPANSION_DEPTH, PlacedGem, SlotInfo, SlotKey, SlotRef, Slots, Stratagem,
    StratagemError,
};
pub use style::{Border, BorderSides, BoxShadow, SurfaceStyle, paint_border_sides};
pub use styled::Styled;
pub use theme::{
    DarkTheme, FocusStyle, GlassSpec, GlassTheme, LightTheme, SystemAppearance, SystemTheme, Theme,
    ThemeColor, paint_glass_surface, paint_glass_surface_with_tint, tint_surface,
};
pub use widget::{PropertyRegistration, Widget};
