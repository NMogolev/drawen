//! Sleep / display-blanking inhibition (RAII [`SleepInhibitor`]) and on-demand
//! power/battery status snapshots.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use crate::error::OsError;

/// Which power-saving transitions a [`SleepInhibitor`] suppresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InhibitMode {
    /// Prevent the display from turning off or dimming (for video playback or
    /// presentations).
    pub display: bool,
    /// Prevent system idle sleep.
    pub idle: bool,
    /// Prevent automatic system suspend.
    pub sleep: bool,
}

impl InhibitMode {
    /// Keeps display and system awake (suitable for media playback).
    #[must_use]
    pub const fn presentation() -> Self {
        Self {
            display: true,
            idle: true,
            sleep: true,
        }
    }

    /// Keeps the CPU awake while allowing the display to turn off (suitable for
    /// exports, builds, or downloads).
    #[must_use]
    pub const fn background_task() -> Self {
        Self {
            display: false,
            idle: true,
            sleep: true,
        }
    }
}

/// Human-readable reason shown in OS power-management diagnostics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InhibitReason {
    /// Application name requesting the lock.
    pub app_name: String,
    /// Short explanation (for example `"Playing video"`).
    pub reason: String,
}

impl InhibitReason {
    /// Creates a new inhibition reason.
    #[must_use]
    pub fn new(app_name: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            app_name: app_name.into(),
            reason: reason.into(),
        }
    }
}

/// Active power source of the host machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerSource {
    /// Running on mains / AC power.
    Ac,
    /// Running on battery power.
    Battery,
    /// Power source could not be determined.
    Unknown,
}

/// Battery charge state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatteryState {
    /// Battery is actively charging.
    Charging,
    /// Battery is discharging.
    Discharging,
    /// Battery is full.
    Full,
    /// Battery is present but neither charging nor discharging.
    NotCharging,
    /// No battery detected or state unavailable.
    Unknown,
}

/// Plain-data on-demand snapshot of host power and battery status.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PowerStatus {
    /// Current power source.
    pub source: PowerSource,
    /// Battery charge percentage in `0.0..=100.0`, when a battery is present.
    pub battery_percent: Option<f32>,
    /// Current battery charge state.
    pub battery_state: BatteryState,
}

impl Default for PowerStatus {
    fn default() -> Self {
        Self {
            source: PowerSource::Unknown,
            battery_percent: None,
            battery_state: BatteryState::Unknown,
        }
    }
}

enum InhibitorInner {
    Native(keepawake::KeepAwake),
    Memory(Arc<AtomicUsize>),
}

/// RAII token that inhibits display blanking or system sleep until dropped.
pub struct SleepInhibitor {
    inner: Option<InhibitorInner>,
}

impl std::fmt::Debug for SleepInhibitor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SleepInhibitor")
            .field("active", &self.inner.is_some())
            .finish()
    }
}

impl Drop for SleepInhibitor {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.take() {
            match inner {
                InhibitorInner::Native(guard) => drop(guard),
                InhibitorInner::Memory(counter) => {
                    counter.fetch_sub(1, Ordering::AcqRel);
                }
            }
        }
    }
}

/// Contract for sleep inhibition and on-demand power status queries.
pub trait PowerService: Send + Sync {
    /// Acquires a [`SleepInhibitor`] for the requested `mode` and `reason`.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::Backend`] if the OS power-management service rejects
    /// the request.
    fn inhibit(
        &self,
        mode: InhibitMode,
        reason: &InhibitReason,
    ) -> Result<SleepInhibitor, OsError>;

    /// Reads an on-demand [`PowerStatus`] snapshot without background polling.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::Io`] or [`OsError::Backend`] if querying fails.
    fn power_status(&self) -> Result<PowerStatus, OsError>;
}

/// Native [`PowerService`] backed by `keepawake` and platform power supply
/// inspection.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemPowerService;

impl SystemPowerService {
    /// Creates a native power service.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl PowerService for SystemPowerService {
    fn inhibit(
        &self,
        mode: InhibitMode,
        reason: &InhibitReason,
    ) -> Result<SleepInhibitor, OsError> {
        let guard = keepawake::Builder::default()
            .display(mode.display)
            .idle(mode.idle)
            .sleep(mode.sleep)
            .app_name(&reason.app_name)
            .reason(&reason.reason)
            .create()
            .map_err(|err| OsError::Backend(err.to_string()))?;
        Ok(SleepInhibitor {
            inner: Some(InhibitorInner::Native(guard)),
        })
    }

    fn power_status(&self) -> Result<PowerStatus, OsError> {
        #[cfg(target_os = "linux")]
        {
            Ok(read_linux_power_status())
        }
        #[cfg(not(target_os = "linux"))]
        {
            Ok(PowerStatus::default())
        }
    }
}

#[cfg(target_os = "linux")]
fn read_linux_power_status() -> PowerStatus {
    let base = std::path::Path::new("/sys/class/power_supply");
    let Ok(entries) = std::fs::read_dir(base) else {
        return PowerStatus::default();
    };

    let mut ac_online = None;
    let mut battery_percent = None;
    let mut battery_state = BatteryState::Unknown;

    for entry in entries.flatten() {
        let path = entry.path();
        let kind = std::fs::read_to_string(path.join("type"))
            .ok()
            .map(|s| s.trim().to_owned());
        match kind.as_deref() {
            Some("Mains") => {
                if let Ok(online) = std::fs::read_to_string(path.join("online")) {
                    ac_online = Some(online.trim() == "1");
                }
            }
            Some("Battery") => {
                if let Ok(cap) = std::fs::read_to_string(path.join("capacity"))
                    && let Ok(pct) = cap.trim().parse::<f32>()
                {
                    battery_percent = Some(pct.clamp(0.0, 100.0));
                }
                if let Ok(status) = std::fs::read_to_string(path.join("status")) {
                    battery_state = match status.trim() {
                        "Charging" => BatteryState::Charging,
                        "Discharging" => BatteryState::Discharging,
                        "Full" => BatteryState::Full,
                        "Not charging" => BatteryState::NotCharging,
                        _ => BatteryState::Unknown,
                    };
                }
            }
            _ => {}
        }
    }

    let source = match ac_online {
        Some(true) => PowerSource::Ac,
        Some(false) => PowerSource::Battery,
        None => match battery_state {
            BatteryState::Discharging => PowerSource::Battery,
            BatteryState::Charging | BatteryState::Full => PowerSource::Ac,
            BatteryState::NotCharging | BatteryState::Unknown => PowerSource::Unknown,
        },
    };

    PowerStatus {
        source,
        battery_percent,
        battery_state,
    }
}

/// Headless in-memory [`PowerService`] for tests.
///
/// Tracks the count of live [`SleepInhibitor`] tokens (incremented on
/// [`PowerService::inhibit`], decremented on [`Drop`]) and returns a
/// configurable [`PowerStatus`].
#[derive(Clone, Debug, Default)]
pub struct MemoryPowerService {
    active: Arc<AtomicUsize>,
    status: Arc<Mutex<PowerStatus>>,
}

impl MemoryPowerService {
    /// Creates a new in-memory power service with [`PowerStatus::default`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the [`PowerStatus`] returned by [`PowerService::power_status`].
    pub fn set_status(&self, status: PowerStatus) {
        if let Ok(mut guard) = self.status.lock() {
            *guard = status;
        }
    }

    /// Returns the number of currently active [`SleepInhibitor`] guards.
    #[must_use]
    pub fn active_inhibitors(&self) -> usize {
        self.active.load(Ordering::Acquire)
    }
}

impl PowerService for MemoryPowerService {
    fn inhibit(
        &self,
        _mode: InhibitMode,
        _reason: &InhibitReason,
    ) -> Result<SleepInhibitor, OsError> {
        self.active.fetch_add(1, Ordering::AcqRel);
        Ok(SleepInhibitor {
            inner: Some(InhibitorInner::Memory(Arc::clone(&self.active))),
        })
    }

    fn power_status(&self) -> Result<PowerStatus, OsError> {
        let status = self
            .status
            .lock()
            .map_or_else(|_| PowerStatus::default(), |guard| *guard);
        Ok(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_power_service_tracks_raii_inhibitors_and_status() {
        let svc = MemoryPowerService::new();
        svc.set_status(PowerStatus {
            source: PowerSource::Battery,
            battery_percent: Some(74.0),
            battery_state: BatteryState::Discharging,
        });
        assert_eq!(svc.active_inhibitors(), 0);

        {
            let _guard = svc
                .inhibit(
                    InhibitMode::presentation(),
                    &InhibitReason::new("Drawen", "Video playback"),
                )
                .expect("inhibit");
            assert_eq!(svc.active_inhibitors(), 1);
        }
        assert_eq!(svc.active_inhibitors(), 0);

        let status = svc.power_status().expect("status");
        assert_eq!(status.source, PowerSource::Battery);
        assert_eq!(status.battery_percent, Some(74.0));
    }
}
