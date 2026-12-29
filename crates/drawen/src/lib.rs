//! Public facade for the Drawen UI toolkit.
//!
//! Drawen builds native desktop interfaces from a retained widget tree. Widgets
//! measure, lay themselves out, and record backend-neutral paint commands.
//! A software renderer, a `wgpu` renderer, and the native window adapters
//! execute the same commands, so an application can develop and test headless
//! and then present the same tree in a window.
//!
//! Applications normally depend on `drawen` alone and launch a native window
//! with `drawen::run` (enabled by the default `window` feature). Headless
//! builds and tests can disable default features (`default-features = false`)
//! to drop windowing and GPU dependencies completely. Lower-level rendering,
//! headless software rasterization, and platform contracts live under
//! [`render`], [`software`], and [`platform`].
//!
//! Direct GPU renderer APIs (`drawen-wgpu`, `drawen-vulkan`) and Servo
//! shared-texture interop (`drawen-browser`) live in separate adapter crates so
//! major upgrades to `wgpu` or `ember` do not break `drawen`'s `SemVer`.
//!
//! # Quick start
//!
//! ```
//! use drawen::prelude::*;
//!
//! let mut root = Container::new();
//! root.set_background(Some(Color::WHITE));
//!
//! let mut runtime = UiRuntime::build(root, |root| {
//!     root.add(Button::labeled("Hello, Drawen"));
//! });
//! runtime
//!     .layout(Constraints::tight(Size::new(320.0, 180.0)).expect("valid constraints"))
//!     .expect("layout succeeds");
//!
//! let display_list = runtime.paint_display_list();
//! assert!(!display_list.is_empty());
//! ```
//!
//! # Features
//!
//! Only `window` is enabled by default; all specialized subsystems are opt-in:
//!
//! - `window` (default) enables `drawen::run`, `drawen::run_multi`,
//!   `drawen::run_with`, `drawen::run_multi_with`, `RunError`, and `GpuBackend`
//!   backed by `drawen-platform-winit` without exposing `winit` or `wgpu` types.
//! - `window-system-scheme` enables desktop light/dark & palette detection in
//!   `drawen::run`.
//! - `window-vulkan` enables `GpuBackend::Ember` in `drawen::run_with`.
//! - `cubex` enables the software 3D engine and `drawen::cubex`.
//! - `media` enables `Video`, `AnimatedImage`, `PaleoSession`, and the media
//!   contracts.
//! - `audio` enables audio-mastered Paleo playback through the platform output
//!   device. It implies `media`.
//! - `director` enables `MediaDirector`, which maps window lifecycle events to
//!   playback policy. It implies `media`.
//! - `agent` enables the LLM agent bridge and `drawen::agent`.
//! - `agent-serve` enables the bridge's loopback TCP endpoint. It implies
//!   `agent`.
//! - `ipc` enables local inter-process communication, framing, RPC,
//!   single-instance handoff, UI-thread bridging, and `drawen::ipc`.
//! - `ipc-json` adds JSON codecs and JSON RPC helpers to `drawen::ipc`.
//! - `os` enables base desktop OS services (`paths`, `process`, `env`) and
//!   `drawen::os`. Opt-in sub-features `os-open`, `os-watch`, `os-trash`,
//!   `os-secrets`, `os-autostart`, `os-power`, `os-system-info`, and `os-all`
//!   enable individual platform integrations.
//! - `sql` enables driver-neutral SQL contracts in `drawen::sql`;
//!   `sql-gluesql` adds the bundled in-memory `GlueSQL` driver under
//!   `drawen::sql::gluesql`.
//! - `fonts-sans`, `fonts-serif`, `fonts-mono`, `fonts-display`, and
//!   `fonts-all` enable optional bundled static TrueType font packs (58 extra
//!   families, 195 faces) alongside the default Ubuntu family.
//!
//! # Namespace layout
//!
//! Everyday applications start with `use drawen::prelude::*;` and launch a
//! native window with `drawen::run`. Core geometry, input, runtime, and
//! reactivity primitives live at the crate root; specialized groups live in
//! focused modules:
//!
//! - [`layout`] — containers, flex, grids, scroll views, splitters, visibility
//! - [`widgets`] — controls, inputs, navigation, lists/tables, tooling views
//! - [`charts`] — plots, sparklines, bar/pie/gauge/heatmap charts
//! - [`overlays`] — tooltips, popovers, menus, modals, drawers, toasts
//! - [`theme`] — themes, surface/glass styles, desktop color schemes
//! - [`dss`] — Drawen Style Sheets (`StyleSheet`, selectors, keyframes)
//! - [`stratagem`] — reusable widget recipes (`Stratagem`, `Gem`, `Slots`)
//! - [`workspace`] — docking and persistent workspace layouts
//! - [`accessibility`] — semantic tree and accessibility metadata
//! - [`platform`] — window contracts, `RuntimeApp`, `Capabilities`, OS hooks
//! - [`render`], [`software`], [`testing`], [`custom_widget`], [`tasks`]

pub use drawen_core::{
    Affine, Color, ConstraintError, Constraints, CornerRadii, CursorIcon, Diagnostic,
    DiagnosticReporter, DiagnosticSeverity, FocusChanged, GesturePhase, InputEvent, Insets, Key,
    KeyCode, KeyEvent, Modifiers, NamedKey, Oklab, PanicOnDiagnostic, PinchEvent, Point,
    PointerButton, PointerButtons, PointerEvent, PointerId, PointerType, Rect, RotationEvent,
    ShapeCorners, Size, SizeError, TextPreedit, WheelDelta, WheelEvent, WidgetId,
    linear_to_srgb, srgb_to_linear,
};
#[cfg(any(feature = "window", feature = "window-vulkan"))]
pub use drawen_platform_winit::{
    GpuBackend, RunError, RunErrorKind, run, run_multi, run_multi_with, run_with,
};
pub use drawen_ui::{
    Binding, ChildBuilder, DEFAULT_DPI, DragEnd, DragEvent, DragPayload, DragPreview, DragSnapshot,
    DropEffect, EmbeddedFrame, EmbeddedHost, EventContext, EventPhase, EventStatus, Font,
    FontDatabase, FontDescriptor, FontFamily, FontMetrics, FontSize, FontStyle, FontWeight,
    FrameDiagnostics, KeyChord, KeyboardCommand, LayoutContext, LayoutResult, NodeScope,
    ParseKeyChordError, Property, PropertyDamage, PropertyRegistration, ResizeEdge, RuntimeStats,
    SharedUiContext, Signal, Subscription, SubscriptionGroup, UiEnvironment, UiRuntime,
    UiRuntimeError, ValueControl, Widget, WindowCommand, batch,
};

/// Compact imports for typical Drawen applications.
///
/// Re-exports the runtime, reactivity primitives, geometry and color types,
/// core layout containers and controls, and the essential `render`, `theme`,
/// `dss`, and `platform` types so an application can start with
/// `use drawen::prelude::*;`.
pub mod prelude {
    pub use crate::{
        Binding, ChildBuilder, Color, Constraints, CornerRadii, EmbeddedFrame, EmbeddedHost,
        EventContext, EventStatus, Insets, LayoutContext, LayoutResult, NodeScope, Point, Property,
        Rect, SharedUiContext, Signal, Size, Subscription, SubscriptionGroup, UiEnvironment,
        UiRuntime, ValueControl, Widget, WidgetId, batch,
        dss::{StyleSheet, Styled},
        layout::{
            AlignItems, Center, ChildLayout, Column, Container, Flexible, JustifyContent, Padding,
            Row, ScrollView, SizedBox, Spacer, Stack, Switcher, Visibility,
        },
        platform::{
            AppHost, Capabilities, Clipboard, HostedApp, RuntimeApp, WindowAction,
            WindowApplication, WindowEvent, WindowOptions, WindowPresentation,
        },
        render::{DisplayList, FrameDamage, PaintContext, TextStyle},
        theme::{DarkTheme, LightTheme, Theme, ThemeColor},
        widgets::{
            Button, Card, Checkbox, Divider, Dropdown, Icon, IconName, ProgressBar, RadioButton,
            Slider, Switch, Text, TextEdit, TextField, TextRole,
        },
    };
}

/// Layout containers, flex primitives, scrolling, splitters, and conditional
/// visibility.
pub mod layout {
    pub use drawen_ui::{
        AlignItems, ChildLayout, ChildPosition, Column, FlexParams, JustifyContent, Row, Scrollbar,
        ScrollbarAxis, ScrollbarGeometry, ScrollbarMetrics, ScrollbarPress,
    };
    pub use drawen_widgets::{
        Align, Alignment, AspectRatio, Center, Container, Divider, DividerAxis, Flexible, Grid,
        Masonry, Padding, ScrollAxis, ScrollView, SizedBox, Spacer, SplitAxis, Splitter, Stack,
        Switcher, Visibility, Wrap,
    };
}

/// Standard UI controls, inputs, navigation chrome, data views, and tooling
/// surfaces.
pub mod widgets {
    /// A [`VirtualTable`] column's display metadata.
    ///
    /// Re-exported under a distinct name because [`crate::layout::Column`] is
    /// the vertical layout container.
    pub use drawen_widgets::Column as TableColumn;
    pub use drawen_widgets::{
        Accordion, Alert, AlertTone, Autocomplete, AutocompletePopup, Avatar, AvatarStatus,
        Background, BackgroundCacheStats, Badge, BadgeTone, BreadcrumbItem, Breadcrumbs, Button,
        ButtonStyle, Calendar, CalendarEvent, Canvas, Card, CardStyle, Checkbox, Chip,
        CodeLanguage, CodeView, CodeViewHandle, ColorPicker, ColorPickerCacheStats, ColorSwatch,
        CopyButton, Date, DatePicker, DateRangePicker, DiffKind, DiffMode, DiffStats, DiffView,
        DiffViewHandle, Divider, DividerAxis, DropZone, Dropdown, DropdownPopup, EmptyState,
        ErrorState, Expander, Form, FormField, GradientEditor, GradientStop, GraphEdge, GraphNode,
        GraphPort, Icon, IconName, Image, ImageFit, ImageViewer, JsonView, Kbd, Keybind,
        KeybindInput, Knob, ListView, LogEntry, LogLevel, LogView, LogViewHandle,
        MarkdownCacheStats, MarkdownView, MarkdownViewHandle, MiniMap, MiniMapBand, MonthView,
        MultiSelect, NavigationItem, NavigationRail, NavigationSplitView, NodeGraph, NumberInput,
        Pagination, PasswordField, PasswordStrength, PatternKind, PinInput, PortKind, ProgressBar,
        PropertyEntry, PropertyGrid, PropertyGridHandle, PropertyValue, QrCode, QrFinderStyle,
        QrMatrix, QrModuleShape, RadioButton, RadioGroup, RangeSlider, Rating, RatingCacheStats,
        ReorderableList, SearchField, SegmentedControl, SelectionMode, SelectionModel, Sidebar,
        Skeleton, Slider, SortDirection, Spinner, SplitButton, StatusBar, Stepper,
        StepperOrientation, StepperStep, StructuredValue, Switch, TabBar, TableSort, TagInput,
        Terminal, TerminalCell, TerminalHandle, Text, TextEdit, TextField, TextLink, TextRole,
        Time, TimePicker, Timeline, TimelineItem, TimelineOrientation, TimelineStatus, TitleBar,
        TitleBarStyle, Toolbar, TreeNode, TreeTable, TreeTableHandle, TreeTableRow, TreeView,
        VirtualDataSource, VirtualList, VirtualListHandle, VirtualTable, VirtualTableSource,
        WindowChromeState, WindowControl, WindowFrame, Wizard, WizardHandle,
    };
}

/// Analytics charts, gauges, heatmaps, level meters, and waveforms.
pub mod charts {
    pub use drawen_widgets::{
        Bar, BarChart, BarChartHandle, CalendarHeatmap, CalendarHeatmapHandle, Gauge,
        GaugeCacheStats, Heatmap, HeatmapHandle, Histogram, HistogramBin, HistogramHandle, Legend,
        LegendHandle, LegendItem, Meter, MeterStyle, PieChart, PieChartCacheStats, PieChartHandle,
        Plot, PlotHandle, PlotSeries, PlotView, RadialProgress, RadialProgressCacheStats, Slice,
        Sparkline, SparklineHandle, Waveform, WaveformHandle,
    };
}

/// Floating surfaces, menus, dialogs, drawers, toasts, and overlay placement.
pub mod overlays {
    pub use drawen_ui::{
        DismissPolicy, OverlayAlign, OverlayOptions, OverlayPlacement, OverlaySide,
        ResolvedOverlay, place_overlay,
    };
    pub use drawen_widgets::{
        BottomSheet, CommandPalette, ContextMenu, Dialog, Drawer, DrawerEdge, DrawerHandle,
        FloatingChange, FloatingHost, Menu, MenuBar, MenuEntry, Modal, ModalHandle, PaletteCommand,
        Popover, PopoverTrigger, Toast, ToastCorner, ToastHandle, ToastHost, ToastTone, Tooltip,
    };
}

/// Themes, visual tokens, surface/glass styling, and desktop color schemes.
pub mod theme {
    pub use drawen_core::{ColorSchemePreference, SystemColorScheme, SystemPalette};
    pub use drawen_render::{
        BackdropFilter, BundledFontInfo, FontCategory, InsetShadow, bundled_font_catalog,
    };
    pub use drawen_ui::{
        Border, BorderSides, BoxShadow, DarkTheme, FocusStyle, GlassSpec, GlassTheme, LightTheme,
        SurfaceStyle, SystemAppearance, SystemTheme, Theme, ThemeColor, paint_border_sides,
        paint_glass_surface, paint_glass_surface_with_tint, tint_surface,
    };
}

/// Drawen Style Sheets (DSS): stylesheets, selectors, custom properties,
/// transitions, and keyframes.
pub mod dss {
    pub use drawen_ui::{
        AnimationDirection, AnimationFillMode, AnimationIterations, AnimationStyle, DssError,
        DssStyle, DssTheme, DssTokens, Keyframe, Keyframes, MediaColorScheme, MediaCondition,
        MediaContext, PseudoClass, Selector, StyleRule, StyleSheet, StyleTarget, Styled,
        TransformStyle, TransitionStyle,
    };
}

/// Reusable widget recipes (`Stratagem`, `Gem`, typed `Slots`).
pub mod stratagem {
    pub use drawen_ui::{
        Gem, GemContext, MAX_EXPANSION_DEPTH, PlacedGem, SlotInfo, SlotKey, SlotRef, Slots,
        Stratagem, StratagemError,
    };
}

/// Docking areas, panels, documents, and persistent workspace layouts.
pub mod workspace {
    pub use drawen_widgets::{
        DockArea, DockAreaError, DockChange, DockItem, DockTarget, PanelMeta, TabTextCacheStats,
    };
    pub use drawen_workspace::{
        DockAxis, DocumentId, DocumentPresentation, FloatingDocument, FloatingPanel, LayoutNode,
        MIN_VISIBLE_FLOATING_EXTENT, PanelId, SplitPlacement, WorkspaceBounds, WorkspaceError,
        WorkspaceHistory, WorkspaceLayout, WorkspaceSerializationError,
    };
}

/// Semantic tree snapshots and accessibility metadata.
pub mod accessibility {
    pub use drawen_ui::{
        Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
        AccessibilityState, AccessibilityTextSelection, SemanticNode, SemanticTree,
    };
}

/// Video, audio, animated images, media sessions, and optional playback
/// direction (`media`, `audio`, and `director` features).
#[cfg(feature = "media")]
pub mod media {
    #[cfg(feature = "director")]
    pub use drawen_director::{
        AppLifecycle, DirectorAction, MediaDirector, PlaybackAction, VisibilityPolicy,
    };
    #[cfg(feature = "audio")]
    pub use drawen_widgets::AudioPaleoSession;
    pub use drawen_widgets::{
        AnimatedImage, AnimationFrame, AudioControls, AudioPlayer, AudioPlayerLayout, FfmpegConfig,
        GifDecodeError, MediaClock, MediaError, MediaFrame, MediaFrameScheduler, MediaMetadata,
        MediaSession, MediaState, MediaUpdate, PaleoSession, PlayerBehavior, PlayerTheme,
        PlayerTimeDisplay, RepeatMode, Video, VideoControls, VideoError, VideoMetadata,
    };
}

/// Driver-neutral SQL contracts and optional bundled in-memory `GlueSQL` driver
/// (`sql` and `sql-gluesql` features). See `docs/SQL.md`.
#[cfg(feature = "sql")]
pub mod sql {
    pub use drawen_sql::*;
    #[cfg(feature = "sql-gluesql")]
    pub use drawen_sql_gluesql as gluesql;
}

/// Safe abstractions for authoring custom widgets and typed stratagem
/// components without breaking runtime invariants.
pub mod custom_widget {
    pub use drawen_custom_widget::*;
}

/// Platform-independent native-window contracts and OS capability hooks.
pub mod platform {
    pub use drawen_core::{
        AppMenu, AppMenuItem, Clipboard, ClipboardFormat, ClipboardImage, FileDialog,
        FileDialogOptions, FileFilter, MemoryClipboard, MemoryFileDialog, MemoryNotifier,
        MemoryTrayIcon, NoopClipboard, NoopFileDialog, NoopNotifier, NoopTrayIcon,
        NotificationEvent, Notifier, SystemNotification, TrayEvent, TrayIcon, TrayIconSpec,
    };
    pub use drawen_platform::{
        BACKGROUND_FRAME_INTERVAL, INACTIVE_FRAME_INTERVAL, MultiWindowCommand, UserAttentionLevel,
        WindowAction, WindowApplication, WindowBackdrop, WindowEvent, WindowIcon, WindowId,
        WindowManager, WindowOptions, WindowPresentation, WindowResizeDirection, WindowWaker,
    };

    use std::{cell::RefCell, path::PathBuf, rc::Rc, time::Duration};

    use drawen_core::{Color, InputEvent, Rect, Size, SystemColorScheme};
    use drawen_render::{DisplayList, FrameDamage};
    use drawen_tasks::UiDispatcher;
    use drawen_ui::{ResizeEdge, SystemTheme, UiRuntime, WindowCommand};

    #[derive(Default)]
    struct CapabilitiesInner {
        waker: Option<WindowWaker>,
        notifier: Option<Box<dyn Notifier>>,
        file_dialog: Option<Box<dyn FileDialog>>,
        tray_icon: Option<Box<dyn TrayIcon>>,
        window_id: Option<WindowId>,
        window_manager: Option<WindowManager>,
    }

    /// Shared, UI-thread-only handle to the native OS capabilities attached to
    /// a [`RuntimeApp`].
    ///
    /// Create one with [`Self::new`] before building the widget tree and pass it
    /// to [`RuntimeApp::with_capabilities`] (or clone [`RuntimeApp::capabilities`])
    /// so widget signal handlers can open file dialogs, send system
    /// notifications, update the tray icon, or manage windows without manually
    /// wiring `Rc<RefCell<Option<...>>>` through `with_*_handler`.
    #[derive(Clone, Default)]
    pub struct Capabilities {
        inner: Rc<RefCell<CapabilitiesInner>>,
    }

    impl Capabilities {
        /// Creates an empty capability handle populated once the platform
        /// adapter attaches native services to [`RuntimeApp`].
        #[must_use]
        pub fn new() -> Self {
            Self::default()
        }

        /// Returns the attached [`WindowWaker`], if any.
        #[must_use]
        pub fn waker(&self) -> Option<WindowWaker> {
            self.inner.borrow().waker.clone()
        }

        /// Returns the window's [`WindowId`], if attached.
        #[must_use]
        pub fn window_id(&self) -> Option<WindowId> {
            self.inner.borrow().window_id
        }

        /// Returns the attached [`WindowManager`], if any.
        #[must_use]
        pub fn window_manager(&self) -> Option<WindowManager> {
            self.inner.borrow().window_manager.clone()
        }

        /// Returns whether a [`Notifier`] has been attached.
        #[must_use]
        pub fn has_notifier(&self) -> bool {
            self.inner.borrow().notifier.is_some()
        }

        /// Returns whether a [`FileDialog`] has been attached.
        #[must_use]
        pub fn has_file_dialog(&self) -> bool {
            self.inner.borrow().file_dialog.is_some()
        }

        /// Returns whether a [`TrayIcon`] has been attached.
        #[must_use]
        pub fn has_tray_icon(&self) -> bool {
            self.inner.borrow().tray_icon.is_some()
        }

        /// Shows `notification` through the attached [`Notifier`], returning
        /// `false` if no notifier is attached.
        #[must_use]
        pub fn show_notification(&self, notification: SystemNotification) -> bool {
            self.with_notifier(|notifier| notifier.show(notification))
                .is_some()
        }

        /// Opens a single-file picker through the attached [`FileDialog`].
        #[must_use]
        pub fn pick_file(&self, options: &FileDialogOptions) -> Option<PathBuf> {
            self.with_file_dialog(|dialog| dialog.pick_file(options))
                .flatten()
        }

        /// Opens a multi-file picker through the attached [`FileDialog`].
        #[must_use]
        pub fn pick_files(&self, options: &FileDialogOptions) -> Vec<PathBuf> {
            self.with_file_dialog(|dialog| dialog.pick_files(options))
                .unwrap_or_default()
        }

        /// Opens a folder picker through the attached [`FileDialog`].
        #[must_use]
        pub fn pick_folder(&self, options: &FileDialogOptions) -> Option<PathBuf> {
            self.with_file_dialog(|dialog| dialog.pick_folder(options))
                .flatten()
        }

        /// Opens a save-file dialog through the attached [`FileDialog`].
        #[must_use]
        pub fn save_file(&self, options: &FileDialogOptions) -> Option<PathBuf> {
            self.with_file_dialog(|dialog| dialog.save_file(options))
                .flatten()
        }

        /// Replaces the attached [`TrayIcon`]'s configuration, returning `false`
        /// if no tray icon is attached.
        #[must_use]
        pub fn update_tray(&self, spec: &TrayIconSpec) -> bool {
            self.with_tray_icon(|tray| tray.update(spec)).is_some()
        }

        /// Updates the attached [`TrayIcon`]'s hover tooltip, returning `false`
        /// if no tray icon is attached.
        #[must_use]
        pub fn set_tray_tooltip(&self, tooltip: Option<&str>) -> bool {
            self.with_tray_icon(|tray| tray.set_tooltip(tooltip))
                .is_some()
        }

        /// Updates the attached [`TrayIcon`]'s context menu, returning `false`
        /// if no tray icon is attached.
        #[must_use]
        pub fn set_tray_menu(&self, menu: Option<&AppMenu>) -> bool {
            self.with_tray_icon(|tray| tray.set_menu(menu)).is_some()
        }

        /// Shows or hides the attached [`TrayIcon`], returning `false` if no
        /// tray icon is attached.
        #[must_use]
        pub fn set_tray_visible(&self, visible: bool) -> bool {
            self.with_tray_icon(|tray| tray.set_visible(visible))
                .is_some()
        }

        /// Runs `f` with mutable access to the attached [`Notifier`], if any.
        #[allow(clippy::redundant_closure)]
        pub fn with_notifier<R>(&self, f: impl FnOnce(&mut dyn Notifier) -> R) -> Option<R> {
            let mut inner = self.inner.borrow_mut();
            inner.notifier.as_deref_mut().map(|notifier| f(notifier))
        }

        /// Runs `f` with mutable access to the attached [`FileDialog`], if any.
        #[allow(clippy::redundant_closure)]
        pub fn with_file_dialog<R>(&self, f: impl FnOnce(&mut dyn FileDialog) -> R) -> Option<R> {
            let mut inner = self.inner.borrow_mut();
            inner.file_dialog.as_deref_mut().map(|dialog| f(dialog))
        }

        /// Runs `f` with mutable access to the attached [`TrayIcon`], if any.
        #[allow(clippy::redundant_closure)]
        pub fn with_tray_icon<R>(&self, f: impl FnOnce(&mut dyn TrayIcon) -> R) -> Option<R> {
            let mut inner = self.inner.borrow_mut();
            inner.tray_icon.as_deref_mut().map(|tray| f(tray))
        }
    }

    type EventHandler = Box<dyn FnMut(&mut UiRuntime, &WindowEvent) -> Option<WindowAction>>;
    type ColorSchemeHandler = Box<dyn FnMut(&mut UiRuntime, SystemColorScheme) -> WindowAction>;
    type NotifierHandler = Box<dyn FnMut(Box<dyn Notifier>)>;
    type FileDialogHandler = Box<dyn FnMut(Box<dyn FileDialog>)>;
    type TrayIconHandler = Box<dyn FnMut(Box<dyn TrayIcon>)>;

    struct DispatcherSlot {
        attach_waker: Box<dyn FnMut(&WindowWaker)>,
        drain: Box<dyn FnMut(&mut UiRuntime) -> bool>,
    }

    /// Default [`WindowApplication`] adapter that forwards window lifecycle
    /// callbacks into a [`UiRuntime`].
    ///
    /// Handles initial and subsequent resizes, input dispatch, window commands,
    /// clipboard attachment, presentation state, OS reduced-motion preference,
    /// IME cursor area, frame damage, display-list painting, background ticking,
    /// and animation scheduling.
    ///
    /// Extend it without rewriting `impl WindowApplication` via:
    /// - [`Self::with_dispatcher`] for off-thread [`UiDispatcher`] integration
    ///   (automatically attaches [`WindowWaker`] and drains messages in
    ///   `window_event`/`tick`),
    /// - [`Self::with_event_handler`], [`Self::with_system_theme`],
    ///   [`Self::with_color_scheme_handler`], and `with_*_handler` capability
    ///   hooks,
    /// - or [`AppHost`] + [`HostedApp`] when your application owns a custom
    ///   struct and only needs to override one or two callbacks.
    pub struct RuntimeApp {
        runtime: UiRuntime,
        options: WindowOptions,
        follow_system_theme: bool,
        capabilities: Capabilities,
        dispatchers: Vec<DispatcherSlot>,
        pending_actions: Vec<WindowAction>,
        on_event: Option<EventHandler>,
        on_color_scheme: Option<ColorSchemeHandler>,
        on_waker: Option<Box<dyn FnMut(WindowWaker)>>,
        on_notifier: Option<NotifierHandler>,
        on_file_dialog: Option<FileDialogHandler>,
        on_tray_icon: Option<TrayIconHandler>,
        on_window_id: Option<Box<dyn FnMut(WindowId)>>,
        on_window_manager: Option<Box<dyn FnMut(WindowManager)>>,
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
                capabilities: Capabilities::new(),
                dispatchers: Vec::new(),
                pending_actions: Vec::new(),
                on_event: None,
                on_color_scheme: None,
                on_waker: None,
                on_notifier: None,
                on_file_dialog: None,
                on_tray_icon: None,
                on_window_id: None,
                on_window_manager: None,
            }
        }

        /// Replaces the shared [`Capabilities`] handle populated when the
        /// platform adapter attaches native services.
        #[must_use]
        pub fn with_capabilities(mut self, capabilities: Capabilities) -> Self {
            self.capabilities = capabilities;
            self
        }

        /// Returns a clone of the shared [`Capabilities`] handle for this app.
        #[must_use]
        pub fn capabilities(&self) -> Capabilities {
            self.capabilities.clone()
        }

        /// Installs [`SystemTheme::from_scheme`] automatically when the desktop
        /// color scheme changes.
        #[must_use]
        pub const fn with_system_theme(mut self, enabled: bool) -> Self {
            self.follow_system_theme = enabled;
            self
        }

        /// Registers a custom handler for [`WindowApplication::color_scheme_changed`].
        #[must_use]
        pub fn with_color_scheme_handler(
            mut self,
            handler: impl FnMut(&mut UiRuntime, SystemColorScheme) -> WindowAction + 'static,
        ) -> Self {
            self.on_color_scheme = Some(Box::new(handler));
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

        /// Connects an off-thread [`UiDispatcher`] to this application.
        ///
        /// When the platform adapter calls [`WindowApplication::attach_waker`],
        /// `RuntimeApp` forwards the [`WindowWaker`] to `dispatcher` via
        /// [`UiDispatcher::attach_wake`]. Queued messages are drained on the UI
        /// thread in `window_event` and `tick`, invoking `handler` for each
        /// message and requesting a redraw whenever one or more messages arrive.
        /// Can be called multiple times for distinct message channels.
        #[must_use]
        pub fn with_dispatcher<T: 'static>(
            mut self,
            dispatcher: UiDispatcher<T>,
            mut handler: impl FnMut(&mut UiRuntime, T) + 'static,
        ) -> Self {
            let dispatcher = Rc::new(dispatcher);
            if let Some(waker) = self.capabilities.waker() {
                dispatcher.attach_wake(move || waker.wake());
            }
            let attach_dispatcher = Rc::clone(&dispatcher);
            self.dispatchers.push(DispatcherSlot {
                attach_waker: Box::new(move |waker| {
                    let waker = waker.clone();
                    attach_dispatcher.attach_wake(move || waker.wake());
                }),
                drain: Box::new(move |runtime| {
                    let messages = dispatcher.drain();
                    if messages.is_empty() {
                        return false;
                    }
                    for message in messages {
                        handler(runtime, message);
                    }
                    true
                }),
            });
            self
        }

        /// Registers a callback invoked when the platform attaches its [`WindowWaker`].
        #[must_use]
        pub fn with_waker_handler(mut self, handler: impl FnMut(WindowWaker) + 'static) -> Self {
            self.on_waker = Some(Box::new(handler));
            self
        }

        /// Registers a callback invoked when the platform attaches its [`Notifier`].
        #[must_use]
        pub fn with_notifier_handler(
            mut self,
            handler: impl FnMut(Box<dyn Notifier>) + 'static,
        ) -> Self {
            self.on_notifier = Some(Box::new(handler));
            self
        }

        /// Registers a callback invoked when the platform attaches its [`FileDialog`].
        #[must_use]
        pub fn with_file_dialog_handler(
            mut self,
            handler: impl FnMut(Box<dyn FileDialog>) + 'static,
        ) -> Self {
            self.on_file_dialog = Some(Box::new(handler));
            self
        }

        /// Registers a callback invoked when the platform attaches its [`TrayIcon`].
        #[must_use]
        pub fn with_tray_icon_handler(
            mut self,
            handler: impl FnMut(Box<dyn TrayIcon>) + 'static,
        ) -> Self {
            self.on_tray_icon = Some(Box::new(handler));
            self
        }

        /// Registers a callback invoked when the platform supplies this window's [`WindowId`].
        #[must_use]
        pub fn with_window_id_handler(mut self, handler: impl FnMut(WindowId) + 'static) -> Self {
            self.on_window_id = Some(Box::new(handler));
            self
        }

        /// Registers a callback invoked when the platform supplies the [`WindowManager`].
        #[must_use]
        pub fn with_window_manager_handler(
            mut self,
            handler: impl FnMut(WindowManager) + 'static,
        ) -> Self {
            self.on_window_manager = Some(Box::new(handler));
            self
        }

        /// Drains all registered [`UiDispatcher`] queues on the UI thread,
        /// returning `true` when at least one message was processed.
        pub fn drain_dispatchers(&mut self) -> bool {
            let mut drained = false;
            for slot in &mut self.dispatchers {
                if (slot.drain)(&mut self.runtime) {
                    drained = true;
                }
            }
            drained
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

        fn dispatch_input(&mut self, input: &InputEvent, drained: bool) -> WindowAction {
            let _ = self.runtime.dispatch_event(input);
            let mut actions = self
                .runtime
                .take_window_commands()
                .into_iter()
                .map(action_for);
            let needs_redraw = drained || self.runtime.take_redraw_request();
            if let Some(first) = actions.next() {
                self.pending_actions.extend(actions);
                if needs_redraw
                    && !matches!(first, WindowAction::RequestRedraw | WindowAction::Exit)
                    && !self.pending_actions.contains(&WindowAction::RequestRedraw)
                    && !self.pending_actions.contains(&WindowAction::Exit)
                {
                    self.pending_actions.push(WindowAction::RequestRedraw);
                }
                return first;
            }
            if needs_redraw {
                WindowAction::RequestRedraw
            } else {
                WindowAction::None
            }
        }
    }

    impl WindowApplication for RuntimeApp {
        fn window_options(&self) -> WindowOptions {
            self.options.clone()
        }

        fn attach_clipboard(&mut self, clipboard: Box<dyn Clipboard>) {
            self.runtime.set_clipboard(clipboard);
        }

        fn attach_waker(&mut self, waker: WindowWaker) {
            for slot in &mut self.dispatchers {
                (slot.attach_waker)(&waker);
            }
            self.capabilities.inner.borrow_mut().waker = Some(waker.clone());
            if let Some(handler) = &mut self.on_waker {
                handler(waker);
            }
        }

        fn attach_notifier(&mut self, notifier: Box<dyn Notifier>) {
            if let Some(handler) = &mut self.on_notifier {
                handler(notifier);
            } else {
                self.capabilities.inner.borrow_mut().notifier = Some(notifier);
            }
        }

        fn attach_file_dialog(&mut self, dialog: Box<dyn FileDialog>) {
            if let Some(handler) = &mut self.on_file_dialog {
                handler(dialog);
            } else {
                self.capabilities.inner.borrow_mut().file_dialog = Some(dialog);
            }
        }

        fn attach_tray_icon(&mut self, tray: Box<dyn TrayIcon>) {
            if let Some(handler) = &mut self.on_tray_icon {
                handler(tray);
            } else {
                self.capabilities.inner.borrow_mut().tray_icon = Some(tray);
            }
        }

        fn attach_window_id(&mut self, id: WindowId) {
            self.capabilities.inner.borrow_mut().window_id = Some(id);
            if let Some(handler) = &mut self.on_window_id {
                handler(id);
            }
        }

        fn attach_window_manager(&mut self, manager: WindowManager) {
            self.capabilities.inner.borrow_mut().window_manager = Some(manager.clone());
            if let Some(handler) = &mut self.on_window_manager {
                handler(manager);
            }
        }

        fn window_event(&mut self, event: WindowEvent) -> WindowAction {
            let drained = self.drain_dispatchers();
            if let Some(handler) = &mut self.on_event
                && let Some(action) = handler(&mut self.runtime, &event)
            {
                return action;
            }
            let action = match event {
                WindowEvent::CloseRequested => WindowAction::Exit,
                WindowEvent::Resized(size) => {
                    self.options.size = size;
                    let _ = self.runtime.resize(size);
                    WindowAction::RequestRedraw
                }
                WindowEvent::ScaleFactorChanged(scale) => {
                    if scale.is_finite() && scale > 0.0 {
                        self.runtime.environment_mut().set_scale_factor(scale);
                        let _ = self.runtime.resize(self.options.size);
                        let _ = self.runtime.take_redraw_request();
                        WindowAction::RequestRedraw
                    } else {
                        WindowAction::None
                    }
                }
                WindowEvent::Input(input) => return self.dispatch_input(&input, drained),
                WindowEvent::HoveredFile(path) => {
                    return self.dispatch_input(&InputEvent::HoveredFile(path), drained);
                }
                WindowEvent::DroppedFile(path) => {
                    return self.dispatch_input(&InputEvent::DroppedFile(path), drained);
                }
                WindowEvent::HoveredFileCancelled => {
                    return self.dispatch_input(&InputEvent::HoveredFileCancelled, drained);
                }
                WindowEvent::Maximized(_) | WindowEvent::Fullscreen(_) => {
                    WindowAction::RequestRedraw
                }
                _ => WindowAction::None,
            };
            if matches!(action, WindowAction::None)
                && (drained || self.runtime.take_redraw_request())
            {
                WindowAction::RequestRedraw
            } else {
                action
            }
        }

        fn take_pending_actions(&mut self) -> Vec<WindowAction> {
            std::mem::take(&mut self.pending_actions)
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
            if let Some(handler) = &mut self.on_color_scheme {
                handler(&mut self.runtime, scheme)
            } else if self.follow_system_theme {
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
            let drained = self.drain_dispatchers();
            self.runtime.tick(delta) || drained || self.runtime.take_redraw_request()
        }

        fn next_frame_in(&self) -> Option<Duration> {
            self.runtime.next_frame_in()
        }

        fn ime_cursor_area(&self) -> Option<Rect> {
            self.runtime.ime_cursor_area()
        }
    }

    /// Override-only trait for custom application structs that delegate standard
    /// [`UiRuntime`] lifecycle forwarding to a [`RuntimeApp`].
    ///
    /// Implement [`Self::app`] and [`Self::app_mut`] plus only the platform
    /// callbacks your application customizes, then wrap with [`HostedApp::new`]
    /// to pass to `drawen_platform_winit::run`.
    pub trait AppHost {
        /// Returns shared access to the inner [`RuntimeApp`].
        fn app(&self) -> &RuntimeApp;

        /// Returns mutable access to the inner [`RuntimeApp`].
        fn app_mut(&mut self) -> &mut RuntimeApp;

        /// Optional pre-hook for [`WindowApplication::window_event`]. Returning
        /// `Some(action)` overrides default `RuntimeApp` handling; returning
        /// `None` delegates to it.
        fn on_window_event(&mut self, _event: &WindowEvent) -> Option<WindowAction> {
            None
        }

        /// Optional override for [`WindowApplication::color_scheme_changed`].
        /// Returning `None` delegates to the inner `RuntimeApp`.
        fn on_color_scheme_changed(&mut self, _scheme: SystemColorScheme) -> Option<WindowAction> {
            None
        }

        /// Optional hook invoked during [`WindowApplication::tick`]. Return
        /// `true` to request a repaint when visible.
        fn on_tick(&mut self, _delta: Duration) -> bool {
            false
        }

        /// Optional override for [`WindowApplication::clear_color`].
        fn clear_color(&self) -> Color {
            self.app().clear_color()
        }

        /// Called when the platform attaches its [`WindowWaker`].
        fn attach_waker(&mut self, _waker: WindowWaker) {}

        /// Called when the platform attaches its [`Notifier`].
        ///
        /// The default delegates to the inner [`RuntimeApp`]'s
        /// [`RuntimeApp::with_notifier_handler`].
        fn attach_notifier(&mut self, notifier: Box<dyn Notifier>) {
            self.app_mut().attach_notifier(notifier);
        }

        /// Called when the platform attaches its [`FileDialog`].
        ///
        /// The default delegates to the inner [`RuntimeApp`]'s
        /// [`RuntimeApp::with_file_dialog_handler`].
        fn attach_file_dialog(&mut self, dialog: Box<dyn FileDialog>) {
            self.app_mut().attach_file_dialog(dialog);
        }

        /// Called when the platform attaches its [`TrayIcon`].
        ///
        /// The default delegates to the inner [`RuntimeApp`]'s
        /// [`RuntimeApp::with_tray_icon_handler`].
        fn attach_tray_icon(&mut self, tray: Box<dyn TrayIcon>) {
            self.app_mut().attach_tray_icon(tray);
        }

        /// Called when the platform supplies this window's [`WindowId`].
        fn attach_window_id(&mut self, _id: WindowId) {}

        /// Called when the platform supplies the [`WindowManager`].
        fn attach_window_manager(&mut self, _manager: WindowManager) {}
    }

    /// Adapter that turns any [`AppHost`] into a [`WindowApplication`],
    /// delegating all standard [`UiRuntime`] lifecycle callbacks to its inner
    /// [`RuntimeApp`].
    pub struct HostedApp<H: AppHost>(pub H);

    impl<H: AppHost> HostedApp<H> {
        /// Wraps `host` as a [`WindowApplication`].
        #[must_use]
        pub const fn new(host: H) -> Self {
            Self(host)
        }

        /// Returns a shared reference to the inner host.
        #[must_use]
        pub const fn inner(&self) -> &H {
            &self.0
        }

        /// Returns a mutable reference to the inner host.
        pub const fn inner_mut(&mut self) -> &mut H {
            &mut self.0
        }
    }

    impl<H: AppHost> WindowApplication for HostedApp<H> {
        fn window_options(&self) -> WindowOptions {
            self.0.app().window_options()
        }

        fn attach_clipboard(&mut self, clipboard: Box<dyn Clipboard>) {
            self.0.app_mut().attach_clipboard(clipboard);
        }

        fn attach_waker(&mut self, waker: WindowWaker) {
            self.0.app_mut().attach_waker(waker.clone());
            self.0.attach_waker(waker);
        }

        fn attach_notifier(&mut self, notifier: Box<dyn Notifier>) {
            self.0.attach_notifier(notifier);
        }

        fn attach_file_dialog(&mut self, dialog: Box<dyn FileDialog>) {
            self.0.attach_file_dialog(dialog);
        }

        fn attach_tray_icon(&mut self, tray: Box<dyn TrayIcon>) {
            self.0.attach_tray_icon(tray);
        }

        fn attach_window_id(&mut self, id: WindowId) {
            self.0.app_mut().attach_window_id(id);
            self.0.attach_window_id(id);
        }

        fn attach_window_manager(&mut self, manager: WindowManager) {
            self.0.app_mut().attach_window_manager(manager.clone());
            self.0.attach_window_manager(manager);
        }

        fn window_event(&mut self, event: WindowEvent) -> WindowAction {
            if let Some(action) = self.0.on_window_event(&event) {
                return action;
            }
            self.0.app_mut().window_event(event)
        }

        fn take_pending_actions(&mut self) -> Vec<WindowAction> {
            self.0.app_mut().take_pending_actions()
        }

        fn presentation_changed(&mut self, presentation: WindowPresentation) -> WindowAction {
            self.0.app_mut().presentation_changed(presentation)
        }

        fn motion_preference_changed(&mut self, reduced_motion: bool) -> WindowAction {
            self.0.app_mut().motion_preference_changed(reduced_motion)
        }

        fn color_scheme_changed(&mut self, scheme: SystemColorScheme) -> WindowAction {
            if let Some(action) = self.0.on_color_scheme_changed(scheme) {
                return action;
            }
            self.0.app_mut().color_scheme_changed(scheme)
        }

        fn clear_color(&self) -> Color {
            self.0.clear_color()
        }

        fn frame_damage(&self) -> FrameDamage {
            self.0.app().frame_damage()
        }

        fn redraw(&mut self) -> DisplayList {
            self.0.app_mut().redraw()
        }

        fn tick(&mut self, delta: Duration) -> bool {
            let host_dirty = self.0.on_tick(delta);
            self.0.app_mut().tick(delta) || host_dirty
        }

        fn next_frame_in(&self) -> Option<Duration> {
            self.0.app().next_frame_in()
        }

        fn ime_cursor_area(&self) -> Option<Rect> {
            self.0.app().ime_cursor_area()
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
                ResizeEdge::BottomRight | _ => WindowResizeDirection::SouthEast,
            }),
            WindowCommand::SetCursor(cursor) => WindowAction::SetCursor(cursor),
            WindowCommand::SetPointerLock(locked) => WindowAction::SetPointerLock(locked),
            _ => WindowAction::None,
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

/// Local inter-process communication, bounded framing, RPC, pub-sub,
/// single-instance handoff, and [`UiDispatcher`](crate::tasks::UiDispatcher)
/// bridging. See `docs/IPC.md`.
#[cfg(feature = "ipc")]
pub mod ipc {
    pub use drawen_ipc::*;
}

/// Cross-platform desktop OS services outside the window event loop
/// (standard app paths, streaming child processes, OS metadata, plus opt-in
/// opener, filesystem watcher, trash, secrets, autostart, power, and system
/// info). See `docs/OS.md`.
#[cfg(feature = "os")]
pub mod os {
    pub use drawen_os::*;
}

/// Backend-neutral display-list, text-shaping, and motion contracts.
///
/// [`render::Easing`] curves and [`render::Spring`] / [`render::Progress`] drive
/// application-owned animation values on the UI thread; widgets animate through
/// `Widget::advance_animation` and `UiRuntime::next_frame_in`.
pub mod render {
    pub use drawen_render::{
        BufferTransform, DamageRegion, DisplayCommand, DisplayList, DisplayListStats, Easing,
        FillRule, FontError, FontFace, FontdueTextShaper, FrameDamage, GlyphBitmap,
        GlyphRasterCacheStats, GlyphRun, Gradient, GradientKind, GradientSampler, GradientSpace,
        GradientStop, ImageFilter, LineCap, LineHeight, LineJoin, LineMetrics, MAX_DAMAGE_RECTS,
        PaintContext, PaintTransition, Path, PathCommand, PositionedGlyph, Progress, RasterImage,
        RasterImageError, ShadowLayer, Spring, SpringMotion, StrokeStyle, SubpixelGlyphBitmap,
        SystemFallbackStats, TextAlign, TextIcon, TextLayout, TextLayoutCacheStats, TextOverflow,
        TextShaper, TextSpan, TextStyle, TextureDrawOptions, TextureId, Tracking, elevation_layers,
        elevation_reach, quantize_subpixel,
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

pub mod testing;

/// The `CubeX` software 3D engine and its Drawen view.
///
/// The module re-exports the `cubex` crate: math, meshes, a perspective
/// camera, a scene of lit instances, and a deterministic software rasterizer.
/// [`CubeXView`] presents a scene as an ordinary retained widget.
#[cfg(feature = "cubex")]
pub mod cubex {
    pub use ::cubex::*;
    pub use drawen_widgets::{CameraMode, CubeXView, FirstPersonConfig, FixedTick};
}

#[cfg(test)]
mod tests {
    use super::{
        Color, Constraints, Size, UiRuntime,
        layout::Container,
        render,
        theme::{LightTheme, Theme},
        widgets::{Button, Text},
    };
    use render::{DisplayList, FontdueTextShaper, PaintContext, TextStyle};

    #[test]
    fn exposes_a_complete_headless_widget_pipeline() {
        let mut root = Container::new();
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
            .layout(Constraints::tight(Size::new(200.0, 80.0)).expect("tight"))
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
        let mut app = RuntimeApp::new("Demo", Size::new(320.0, 200.0), runtime);

        assert_eq!(app.window_options().title, "Demo");
        assert_eq!(app.size(), Size::new(320.0, 200.0));
        assert!(!app.redraw().is_empty());

        assert_eq!(
            app.window_event(WindowEvent::Resized(Size::new(640.0, 480.0))),
            WindowAction::RequestRedraw
        );
        assert_eq!(app.size(), Size::new(640.0, 480.0));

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

        let mut host = EmbeddedHost::new(runtime, Size::new(1280.0, 720.0), 1.0);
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

    #[test]
    fn runtime_app_with_dispatcher_attaches_waker_and_drains_on_event_and_tick() {
        use std::{
            cell::RefCell,
            rc::Rc,
            sync::{
                Arc,
                atomic::{AtomicUsize, Ordering},
            },
            time::Duration,
        };

        use crate::{
            Size, UiRuntime,
            layout::Container,
            platform::{RuntimeApp, WindowAction, WindowApplication, WindowEvent, WindowWaker},
            tasks::UiDispatcher,
        };

        let (dispatcher, sender) = UiDispatcher::<u32>::unbound();
        let received = Rc::new(RefCell::new(Vec::new()));
        let mut app = RuntimeApp::new(
            "Test",
            Size::new(320.0, 200.0),
            UiRuntime::new(Container::new()),
        )
        .with_dispatcher(dispatcher, {
            let received = Rc::clone(&received);
            move |runtime, value| {
                received.borrow_mut().push(value);
                runtime.invalidate_paint();
            }
        });

        let wakes = Arc::new(AtomicUsize::new(0));
        app.attach_waker(WindowWaker::new({
            let wakes = Arc::clone(&wakes);
            move || {
                wakes.fetch_add(1, Ordering::SeqCst);
            }
        }));

        sender.send(10).expect("send succeeds");
        sender.send(20).expect("send succeeds");
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        assert_eq!(
            app.window_event(WindowEvent::RedrawRequested),
            WindowAction::RequestRedraw
        );
        assert_eq!(*received.borrow(), vec![10, 20]);

        sender.send(30).expect("send succeeds");
        assert!(app.tick(Duration::from_millis(16)));
        assert_eq!(*received.borrow(), vec![10, 20, 30]);
    }

    #[test]
    fn app_host_delegates_lifecycle_and_allows_targeted_overrides() {
        use std::boxed::Box;

        use crate::{
            Size, UiRuntime,
            layout::Container,
            platform::{
                AppHost, HostedApp, MemoryNotifier, Notifier, RuntimeApp, WindowAction,
                WindowApplication, WindowEvent,
            },
            theme::SystemColorScheme,
        };

        struct CustomHost {
            app: RuntimeApp,
            got_notifier: bool,
            intercepted_redraw: bool,
            saw_scheme: bool,
        }

        impl AppHost for CustomHost {
            fn app(&self) -> &RuntimeApp {
                &self.app
            }

            fn app_mut(&mut self) -> &mut RuntimeApp {
                &mut self.app
            }

            fn attach_notifier(&mut self, _notifier: Box<dyn Notifier>) {
                self.got_notifier = true;
            }

            fn on_window_event(&mut self, event: &WindowEvent) -> Option<WindowAction> {
                if matches!(event, WindowEvent::RedrawRequested) {
                    self.intercepted_redraw = true;
                    return Some(WindowAction::RequestRedraw);
                }
                None
            }

            fn on_color_scheme_changed(
                &mut self,
                _scheme: SystemColorScheme,
            ) -> Option<WindowAction> {
                self.saw_scheme = true;
                None
            }
        }

        let mut hosted = HostedApp::new(CustomHost {
            app: RuntimeApp::new(
                "Hosted",
                Size::new(320.0, 200.0),
                UiRuntime::new(Container::new()),
            )
            .with_system_theme(true),
            got_notifier: false,
            intercepted_redraw: false,
            saw_scheme: false,
        });

        hosted.attach_notifier(Box::new(MemoryNotifier::new()));
        assert!(hosted.inner().got_notifier);
        assert_eq!(
            hosted.window_event(WindowEvent::RedrawRequested),
            WindowAction::RequestRedraw
        );
        assert!(hosted.inner().intercepted_redraw);
        // Unhandled events fall through to RuntimeApp.
        assert_eq!(
            hosted.window_event(WindowEvent::CloseRequested),
            WindowAction::Exit
        );
        // Returning None from on_color_scheme_changed falls through to RuntimeApp.
        assert_eq!(
            hosted.color_scheme_changed(SystemColorScheme::default()),
            WindowAction::RequestRedraw
        );
        assert!(hosted.inner().saw_scheme);
    }

    struct MultiCommandWidget {
        emit_second_command: bool,
        request_redraw: bool,
    }

    impl crate::Widget for MultiCommandWidget {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(
            &mut self,
            _context: &mut crate::LayoutContext<'_>,
            constraints: crate::Constraints,
        ) -> crate::LayoutResult {
            crate::LayoutResult::new(constraints.constrain(crate::Size::new(200.0, 200.0)))
        }

        fn paint(
            &self,
            _context: &mut crate::render::PaintContext<'_>,
            _environment: &crate::UiEnvironment,
            _bounds: crate::Rect,
        ) {
        }

        fn handle_event(
            &mut self,
            context: &mut crate::EventContext<'_>,
            event: &crate::InputEvent,
        ) -> crate::EventStatus {
            if matches!(event, crate::InputEvent::PointerMove(_)) {
                context.request_window_command(crate::WindowCommand::SetCursor(
                    crate::CursorIcon::Pointer,
                ));
                if self.emit_second_command {
                    context.request_window_command(crate::WindowCommand::Minimize);
                }
                if self.request_redraw {
                    context.request_redraw();
                }
                return crate::EventStatus::Handled;
            }
            crate::EventStatus::Ignored
        }
    }

    struct SimpleHost(crate::platform::RuntimeApp);

    impl crate::platform::AppHost for SimpleHost {
        fn app(&self) -> &crate::platform::RuntimeApp {
            &self.0
        }

        fn app_mut(&mut self) -> &mut crate::platform::RuntimeApp {
            &mut self.0
        }
    }

    #[test]
    fn runtime_app_preserves_multiple_commands_and_redraw_from_single_input_event() {
        use crate::{
            CursorIcon, InputEvent, Modifiers, Point, PointerButtons, PointerEvent, PointerId,
            PointerType, Size, UiRuntime,
            platform::{HostedApp, RuntimeApp, WindowAction, WindowApplication, WindowEvent},
        };

        let pointer_move = || {
            WindowEvent::Input(InputEvent::PointerMove(PointerEvent {
                pointer_id: PointerId(0),
                position: Point::new(10.0, 10.0),
                button: None,
                buttons: PointerButtons::NONE,
                modifiers: Modifiers::NONE,
                pointer_type: PointerType::Mouse,
                pressure: 0.0,
                click_count: 0,
            }))
        };

        // 1. SetCursor + Minimize + redraw request from one InputEvent.
        let mut app = RuntimeApp::new(
            "Commands",
            Size::new(200.0, 200.0),
            UiRuntime::new(MultiCommandWidget {
                emit_second_command: true,
                request_redraw: true,
            }),
        );
        let _ = app.redraw();

        assert_eq!(
            app.window_event(pointer_move()),
            WindowAction::SetCursor(CursorIcon::Pointer)
        );
        assert_eq!(
            app.take_pending_actions(),
            vec![WindowAction::Minimize, WindowAction::RequestRedraw]
        );
        assert_eq!(app.take_pending_actions(), Vec::new());

        // 2. HostedApp forwards take_pending_actions() from its inner RuntimeApp.
        let mut hosted = HostedApp::new(SimpleHost(RuntimeApp::new(
            "HostedCommands",
            Size::new(200.0, 200.0),
            UiRuntime::new(MultiCommandWidget {
                emit_second_command: false,
                request_redraw: true,
            }),
        )));
        let _ = hosted.redraw();

        assert_eq!(
            hosted.window_event(pointer_move()),
            WindowAction::SetCursor(CursorIcon::Pointer)
        );
        assert_eq!(
            hosted.take_pending_actions(),
            vec![WindowAction::RequestRedraw]
        );
        assert_eq!(hosted.take_pending_actions(), Vec::new());
    }

    #[test]
    fn runtime_app_handles_scale_factor_and_hosted_app_forwards_capability_hooks() {
        use std::boxed::Box;
        use std::cell::Cell;
        use std::rc::Rc;

        use crate::{
            Size, UiRuntime,
            layout::Container,
            platform::{
                HostedApp, MemoryFileDialog, MemoryNotifier, MemoryTrayIcon, RuntimeApp,
                WindowAction, WindowApplication, WindowEvent,
            },
        };

        let got_notifier = Rc::new(Cell::new(false));
        let got_dialog = Rc::new(Cell::new(false));
        let got_tray = Rc::new(Cell::new(false));

        let n = Rc::clone(&got_notifier);
        let d = Rc::clone(&got_dialog);
        let t = Rc::clone(&got_tray);

        let mut hosted = HostedApp::new(SimpleHost(
            RuntimeApp::new(
                "ScaleAndHooks",
                Size::new(320.0, 200.0),
                UiRuntime::new(Container::new()),
            )
            .with_notifier_handler(move |_| n.set(true))
            .with_file_dialog_handler(move |_| d.set(true))
            .with_tray_icon_handler(move |_| t.set(true)),
        ));

        assert_eq!(
            hosted.window_event(WindowEvent::ScaleFactorChanged(2.0)),
            WindowAction::RequestRedraw
        );
        assert!(
            (hosted.inner().0.runtime().environment().scale_factor() - 2.0).abs() < f32::EPSILON
        );
        let _ = hosted.redraw();

        // Invalid scale factors are ignored without panicking.
        assert_eq!(
            hosted.window_event(WindowEvent::ScaleFactorChanged(0.0)),
            WindowAction::None
        );
        assert_eq!(
            hosted.window_event(WindowEvent::ScaleFactorChanged(f32::NAN)),
            WindowAction::None
        );
        assert!(
            (hosted.inner().0.runtime().environment().scale_factor() - 2.0).abs() < f32::EPSILON
        );

        hosted.attach_notifier(Box::new(MemoryNotifier::new()));
        hosted.attach_file_dialog(Box::new(MemoryFileDialog::new()));
        hosted.attach_tray_icon(Box::new(MemoryTrayIcon::new()));
        assert!(got_notifier.get());
        assert!(got_dialog.get());
        assert!(got_tray.get());
    }

    #[test]
    fn runtime_app_forwards_os_file_drops_to_drop_zone() {
        use std::{cell::RefCell, path::PathBuf, rc::Rc};

        use crate::{
            Size, UiRuntime,
            platform::{RuntimeApp, WindowAction, WindowApplication, WindowEvent},
            widgets::DropZone,
        };

        let dropped = Rc::new(RefCell::new(Vec::<PathBuf>::new()));
        let drop_zone = DropZone::new();
        let dragging = drop_zone.dragging();
        let dropped_ref = Rc::clone(&dropped);
        let runtime = UiRuntime::build(drop_zone, |root| {
            root.on(DropZone::files_dropped, move |paths| {
                dropped_ref.borrow_mut().extend(paths.iter().cloned());
            });
        });

        let mut app = RuntimeApp::new("Drop", Size::new(320.0, 200.0), runtime);
        let _ = app.window_event(WindowEvent::Input(crate::InputEvent::PointerDown(
            crate::PointerEvent {
                pointer_id: crate::PointerId(1),
                position: crate::Point::new(80.0, 60.0),
                button: Some(crate::PointerButton::Primary),
                buttons: crate::PointerButtons::PRIMARY,
                modifiers: crate::Modifiers::NONE,
                ..Default::default()
            },
        )));

        assert_eq!(
            app.window_event(WindowEvent::HoveredFile(PathBuf::from("photo.png"))),
            WindowAction::RequestRedraw
        );
        assert!(dragging.get());

        assert_eq!(
            app.window_event(WindowEvent::HoveredFileCancelled),
            WindowAction::RequestRedraw
        );
        assert!(!dragging.get());

        assert_eq!(
            app.window_event(WindowEvent::HoveredFile(PathBuf::from("report.pdf"))),
            WindowAction::RequestRedraw
        );
        assert!(dragging.get());

        assert_eq!(
            app.window_event(WindowEvent::DroppedFile(PathBuf::from("report.pdf"))),
            WindowAction::RequestRedraw
        );
        assert!(!dragging.get());
        assert_eq!(*dropped.borrow(), vec![PathBuf::from("report.pdf")]);
    }

    #[test]
    fn runtime_app_populates_shared_capabilities_handle() {
        use std::path::PathBuf;

        use crate::{
            Size, UiRuntime,
            layout::Container,
            platform::{
                Capabilities, FileDialogOptions, MemoryFileDialog, MemoryNotifier, MemoryTrayIcon,
                RuntimeApp, SystemNotification, TrayIconSpec, WindowApplication, WindowId,
                WindowManager, WindowWaker,
            },
        };

        let caps = Capabilities::new();
        assert!(!caps.has_notifier());
        assert!(!caps.has_file_dialog());
        assert!(!caps.has_tray_icon());
        assert!(caps.waker().is_none());
        assert!(caps.window_id().is_none());
        assert!(caps.window_manager().is_none());

        let mut app = RuntimeApp::new(
            "Caps",
            Size::new(320.0, 200.0),
            UiRuntime::new(Container::new()),
        )
        .with_capabilities(caps.clone());

        let mut dialog = MemoryFileDialog::new();
        dialog.push_pick_file(Some(PathBuf::from("notes.txt")));

        app.attach_waker(WindowWaker::new(|| {}));
        app.attach_window_id(WindowId(7));
        app.attach_window_manager(WindowManager::new(|| {}));
        app.attach_notifier(Box::new(MemoryNotifier::new()));
        app.attach_file_dialog(Box::new(dialog));
        app.attach_tray_icon(Box::new(MemoryTrayIcon::new()));

        assert!(caps.waker().is_some());
        assert_eq!(caps.window_id(), Some(WindowId(7)));
        assert!(caps.window_manager().is_some());
        assert!(caps.has_notifier());
        assert!(caps.has_file_dialog());
        assert!(caps.has_tray_icon());

        assert!(caps.show_notification(SystemNotification::new("Hi", "Body")));
        assert_eq!(
            caps.pick_file(&FileDialogOptions::default()),
            Some(PathBuf::from("notes.txt"))
        );
        assert!(caps.update_tray(&TrayIconSpec::new()));
        assert!(caps.set_tray_tooltip(Some("Ready")));
        assert!(caps.set_tray_visible(true));
    }
}
