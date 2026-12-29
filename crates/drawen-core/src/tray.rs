//! System tray icon and application menu contracts.
//!
//! These types describe OS-level tray icons and native menu trees without
//! coupling application code to a platform crate. Applications configure a
//! tray icon through a [`TrayIcon`] installed by the platform adapter
//! (`WindowApplication::attach_tray_icon`) and receive clicks and menu item
//! activations back as [`TrayEvent`] values. Headless tests can use
//! [`MemoryTrayIcon`] or [`NoopTrayIcon`].

use std::path::{Path, PathBuf};

/// One entry inside an [`AppMenu`].
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum AppMenuItem {
    /// A clickable item identified by an application-defined `id`.
    Item {
        /// Stable identifier returned in [`TrayEvent::MenuItemActivated`].
        id: String,
        /// Display label shown to the user.
        label: String,
        /// Whether the item can be activated.
        enabled: bool,
        /// Optional checkmark state for toggle items.
        checked: Option<bool>,
        /// Optional display shortcut hint (for example `"Ctrl+Q"`).
        shortcut: Option<String>,
    },
    /// A horizontal divider between groups of items.
    Separator,
    /// A nested submenu containing child items.
    Submenu {
        /// Display label for the submenu.
        label: String,
        /// Whether the submenu is enabled.
        enabled: bool,
        /// Child menu entries in display order.
        items: Vec<AppMenuItem>,
    },
}

impl AppMenuItem {
    /// Creates an enabled clickable menu item.
    #[must_use]
    pub fn item(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self::Item {
            id: id.into(),
            label: label.into(),
            enabled: true,
            checked: None,
            shortcut: None,
        }
    }

    /// Creates a visual separator line.
    #[must_use]
    pub const fn separator() -> Self {
        Self::Separator
    }

    /// Creates an enabled nested submenu.
    #[must_use]
    pub fn submenu(label: impl Into<String>, items: impl IntoIterator<Item = AppMenuItem>) -> Self {
        Self::Submenu {
            label: label.into(),
            enabled: true,
            items: items.into_iter().collect(),
        }
    }

    /// Sets whether this item or submenu is enabled.
    #[must_use]
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        match &mut self {
            Self::Item { enabled: flag, .. } | Self::Submenu { enabled: flag, .. } => {
                *flag = enabled;
            }
            Self::Separator => {}
        }
        self
    }

    /// Sets the checkmark state for a clickable item.
    #[must_use]
    pub fn with_checked(mut self, checked: bool) -> Self {
        if let Self::Item { checked: flag, .. } = &mut self {
            *flag = Some(checked);
        }
        self
    }

    /// Sets an optional keyboard shortcut hint for a clickable item.
    #[must_use]
    pub fn with_shortcut(mut self, shortcut: impl Into<String>) -> Self {
        if let Self::Item { shortcut: slot, .. } = &mut self {
            *slot = Some(shortcut.into());
        }
        self
    }

    /// Returns the item identifier, if this is a clickable item.
    #[must_use]
    pub fn id(&self) -> Option<&str> {
        match self {
            Self::Item { id, .. } => Some(id.as_str()),
            Self::Separator | Self::Submenu { .. } => None,
        }
    }

    /// Returns whether this entry is a separator.
    #[must_use]
    pub const fn is_separator(&self) -> bool {
        matches!(self, Self::Separator)
    }
}

/// A hierarchical menu suitable for a system tray icon or native app menu.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AppMenu {
    items: Vec<AppMenuItem>,
}

impl AppMenu {
    /// Creates an empty menu.
    #[must_use]
    pub const fn new() -> Self {
        Self { items: Vec::new() }
    }

    /// Appends one entry and returns the updated menu.
    #[must_use]
    pub fn with_item(mut self, item: AppMenuItem) -> Self {
        self.items.push(item);
        self
    }

    /// Appends multiple entries and returns the updated menu.
    #[must_use]
    pub fn with_items(mut self, items: impl IntoIterator<Item = AppMenuItem>) -> Self {
        self.items.extend(items);
        self
    }

    /// Returns the top-level entries in display order.
    #[must_use]
    pub fn items(&self) -> &[AppMenuItem] {
        &self.items
    }

    /// Returns whether this menu has no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// Declarative description of an OS system tray icon.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrayIconSpec {
    title: Option<String>,
    tooltip: Option<String>,
    icon: Option<PathBuf>,
    menu: Option<AppMenu>,
    visible: bool,
}

impl TrayIconSpec {
    /// Creates a visible tray icon specification with no icon, title, or menu.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            title: None,
            tooltip: None,
            icon: None,
            menu: None,
            visible: true,
        }
    }

    /// Sets the short text title shown next to the icon where supported.
    #[must_use]
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Sets the hover tooltip text.
    #[must_use]
    pub fn with_tooltip(mut self, tooltip: impl Into<String>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    /// Sets the path to an icon image file.
    #[must_use]
    pub fn with_icon(mut self, icon: impl Into<PathBuf>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Attaches a context menu shown when the user interacts with the icon.
    #[must_use]
    pub fn with_menu(mut self, menu: AppMenu) -> Self {
        self.menu = Some(menu);
        self
    }

    /// Sets whether the tray icon is visible.
    #[must_use]
    pub const fn with_visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }

    /// Returns the short text title, if any.
    #[must_use]
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// Returns the tooltip text, if any.
    #[must_use]
    pub fn tooltip(&self) -> Option<&str> {
        self.tooltip.as_deref()
    }

    /// Returns the icon image path, if any.
    #[must_use]
    pub fn icon(&self) -> Option<&Path> {
        self.icon.as_deref()
    }

    /// Returns the attached context menu, if any.
    #[must_use]
    pub const fn menu(&self) -> Option<&AppMenu> {
        self.menu.as_ref()
    }

    /// Returns whether the icon should be visible.
    #[must_use]
    pub const fn is_visible(&self) -> bool {
        self.visible
    }
}

impl Default for TrayIconSpec {
    fn default() -> Self {
        Self::new()
    }
}

/// User interaction delivered from an OS system tray icon or its menu.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum TrayEvent {
    /// The user clicked the tray icon.
    Clicked,
    /// The user double-clicked the tray icon.
    DoubleClicked,
    /// The user activated an [`AppMenuItem::Item`] with the given `id`.
    MenuItemActivated {
        /// Identifier of the activated menu item.
        id: String,
    },
}

/// A capability for managing an OS system tray icon and its context menu.
pub trait TrayIcon {
    /// Replaces the tray icon's full configuration.
    fn update(&mut self, spec: &TrayIconSpec);

    /// Updates only the hover tooltip text.
    fn set_tooltip(&mut self, tooltip: Option<&str>);

    /// Updates only the attached context menu.
    fn set_menu(&mut self, menu: Option<&AppMenu>);

    /// Shows or hides the tray icon.
    fn set_visible(&mut self, visible: bool);
}

impl TrayIcon for Box<dyn TrayIcon> {
    fn update(&mut self, spec: &TrayIconSpec) {
        (**self).update(spec);
    }

    fn set_tooltip(&mut self, tooltip: Option<&str>) {
        (**self).set_tooltip(tooltip);
    }

    fn set_menu(&mut self, menu: Option<&AppMenu>) {
        (**self).set_menu(menu);
    }

    fn set_visible(&mut self, visible: bool) {
        (**self).set_visible(visible);
    }
}

/// A tray icon implementation that ignores all updates.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NoopTrayIcon;

impl TrayIcon for NoopTrayIcon {
    fn update(&mut self, _spec: &TrayIconSpec) {}
    fn set_tooltip(&mut self, _tooltip: Option<&str>) {}
    fn set_menu(&mut self, _menu: Option<&AppMenu>) {}
    fn set_visible(&mut self, _visible: bool) {}
}

/// An in-memory tray icon useful for headless tests.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MemoryTrayIcon {
    spec: TrayIconSpec,
    updates: usize,
}

impl MemoryTrayIcon {
    /// Creates an empty in-memory tray icon.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            spec: TrayIconSpec::new(),
            updates: 0,
        }
    }

    /// Returns the most recent specification.
    #[must_use]
    pub const fn spec(&self) -> &TrayIconSpec {
        &self.spec
    }

    /// Returns how many times the tray icon has been updated.
    #[must_use]
    pub const fn updates(&self) -> usize {
        self.updates
    }
}

impl TrayIcon for MemoryTrayIcon {
    fn update(&mut self, spec: &TrayIconSpec) {
        self.spec = spec.clone();
        self.updates += 1;
    }

    fn set_tooltip(&mut self, tooltip: Option<&str>) {
        self.spec.tooltip = tooltip.map(str::to_owned);
        self.updates += 1;
    }

    fn set_menu(&mut self, menu: Option<&AppMenu>) {
        self.spec.menu = menu.cloned();
        self.updates += 1;
    }

    fn set_visible(&mut self, visible: bool) {
        self.spec.visible = visible;
        self.updates += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AppMenu, AppMenuItem, MemoryTrayIcon, NoopTrayIcon, TrayEvent, TrayIcon, TrayIconSpec,
    };

    #[test]
    fn menu_and_tray_spec_round_trip_through_memory_tray() {
        let menu = AppMenu::new()
            .with_item(AppMenuItem::item("open", "Open Window").with_shortcut("Ctrl+O"))
            .with_item(AppMenuItem::separator())
            .with_item(AppMenuItem::submenu(
                "View",
                [AppMenuItem::item("compact", "Compact Mode").with_checked(true)],
            ))
            .with_item(AppMenuItem::item("quit", "Quit").with_enabled(false));

        let spec = TrayIconSpec::new()
            .with_title("Drawen")
            .with_tooltip("Drawen is running")
            .with_menu(menu.clone());

        let mut tray = MemoryTrayIcon::new();
        tray.update(&spec);
        assert_eq!(tray.spec().title(), Some("Drawen"));
        assert_eq!(tray.spec().tooltip(), Some("Drawen is running"));
        assert_eq!(tray.spec().menu(), Some(&menu));
        assert!(tray.spec().is_visible());

        tray.set_tooltip(Some("Idle"));
        tray.set_visible(false);
        tray.set_menu(None);
        assert_eq!(tray.spec().tooltip(), Some("Idle"));
        assert!(!tray.spec().is_visible());
        assert!(tray.spec().menu().is_none());
        assert_eq!(tray.updates(), 4);

        assert_eq!(
            TrayEvent::MenuItemActivated {
                id: "open".to_owned()
            },
            TrayEvent::MenuItemActivated {
                id: "open".to_owned()
            }
        );
    }

    #[test]
    fn noop_tray_accepts_updates() {
        let mut tray: Box<dyn TrayIcon> = Box::new(NoopTrayIcon);
        tray.update(&TrayIconSpec::new());
        tray.set_tooltip(Some("test"));
        tray.set_menu(None);
        tray.set_visible(false);
    }
}
