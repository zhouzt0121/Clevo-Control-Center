//! Shared state, config persistence, background poller and serialized action worker.

use crate::extra::{self, AudioEndpoint, ExtraState};
use crate::hw::{fan_mode_id_from_value, fan_mode_label, perf_mode_label, CurveData, FanReading, Hardware, PERF_MODES};
use crate::sysmon::{service_status, SystemMonitor};
use clevo_proto::capability::{capabilities_from_gcmd, Capabilities};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub apply_saved_on_start: bool,
    pub fan_mode: Option<String>,
    pub fan_curve: Option<CurveData>,
    pub factory_curve: Option<CurveData>,
    pub fan_rpm_curves: Option<[crate::fan10::FanCurve10; 3]>,
    pub factory_rpm_curves: Option<[crate::fan10::FanCurve10; 3]>,
    pub perf_mode: Option<String>,
    pub rgb_enabled: bool,
    pub rgb_color: [u8; 3],
    pub rgb_brightness: u8,
    pub rgb_mode: String,
    pub override_boot: bool,
    pub gpu_target_uid: Option<u8>,
    pub theme_dark: bool,
    pub contour_glow: bool,
    pub spotlight: bool,
    pub apply_fade: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            apply_saved_on_start: false,
            fan_mode: None,
            fan_curve: None,
            factory_curve: None,
            fan_rpm_curves: None,
            factory_rpm_curves: None,
            perf_mode: None,
            rgb_enabled: true,
            rgb_color: [30, 144, 255],
            rgb_brightness: 85,
            rgb_mode: "static".into(),
            override_boot: false,
            gpu_target_uid: None,
            theme_dark: true,
            contour_glow: true,
            spotlight: true,
            apply_fade: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub fan: FanReading,
    pub fan_mode: Option<String>,
    pub fan_curve: CurveData,
    pub kb_type: u8,
    pub active_fans: usize,
    pub fan_count_raw: u8,
    pub perf_mode: Option<String>,
    pub h2ram_raw: u8,
    pub system: serde_json::Value,
    pub updated_at: f64,
    pub stale: bool,
    pub last_error: String,
    pub rgb_enabled: bool,
    pub rgb_color: [u8; 3],
    pub rgb_brightness: u8,
    pub rgb_mode: String,
    pub extras: ExtraState,
    pub fan_rpm_curves: [crate::fan10::FanCurve10; 3],
    pub fan_rpm_max: [u16; 3],
    pub fan_rpm_from_ec: [bool; 3],
    pub fan_sys_curve: Vec<(u8, u8)>,
    pub fan_sys_profile_idx: u8,
}

#[derive(Debug, Clone)]
pub struct HistoryPoint {
    pub cpu_temp: Option<u8>,
    pub gpu_temp: Option<u8>,
    pub cpu_rpm: u32,
    pub gpu_rpm: u32,
}

pub enum Cmd {
    SetFanMode(String),
    ApplyRpmCurves { curves: [crate::fan10::FanCurve10; 3] },
    RestoreFactoryCurve,
    RestoreSavedCurve,
    SetPerfMode(String),
    SetRgb { enabled: bool, mode: String, color: [u8; 3], brightness: u8, fade: bool },
    SetOverrideBoot(bool),
    SetKeyLocks { fn_lock: bool, win_lock: bool, swap: bool },
    SetTouchpad(bool),
    SetCamera(bool),
    SetAirplane(bool),
    SetLockKey { vk: i32, on: bool, label: String },
    SetBlueLight(u8),
    SetBrightness(u8),
    SetVolume(u8),
    SetGpuMux(u8),
    SavePrefs,
    RefreshNow,
}

pub struct Shared {
    pub hw: Hardware,
    pub monitor: Mutex<SystemMonitor>,
    pub config: Mutex<AppConfig>,
    pub config_path: PathBuf,
    pub snapshot: Mutex<Snapshot>,
    pub history: Mutex<VecDeque<HistoryPoint>>,
    pub caps: Capabilities,
    pub toast: Mutex<(u64, String, bool)>,
    pub toast_seq: AtomicU64,
    pub cmd_tx: mpsc::Sender<Cmd>,
    pub stop: AtomicBool,
}

impl Shared {
    pub fn push_toast(&self, msg: String, is_error: bool) {
        let seq = self.toast_seq.fetch_add(1, Ordering::Relaxed) + 1;
        if let Ok(mut t) = self.toast.lock() {
            *t = (seq, msg, is_error);
        }
    }

    pub fn save_config(&self) {
        if let Ok(cfg) = self.config.lock() {
            if let Ok(txt) = serde_json::to_string_pretty(&*cfg) {
                let tmp = self.config_path.with_extension("tmp");
                if std::fs::write(&tmp, txt).is_ok() {
                    let _ = std::fs::rename(&tmp, &self.config_path);
                }
            }
        }
    }

    pub fn poll_once(&self, read_perf: bool) {
        let fan_res = self.hw.fan_status();
        let curve_res = self.hw.curve_info();
        let sys = self.monitor.lock().map(|mut m| m.snapshot()).unwrap_or_else(|_| serde_json::json!({}));

        match (fan_res, curve_res) {
            (Ok(fan), Ok(ci)) => {
                let mut snap = self.snapshot.lock().unwrap_or_else(|e| e.into_inner());
                if read_perf {
                    let (pm, raw) = self.hw.read_perf_mode();
                    snap.perf_mode = pm;
                    snap.h2ram_raw = raw;
                }
                snap.fan = fan.clone();
                snap.fan_curve = CurveData::from_proto(&ci.curve);
                snap.kb_type = ci.kb_type;
                snap.fan_count_raw = ci.fan_count;
                // Real current fan mode comes from vendor AppSettings p4[5] (kept in sync by CC40 / our writes).
                if let Some(id) = fan_mode_id_from_value(extra::read_fan_mode_app(&self.hw.transport)) {
                    snap.fan_mode = Some(id.to_string());
                }
                snap.active_fans = 3;
                let f10 = crate::fan10::read_state(&self.hw.transport);
                snap.fan_rpm_curves = f10.curves.clone();
                snap.fan_rpm_max = [f10.headers[0].max_rpm, f10.headers[1].max_rpm, f10.headers[2].max_rpm];
                snap.fan_rpm_from_ec = f10.from_ec;
                if let Some((pidx, pts)) = extra::read_southbridge_curve(&self.hw.transport) {
                    snap.fan_sys_profile_idx = pidx;
                    snap.fan_sys_curve = pts;
                }
                snap.system = sys;
                snap.updated_at = now_secs();
                snap.stale = false;
                snap.last_error.clear();

                let gpu_core_t = snap
                    .system
                    .get("gpu")
                    .and_then(|g| g.get("temp_c"))
                    .and_then(|v| v.as_u64())
                    .map(|v| v as u8)
                    .filter(|&t| t > 0);
                let gpu_t = gpu_core_t.or(snap.fan.gpu1_temp_c);
                drop(snap);

                if let Ok(mut hist) = self.history.lock() {
                    hist.push_back(HistoryPoint {
                        cpu_temp: fan.cpu_temp_c,
                        gpu_temp: gpu_t,
                        cpu_rpm: fan.cpu_rpm,
                        gpu_rpm: fan.gpu1_rpm,
                    });
                    while hist.len() > 60 {
                        hist.pop_front();
                    }
                }
            }
            (fe, ce) => {
                let mut snap = self.snapshot.lock().unwrap_or_else(|e| e.into_inner());
                snap.stale = true;
                snap.last_error = format!("{:?}", fe.err().or_else(|| ce.err()));
            }
        }
    }

    pub fn doctor_json(&self) -> serde_json::Value {
        let g = &self.caps.gcmd;
        let machine = self.monitor.lock().map(|m| m.machine.clone()).unwrap_or_else(|_| serde_json::json!({}));
        let snap = self.snapshot.lock().unwrap_or_else(|e| e.into_inner());
        let cfg = self.config.lock().unwrap_or_else(|e| e.into_inner());
        serde_json::json!({
            "app": { "name": "Clevo Control Center", "version": "0.1.0", "language": "Rust (100% native)" },
            "machine": machine,
            "transport": {
                "kind": "windows-sys + InsydeDCHU.dll + SetDCHU_DataEx (Rust)",
                "dll_path": self.hw.transport.dll_path,
                "has_package_ex": self.hw.transport.has_ex(),
            },
            "services": {
                "CCDCHUService": service_status("CCDCHUService"),
                "AcpiBridge": service_status("AcpiBridge"),
            },
            "gcmd": {
                "122_PSF2": format!("0x{:08x}", g.map(|x| x.features).unwrap_or(0)),
                "96_PSF4": format!("0x{:08x}", g.map(|x| x.extended_features).unwrap_or(0)),
                "16_PSF5": format!("0x{:08x}", g.map(|x| x.supported_apps).unwrap_or(0)),
                "60_GPU": format!("0x{:08x}", g.map(|x| x.gpu_power_status).unwrap_or(0)),
                "82_PSF1": format!("0x{:08x}", g.map(|x| x.platform_features).unwrap_or(0)),
                "kb_type": snap.kb_type,
            },
            "live": {
                "cpu_rpm": snap.fan.cpu_rpm,
                "gpu_rpm": snap.fan.gpu1_rpm,
                "southbridge_fan_rpm": snap.fan.fan3_rpm,
                "southbridge_fan_duty": snap.fan.fan3_duty,
                "cpu_temp_c": snap.fan.cpu_temp_c,
                "gpu1_ec_temp_c": snap.fan.gpu1_temp_c,
                "fan_mode": snap.fan_mode.as_deref().map(fan_mode_label),
                "perf_mode": snap.perf_mode.as_deref().map(perf_mode_label),
                "gpu_mux_current": extra::gpu_mode_label(snap.extras.gpu_mux_uid),
                "gpu_mux_mask": format!("0x{:02x}", snap.extras.gpu_mux_mask),
                "h2ram_raw": format!("0x{:02x}", snap.h2ram_raw),
                "raw_cmd12_42B": snap.fan.raw_hex,
            },
            "safety": {
                "mode4_write": "disabled (PSU protection)",
                "gpu_mux": "writes target via PK04/22 only; NEVER auto-reboots (manual reboot required)",
            },
            "config_summary": {
                "apply_saved_on_start": cfg.apply_saved_on_start,
                "factory_curve_captured": cfg.factory_curve.is_some(),
            }
        })
    }
}

pub fn now_secs() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub fn bootstrap(
    root: &std::path::Path,
) -> Result<(Arc<Shared>, mpsc::Sender<TrayAction>, mpsc::Receiver<TrayAction>), String> {
    let config_dir = root.join("config");
    let _ = std::fs::create_dir_all(&config_dir);
    let config_path = config_dir.join("settings.json");
    let mut cfg = std::fs::read_to_string(&config_path)
        .ok()
        .and_then(|t| serde_json::from_str::<AppConfig>(&t).ok())
        .unwrap_or_default();

    let hw = Hardware::new()?;
    let ci = hw.curve_info()?;
    if cfg.factory_curve.is_none() {
        cfg.factory_curve = Some(CurveData::from_proto(&ci.curve));
    }
    let f10 = crate::fan10::read_state(&hw.transport);
    if cfg.factory_rpm_curves.is_none() {
        cfg.factory_rpm_curves = Some(f10.curves.clone());
    }
    let fan_mode = fan_mode_id_from_value(extra::read_fan_mode_app(&hw.transport))
        .map(|s| s.to_string())
        .or(cfg.fan_mode.clone());
    let rgb_en = cfg.rgb_enabled;
    let rgb_col = cfg.rgb_color;
    let rgb_b = cfg.rgb_brightness;
    let rgb_mode = cfg.rgb_mode.clone();
    let gpu_target = cfg.gpu_target_uid;
    let apply_saved = cfg.apply_saved_on_start;

    if let Ok(txt) = serde_json::to_string_pretty(&cfg) {
        let _ = std::fs::write(&config_path, txt);
    }

    // Support bit for Override Boot Effect: cmd13 byte[43] bit0 == 1
    let (_, raw13) = hw.transport.call_buffer(13, &[0u8; 256]);
    let override_supported = (raw13[43] & 1) == 1;

    let mut ex_init = ExtraState::default();
    ex_init.override_boot_supported = override_supported;
    let t = &hw.transport;
    let (fn_l, win_l, sw_l) = extra::read_key_locks(t);
    ex_init.fn_lock = fn_l;
    ex_init.win_lock = win_l;
    ex_init.win_fn_swap = sw_l;
    ex_init.touchpad_enabled = extra::read_touchpad_enabled(t);
    ex_init.camera_enabled = extra::read_camera_enabled(t);
    ex_init.airplane_on = extra::read_airplane_on();
    ex_init.bluelight_level = extra::read_bluelight_level(t);
    ex_init.override_boot = extra::read_override_boot(t);
    if let Some((uid, mask)) = extra::read_gpu_mux(t) {
        ex_init.gpu_mux_uid = uid;
        ex_init.gpu_mux_mask = mask;
    }
    ex_init.gpu_target_uid = gpu_target;

    let gcmd = hw.gcmd();
    let caps = capabilities_from_gcmd(gcmd);
    let mut snap_init = Snapshot {
        fan: hw.fan_status().unwrap_or_default(),
        fan_mode,
        fan_curve: CurveData::from_proto(&ci.curve),
        fan_rpm_curves: f10.curves.clone(),
        fan_rpm_max: [f10.headers[0].max_rpm, f10.headers[1].max_rpm, f10.headers[2].max_rpm],
        fan_rpm_from_ec: f10.from_ec,
        kb_type: ci.kb_type,
        active_fans: 3,
        fan_count_raw: ci.fan_count,
        perf_mode: None,
        h2ram_raw: 0,
        system: serde_json::json!({}),
        updated_at: now_secs(),
        stale: false,
        last_error: String::new(),
        rgb_enabled: rgb_en,
        rgb_color: rgb_col,
        rgb_brightness: rgb_b,
        rgb_mode,
        extras: ex_init,
        fan_sys_curve: extra::read_southbridge_curve(&hw.transport).map(|x| x.1).unwrap_or_default(),
        fan_sys_profile_idx: extra::read_southbridge_curve(&hw.transport).map(|x| x.0).unwrap_or(0),
    };
    let (pm, raw) = hw.read_perf_mode();
    snap_init.perf_mode = pm;
    snap_init.h2ram_raw = raw;

    // Optional one-time replay of saved settings (only if user opted in).
    if apply_saved {
        if let Some(fm) = cfg.fan_mode.clone() {
            if fm == "custom" {
                if let Some(fc) = cfg.fan_rpm_curves.clone() {
                    let _ = hw.apply_rpm_curves(&fc);
                }
            } else {
                let _ = hw.set_fan_mode(&fm);
            }
        }
        if let Some(pm) = cfg.perf_mode.clone() {
            if PERF_MODES.iter().any(|m| m.0 == pm) {
                let _ = hw.set_perf_mode(&pm);
            }
        }
        if cfg.rgb_enabled {
            let _ = extra::apply_rgb_mode(&hw.transport, true, &cfg.rgb_mode, cfg.rgb_color, cfg.rgb_brightness, None, false);
        }
        if cfg.override_boot {
            let _ = extra::set_override_boot(&hw.transport, true);
        }
    }

    let (cmd_tx, cmd_rx) = mpsc::channel::<Cmd>();
    let (ttx_out, ttr_out) = mpsc::channel::<TrayAction>();

    let shared = Arc::new(Shared {
        hw,
        monitor: Mutex::new(SystemMonitor::new()),
        config: Mutex::new(cfg),
        config_path,
        snapshot: Mutex::new(snap_init),
        history: Mutex::new(VecDeque::new()),
        caps,
        toast: Mutex::new((0, String::new(), false)),
        toast_seq: AtomicU64::new(0),
        cmd_tx,
        stop: AtomicBool::new(false),
    });
    shared.poll_once(true);

    // Poller thread (owns its own COM AudioEndpoint for volume reads).
    let s_poll = Arc::clone(&shared);
    std::thread::spawn(move || {
        let audio = AudioEndpoint::new().ok();
        let mut tick = 0u32;
        while !s_poll.stop.load(Ordering::Relaxed) {
            s_poll.poll_once(tick % 2 == 0);
            s_poll.poll_extras_light(&audio, tick % 2 == 1);
            tick += 1;
            std::thread::sleep(Duration::from_millis(2000));
        }
    });

    // Dedicated slow brightness poller thread (WMI PowerShell call ~0.3s every 10s, never blocks main poller).
    let s_bri = Arc::clone(&shared);
    std::thread::spawn(move || {
        while !s_bri.stop.load(Ordering::Relaxed) {
            if let Some(b) = extra::read_brightness_wmi() {
                if let Ok(mut s) = s_bri.snapshot.lock() {
                    s.extras.brightness = b;
                }
            }
            std::thread::sleep(Duration::from_millis(10000));
        }
    });

    // Worker thread for serialized write commands (owns its own COM AudioEndpoint).
    let s_work = Arc::clone(&shared);
    std::thread::spawn(move || worker_loop(s_work, cmd_rx));

    Ok((shared, ttx_out, ttr_out))
}

impl Shared {
    fn poll_extras_light(&self, audio: &Option<AudioEndpoint>, read_mux: bool) {
        let t = &self.hw.transport;
        let (fn_l, win_l, sw_l) = extra::read_key_locks(t);
        let tp_en = extra::read_touchpad_enabled(t);
        let cam_en = extra::read_camera_enabled(t);
        let air = extra::read_airplane_on();
        let cap = extra::get_lock_key(0x14);
        let num = extra::get_lock_key(0x90);
        let scr = extra::get_lock_key(0x91);
        let ob = extra::read_override_boot(t);
        let vol = audio.as_ref().and_then(|a| a.get_volume());
        let mux = if read_mux { extra::read_gpu_mux(t) } else { None };

        if let Ok(mut s) = self.snapshot.lock() {
            s.extras.fn_lock = fn_l;
            s.extras.win_lock = win_l;
            s.extras.win_fn_swap = sw_l;
            s.extras.touchpad_enabled = tp_en;
            s.extras.camera_enabled = cam_en;
            s.extras.airplane_on = air;
            s.extras.caps_lock = cap;
            s.extras.num_lock = num;
            s.extras.scroll_lock = scr;
            s.extras.override_boot = ob;
            if let Some(v) = vol {
                s.extras.volume = v;
            }
            if let Some((uid, mask)) = mux {
                s.extras.gpu_mux_uid = uid;
                s.extras.gpu_mux_mask = mask;
            }
        }
    }
}

fn worker_loop(shared: Arc<Shared>, rx: mpsc::Receiver<Cmd>) {
    let audio = AudioEndpoint::new().ok();
    while let Ok(cmd) = rx.recv() {
        match cmd {
            Cmd::SetFanMode(mode) => match (|| -> Result<(), String> {
                if mode == "custom" {
                    if let Some(curves) = shared.config.lock().ok().and_then(|c| c.fan_rpm_curves.clone()) {
                        return shared.hw.apply_rpm_curves(&curves);
                    }
                }
                shared.hw.set_fan_mode(&mode)
            })() {
                Ok(()) => {
                    if let Ok(mut s) = shared.snapshot.lock() { s.fan_mode = Some(mode.clone()); }
                    if let Ok(mut c) = shared.config.lock() { c.fan_mode = Some(mode.clone()); }
                    shared.save_config();
                    shared.push_toast(format!("风扇模式已切换为「{}」", fan_mode_label(&mode)), false);
                }
                Err(e) => shared.push_toast(e, true),
            },
            Cmd::ApplyRpmCurves { curves } => match shared.hw.apply_rpm_curves(&curves) {
                Ok(()) => {
                    if let Ok(mut s) = shared.snapshot.lock() {
                        s.fan_rpm_curves = curves.clone();
                        s.fan_mode = Some("custom".into());
                    }
                    if let Ok(mut c) = shared.config.lock() {
                        c.fan_rpm_curves = Some(curves.clone());
                        c.fan_mode = Some("custom".into());
                    }
                    shared.save_config();
                    shared.push_toast("三风扇 10 段曲线已写入 EC，已切换到「自定义」档并生效".into(), false);
                }
                Err(e) => shared.push_toast(e, true),
            },
            Cmd::RestoreFactoryCurve => {
                let fc = shared.config.lock().ok().and_then(|c| c.factory_rpm_curves.clone());
                if let Some(fc) = fc {
                    match shared.hw.apply_rpm_curves(&fc) {
                        Ok(()) => {
                            let _ = shared.hw.set_fan_mode("auto");
                            if let Ok(mut s) = shared.snapshot.lock() {
                                s.fan_rpm_curves = fc.clone();
                                s.fan_mode = Some("auto".into());
                            }
                            if let Ok(mut c) = shared.config.lock() { c.fan_mode = Some("auto".into()); }
                            shared.save_config();
                            shared.push_toast("已恢复出厂风扇曲线并切回自动风扇".into(), false);
                        }
                        Err(e) => shared.push_toast(e, true),
                    }
                } else {
                    shared.push_toast("未找到出厂曲线快照".into(), true);
                }
            }
            Cmd::RestoreSavedCurve => {
                let fc = shared.config.lock().ok().and_then(|c| c.fan_rpm_curves.clone());
                if let Some(fc) = fc {
                    match shared.hw.apply_rpm_curves(&fc) {
                        Ok(()) => {
                            if let Ok(mut s) = shared.snapshot.lock() {
                                s.fan_rpm_curves = fc;
                                s.fan_mode = Some("custom".into());
                            }
                            shared.push_toast("已恢复上次保存的曲线并启用自定义".into(), false);
                        }
                        Err(e) => shared.push_toast(e, true),
                    }
                } else {
                    shared.push_toast("还没有已保存的自定义曲线".into(), true);
                }
            }
            Cmd::SetPerfMode(mode) => match shared.hw.set_perf_mode(&mode) {
                Ok((verified, info)) => {
                    if let Ok(mut s) = shared.snapshot.lock() { s.perf_mode = Some(mode.clone()); }
                    if let Ok(mut c) = shared.config.lock() { c.perf_mode = Some(mode.clone()); }
                    shared.save_config();
                    shared.push_toast(
                        format!("性能模式 → {} ({})", perf_mode_label(&mode), info),
                        !verified,
                    );
                }
                Err(e) => shared.push_toast(e, true),
            },
            Cmd::SetRgb { enabled, mode, color, brightness, fade } => {
                let prev = shared.config.lock().ok().and_then(|c| {
                    if c.rgb_enabled && fade && mode == "static" { Some(c.rgb_color) } else { None }
                });
                match extra::apply_rgb_mode(&shared.hw.transport, enabled, &mode, color, brightness, prev, fade) {
                    Ok(()) => {
                        if let Ok(mut c) = shared.config.lock() {
                            c.rgb_enabled = enabled;
                            c.rgb_color = color;
                            c.rgb_brightness = brightness;
                            c.rgb_mode = mode.clone();
                            c.apply_fade = fade;
                        }
                        shared.save_config();
                        if let Ok(mut s) = shared.snapshot.lock() {
                            s.rgb_enabled = enabled;
                            s.rgb_color = color;
                            s.rgb_brightness = brightness;
                            s.rgb_mode = mode.clone();
                        }
                        shared.push_toast("键盘背光已应用".into(), false);
                    }
                    Err(e) => shared.push_toast(e, true),
                }
            }
            Cmd::SetOverrideBoot(on) => match extra::set_override_boot(&shared.hw.transport, on) {
                Ok(()) => {
                    if let Ok(mut c) = shared.config.lock() { c.override_boot = on; }
                    if let Ok(mut s) = shared.snapshot.lock() { s.extras.override_boot = on; }
                    shared.save_config();
                    shared.push_toast(
                        if on { "已开启覆盖引导灯效（自定义灯效将覆盖 BIOS 开机灯效）".into() } else { "已关闭覆盖引导灯效".into() },
                        false,
                    );
                }
                Err(e) => shared.push_toast(e, true),
            },
            Cmd::SetKeyLocks { fn_lock, win_lock, swap } => {
                match extra::set_key_locks(&shared.hw.transport, fn_lock, win_lock, swap) {
                    Ok(()) => {
                        if let Ok(mut s) = shared.snapshot.lock() {
                            s.extras.fn_lock = fn_lock;
                            s.extras.win_lock = win_lock;
                            s.extras.win_fn_swap = swap;
                        }
                        shared.push_toast("键盘快捷键锁定设置已生效".into(), false);
                    }
                    Err(e) => shared.push_toast(e, true),
                }
            }
            Cmd::SetTouchpad(on) => match extra::set_touchpad_enabled(&shared.hw.transport, on) {
                Ok(()) => {
                    std::thread::sleep(Duration::from_millis(300));
                    let actual = extra::read_touchpad_enabled(&shared.hw.transport);
                    if let Ok(mut s) = shared.snapshot.lock() { s.extras.touchpad_enabled = actual; }
                    shared.push_toast(if actual { "触摸板已开启".into() } else { "触摸板已锁定/关闭".into() }, false);
                }
                Err(e) => shared.push_toast(e, true),
            },
            Cmd::SetCamera(on) => match extra::set_camera_enabled(&shared.hw.transport, on) {
                Ok(()) => {
                    if let Ok(mut s) = shared.snapshot.lock() { s.extras.camera_enabled = on; }
                    shared.push_toast(if on { "摄像头已开启（重新连接设备）".into() } else { "摄像头已关闭（硬件级断开）".into() }, false);
                }
                Err(e) => shared.push_toast(e, true),
            },
            Cmd::SetAirplane(on) => match extra::set_airplane(&shared.hw.transport, on) {
                Ok(()) => {
                    std::thread::sleep(Duration::from_millis(500));
                    let actual = extra::read_airplane_on();
                    if let Ok(mut s) = shared.snapshot.lock() { s.extras.airplane_on = actual; }
                    shared.push_toast(if actual { "已开启飞行模式".to_string() } else { "已关闭飞行模式".to_string() }, false);
                }
                Err(e) => shared.push_toast(e, true),
            },
            Cmd::SetLockKey { vk, on, label } => match extra::set_lock_key(vk, on) {
                Ok(()) => {
                    let actual = extra::get_lock_key(vk);
                    if let Ok(mut s) = shared.snapshot.lock() {
                        match vk {
                            0x14 => s.extras.caps_lock = actual,
                            0x90 => s.extras.num_lock = actual,
                            _ => s.extras.scroll_lock = actual,
                        }
                    }
                    shared.push_toast(format!("{}：{}", label, if actual { "已开启" } else { "已关闭" }), false);
                }
                Err(e) => shared.push_toast(e, true),
            },
            Cmd::SetBlueLight(lvl) => match extra::set_bluelight(&shared.hw.transport, lvl) {
                Ok(()) => {
                    if let Ok(mut s) = shared.snapshot.lock() { s.extras.bluelight_level = lvl.min(10); }
                    shared.push_toast(format!("蓝光滤镜已设为 {} 档", lvl.min(10)), false);
                }
                Err(e) => shared.push_toast(e, true),
            },
            Cmd::SetBrightness(val) => match extra::set_brightness_wmi(val) {
                Ok(()) => {
                    if let Ok(mut s) = shared.snapshot.lock() { s.extras.brightness = val.min(100); }
                    shared.push_toast(format!("屏幕亮度已设为 {}%", val.min(100)), false);
                }
                Err(e) => shared.push_toast(e, true),
            },
            Cmd::SetVolume(val) => {
                let res = match &audio {
                    Some(a) => a.set_volume(val),
                    None => Err("CoreAudio 未初始化".into()),
                };
                match res {
                    Ok(()) => {
                        if let Ok(mut s) = shared.snapshot.lock() { s.extras.volume = val.min(100); }
                        shared.push_toast(format!("音量已设为 {}%", val.min(100)), false);
                    }
                    Err(e) => shared.push_toast(e, true),
                }
            }
            Cmd::SetGpuMux(target_uid) => match extra::set_gpu_mux_target(&shared.hw.transport, target_uid) {
                Ok(()) => {
                    if let Ok(mut c) = shared.config.lock() { c.gpu_target_uid = Some(target_uid); }
                    if let Ok(mut s) = shared.snapshot.lock() { s.extras.gpu_target_uid = Some(target_uid); }
                    shared.save_config();
                    shared.push_toast(
                        format!("显卡模式目标已设为「{}」，手动重启电脑后生效（本软件不会自动重启）", extra::gpu_mode_label(target_uid)),
                        false,
                    );
                }
                Err(e) => shared.push_toast(e, true),
            },
            Cmd::SavePrefs => shared.save_config(),
            Cmd::RefreshNow => shared.poll_once(true),
        }
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone)]
pub enum TrayAction {
    ShowWindow,
    SetPerf(String),
    SetFan(String),
    Exit { restore_auto: bool },
}
