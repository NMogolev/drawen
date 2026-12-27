//! On-demand CPU, memory, and disk resource snapshots (no background polling).

use std::path::PathBuf;

use sysinfo::{CpuRefreshKind, Disks, MemoryRefreshKind, RefreshKind, System};

use crate::error::OsError;

/// Plain-data snapshot of one mounted filesystem / disk volume.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskSnapshot {
    /// Device or volume name.
    pub name: String,
    /// Mount point path.
    pub mount_point: PathBuf,
    /// Total capacity in bytes.
    pub total_bytes: u64,
    /// Currently available space in bytes.
    pub available_bytes: u64,
    /// Whether the OS reports the volume as removable.
    pub is_removable: bool,
}

/// Plain-data on-demand snapshot of host CPU, RAM, and disks.
#[derive(Clone, Debug, PartialEq)]
pub struct SystemInfoSnapshot {
    /// Number of logical CPU cores.
    pub cpu_count: usize,
    /// Aggregate CPU utilization percentage (`0.0..=100.0`).
    pub cpu_usage_percent: f32,
    /// Total installed RAM in bytes.
    pub total_memory_bytes: u64,
    /// Used RAM in bytes.
    pub used_memory_bytes: u64,
    /// Available RAM in bytes.
    pub available_memory_bytes: u64,
    /// Mounted disks reported by the OS.
    pub disks: Vec<DiskSnapshot>,
}

/// Contract for querying on-demand system resource snapshots.
pub trait SystemInfoProvider: Send + Sync {
    /// Captures a fresh [`SystemInfoSnapshot`].
    ///
    /// # Errors
    ///
    /// Returns [`OsError::Backend`] if the platform query fails.
    fn snapshot(&self) -> Result<SystemInfoSnapshot, OsError>;
}

/// Native [`SystemInfoProvider`] backed by `sysinfo`.
///
/// Allocates no background threads and performs no polling; each call to
/// [`SystemInfoProvider::snapshot`] queries the OS on demand.
#[derive(Clone, Copy, Debug, Default)]
pub struct NativeSystemInfo;

impl NativeSystemInfo {
    /// Creates a native on-demand system info provider.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl SystemInfoProvider for NativeSystemInfo {
    fn snapshot(&self) -> Result<SystemInfoSnapshot, OsError> {
        let mut sys = System::new_with_specifics(
            RefreshKind::nothing()
                .with_cpu(CpuRefreshKind::nothing().with_cpu_usage())
                .with_memory(MemoryRefreshKind::everything()),
        );
        sys.refresh_cpu_usage();
        sys.refresh_memory();

        let disks = Disks::new_with_refreshed_list()
            .iter()
            .map(|disk| DiskSnapshot {
                name: disk.name().to_string_lossy().into_owned(),
                mount_point: disk.mount_point().to_path_buf(),
                total_bytes: disk.total_space(),
                available_bytes: disk.available_space(),
                is_removable: disk.is_removable(),
            })
            .collect();

        Ok(SystemInfoSnapshot {
            cpu_count: sys.cpus().len(),
            cpu_usage_percent: sys.global_cpu_usage(),
            total_memory_bytes: sys.total_memory(),
            used_memory_bytes: sys.used_memory(),
            available_memory_bytes: sys.available_memory(),
            disks,
        })
    }
}

/// Headless in-memory [`SystemInfoProvider`] for tests.
#[derive(Clone, Debug)]
pub struct MemorySystemInfo {
    snapshot: SystemInfoSnapshot,
}

impl MemorySystemInfo {
    /// Creates a mock provider that returns `snapshot`.
    #[must_use]
    pub const fn new(snapshot: SystemInfoSnapshot) -> Self {
        Self { snapshot }
    }
}

impl SystemInfoProvider for MemorySystemInfo {
    fn snapshot(&self) -> Result<SystemInfoSnapshot, OsError> {
        Ok(self.snapshot.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_system_info_returns_configured_snapshot() {
        let expected = SystemInfoSnapshot {
            cpu_count: 8,
            cpu_usage_percent: 12.5,
            total_memory_bytes: 16 * 1024 * 1024 * 1024,
            used_memory_bytes: 4 * 1024 * 1024 * 1024,
            available_memory_bytes: 12 * 1024 * 1024 * 1024,
            disks: vec![DiskSnapshot {
                name: "nvme0n1p1".into(),
                mount_point: PathBuf::from("/"),
                total_bytes: 500_000_000_000,
                available_bytes: 250_000_000_000,
                is_removable: false,
            }],
        };
        let provider = MemorySystemInfo::new(expected.clone());
        assert_eq!(provider.snapshot().expect("snapshot"), expected);
    }

    #[test]
    fn native_system_info_queries_host_on_demand() {
        let snap = NativeSystemInfo::new().snapshot().expect("snapshot");
        assert!(snap.cpu_count >= 1);
        assert!(snap.total_memory_bytes > 0);
    }
}
