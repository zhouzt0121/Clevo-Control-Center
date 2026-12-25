//! Linux transport bridging the `clevo-cc` DKMS kernel driver sysfs to the
//! DCHU command interface used by the shared Rust control center logic.
//!
//! The driver exposes raw command-12/13 dumps (`raw_status`, `raw_curve`) plus
//! high-level `fan_mode` / `perf_mode` / `capabilities` / `keyboard_rgb` nodes
//! under `/sys/kernel/clevo_cc`. When the driver is absent the app still starts
//! in UI-only mode with clearly disabled hardware controls.

use std::sync::Mutex;

const SYSFS: &str = "/sys/kernel/clevo_cc";

pub struct DchuTransport {
    pub dll_path: String,
    pub available: bool,
    lock: Mutex<()>,
}

fn read_sysfs(name: &str) -> Option<String> {
    std::fs::read_to_string(format!("{SYSFS}/{name}")).ok()
}

fn write_sysfs(name: &str, value: &str) -> bool {
    std::fs::write(format!("{SYSFS}/{name}"), value).is_ok()
}

fn parse_hex_dump(text: &str) -> Option<Vec<u8>> {
    let hex: String = text
        .lines()
        .filter(|l| !l.starts_with("len="))
        .collect::<Vec<_>>()
        .concat();
    if hex.len() < 2 || hex.len() % 2 != 0 {
        return None;
    }
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
        .collect()
}

fn fan_mode_name(v: u32) -> Option<&'static str> {
    match v {
        0 => Some("auto"),
        8 => Some("quiet"),
        1 => Some("max"),
        5 => Some("maxq"),
        6 => Some("custom"),
        _ => None,
    }
}

fn perf_mode_name(v: u32) -> Option<&'static str> {
    match v {
        0 => Some("quiet"),
        1 => Some("pwrsaving"),
        2 => Some("performance"),
        3 => Some("entertainment"),
        _ => None,
    }
}

#[allow(dead_code)]
impl DchuTransport {
    pub fn load() -> Result<Self, String> {
        let available = std::path::Path::new(SYSFS).join("fan_mode").exists();
        Ok(Self {
            dll_path: if available {
                format!("{SYSFS} (clevo-cc kernel driver)")
            } else {
                "Linux: 未检测到 clevo-cc 内核驱动（仅界面模式）".into()
            },
            available,
            lock: Mutex::new(()),
        })
    }

    pub fn is_available(&self) -> bool {
        self.available
    }

    pub fn has_ex(&self) -> bool {
        false
    }

    pub fn call_buffer(&self, command: i32, _payload: &[u8]) -> (i32, [u8; 256]) {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = [0u8; 256];
        let node = match command {
            12 => "raw_status",
            13 => "raw_curve",
            _ => return (0, out),
        };
        if let Some(bytes) = read_sysfs(node).and_then(|s| parse_hex_dump(&s)) {
            let n = bytes.len().min(256);
            out[..n].copy_from_slice(&bytes[..n]);
            return (command, out);
        }
        // Sensible synthetic command-13 defaults when the driver is missing.
        if command == 13 {
            out[0x0c] = 2;
            out[0x0e] = 0;
            out[0x0f] = 6;
            let default_curve = [(50u8, 8u8), (60, 27), (80, 70), (100, 100)];
            for base in [0x10usize, 0x18, 0x20] {
                for (i, (temp, duty)) in default_curve.iter().enumerate() {
                    out[base + 2 * i] = *temp;
                    out[base + 2 * i + 1] = *duty;
                }
            }
        }
        (command, out)
    }

    pub fn call_integer(&self, command: i32) -> u32 {
        read_sysfs("capabilities")
            .and_then(|text| {
                let prefix = format!("{command}=");
                text.lines()
                    .find(|l| l.starts_with(&prefix))
                    .and_then(|l| l.trim_start_matches(&prefix).trim().strip_prefix("0x"))
                    .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            })
            .unwrap_or(0)
    }

    pub fn write_buffer(&self, command: i32, payload: &[u8]) -> i32 {
        self.write_buffer_len(command, payload, payload.len() as i32)
    }

    pub fn write_buffer_len(&self, command: i32, payload: &[u8], _len: i32) -> i32 {
        if command == 121 && payload.len() >= 4 {
            let value = u32::from_le_bytes([payload[0], payload[1], payload[2], 0]);
            return self.write_subcommand(121, payload[3], value);
        }
        if command == 103 || command == 107 {
            return command;
        }
        command
    }

    pub fn write_subcommand(&self, command: i32, sub: u8, value: u32) -> i32 {
        if command != 121 {
            return command;
        }
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        match sub {
            1 => {
                if let Some(name) = fan_mode_name(value) {
                    let _ = write_sysfs("fan_mode", name);
                }
            }
            25 => {
                if let Some(name) = perf_mode_name(value) {
                    let _ = write_sysfs("perf_mode", name);
                }
            }
            _ => {}
        }
        121
    }

    pub fn write_value32(&self, command: i32, _value: u32) -> i32 {
        command
    }

    pub fn call_package_ex(
        &self,
        _command: i32,
        _payload: &[u8],
    ) -> Result<(i32, [u8; 256]), String> {
        Err("Linux clevo-cc 驱动不提供 PK04 原始包命令".into())
    }

    pub fn read_app_settings(&self, page: i32, offset: i32, len: i32) -> Vec<u8> {
        let mut out = vec![0u8; len.max(0) as usize];
        if page == 4 && offset <= 5 && len > 0 {
            if let Some(mode) = read_sysfs("fan_mode") {
                out[5 - offset as usize] = match mode.trim() {
                    "auto" => 0,
                    "quiet" => 8,
                    "max" => 1,
                    "maxq" => 5,
                    "custom" => 6,
                    _ => 0,
                };
            }
        }
        out
    }

    pub fn write_app_settings(&self, _page: i32, _offset: i32, _data: &[u8]) -> bool {
        true
    }

    #[allow(dead_code)]
    /// Read the live EC perf-mode readback exposed by the kernel driver.
    pub fn read_perf_reg(&self) -> u8 {
        read_sysfs("ec_perf_reg")
            .and_then(|s| {
                s.trim()
                    .strip_prefix("0x")
                    .and_then(|h| u8::from_str_radix(h, 16).ok())
            })
            .unwrap_or(0)
    }

    pub fn sysfs_perf_mode(&self) -> Option<String> {
        read_sysfs("perf_mode").map(|s| s.trim().to_string())
    }

}
