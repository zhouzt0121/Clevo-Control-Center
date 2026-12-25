//! Native open/save dialogs on Linux (zenity / kdialog) and macOS (osascript) without extra crates.

use std::path::PathBuf;
use std::process::Command;

#[cfg(target_os = "linux")]
fn zenity_or_kdialog(args_zenity: &[&str], args_kdialog: &[&str]) -> Option<PathBuf> {
    if let Ok(out) = Command::new("zenity").args(args_zenity).output() {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !s.is_empty() {
                return Some(PathBuf::from(s));
            }
        }
        return None;
    }
    if let Ok(out) = Command::new("kdialog").args(args_kdialog).output() {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !s.is_empty() {
                return Some(PathBuf::from(s));
            }
        }
    }
    None
}

pub fn save_curves_dialog() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("osascript")
            .args(["-e", "POSIX path of (choose file name with prompt \"导出风扇曲线\" default name \"clevo_fan_curves.json\")"])
            .output()
            .ok()?;
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            return if s.is_empty() { None } else { Some(PathBuf::from(s)) };
        }
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        zenity_or_kdialog(
            &[
            "--file-selection",
            "--save",
            "--confirm-overwrite",
            "--title=导出风扇曲线",
            "--filename=/tmp/clevo_fan_curves.json",
            "--file-filter=*.json",
        ],
            &["--getsavefilename", "/tmp/clevo_fan_curves.json", "*.json"],
        )
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

pub fn open_curves_dialog() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("osascript")
            .args(["-e", "POSIX path of (choose file with prompt \"选择风扇曲线 JSON 文件\")"])
            .output()
            .ok()?;
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            return if s.is_empty() { None } else { Some(PathBuf::from(s)) };
        }
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        zenity_or_kdialog(
            &["--file-selection", "--title=导入风扇曲线", "--file-filter=*.json"],
            &["--getopenfilename", "/tmp", "*.json"],
        )
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}
