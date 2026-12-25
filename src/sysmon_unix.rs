//! Unix (Linux / macOS) system telemetry implemented with std and standard OS files/tools.

pub fn machine_info() -> serde_json::Value {
    #[cfg(target_os = "linux")]
    {
        let dmi = |name: &str| std::fs::read_to_string(format!("/sys/class/dmi/id/{name}")).ok().map(|s| s.trim().to_string());
        serde_json::json!({
            "manufacturer": dmi("sys_vendor").unwrap_or_else(|| "Linux".into()),
            "model": dmi("product_name").unwrap_or_default(),
            "board_product": dmi("board_name").unwrap_or_default(),
            "bios_version": dmi("bios_version").unwrap_or_default(),
            "cpu_name": read_cpu_model(),
            "gpu_name": serde_json::Value::Null,
            "platform": "Linux",
        })
    }
    #[cfg(target_os = "macos")]
    {
        let sysctl = |name: &str| {
            std::process::Command::new("sysctl")
                .args(["-n", name])
                .output()
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        };
        serde_json::json!({
            "manufacturer": "Apple",
            "model": sysctl("hw.model").unwrap_or_default(),
            "board_product": sysctl("hw.model").unwrap_or_default(),
            "bios_version": sysctl("machdep.cpu.brand_string").map(|_| "macOS".to_string()).unwrap_or_default(),
            "cpu_name": sysctl("machdep.cpu.brand_string").unwrap_or_default(),
            "gpu_name": serde_json::Value::Null,
            "platform": "macOS",
        })
    }
}

#[allow(dead_code)]
fn read_cpu_model() -> String {
    #[cfg(target_os = "linux")]
    {
        if let Ok(txt) = std::fs::read_to_string("/proc/cpuinfo") {
            for line in txt.lines() {
                if line.starts_with("model name") {
                    if let Some((_, v)) = line.split_once(':') {
                        return v.trim().to_string();
                    }
                }
            }
        }
    }
    "Unknown CPU".into()
}

pub fn service_status(name: &str) -> serde_json::Value {
    let _ = name;
    serde_json::json!({ "state": "N/A (非 Windows)" })
}

fn find_cpu_temps() -> (Option<f32>, Option<f32>) {
    // Returns (cpu_temp_c, gpu_temp_c). Best-effort across kernel drivers.
    let mut cpu = None;
    let mut gpu = None;
    if let Ok(entries) = std::fs::read_dir("/sys/class/thermal") {
        for e in entries.filter_map(|e| e.ok()) {
            if let Ok(kind) = std::fs::read_to_string(e.path().join("type")) {
                if kind.trim().starts_with("x86_pkg") || kind.trim().contains("cpu") {
                    if let Ok(v) = std::fs::read_to_string(e.path().join("temp")) {
                        if let Ok(m) = v.trim().parse::<f32>() {
                            cpu = Some(m / 1000.0);
                        }
                    }
                }
            }
        }
    }
    if let Ok(hwmon) = std::fs::read_dir("/sys/class/hwmon") {
        for h in hwmon.filter_map(|e| e.ok()) {
            let name = std::fs::read_to_string(h.path().join("name")).unwrap_or_default();
            let temp_file = if name.trim().starts_with("coretemp") || name.trim().contains("cpu") {
                "temp1_input"
            } else if name.trim().contains("gpu") || name.trim().contains("nouveau") || name.trim().contains("amdgpu") {
                gpu = std::fs::read_to_string(h.path().join("temp1_input"))
                    .ok()
                    .and_then(|v| v.trim().parse::<f32>().ok())
                    .map(|m| m / 1000.0);
                continue;
            } else {
                continue;
            };
            if cpu.is_none() {
                cpu = std::fs::read_to_string(h.path().join(temp_file))
                    .ok()
                    .and_then(|v| v.trim().parse::<f32>().ok())
                    .map(|m| m / 1000.0);
            }
        }
    }
    (cpu, gpu)
}

pub struct SystemMonitor {
    prev_cpu: (u64, u64),
    pub machine: serde_json::Value,
}

impl SystemMonitor {
    pub fn new() -> Self {
        Self { prev_cpu: read_cpu_times(), machine: machine_info() }
    }

    fn cpu_percent(&mut self) -> f32 {
        let cur = read_cpu_times();
        let (pt, pidle) = self.prev_cpu;
        self.prev_cpu = cur;
        let (t, idle) = cur;
        let dt = t.saturating_sub(pt);
        let di = idle.saturating_sub(pidle);
        if dt == 0 {
            return 0.0;
        }
        (((1.0 - di as f64 / dt as f64) * 100.0).clamp(0.0, 100.0) * 10.0).round() as f32 / 10.0
    }

    pub fn snapshot(&mut self) -> serde_json::Value {
        let cpu = self.cpu_percent();
        let (mem_percent, used_gb, total_gb) = read_mem();
        let (bat_pct, ac_online, charging) = read_power();
        let (cpu_t, _gpu_t) = find_cpu_temps();
        serde_json::json!({
            "cpu_util": cpu,
            "mem_percent": mem_percent,
            "mem_used_gb": (used_gb * 10.0).round() / 10.0,
            "mem_total_gb": (total_gb * 10.0).round() / 10.0,
            "battery_percent": bat_pct,
            "ac_online": ac_online,
            "charging": charging,
            "gpu": { "available": false },
            "cpu_temp_c": cpu_t,
        })
    }
}

fn read_cpu_times() -> (u64, u64) {
    #[cfg(target_os = "linux")]
    {
        if let Ok(txt) = std::fs::read_to_string("/proc/stat") {
            if let Some(line) = txt.lines().find(|l| l.starts_with("cpu ")) {
                let vals: Vec<u64> = line
                    .split_whitespace()
                    .skip(1)
                    .filter_map(|v| v.parse::<u64>().ok())
                    .collect();
                if vals.len() >= 5 {
                    let total: u64 = vals.iter().sum();
                    let idle = vals[3] + vals[4];
                    return (total, idle);
                }
            }
        }
    }
    (0, 0)
}

fn read_mem() -> (u32, f64, f64) {
    #[cfg(target_os = "linux")]
    {
        let mut total = 0u64;
        let mut avail = 0u64;
        if let Ok(txt) = std::fs::read_to_string("/proc/meminfo") {
            for line in txt.lines() {
                if line.starts_with("MemTotal:") {
                    total = line.split_whitespace().nth(1).and_then(|v| v.parse().ok()).unwrap_or(0);
                } else if line.starts_with("MemAvailable:") {
                    avail = line.split_whitespace().nth(1).and_then(|v| v.parse().ok()).unwrap_or(0);
                }
            }
        }
        if total > 0 {
            let t_gb = total as f64 / 1024f64.powi(2);
            let used_gb = (total - avail) as f64 / 1024f64.powi(2);
            let pct = ((total - avail) * 100 / total) as u32;
            return (pct, used_gb, t_gb);
        }
    }
    (0, 0.0, 0.0)
}

fn read_power() -> (serde_json::Value, serde_json::Value, bool) {
    #[cfg(target_os = "linux")]
    {
        if let Ok(entries) = std::fs::read_dir("/sys/class/power_supply") {
            for e in entries.filter_map(|e| e.ok()) {
                let t = std::fs::read_to_string(e.path().join("type")).unwrap_or_default();
                if t.trim() != "Battery" {
                    continue;
                }
                let pct = std::fs::read_to_string(e.path().join("capacity"))
                    .ok()
                    .and_then(|s| s.trim().parse::<u32>().ok());
                let status = std::fs::read_to_string(e.path().join("status")).unwrap_or_default();
                let charging = status.trim() == "Charging";
                let ac = serde_json::json!(status.trim() == "Charging" || status.trim() == "Full");
                return (pct.map(|v| serde_json::json!(v)).unwrap_or(serde_json::Value::Null), ac, charging);
            }
        }
    }
    (serde_json::Value::Null, serde_json::Value::Null, false)
}
