//! Standard layout and control widgets for Drawen.
//!
//! The crate provides layout primitives (`Row`, `Column`, `Stack`, `Padding`,
//! `SizedBox`, `Align`, `Grid`, `Wrap`, `Center`, `AspectRatio`, `Spacer`), input
//! controls, selection and token editing (`MultiSelect`, `Chip`, `TagInput`),
//! date and time pickers (`DatePicker`, `TimePicker`, `DateRangePicker`), color
//! and rating editors (`ColorPicker`, `ColorSwatch`, `Rating`), a debounced
//! search field (`SearchField`), text and media views, navigation chrome
//! (`Sidebar`, `NavigationRail`, `NavigationSplitView`, `Breadcrumbs`,
//! `Pagination`), step progress (`Stepper`, `Wizard`), data-driven virtual
//! lists and tables, tooling surfaces (`TreeTable`, `PropertyGrid`/`Inspector`,
//! `LogView`/`ConsoleView`, `DiffView`, `MarkdownView`, `CodeView`), analytics
//! charts (`Plot`, `Sparkline`, `BarChart`,
//! `Histogram`, `PieChart`, `Legend`, `Gauge`, `RadialProgress`, `Heatmap`,
//! `CalendarHeatmap`), custom paint (`Canvas`/`CustomPaint`), vector icons
//! (`Icon`), decorative backgrounds
//! (`Background`), forms (`Form`, `FormField`), floating menus
//! (`ContextMenu`), edge-anchored overlays (`Drawer`, `BottomSheet`), docking,
//! a bottom status line (`StatusBar`), and semantic status widgets
//! (`EmptyState`, `ErrorState`). Every widget implements
//! [`Widget`](drawen_ui::Widget) and resolves its visual values from the runtime
//! theme or a DSS stylesheet.
//!
//! Interactive widgets expose typed signals. For example, [`Button::activated`]
//! returns a `Signal<()>` whose subscription fires after a completed click or
//! keyboard activation. Time-driven signals such as [`SearchField::debounced`]
//! are queued during animation ticks and flushed at frame boundaries through
//! [`Widget::deliver_deferred`](drawen_ui::Widget::deliver_deferred), never
//! during display-list recording.
//!
//! The `media` feature enables `Video`, `AudioPlayer`, `AnimatedImage`,
//! `PaleoSession`, and the shared media contracts. The `audio` feature
//! additionally enables `AudioPaleoSession` and links the `cpal` output backend.
//! The `cubex` feature enables [`CubeXView`], a software 3D scene surface.

mod accordion;
mod alert;
mod align;
#[cfg(feature = "media")]
mod animated_image;
mod arc;
mod aspect_ratio;
#[cfg(feature = "media")]
mod audio_player;
#[cfg(feature = "audio")]
mod audio_session;
mod autocomplete;
mod avatar;
mod background;
mod badge;
mod bar_chart;
mod box_widget;
mod breadcrumbs;
mod button;
mod calendar;
mod calendar_heatmap;
mod canvas;
mod card;
mod center;
mod checkbox;
mod chip;
mod code_view;
mod color_picker;
mod color_swatch;
mod command_palette;
mod context_menu;
mod copy_button;
#[cfg(feature = "cubex")]
mod cubex_view;
mod date_picker;
mod date_range_picker;
mod dialog;
mod diff_view;
mod divider;
mod dock_area;
mod drawer;
mod drop_zone;
mod dropdown;
mod expander;
mod flexible;
mod floating_host;
mod form;
mod gauge;
mod glass;
mod glyphs;
mod gradient_editor;
mod grid;
mod heatmap;
mod histogram;
mod icon;
mod image;
mod image_viewer;
mod json_view;
mod kbd;
mod keybind_input;
mod knob;
mod legend;
mod list_view;
mod log_view;
mod markdown_view;
mod masonry;
#[cfg(feature = "media")]
mod media;
mod menu;
mod menu_bar;
mod meter;
mod minimap;
mod modal;
mod multi_select;
mod navigation;
mod node_graph;
mod number_input;
mod padding;
mod pagination;
#[cfg(feature = "media")]
mod paleo_session;
mod password_field;
mod pie_chart;
mod pin_input;
#[cfg(feature = "media")]
mod player;
mod plot;
mod popover;
mod progress_bar;
mod property_grid;
mod qr_code;
mod radial_progress;
mod radio_button;
mod range_slider;
mod rating;
mod reorderable_list;
mod row_focus;
mod scroll_view;
mod search_field;
mod segmented_control;
mod sized_box;
mod skeleton;
mod slider;
mod spacer;
mod sparkline;
mod spinner;
mod split_button;
mod splitter;
mod stack;
mod status;
mod status_bar;
mod stepper;
mod switch;
mod tab_bar;
mod tab_strip;
mod tag_input;
mod terminal;
mod text;
mod text_edit;
mod text_editor;
mod text_field;
mod time_picker;
mod timeline;
mod title_bar;
mod toast;
mod toolbar;
mod tooltip;
mod tree_table;
mod tree_view;
mod value_control;
#[cfg(feature = "media")]
mod video;
#[cfg(feature = "media")]
mod video_ffmpeg;
mod virtual_list;
mod visibility;
mod waveform;
mod window_frame;
mod wrap;

pub use accordion::Accordion;
pub use alert::{Alert, AlertTone};
pub use align::{Align, Alignment};
#[cfg(feature = "media")]
pub use animated_image::{AnimatedImage, AnimationFrame, GifDecodeError};
pub use aspect_ratio::AspectRatio;
#[cfg(feature = "media")]
pub use audio_player::AudioPlayer;
#[cfg(feature = "audio")]
pub use audio_session::AudioPaleoSession;
pub use autocomplete::{Autocomplete, AutocompletePopup};
pub use avatar::{Avatar, AvatarStatus};
pub use background::{Background, BackgroundCacheStats, GradientStop, PatternKind};
pub use badge::{Badge, BadgeTone};
pub use bar_chart::{Bar, BarChart, BarChartHandle};
pub use box_widget::Box;
pub use breadcrumbs::{BreadcrumbItem, Breadcrumbs};
pub use button::{Button, ButtonStyle};
pub use calendar::{Calendar, CalendarEvent, MonthView};
pub use calendar_heatmap::{CalendarHeatmap, CalendarHeatmapHandle};
pub use canvas::Canvas;
pub use card::{Card, CardStyle};
pub use center::Center;
pub use checkbox::Checkbox;
pub use chip::Chip;
pub use code_view::{CodeLanguage, CodeView, CodeViewHandle};
pub use color_picker::{ColorPicker, ColorPickerCacheStats};
pub use color_swatch::ColorSwatch;
pub use command_palette::{CommandPalette, PaletteCommand};
pub use context_menu::ContextMenu;
pub use copy_button::CopyButton;
#[cfg(feature = "cubex")]
pub use cubex_view::CubeXView;
pub use date_picker::{Date, DatePicker};
pub use date_range_picker::DateRangePicker;
pub use dialog::Dialog;
pub use diff_view::{DiffKind, DiffMode, DiffStats, DiffView, DiffViewHandle};
pub use divider::{Divider, DividerAxis};
pub use dock_area::{
    DockArea, DockAreaError, DockChange, DockItem, DockTarget, PanelMeta, TabTextCacheStats,
};
pub use drawer::{BottomSheet, Drawer, DrawerEdge, DrawerHandle};
pub use drop_zone::{DropZone, FileDropArea};
pub use dropdown::{Dropdown, DropdownPopup};
pub use expander::Expander;
pub use flexible::Flexible;
pub use floating_host::{FloatingChange, FloatingHost};
pub use form::{Form, FormField};
pub use gauge::{Gauge, GaugeCacheStats};
pub use gradient_editor::GradientEditor;
pub use grid::Grid;
pub use heatmap::{Heatmap, HeatmapHandle};
pub use histogram::{Histogram, HistogramBin, HistogramHandle};
pub use icon::{Icon, IconName};
pub use image::{Image, ImageFit};
pub use image_viewer::ImageViewer;
pub use json_view::{JsonView, StructuredTree, StructuredValue};
pub use kbd::{Kbd, ShortcutBadge};
pub use keybind_input::{Keybind, KeybindInput, ShortcutRecorder};
pub use knob::{Knob, RotaryDial};
pub use legend::{Legend, LegendHandle, LegendItem};
pub use list_view::ListView;
pub use log_view::{ConsoleView, LogEntry, LogLevel, LogView, LogViewHandle};
pub use markdown_view::{MarkdownCacheStats, MarkdownView, MarkdownViewHandle};
pub use masonry::Masonry;
#[cfg(feature = "media")]
pub use media::{
    MediaClock, MediaError, MediaFrame, MediaFrameScheduler, MediaMetadata, MediaSession,
    MediaState, MediaUpdate, VideoMetadata,
};
pub use menu::{Menu, MenuEntry};
pub use menu_bar::MenuBar;
pub use meter::{LevelBar, Meter, MeterStyle};
pub use minimap::{MiniMap, MiniMapBand};
pub use modal::{Modal, ModalHandle};
pub use multi_select::MultiSelect;
pub use navigation::{NavigationItem, NavigationRail, NavigationSplitView, Sidebar};
pub use node_graph::{FlowView, GraphEdge, GraphNode, GraphPort, NodeGraph, PortKind};
pub use number_input::NumberInput;
pub use padding::Padding;
pub use pagination::Pagination;
#[cfg(feature = "media")]
pub use paleo_session::PaleoSession;
pub use password_field::{PasswordField, PasswordStrength};
pub use pie_chart::{PieChart, PieChartCacheStats, PieChartHandle, Slice};
pub use pin_input::{OtpInput, PinInput};
#[cfg(feature = "media")]
pub use player::{
    AudioControls, AudioPlayerLayout, PlayerBehavior, PlayerTheme, PlayerTimeDisplay, RepeatMode,
    VideoControls,
};
pub use plot::{Plot, PlotHandle, PlotSeries, PlotView};
pub use popover::{Popover, PopoverTrigger};
pub use progress_bar::ProgressBar;
pub use property_grid::{
    Inspector, PropertyEntry, PropertyGrid, PropertyGridHandle, PropertyValue,
};
pub use qr_code::{QrCode, QrFinderStyle, QrMatrix, QrModuleShape};
pub use radial_progress::{RadialProgress, RadialProgressCacheStats};
pub use radio_button::{RadioButton, RadioGroup};
pub use range_slider::RangeSlider;
pub use rating::{Rating, RatingCacheStats};
pub use reorderable_list::ReorderableList;
pub use scroll_view::{ScrollAxis, ScrollView};
pub use search_field::SearchField;
pub use segmented_control::SegmentedControl;
pub use sized_box::SizedBox;
pub use skeleton::Skeleton;
pub use slider::Slider;
pub use spacer::Spacer;
pub use sparkline::{Sparkline, SparklineHandle};
pub use spinner::Spinner;
pub use split_button::SplitButton;
pub use splitter::{SplitAxis, Splitter};
pub use stack::Stack;
pub use status::{EmptyState, ErrorState};
pub use status_bar::StatusBar;
pub use stepper::{Stepper, StepperOrientation, StepperStep, Wizard, WizardHandle};
pub use switch::Switch;
pub use tab_bar::TabBar;
pub use tag_input::TagInput;
pub use terminal::{PtyView, Terminal, TerminalCell, TerminalHandle};
pub use text::{Text, TextLink, TextRole};
pub use text_edit::TextEdit;
pub use text_field::TextField;
pub use time_picker::{Time, TimePicker};
pub use timeline::{Timeline, TimelineItem, TimelineOrientation, TimelineStatus};
pub use title_bar::{TitleBar, TitleBarStyle, WindowChromeState, WindowControl};
pub use toast::{Toast, ToastCorner, ToastHandle, ToastHost, ToastTone};
pub use toolbar::Toolbar;
pub use tooltip::Tooltip;
pub use tree_table::{TreeTable, TreeTableHandle, TreeTableRow};
pub use tree_view::{TreeNode, TreeView};
#[cfg(feature = "media")]
pub use video::Video;
#[cfg(feature = "media")]
pub use video_ffmpeg::{FfmpegConfig, VideoError};

/// Compatibility name for the video player widget.
///
/// [`Video`] is both the presentation surface and the configurable video
/// player. The alias makes that role explicit in application code.
#[cfg(feature = "media")]
pub type VideoPlayer = Video;
pub use visibility::{Show, Switcher, Visibility};
pub use virtual_list::{
    Column, SelectionMode, SelectionModel, SortDirection, TableSort, VirtualDataSource,
    VirtualList, VirtualListHandle, VirtualTable, VirtualTableSource,
};
pub use waveform::{Waveform, WaveformHandle};
pub use window_frame::WindowFrame;
pub use wrap::Wrap;

/// A single-child surface container.
///
/// This is an alias for [`Box`]. Both names describe the same widget and have
/// the same API.
pub type Container = Box;

/// Compatibility alias for [`TextField`].
pub type TextInput = TextField;

/// Compatibility alias for [`Dropdown`].
pub type ComboBox = Dropdown;

/// A [`Canvas`] used to paint behind a child, the classic `CustomPaint` pattern.
///
/// Both names describe the same widget: append a child to paint on top of the
/// canvas graphics, or leave it bare for a sized drawing surface.
pub type CustomPaint = Canvas;
