//! Platform-selected DCHU transport.
//! - Windows: official `InsydeDCHU.dll` (full hardware access)
//! - Linux: `clevo-cc` DKMS kernel driver sysfs bridge
//! - macOS / other: offline UI-only transport (no EC hardware channel)

#[allow(dead_code)]
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
pub use crate::win_dchu::DchuTransport;
#[cfg(target_os = "linux")]
pub use crate::linux_dchu::DchuTransport;
#[cfg(not(any(windows, target_os = "linux")))]
pub use crate::offline_dchu::DchuTransport;
