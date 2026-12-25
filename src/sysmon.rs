//! Platform telemetry selector (`sysmon_win` on Windows, `sysmon_unix` on Linux/macOS).

#[cfg(windows)]
#[path = "sysmon_win.rs"]
mod imp;
#[cfg(not(windows))]
#[path = "sysmon_unix.rs"]
mod imp;

pub use imp::*;
