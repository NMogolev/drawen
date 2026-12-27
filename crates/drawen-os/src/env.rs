//! Plain-data OS, architecture, locale, and desktop session metadata.

/// Operating system family.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OsKind {
    /// Linux.
    Linux,
    /// macOS.
    MacOs,
    /// Microsoft Windows.
    Windows,
    /// Any other target OS reported by `std::env::consts::OS`.
    Other(String),
}

impl OsKind {
    /// Detects the compiled target OS.
    #[must_use]
    pub fn current() -> Self {
        match std::env::consts::OS {
            "linux" => Self::Linux,
            "macos" => Self::MacOs,
            "windows" => Self::Windows,
            other => Self::Other(other.to_owned()),
        }
    }
}

/// CPU architecture family.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Arch {
    /// 64-bit x86 (`x86_64`).
    X86_64,
    /// 64-bit ARM (`aarch64`).
    Aarch64,
    /// 32-bit x86 (`x86`).
    X86,
    /// Any other architecture reported by `std::env::consts::ARCH`.
    Other(String),
}

impl Arch {
    /// Detects the compiled target CPU architecture.
    #[must_use]
    pub fn current() -> Self {
        match std::env::consts::ARCH {
            "x86_64" => Self::X86_64,
            "aarch64" => Self::Aarch64,
            "x86" => Self::X86,
            other => Self::Other(other.to_owned()),
        }
    }
}

/// Pure-data snapshot of host operating-system metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemEnvSnapshot {
    /// Operating system family.
    pub os: OsKind,
    /// CPU architecture family.
    pub arch: Arch,
    /// Active locale tag (for example `"en_US.UTF-8"` or `"ru_RU.UTF-8"`).
    pub locale: Option<String>,
    /// Host name, when available from the environment or `/etc/hostname`.
    pub hostname: Option<String>,
    /// Desktop environment identifier (for example `"Hyprland"`, `"GNOME"`).
    pub desktop: Option<String>,
    /// `true` when running inside a Wayland session on Unix.
    pub is_wayland: bool,
}

/// Contract for querying host OS metadata (mockable in headless tests).
pub trait SystemEnv: Send + Sync {
    /// Captures a snapshot of host environment metadata.
    fn snapshot(&self) -> SystemEnvSnapshot;
}

/// Native [`SystemEnv`] reading `std::env::consts` and standard environment
/// variables without spawning subprocesses.
#[derive(Clone, Copy, Debug, Default)]
pub struct NativeSystemEnv;

impl NativeSystemEnv {
    /// Creates a native environment provider.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl SystemEnv for NativeSystemEnv {
    fn snapshot(&self) -> SystemEnvSnapshot {
        let locale = non_empty_env("LC_ALL")
            .or_else(|| non_empty_env("LC_MESSAGES"))
            .or_else(|| non_empty_env("LANG"));
        let desktop = non_empty_env("XDG_CURRENT_DESKTOP")
            .or_else(|| non_empty_env("DESKTOP_SESSION"));
        let is_wayland = non_empty_env("WAYLAND_DISPLAY").is_some()
            || non_empty_env("XDG_SESSION_TYPE")
                .is_some_and(|v| v.eq_ignore_ascii_case("wayland"));
        let hostname = non_empty_env("HOSTNAME")
            .or_else(|| non_empty_env("COMPUTERNAME"))
            .or_else(|| {
                std::fs::read_to_string("/etc/hostname")
                    .ok()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
            });

        SystemEnvSnapshot {
            os: OsKind::current(),
            arch: Arch::current(),
            locale,
            hostname,
            desktop,
            is_wayland,
        }
    }
}

/// In-memory [`SystemEnv`] returning a caller-supplied [`SystemEnvSnapshot`].
#[derive(Clone, Debug)]
pub struct MemorySystemEnv {
    snapshot: SystemEnvSnapshot,
}

impl MemorySystemEnv {
    /// Creates a mock environment returning `snapshot`.
    #[must_use]
    pub const fn new(snapshot: SystemEnvSnapshot) -> Self {
        Self { snapshot }
    }
}

impl SystemEnv for MemorySystemEnv {
    fn snapshot(&self) -> SystemEnvSnapshot {
        self.snapshot.clone()
    }
}

fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_system_env_returns_configured_snapshot() {
        let expected = SystemEnvSnapshot {
            os: OsKind::Linux,
            arch: Arch::X86_64,
            locale: Some("en_US.UTF-8".into()),
            hostname: Some("workstation".into()),
            desktop: Some("Hyprland".into()),
            is_wayland: true,
        };
        let env = MemorySystemEnv::new(expected.clone());
        assert_eq!(env.snapshot(), expected);
    }

    #[test]
    fn native_system_env_matches_compiled_target() {
        let snap = NativeSystemEnv::new().snapshot();
        assert_eq!(snap.os, OsKind::current());
        assert_eq!(snap.arch, Arch::current());
    }
}
