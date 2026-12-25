//! Platform file dialog selector (comdlg32 on Windows; zenity/osascript elsewhere).

#[cfg(windows)]
#[path = "filedlg_win.rs"]
mod imp;
#[cfg(not(windows))]
#[path = "filedlg_unix.rs"]
mod imp;

pub use imp::*;
