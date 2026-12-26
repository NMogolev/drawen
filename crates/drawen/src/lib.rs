//! Public facade for the Drawen UI toolkit.
//!
//! Drawen builds native desktop interfaces from a retained widget tree. Widgets
//! measure, lay themselves out, and record backend-neutral paint commands.
//! A software renderer, a `wgpu` renderer, and the native window adapters
//! execute the same commands, so an application can develop and test headless
//! and then present the same tree in a window.
//!
//! Applications normally depend on this crate alone. Lower-level rendering,
//! platform, GPU, browser, and headless test support remain available under
//! [`render`], [`software`], [`gpu`], [`platform`], and [`browser`].
//!
//! # Quick start
//!
//! ```
//! use drawen::{
//!     Box as DrawenBox, Button, Color, Constraints, Size, Text, UiRuntime,
//!     render::{DisplayList, FontdueTextShaper, PaintContext, TextStyle},
//! };
//!
//! let label = Text::new(FontdueTextShaper::bundled().layout(
//!     "Hello, Drawen",
//!     &TextStyle::new(16.0, Color::BLACK),
//!     None,
//! ));
//!
//! let mut root = DrawenBox::new();
//! root.set_background(Some(Color::WHITE));
//!
//! let mut runtime = UiRuntime::new(root);
//! let button = runtime
//!     .append_child(runtime.root(), Button::new())
//!     .expect("the root exists");
//! runtime
//!     .append_child(button, label)
//!     .expect("the button exists");
//! runtime
//!     .layout(Constraints::tight(Size::new(320.0, 180.0).expect("valid size")).expect("valid constraints"))
//!     .expect("layout succeeds");
//!
//! let mut display_list = DisplayList::new();
//! runtime
//!     .paint(&mut PaintContext::new(&mut display_list))
//!     .expect("paint succeeds");
//! assert!(!display_list.is_empty());
//! ```
//!
//! # Features
//!
//! - `gpu` enables the `wgpu` display-list renderer and [`gpu`].
//! - `gpu-vulkan` enables the experimental Vulkan-only ember renderer and
//!   [`vulkan`]. It does not imply `gpu`.
//! - `browser` enables Servo shared-texture surfaces and [`browser`]. It implies
//!   `gpu`.
//! - `cubex` enables the software 3D engine and [`cubex`].
//! - `media` enables `Video`, `AnimatedImage`, `PaleoSession`, and the media
//!   contracts.
//! - `audio` enables audio-mastered Paleo playback through the platform output
//!   device. It implies `media`.
//! - `director` enables `MediaDirector`, which maps window lifecycle events to
//!   playback policy. It implies `media`.
//! - `agent` enables the LLM agent bridge and [`agent`].
//! - `agent-serve` enables the bridge's loopback TCP endpoint. It implies
//!   `agent`.
//!
//! `gpu`, `browser`, and `media` are enabled by default; `audio` and
//! `director` are opt-in. Use `--no-default-features` for a headless build that
//! omits `wgpu`, Servo interop, and the Paleo media stack.

pub use drawen_core::{
    Affine, AppMenu, AppMenuItem, Clipboard, ClipboardFormat, ClipboardImage, Color,
    ColorSchemePreference, ConstraintError, Constraints, CornerRadii, CursorIcon, Diagnostic,
    DiagnosticReporter, DiagnosticSeverity, FileDialog, FileDialogOptions, FileFilter,
    FocusChanged, GesturePhase, InputEvent, Insets, Key, KeyCode, KeyEvent, MemoryClipboard,
    MemoryFileDialog, MemoryNotifier, MemoryTrayIcon, Modifiers, NamedKey, NoopClipboard,
    NoopFileDialog, NoopNotifier, NoopTrayIcon, NotificationEvent, Notifier, Oklab,
    PanicOnDiagnostic, PinchEvent, Point, PointerButton, PointerButtons, PointerEvent, PointerId,
    PointerType, Rect, RotationEvent, ShapeCorners, Size, SizeError, SystemColorScheme,
    SystemNotification, SystemPalette, TextPreedit, TrayEvent, TrayIcon, TrayIconSpec, WheelDelta,
    WheelEvent, WidgetId, linear_to_srgb, srgb_to_linear,
};
#[cfg(feature = "director")]
pub use drawen_director::{
    AppLifecycle, DirectorAction, MediaDirector, PlaybackAction, VisibilityPolicy,
};
pub use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, AccessibilityTextSelection, AlignItems, Binding, Border, ChildLayout,
    ChildPosition, Column, DEFAULT_DPI, DarkTheme, DismissPolicy, DragEnd, DragEvent, DragPayload,
    DragPreview, DragSnapshot, DropEffect, DssError, DssStyle, DssTheme, DssTokens, EmbeddedFrame,
    EmbeddedHost, EventContext,
    EventPhase, EventStatus, FlexParams, FocusStyle, Font, FontDatabase, FontDescriptor,
    FontFamily, FontMetrics, FontSize, FontStyle, FontWeight, FrameDiagnostics, Gem, GemContext,
    GlassSpec, GlassTheme, JustifyContent, KeyChord, KeyboardCommand, LayoutContext, LayoutResult,
    LightTheme, MAX_EXPANSION_DEPTH, NodeScope, OverlayAlign, OverlayOptions, OverlayPlacement,
    OverlaySide,
    ParseKeyChordError, PlacedGem, Property, PropertyDamage, PropertyRegistration, PseudoClass,
    ResizeEdge, ResolvedOverlay, Row, RuntimeStats, Scrollbar, ScrollbarAxis, ScrollbarGeometry,
    ScrollbarMetrics, ScrollbarPress, Selector, SemanticNode, SemanticTree, Signal, SlotInfo,
    SlotKey, SlotRef, Slots, Stratagem, StratagemError, StyleRule, StyleSheet, StyleTarget, Styled,
    Subscription, SubscriptionGroup, SurfaceStyle, SystemAppearance, SystemTheme, Theme, ThemeColor,
    TransitionStyle, UiEnvironment, UiRuntime, UiRuntimeError, ValueControl, Widget, WindowCommand,
    batch,
    paint_glass_surface, paint_glass_surface_with_tint, place_overlay, tint_surface,
};
#[cfg(feature = "audio")]
pub use drawen_widgets::AudioPaleoSession;
/// A [`VirtualTable`] column's display metadata.
///
/// Re-exported under a distinct name because [`Column`] is the vertical layout
/// container.
pub use drawen_widgets::Column as TableColumn;
#[cfg(feature = "cubex")]
pub use drawen_widgets::CubeXView;
pub use drawen_widgets::{
    Accordion, Alert, AlertTone, Align, Alignment, AspectRatio, Autocomplete, AutocompletePopup,
    Avatar, AvatarStatus, Background, BackgroundCacheStats, Badge, BadgeTone, Bar, BarChart,
    BarChartHandle, BottomSheet, Box, BreadcrumbItem, Breadcrumbs, Button, ButtonStyle, Calendar,
    CalendarEvent, CalendarHeatmap, CalendarHeatmapHandle, Canvas, Card, CardStyle, Center,
    Checkbox, Chip, CodeLanguage, CodeView, CodeViewHandle, ColorPicker, ColorPickerCacheStats,
    ColorSwatch, ComboBox, CommandPalette, ConsoleView, Container, ContextMenu, CopyButton,
    CustomPaint, Date, DatePicker, DateRangePicker, Dialog, DiffKind, DiffMode, DiffStats,
    DiffView, DiffViewHandle, Divider, DividerAxis, DockArea, DockAreaError, DockChange, DockItem,
    DockTarget, Drawer, DrawerEdge, DrawerHandle, DropZone, Dropdown, DropdownPopup, EmptyState,
    ErrorState, Expander, FileDropArea, Flexible, FloatingChange, FloatingHost, FlowView, Form,
    FormField, Gauge, GaugeCacheStats, GradientEditor, GradientStop, GraphEdge, GraphNode,
    GraphPort, Grid, Heatmap, HeatmapHandle, Histogram, HistogramBin, HistogramHandle, Icon,
    IconName, Image, ImageFit, ImageViewer, Inspector, JsonView, Kbd, Keybind, KeybindInput, Knob,
    Legend, LegendHandle, LegendItem, LevelBar, ListView, LogEntry, LogLevel, LogView,
    LogViewHandle, MarkdownCacheStats, MarkdownView, MarkdownViewHandle, Masonry, Menu, MenuBar,
    MenuEntry, Meter, MeterStyle, MiniMap, MiniMapBand, Modal, ModalHandle, MonthView, MultiSelect,
    NavigationItem, NavigationRail, NavigationSplitView, NodeGraph, NumberInput, OtpInput, Padding,
    Pagination, PaletteCommand, PanelMeta, PasswordField, PasswordStrength, PatternKind, PieChart,
    PieChartCacheStats, PieChartHandle, PinInput, Plot, PlotHandle, PlotSeries, PlotView, Popover,
    PopoverTrigger, PortKind, ProgressBar, PropertyEntry, PropertyGrid, PropertyGridHandle,
    PropertyValue, PtyView, QrCode, QrFinderStyle, QrMatrix, QrModuleShape, RadialProgress,
    RadialProgressCacheStats, RadioButton, RadioGroup, RangeSlider, Rating, RatingCacheStats,
    ReorderableList, RotaryDial, ScrollAxis, ScrollView, SearchField, SegmentedControl,
    SelectionMode, SelectionModel, ShortcutBadge, ShortcutRecorder, Sidebar, SizedBox, Skeleton,
    Slice, Slider, SortDirection, Spacer, Sparkline, SparklineHandle, Spinner, SplitAxis,
    SplitButton, Splitter, Stack, StatusBar, Stepper, StepperOrientation, StepperStep,
    StructuredTree, StructuredValue, Switch, TabBar, TabTextCacheStats, TableSort, TagInput,
    Terminal, TerminalCell, TerminalHandle, Text, TextEdit, TextField, TextInput, TextLink,
    TextRole, Time,
    TimePicker, Timeline, TimelineItem, TimelineOrientation, TimelineStatus, TitleBar,
    TitleBarStyle, Toast, ToastCorner, ToastHandle, ToastHost, ToastTone, Toolbar, Tooltip,
    TreeNode, TreeTable, TreeTableHandle, TreeTableRow, TreeView, VirtualDataSource, VirtualList,
    VirtualListHandle, VirtualTable, VirtualTableSource, Waveform, WaveformHandle,
    WindowChromeState, WindowControl, WindowFrame, Wizard, WizardHandle, Wrap,
};
#[cfg(feature = "media")]
pub use drawen_widgets::{
    AnimatedImage, AnimationFrame, FfmpegConfig, GifDecodeError, MediaClock, MediaError,
    MediaFrame, MediaFrameScheduler, MediaMetadata, MediaSession, MediaState, MediaUpdate, Video,
    VideoError, VideoMetadata,
};
#[cfg(feature = "media")]
pub use drawen_widgets::{
    AudioControls, AudioPlayer, AudioPlayerLayout, PlayerBehavior, PlayerTheme, PlayerTimeDisplay,
    RepeatMode, VideoControls, VideoPlayer,
};
pub use drawen_workspace::{
    DockAxis, DocumentId, DocumentPresentation, FloatingDocument, FloatingPanel, LayoutNode,
    MIN_VISIBLE_FLOATING_EXTENT, PanelId, SplitPlacement, WorkspaceBounds, WorkspaceError,
    WorkspaceHistory, WorkspaceLayout, WorkspaceSerializationError,
};

/// Compact imports for typical Drawen applications.
///
/// Re-exports the runtime, reactivity primitives, geometry and color types,
/// core layout containers and controls, and the essential `render` and
/// `platform` types so an application can start with `use drawen::prelude::*;`.
///
/// Deliberately omits [`crate::Box`] so `std::boxed::Box` is never shadowed;
/// use [`Container`] or import `drawen::Box as DrawenBox` explicitly.
pub mod prelude {
    pub use crate::{
        AlignItems, Binding, Button, Card, Center, Checkbox, ChildLayout, Clipboard, Color, Column,
        Constraints, Container, CornerRadii, DarkTheme, Divider, Dropdown, EmbeddedFrame,
        EmbeddedHost, EventContext,
        EventStatus, Flexible, Icon, IconName, Insets, JustifyContent, LayoutContext, LayoutResult,
        LightTheme, NodeScope, Padding, Point, ProgressBar, Property, RadioButton, Rect, Row,
        ScrollView,
        Signal, Size, SizedBox, Slider, Spacer, Stack, StyleSheet, Styled, Subscription,
        SubscriptionGroup, Switch, Text, TextEdit, TextField, TextRole, Theme, ThemeColor,
        UiEnvironment, UiRuntime, ValueControl, Widget, WidgetId, batch,
        platform::{
            RuntimeApp, WindowAction, WindowApplication, WindowEvent, WindowOptions,
            WindowPresentation,
        },
        render::{DisplayList, FrameDamage, PaintContext, TextStyle},
    };
}

/// Safe abstractions for authoring custom widgets and typed stratagem
/// components without breaking runtime invariants.
pub mod custom_widget {
    pub use drawen_custom_widget::*;
}

/// Platform-independent native-window contracts.
pub mod platform {
    pub use drawen_platform::{
        BACKGROUND_FRAME_INTERVAL, INACTIVE_FRAME_INTERVAL, MultiWindowCommand, UserAttentionLevel,
        WindowAction, WindowApplication, WindowBackdrop, WindowEvent, WindowIcon, WindowId,
        WindowManager, WindowOptions, WindowPresentation, WindowResizeDirection, WindowWaker,
    };

    use std::time::Duration;

    use drawen_core::{Clipboard, Rect, Size, SystemColorScheme};
    use drawen_render::{DisplayList, FrameDamage};
    use drawen_ui::{ResizeEdge, SystemTheme, UiRuntime, WindowCommand};

    type EventHandler = Box<dyn FnMut(&mut UiRuntime, &WindowEvent) -> Option<WindowAction>>;

    /// Default [`WindowApplication`] adapter that forwards window lifecycle
    /// callbacks into a [`UiRuntime`].
    ///
    /// Handles initial and subsequent resizes, input dispatch, window commands,
    /// clipboard attachment, presentation state, OS reduced-motion preference,
    /// IME cursor area, frame damage, display-list painting, background ticking,
    /// and animation scheduling. Use [`Self::with_event_handler`] to intercept
    /// specific events and [`Self::with_system_theme`] to follow desktop color
    /// schemes automatically.
    pub struct RuntimeApp {
        runtime: UiRuntime,
        options: WindowOptions,
        follow_system_theme: bool,
        on_event: Option<EventHandler>,
    }

    impl RuntimeApp {
        /// Creates an adapter for `runtime` with a window titled `title` and
        /// sized to `size`, running the initial layout immediately.
        #[must_use]
        pub fn new(title: impl Into<String>, size: Size, runtime: UiRuntime) -> Self {
            Self::with_options(WindowOptions::new(title, size), runtime)
        }

        /// Creates an adapter for `runtime` using custom [`WindowOptions`],
        /// running the initial layout for `options.size` immediately.
        #[must_use]
        pub fn with_options(options: WindowOptions, mut runtime: UiRuntime) -> Self {
            let _ = runtime.resize(options.size);
            Self {
                runtime,
                options,
                follow_system_theme: false,
                on_event: None,
            }
        }

        /// Installs [`SystemTheme::from_scheme`] automatically when the desktop
        /// color scheme changes.
        #[must_use]
        pub const fn with_system_theme(mut self, enabled: bool) -> Self {
            self.follow_system_theme = enabled;
            self
        }

        /// Registers a hook called before the default [`Self::window_event`]
        /// handling. Returning `Some(action)` overrides the default handling;
        /// returning `None` falls through to it.
        #[must_use]
        pub fn with_event_handler(
            mut self,
            handler: impl FnMut(&mut UiRuntime, &WindowEvent) -> Option<WindowAction> + 'static,
        ) -> Self {
            self.on_event = Some(Box::new(handler));
            self
        }

        /// Returns a shared reference to the owned [`UiRuntime`].
        #[must_use]
        pub const fn runtime(&self) -> &UiRuntime {
            &self.runtime
        }

        /// Returns a mutable reference to the owned [`UiRuntime`].
        pub const fn runtime_mut(&mut self) -> &mut UiRuntime {
            &mut self.runtime
        }

        /// Returns the current logical window size.
        #[must_use]
        pub const fn size(&self) -> Size {
            self.options.size
        }
    }

    impl WindowApplication for RuntimeApp {
        fn window_options(&self) -> WindowOptions {
            self.options.clone()
        }

        fn attach_clipboard(&mut self, clipboard: Box<dyn Clipboard>) {
            self.runtime.set_clipboard(clipboard);
        }

        fn window_event(&mut self, event: WindowEvent) -> WindowAction {
            if let Some(handler) = &mut self.on_event
                && let Some(action) = handler(&mut self.runtime, &event)
            {
                return action;
            }
            match event {
                WindowEvent::CloseRequested => WindowAction::Exit,
                WindowEvent::Resized(size) => {
                    self.options.size = size;
                    let _ = self.runtime.resize(size);
                    WindowAction::RequestRedraw
                }
                WindowEvent::Input(input) => {
                    let _ = self.runtime.dispatch_event(&input);
                    if let Some(command) = self.runtime.take_window_commands().into_iter().next() {
                        return action_for(command);
                    }
                    if self.runtime.take_redraw_request() {
                        WindowAction::RequestRedraw
                    } else {
                        WindowAction::None
                    }
                }
                WindowEvent::Maximized(_) | WindowEvent::Fullscreen(_) => {
                    WindowAction::RequestRedraw
                }
                _ => WindowAction::None,
            }
        }

        fn presentation_changed(&mut self, presentation: WindowPresentation) -> WindowAction {
            self.runtime.set_presented(presentation.is_presented());
            WindowAction::None
        }

        fn motion_preference_changed(&mut self, reduced_motion: bool) -> WindowAction {
            self.runtime
                .environment_mut()
                .set_animations_enabled(!reduced_motion);
            self.runtime.settle_animations();
            WindowAction::RequestRedraw
        }

        fn color_scheme_changed(&mut self, scheme: SystemColorScheme) -> WindowAction {
            if self.follow_system_theme {
                self.runtime
                    .environment_mut()
                    .set_theme(SystemTheme::from_scheme(&scheme));
                WindowAction::RequestRedraw
            } else {
                WindowAction::None
            }
        }

        fn frame_damage(&self) -> FrameDamage {
            self.runtime.frame_damage()
        }

        fn redraw(&mut self) -> DisplayList {
            self.runtime.paint_display_list()
        }

        fn tick(&mut self, delta: Duration) -> bool {
            self.runtime.tick(delta)
        }

        fn next_frame_in(&self) -> Option<Duration> {
            self.runtime.next_frame_in()
        }

        fn ime_cursor_area(&self) -> Option<Rect> {
            self.runtime.ime_cursor_area()
        }
    }

    /// Translates a widget window request into a native-window action.
    ///
    /// Host applications normally call this after draining
    /// [`drawen_ui::UiRuntime::take_window_commands`].
    #[must_use]
    pub fn action_for(command: WindowCommand) -> WindowAction {
        match command {
            WindowCommand::StartDrag => WindowAction::StartDrag,
            WindowCommand::Minimize => WindowAction::Minimize,
            WindowCommand::ToggleMaximize => WindowAction::ToggleMaximize,
            WindowCommand::ToggleFullscreen => WindowAction::ToggleFullscreen,
            WindowCommand::Close => WindowAction::Exit,
            WindowCommand::StartResize(edge) => WindowAction::StartResize(match edge {
                ResizeEdge::Top => WindowResizeDirection::North,
                ResizeEdge::Bottom => WindowResizeDirection::South,
                ResizeEdge::Left => WindowResizeDirection::West,
                ResizeEdge::Right => WindowResizeDirection::East,
                ResizeEdge::TopLeft => WindowResizeDirection::NorthWest,
                ResizeEdge::TopRight => WindowResizeDirection::NorthEast,
                ResizeEdge::BottomLeft => WindowResizeDirection::SouthWest,
                ResizeEdge::BottomRight => WindowResizeDirection::SouthEast,
            }),
            WindowCommand::SetCursor(cursor) => WindowAction::SetCursor(cursor),
        }
    }
}

/// Graphics-free observation and control of the UI for LLM agents.
///
/// [`Agent`](crate::agent::Agent) renders the semantic tree as compact text or
/// JSON and applies agent commands through the same accessibility and input
/// paths a human uses. With the `agent-serve` feature,
/// [`AgentServer`](crate::agent::AgentServer) exposes a loopback JSON-lines
/// endpoint an external model process can drive. See `docs/AGENT.md`.
#[cfg(feature = "agent")]
pub mod agent {
    #[cfg(feature = "agent-serve")]
    pub use drawen_agent::AgentServer;
    pub use drawen_agent::{
        Agent, Command, DEFAULT_MAX_NODES, Modifier, Reply, Snapshot, SnapshotNode, Target,
    };
}

/// Worker-thread execution, cancellation, and the UI-thread bridge.
///
/// The widget tree stays UI-thread-only. Use this module to run blocking work
/// on a [`TaskPool`](crate::tasks::TaskPool) and deliver owned results through a
/// [`UiDispatcher`](crate::tasks::UiDispatcher).
pub mod tasks {
    pub use drawen_tasks::{
        CancellationToken, TaskCancelled, TaskContext, TaskHandle, TaskJoinError, TaskPool,
        TaskProgress, UiDispatcher, UiSendError, UiSender,
    };
}

/// Backend-neutral display-list, text-shaping, and motion contracts.
///
/// [`render::Easing`] curves and [`render::Spring`] / [`render::Progress`] drive
/// application-owned animation values on the UI thread; widgets animate through
/// `Widget::advance_animation` and `UiRuntime::next_frame_in`.
pub mod render {
    pub use drawen_render::{
        DamageRegion, DisplayCommand, DisplayList, DisplayListStats, Easing, FillRule, FontError,
        FontFace, FontdueTextShaper, FrameDamage, GlyphBitmap, GlyphRasterCacheStats, GlyphRun,
        Gradient, GradientKind, GradientSampler, GradientSpace, GradientStop, ImageFilter, LineCap,
        LineHeight, LineJoin, LineMetrics, MAX_DAMAGE_RECTS, PaintContext, PaintTransition, Path,
        PathCommand, PositionedGlyph, Progress, RasterImage, RasterImageError, ShadowLayer, Spring,
        SpringMotion, StrokeStyle, SubpixelGlyphBitmap, SystemFallbackStats, TextAlign, TextIcon,
        TextLayout, TextLayoutCacheStats, TextOverflow, TextShaper, TextSpan, TextStyle, TextureId,
        Tracking, elevation_layers, elevation_reach, quantize_subpixel,
    };
}

/// Deterministic headless software rendering and image-test support.
pub mod software {
    pub use drawen_software::{
        Pixel, PixelBuffer, PixelBufferError, PngError, ReceiveError, RenderError,
        SoftwareRenderError, SoftwareRenderResult, SoftwareRenderWorker, SoftwareRenderer,
        SubmitError,
    };
}

/// GPU display-list rendering powered by `wgpu`.
#[cfg(feature = "gpu")]
pub mod gpu {
    /// The `wgpu` version Drawen is built against.
    ///
    /// Applications can use this re-export instead of adding a direct
    /// dependency, which keeps texture and device types compatible.
    pub use drawen_wgpu::wgpu;
    pub use drawen_wgpu::{
        GpuCacheBudgets, GpuCacheStats, GpuError, GpuRenderer, GpuRendererError, RenderStatus,
    };
}

/// Experimental Vulkan-only display-list rendering powered by `ember`.
///
/// This is the lean alternative to [`gpu`]: same display lists, same styling,
/// Vulkan only. It is young 0.x code — honest about what it does not execute
/// yet (scenes return an unsupported-command error). Native windows select it
/// through `drawen_platform_winit::run_with(app, GpuBackend::Ember)` when the
/// adapter is built with its `gpu-vulkan` feature.
#[cfg(feature = "gpu-vulkan")]
pub mod vulkan {
    /// The `ember` crate the renderer is built on, re-exported so applications
    /// can create textures and samplers on the same device.
    pub use drawen_vulkan::ember;
    #[cfg(unix)]
    pub use drawen_vulkan::{
        DRM_FORMAT_MOD_INVALID, DRM_FORMAT_MOD_LINEAR, DmaBufDesc, DmaBufExportLayout, DmaBufPlane,
    };
    pub use drawen_vulkan::{
        Error, Format, PixelRect, PresentMode, PresentStatus, RenderTarget, RendererStats,
        VulkanRenderer, WindowRenderer,
    };
}

/// The `CubeX` software 3D engine and its Drawen view.
///
/// The module re-exports the `cubex` crate: math, meshes, a perspective
/// camera, a scene of lit instances, and a deterministic software rasterizer.
/// [`CubeXView`](crate::cubex::CubeXView) presents a scene as an ordinary
/// retained widget.
#[cfg(feature = "cubex")]
pub mod cubex {
    pub use ::cubex::*;
    pub use drawen_widgets::CubeXView;
}

/// Servo browser surfaces and their Drawen widget.
#[cfg(all(
    feature = "browser",
    any(windows, target_os = "linux", target_os = "macos")
))]
pub mod browser {
    /// The `wgpu` version used by browser surfaces.
    pub use drawen_browser::wgpu;
    pub use drawen_browser::{
        BrowserError, BrowserSurface, BrowserView, Context, InteropError, SharedTexture,
    };
}

#[cfg(test)]
mod tests {
    use super::{
        Box, Button, Color, Constraints, LightTheme, Size, Text, Theme, UiRuntime, render,
    };
    use render::{DisplayList, FontdueTextShaper, PaintContext, TextStyle};

    #[test]
    fn exposes_a_complete_headless_widget_pipeline() {
        let mut root = Box::new();
        root.set_background(Some(Color::WHITE));
        let mut runtime = UiRuntime::new(root);
        let button = runtime
            .append_child(runtime.root(), Button::new())
            .expect("root exists");
        let label = FontdueTextShaper::bundled().layout(
            "Drawen",
            &TextStyle::new(16.0, Color::BLACK),
            None,
        );
        let padding = LightTheme.control_padding();
        runtime
            .append_child(button, Text::new(label.clone()))
            .expect("button exists");
        let mut display_list = DisplayList::new();

        assert_eq!(
            runtime
                .layout(Constraints::UNBOUNDED)
                .expect("widget tree does not panic")
                .size(),
            Size::new(
                label.size().width() + padding.left + padding.right,
                label.size().height() + padding.top + padding.bottom,
            )
            .expect("button adds finite padding")
        );
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("widget tree does not panic");

        assert_eq!(display_list.len(), 3);
    }

    #[test]
    fn prelude_covers_app_essentials_without_shadowing_std_box() {
        use crate::prelude::*;

        let boxed: std::boxed::Box<u32> = std::boxed::Box::new(7);
        assert_eq!(*boxed, 7);

        let enabled = Property::new(true);
        let mut runtime = UiRuntime::new(Container::new());
        let button = Button::new();
        let button_enabled = button.enabled();
        let id = runtime
            .append_child(runtime.root(), button)
            .expect("root exists");
        runtime
            .append_child(id, Text::styled("Go", TextStyle::new(14.0, Color::BLACK)))
            .expect("button exists");
        let binding = runtime.bind(&button_enabled, &enabled);
        runtime.retain(binding);

        runtime
            .layout(Constraints::tight(Size::new(200.0, 80.0).expect("valid size")).expect("tight"))
            .expect("layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        assert!(!list.is_empty());
    }

    #[test]
    fn runtime_app_forwards_window_lifecycle_to_ui_runtime() {
        use crate::prelude::*;

        let mut root = Container::new();
        root.set_background(Some(Color::WHITE));
        let runtime = UiRuntime::new(root);
        let mut app = RuntimeApp::new("Demo", Size::new_clamped(320.0, 200.0), runtime);

        assert_eq!(app.window_options().title, "Demo");
        assert_eq!(app.size(), Size::new_clamped(320.0, 200.0));
        assert!(!app.redraw().is_empty());

        assert_eq!(
            app.window_event(WindowEvent::Resized(Size::new_clamped(640.0, 480.0))),
            WindowAction::RequestRedraw
        );
        assert_eq!(app.size(), Size::new_clamped(640.0, 480.0));

        assert_eq!(
            app.motion_preference_changed(true),
            WindowAction::RequestRedraw
        );
        assert!(!app.runtime().environment().animations_enabled());

        assert_eq!(
            app.window_event(WindowEvent::CloseRequested),
            WindowAction::Exit
        );
    }

    #[test]
    fn embedded_host_drives_shell_layer_without_winit() {
        use std::cell::Cell;
        use std::rc::Rc;
        use std::time::Duration;

        use crate::prelude::*;

        // Build a shell layer using hit-test-transparent Stack + top Button bar.
        let clicked = Rc::new(Cell::new(false));
        let clicked_ref = Rc::clone(&clicked);
        let runtime = UiRuntime::build(Stack::new(), |root| {
            root.add_with(Button::new(), |btn| {
                btn.add(Text::styled("Launcher", TextStyle::new(14.0, Color::WHITE)));
                btn.on(Button::activated, move |()| {
                    clicked_ref.set(true);
                });
            });
        });

        let mut host = EmbeddedHost::new(runtime, Size::new_clamped(1280.0, 720.0), 1.0);
        let initial = host.paint_if_needed().expect("first frame paints");
        assert_eq!(initial.damage, FrameDamage::Full);
        assert!(!initial.display_list.is_empty());

        // Idle: no redraws scheduled.
        assert!(host.paint_if_needed().is_none());
        assert_eq!(host.next_frame_in(), None);

        // Pointer over the launcher button hits the shell; pointer far below passes through.
        assert!(host.hit_test(Point::new(10.0, 10.0)));
        assert!(!host.hit_test(Point::new(640.0, 400.0)));

        // Feed pointer down + up on the button.
        let down = crate::InputEvent::PointerDown(crate::PointerEvent {
            pointer_id: crate::PointerId(0),
            position: Point::new(10.0, 10.0),
            button: Some(crate::PointerButton::Primary),
            buttons: crate::PointerButtons::PRIMARY,
            modifiers: crate::Modifiers::NONE,
            pointer_type: crate::PointerType::Mouse,
            pressure: 1.0,
            click_count: 1,
        });
        let up = crate::InputEvent::PointerUp(crate::PointerEvent {
            pointer_id: crate::PointerId(0),
            position: Point::new(10.0, 10.0),
            button: Some(crate::PointerButton::Primary),
            buttons: crate::PointerButtons::NONE,
            modifiers: crate::Modifiers::NONE,
            pointer_type: crate::PointerType::Mouse,
            pressure: 0.0,
            click_count: 1,
        });
        assert_eq!(host.handle_input(&down), EventStatus::Handled);
        assert_eq!(host.handle_input(&up), EventStatus::Handled);
        assert!(clicked.get());

        // Tick and paint the resulting frame.
        let _ = host.tick(Duration::from_millis(16));
        assert!(host.paint_if_needed().is_some());
    }
}
