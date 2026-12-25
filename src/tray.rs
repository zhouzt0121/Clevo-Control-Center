//! Platform tray selector: Win32 tray on Windows, no-op stub elsewhere.

#[cfg(windows)]
#[path = "tray_win.rs"]
mod imp;
#[cfg(not(windows))]
#[path = "tray_unix.rs"]
mod imp;

pub use imp::*;
