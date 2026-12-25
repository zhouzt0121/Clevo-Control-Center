#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Clevo Control Center (Rust) — 100% native Rust Windows control center for Clevo / Thunderobot
//! laptops, with COUI (ColorOS 17 "凝光视效") visual design drawn directly with egui.
//! Hardware protocol reuses vendored `clevo-proto` from Clevo-cc30-linux (MIT OR Apache-2.0).
//!
//! Module map:
//! - `coui`      COUI visual components (palette, contour/spotlight lighting, switch, slider, segmented)
//! - `platform_dchu` / `win_dchu` / `linux_dchu` / `offline_dchu`: per-OS EC hardware transports
//! - `hw`        high-level hardware actions (fan mode, perf mode, RGB15)
//! - `fan10`     three-fan 10-point RPM fan tables, XML mirror and JSON import/export
//! - `extra`     quick switches, blue-light gamma, CoreAudio volume, GPU MUX, override boot effect
//! - `state`     config persistence, 2s poller thread, serialized action worker
//! - `sysmon`    Win32 + NVML telemetry
//! - `tray`      pure Win32 tray icon and context menu
//! - `filedlg`   native comdlg32 open/save dialogs for curve import/export

mod coui;
mod extra;
mod fan10;
mod filedlg;
mod hw;
mod state;
mod sysmon;
mod tray;
#[cfg(windows)]
mod win_dchu;
#[cfg(target_os = "linux")]
mod linux_dchu;
#[cfg(not(any(windows, target_os = "linux")))]
mod offline_dchu;
mod platform_dchu;

use coui::{arc_ring, progress_bar, radial_glow, BtnKind, Palette};
use eframe::egui;
use egui::epaint::{CornerRadius, Mesh, StrokeKind};
use egui::{vec2, Align2, Color32, Id, Margin, Pos2, Rect, RichText, Sense, Stroke, Ui};
use fan10::{FanCurve10, FanPt};
use hw::{FAN_MODES, PERF_MODES};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use state::{Shared, TrayAction};

#[cfg(target_os = "windows")]
mod single_instance_win {
    use crate::platform_dchu::wide;
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};

    pub fn is_already_running() -> bool {
        unsafe {
            let _h = CreateMutexW(std::ptr::null(), 1, wide("Local\\ClevoCCRsSingleInstance").as_ptr());
            if _h.is_null() {
                return false;
            }
            GetLastError() == 183 // ERROR_ALREADY_EXISTS
        }
    }

    pub fn show_running_msg() {
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                wide("控制中心已在后台运行中。\n点击系统托盘里的图标即可打开界面。").as_ptr(),
                wide("Clevo Control Center").as_ptr(),
                MB_OK | MB_ICONINFORMATION,
            );
        }
    }
}

#[cfg(windows)]
fn run_self_test(app_root: &std::path::Path) {
    let mut report = serde_json::json!({});
    match hw::Hardware::new() {
        Ok(h) => {
            let fs = h.fan_status();
            report["fan_status_ok"] = serde_json::json!(fs.is_ok());
            let ci = h.curve_info();
            let kb = ci.as_ref().map(|c| c.kb_type).unwrap_or(0);
            report["curve_read_ok"] = serde_json::json!(ci.is_ok());
            report["kb_type"] = serde_json::json!(kb);

            // 1. Perf mode roundtrip: read initial -> switch to performance -> verify H2RAM -> restore initial
            let (initial_pm, initial_raw) = h.read_perf_mode();
            let r_perf = h.set_perf_mode("performance");
            let r_back = h.set_perf_mode(initial_pm.as_deref().unwrap_or("entertainment"));
            report["perf_test"] = serde_json::json!({
                "initial": initial_pm, "initial_raw": format!("0x{:02x}", initial_raw),
                "to_performance": format!("{:?}", r_perf),
                "restore": format!("{:?}", r_back),
            });

            // 2. Fan mode roundtrip: max -> auto
            let f_max = h.set_fan_mode("max");
            std::thread::sleep(Duration::from_millis(2200));
            let fs_mid = h.fan_status().ok().map(|f| (f.cpu_rpm, f.gpu1_rpm));
            let f_auto = h.set_fan_mode("auto");
            report["fan_mode_test"] = serde_json::json!({
                "set_max_ok": f_max.is_ok(), "rpm_at_max": fs_mid, "restore_auto_ok": f_auto.is_ok()
            });

            // 3. 10-point RPM curve roundtrip: nudge CPU duties +5% -> apply -> restore factory -> auto
            let cfg_path = app_root.join("config/settings.json");
            let factory = std::fs::read_to_string(&cfg_path)
                .ok()
                .and_then(|t| serde_json::from_str::<state::AppConfig>(&t).ok())
                .and_then(|c| c.factory_rpm_curves)
                .unwrap_or_else(|| fan10::read_state(&h.transport).curves);
            let mut mod_c = factory.clone();
            for p in mod_c[0].pts.iter_mut() { p.duty = p.duty.saturating_add(5).min(100); }
            mod_c[0].sanitize();
            let r_write = h.apply_rpm_curves(&mod_c);
            std::thread::sleep(Duration::from_millis(1200));
            let fs_after = h.fan_status().ok().map(|f| (f.cpu_rpm, f.cpu_duty));
            let r_restore = h.apply_rpm_curves(&factory);
            let _ = h.set_fan_mode("auto");
            report["curve_test"] = serde_json::json!({
                "write_modified_ok": r_write.is_ok(),
                "write_err": r_write.err(),
                "rpm_after_custom": fs_after,
                "restore_factory_ok": r_restore.is_ok(),
            });

            // 4. RGB15 test
            let r_rgb = h.set_rgb(true, [0, 128, 255], 85, None);
            report["rgb_test"] = serde_json::json!({ "set_ok": r_rgb.is_ok(), "err": r_rgb.err() });
            let _ = h.set_fan_mode("auto");
            report["final_perf_after"] = serde_json::json!(h.read_perf_mode().0);
        }
        Err(e) => {
            report["hardware_init_error"] = serde_json::json!(e);
        }
    }
    let out = app_root.join("logs/self_test_report.json");
    let _ = std::fs::create_dir_all(out.parent().unwrap());
    let _ = std::fs::write(&out, serde_json::to_string_pretty(&report).unwrap());
    std::process::exit(0);
}

#[cfg(windows)]
fn run_extra_self_test(app_root: &std::path::Path) {
    let mut report = serde_json::json!({});
    match platform_dchu::DchuTransport::load() {
        Ok(t) => {
            report["transport_has_ex"] = serde_json::json!(t.has_ex());
            // 1. Key locks idempotent write of current values
            let (fl, wl, sw) = extra::read_key_locks(&t);
            report["key_locks_current"] = serde_json::json!({"fn_lock": fl, "win_lock": wl, "win_fn_swap": sw});
            report["key_locks_idempotent_ok"] = serde_json::json!(extra::set_key_locks(&t, fl, wl, sw).is_ok());
            // 2. Touchpad & camera state read (do not toggle hardware)
            report["touchpad_enabled"] = serde_json::json!(extra::read_touchpad_enabled(&t));
            report["camera_enabled"] = serde_json::json!(extra::read_camera_enabled(&t));
            report["airplane_on"] = serde_json::json!(extra::read_airplane_on());
            report["gpu_mux"] = extra::read_gpu_mux(&t).map(|(u, m)| serde_json::json!({"uid": u, "mask": m, "label": extra::gpu_mode_label(u)})).unwrap_or(serde_json::Value::Null);
            // 3. Blue light idempotent set current level
            let bl = extra::read_bluelight_level(&t);
            report["bluelight_current"] = serde_json::json!(bl);
            report["bluelight_idempotent_ok"] = serde_json::json!(extra::set_bluelight(&t, bl).is_ok());
            // 4. Override boot idempotent write current state
            let ob = extra::read_override_boot(&t);
            report["override_boot_current"] = serde_json::json!({"state": ob, "supported": extra::read_app_override_supported(&t)});
            report["override_boot_idempotent_ok"] = serde_json::json!(extra::set_override_boot(&t, ob).is_ok());
            // 5. Brightness read + idempotent write current value
            let bri = extra::read_brightness_wmi();
            report["brightness_current"] = serde_json::json!(bri);
            match bri.map(extra::set_brightness_wmi) {
                Some(Ok(())) => { report["brightness_idempotent_ok"] = serde_json::json!(true); }
                Some(Err(e)) => {
                    report["brightness_idempotent_ok"] = serde_json::json!(false);
                    report["brightness_error"] = serde_json::json!(e);
                }
                None => { report["brightness_idempotent_ok"] = serde_json::json!(false); }
            }
            // 6. Volume read + idempotent write current value via CoreAudio COM
            match extra::AudioEndpoint::new() {
                Ok(a) => {
                    let vol = a.get_volume();
                    report["volume_current"] = serde_json::json!(vol);
                    report["volume_idempotent_ok"] = serde_json::json!(vol.map(|v| a.set_volume(v).is_ok()).unwrap_or(false));
                }
                Err(e) => { report["audio_error"] = serde_json::json!(e); }
            }
        }
        Err(e) => { report["dchu_error"] = serde_json::json!(e); }
    }
    let out = app_root.join("logs/extra_test_report.json");
    let _ = std::fs::create_dir_all(out.parent().unwrap());
    let _ = std::fs::write(&out, serde_json::to_string_pretty(&report).unwrap());
    std::process::exit(0);
}

fn main() {
    #[cfg(windows)]
    if std::env::args().any(|a| a == "--self-test-extra") {
        let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())).unwrap_or_default();
        let app_root = if exe_dir.join("Cargo.toml").exists() { exe_dir } else { exe_dir.parent().unwrap().to_path_buf() };
        run_extra_self_test(&app_root);
        return;
    }
    #[cfg(windows)]
    if std::env::args().any(|a| a == "--self-test") {
        let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())).unwrap_or_default();
        let app_root = if exe_dir.join("Cargo.toml").exists() { exe_dir } else { exe_dir.parent().unwrap().to_path_buf() };
        run_self_test(&app_root);
        return;
    }
    #[cfg(target_os = "windows")]
    if single_instance_win::is_already_running() {
        single_instance_win::show_running_msg();
        return;
    }

    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let app_root = if exe_dir.join("Cargo.toml").exists() || !exe_dir.parent().map(|p| p.join("Cargo.toml").exists()).unwrap_or(false) {
        exe_dir
    } else {
        exe_dir.parent().unwrap().to_path_buf()
    };
    let _ = std::fs::create_dir_all(app_root.join("logs"));

    let start_page: usize = {
        let args: Vec<String> = std::env::args().collect();
        args.iter().position(|a| a == "--page").and_then(|i| args.get(i + 1)).and_then(|s| s.parse::<usize>().ok()).unwrap_or(0).min(5)
    };
    let (shared, tray_tx, tray_rx) = match state::bootstrap(&app_root) {
        Ok(v) => v,
        Err(e) => {
            let _ = std::fs::write(app_root.join("logs/fatal.log"), &e);
            #[cfg(target_os = "windows")]
            unsafe {
                use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
                MessageBoxW(
                    std::ptr::null_mut(),
                    platform_dchu::wide(&format!("硬件通道初始化失败：\n{}", e)).as_ptr(),
                    platform_dchu::wide("Clevo Control Center").as_ptr(),
                    MB_OK | MB_ICONERROR,
                );
            }
            return;
        }
    };

    let ico_file = app_root.join("assets/icon.ico");
    if !ico_file.exists() {
        if let Some(parent) = ico_file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&ico_file, include_bytes!("../assets/icon.ico"));
    }
    let ico_path = ico_file.to_string_lossy().to_string();
    tray::start_tray(ico_path, tray_tx);

    let viewport = egui::ViewportBuilder::default()
        .with_title("Clevo Control Center")
        .with_inner_size([1140.0, 820.0])
        .with_min_inner_size([960.0, 680.0])
        .with_icon(egui::IconData {
            rgba: include_bytes!("../assets/icon.rgba").to_vec(),
            width: 64,
            height: 64,
        });

    let native_options = eframe::NativeOptions {
        viewport,
        centered: true,
        ..Default::default()
    };

    let shared_for_app = Arc::clone(&shared);
    let res = eframe::run_native(
        "Clevo Control Center",
        native_options,
        Box::new(move |cc| {
            setup_fonts(&cc.egui_ctx);
            Ok(Box::new(ClevoApp::new(shared_for_app, tray_rx, start_page)))
        }),
    );

    shared.stop.store(true, Ordering::Relaxed);
    if let Err(e) = res {
        let _ = std::fs::write(app_root.join("logs/run_error.log"), format!("{:?}", e));
    }
    std::thread::sleep(Duration::from_millis(200));
}

fn setup_fonts(ctx: &egui::Context) {
    let candidates: &[&str] = if cfg!(windows) {
        &[r"C:/Windows/Fonts/msyh.ttc", r"C:/Windows/Fonts/msyh.ttf", r"C:/Windows/Fonts/simhei.ttf", r"C:/Windows/Fonts/Deng.ttf"]
    } else if cfg!(target_os = "macos") {
        &[
            "/System/Library/Fonts/PingFang.ttc",
            "/System/Library/Fonts/STHeiti Medium.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
        ]
    } else {
        &[
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJKsc-Regular.otf",
            "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
            "/usr/share/fonts/truetype/arphic/uming.ttc",
        ]
    };
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert(
                "cjk".to_owned(),
                std::sync::Arc::new(egui::FontData {
                    font: std::borrow::Cow::Owned(bytes),
                    index: 0,
                    tweak: Default::default(),
                }),
            );
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts.families.entry(family).or_default().push("cjk".to_owned());
            }
            ctx.set_fonts(fonts);
            return;
        }
    }
}

struct CoUiPanel {
    pal: Palette,
}

fn panel_frame(pal: &Palette) -> CoUiPanel {
    CoUiPanel { pal: *pal }
}

impl CoUiPanel {
    fn show(self, ui: &mut Ui, add: impl FnOnce(&mut Ui)) -> egui::InnerResponse<()> {
        egui::Frame::new()
            .fill(self.pal.card)
            .corner_radius(CornerRadius::same(24))
            .shadow(coui::shadow(self.pal.dark))
            .inner_margin(Margin { left: 16, right: 16, top: 12, bottom: 12 })
            .show(ui, |ui| {
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| add(ui));
            })
    }
}


fn panel_lighting(ui: &Ui, rect: Rect, pal: &Palette, contour: bool, spot: bool) {
    coui::draw_lighting(
        ui,
        Id::new(("panel_light", rect.left() as i32, rect.top() as i32, rect.width() as i32)),
        rect,
        pal,
        contour,
        spot,
    );
}

struct ClevoApp {
    shared: Arc<Shared>,
    tray_rx: std::sync::mpsc::Receiver<TrayAction>,
    page: usize,
    nav_sel: usize,
    fan_sel: usize,
    fan_sel_until: Option<Instant>,
    perf_sel: usize,

    dark: bool,
    contour_glow: bool,
    spotlight: bool,
    apply_on_start: bool,

    curves: [FanCurve10; 3],
    curve_max_rpm: [u16; 3],
    curve_fan: usize,
    curve_dirty: bool,
    drag_point: Option<usize>,
    selected_point: usize,

    chart_sel: usize,

    rgb_enabled: bool,
    rgb_color: [u8; 3],
    rgb_brightness: u8,
    rgb_fade: bool,
    rgb_mode: String,
    slider_hold_until: Option<Instant>,
    sl_brightness: u8,
    sl_volume: u8,
    sl_bluelight: u8,

    doctor_cache: Option<(Instant, serde_json::Value)>,
    toast: Option<(String, bool, Instant)>,
    last_toast_seq: u64,
    window_hidden: bool,
    allow_close: bool,
}

impl ClevoApp {
    fn new(shared: Arc<Shared>, tray_rx: std::sync::mpsc::Receiver<TrayAction>, start_page: usize) -> Self {
        let (dark, contour, spot, apply_start, rgb_en, rgb_col, rgb_b, fade, rgb_mode, fan_mode, bri, vol, blu, curves, curve_max_rpm) = {
            let c = shared.config.lock().unwrap_or_else(|e| e.into_inner());
            let s = shared.snapshot.lock().unwrap();
            (c.theme_dark, c.contour_glow, c.spotlight, c.apply_saved_on_start, c.rgb_enabled, c.rgb_color, c.rgb_brightness, c.apply_fade, c.rgb_mode.clone(), c.fan_mode.clone(), s.extras.brightness, s.extras.volume, s.extras.bluelight_level, s.fan_rpm_curves.clone(), s.fan_rpm_max)
        };
        let fan_sel = FAN_MODES.iter().position(|m| Some(m.0) == fan_mode.as_deref()).unwrap_or(0);
        Self {
            shared,
            tray_rx,
            page: start_page,
            nav_sel: start_page,
            fan_sel,
            fan_sel_until: None,
            perf_sel: 2,
            dark,
            contour_glow: contour,
            spotlight: spot,
            apply_on_start: apply_start,
            curves,
            curve_max_rpm,
            curve_fan: 0,
            curve_dirty: false,
            drag_point: None,
            selected_point: 0,
            chart_sel: 0,
            rgb_enabled: rgb_en,
            rgb_color: rgb_col,
            rgb_brightness: rgb_b,
            rgb_fade: fade,
            rgb_mode,
            slider_hold_until: None,
            sl_brightness: bri,
            sl_volume: vol,
            sl_bluelight: blu,
            doctor_cache: None,
            toast: None,
            last_toast_seq: 0,
            window_hidden: false,
            allow_close: false,
        }
    }

    fn send(&self, cmd: state::Cmd) {
        let _ = self.shared.cmd_tx.send(cmd);
    }

    fn persist_ui_prefs(&self) {
        if let Ok(mut c) = self.shared.config.lock() {
            c.theme_dark = self.dark;
            c.contour_glow = self.contour_glow;
            c.spotlight = self.spotlight;
            c.apply_saved_on_start = self.apply_on_start;
        }
        self.send(state::Cmd::SavePrefs);
    }

    fn send_rgb(&self) {
        self.send(state::Cmd::SetRgb {
            enabled: self.rgb_enabled,
            mode: self.rgb_mode.clone(),
            color: self.rgb_color,
            brightness: self.rgb_brightness,
            fade: self.rgb_fade,
        });
    }

    fn process_tray(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.tray_rx.try_recv() {
            match ev {
                TrayAction::ShowWindow => {
                    self.window_hidden = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                TrayAction::SetPerf(m) => self.send(state::Cmd::SetPerfMode(m)),
                TrayAction::SetFan(m) => self.send(state::Cmd::SetFanMode(m)),
                TrayAction::Exit { restore_auto } => {
                    if restore_auto {
                        let _ = self.shared.hw.set_fan_mode("auto");
                    }
                    self.shared.stop.store(true, Ordering::Relaxed);
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    fn apply_fan_seg(&mut self, idx: usize) {
        self.fan_sel = idx;
        self.fan_sel_until = Some(Instant::now() + Duration::from_millis(1500));
        self.send(state::Cmd::SetFanMode(FAN_MODES[idx].0.to_string()));
    }

    fn apply_curve_now(&mut self) {
        let mut c = self.curves.clone();
        for x in c.iter_mut() { x.sanitize(); }
        self.curves = c.clone();
        self.send(state::Cmd::ApplyRpmCurves { curves: c });
        self.curve_dirty = false;
    }
}

impl eframe::App for ClevoApp {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.shared.stop.store(true, Ordering::Relaxed);
        #[cfg(target_os = "windows")]
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_CLOSE};
            let hwnd = FindWindowW(platform_dchu::wide("ClevoCCRsTrayWnd").as_ptr(), std::ptr::null());
            if !hwnd.is_null() {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.process_tray(ctx);

        #[cfg(windows)]
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.window_hidden = true;
        }

        if let Ok(t) = self.shared.toast.lock() {
            if t.0 != self.last_toast_seq && t.0 != 0 {
                self.last_toast_seq = t.0;
                self.toast = Some((t.1.clone(), t.2, Instant::now()));
            }
        }

        let (perf_now, fan_now, snap_curves, snap_max, fan_state_ok) = {
            let s = self.shared.snapshot.lock().unwrap_or_else(|e| e.into_inner());
            (s.perf_mode.clone(), s.fan_mode.clone(), s.fan_rpm_curves.clone(), s.fan_rpm_max, !s.stale)
        };
        self.perf_sel = PERF_MODES.iter().position(|m| Some(m.0) == perf_now.as_deref()).unwrap_or(self.perf_sel);
        if self.fan_sel_until.map(|u| Instant::now() > u).unwrap_or(true) {
            if let Some(idx) = FAN_MODES.iter().position(|m| Some(m.0) == fan_now.as_deref()) {
                self.fan_sel = idx;
            }
        }
        if !self.curve_dirty {
            self.curves = snap_curves;
            self.curve_max_rpm = snap_max;
        }

        let pal = Palette::new(self.dark);
        let contour = self.contour_glow;
        let spot = self.spotlight;

        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
            coui::paint_background(ui, &pal);
            let avail_w = ui.available_width();
            let pad_x = (((avail_w - 1040.0) / 2.0).max(18.0)).min(110.0) as i8;

            egui::Frame::new()
                .inner_margin(Margin { left: pad_x, right: pad_x, top: 14, bottom: 4 })
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (irect, _) = ui.allocate_exact_size(vec2(42.0, 42.0), Sense::hover());
                        let p = ui.painter();
                        p.circle_filled(irect.center(), 20.0, pal.accent);
                        for k in 0..4 {
                            let a = k as f32 * std::f32::consts::FRAC_PI_2 + 0.35;
                            let c = Pos2::new(irect.center().x + 8.5 * a.cos(), irect.center().y + 8.5 * a.sin());
                            p.circle_filled(c, 7.2, Color32::WHITE);
                        }
                        p.circle_filled(irect.center(), 4.8, pal.accent);
                        ui.add_space(10.0);
                        ui.vertical(|ui| {
                            ui.add_space(2.0);
                            ui.label(RichText::new("Clevo Control Center").size(24.0).strong().color(pal.text));
                            ui.label(RichText::new("Rust By 大口吃饭").size(12.0).color(pal.text2));
                        });

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            draw_status_pill(ui, &pal, "V0.1.0", true);
                            if coui::button(ui, if self.dark { "深色" } else { "浅色" }, BtnKind::Secondary, 62.0, &pal) {
                                self.dark = !self.dark;
                                self.persist_ui_prefs();
                            }
                            ui.add_space(8.0);
                            draw_status_pill(ui, &pal, if fan_state_ok { "DCHU 正常" } else { "DCHU 异常" }, fan_state_ok);
                            if let Some(pm) = &perf_now {
                                draw_status_pill(ui, &pal, &format!("性能：{}", hw::perf_mode_label(pm)), true);
                            }
                        });
                    });
                    ui.add_space(12.0);
                    let nav_labels = ["概览", "风扇与曲线", "键盘背光", "快捷开关", "性能模式", "诊断"];
                    if coui::segmented(ui, "top_nav_seg", &nav_labels, &mut self.nav_sel, &pal) {
                        self.page = self.nav_sel;
                    }
                });

            ui.add_space(4.0);

            if !self.shared.hw.transport.is_available() {
                egui::Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(255, 180, 0, 28))
                    .corner_radius(CornerRadius::same(14))
                    .inner_margin(Margin { left: 16, right: 16, top: 10, bottom: 10 })
                    .outer_margin(Margin { left: pad_x, right: pad_x, top: 0, bottom: 6 })
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!(
                                "当前环境：{}（界面功能可浏览与测试，硬件写入不可用）",
                                self.shared.hw.transport.dll_path
                            ))
                            .size(12.5)
                            .color(pal.text),
                        );
                    });
            }

            let content_w = (avail_w - 2.0 * pad_x as f32).max(600.0);
            egui::ScrollArea::vertical().hscroll(false).auto_shrink([false, false]).show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(Margin { left: pad_x, right: pad_x, top: 6, bottom: 24 })
                    .show(ui, |ui| {
                        ui.set_width(content_w);
                        match self.nav_sel {
                            0 => self.page_overview(ui, content_w, &pal, contour, spot),
                            1 => self.page_fans(ui, content_w, &pal, contour, spot),
                            2 => self.page_rgb(ui, content_w, &pal, contour, spot),
                            3 => self.page_quick(ui, content_w, &pal, contour, spot),
                            4 => self.page_power(ui, content_w, &pal, contour, spot),
                            _ => self.page_doctor(ui, content_w, &pal, contour, spot),
                        }
                    });
            });
        });

        if let Some((msg, is_err, at)) = &self.toast {
            if at.elapsed() < Duration::from_millis(3800) {
                let dark = self.dark;
                egui::Area::new(Id::new("toast_area")).anchor(Align2::RIGHT_BOTTOM, vec2(-22.0, -22.0)).show(ctx, |ui| {
                    egui::Frame::new()
                        .fill(if dark { Color32::from_rgb(0x22, 0x28, 0x36) } else { Color32::WHITE })
                        .corner_radius(CornerRadius::same(18))
                        .shadow(coui::shadow(dark))
                        .inner_margin(Margin { left: 18, right: 18, top: 12, bottom: 12 })
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let col = if *is_err { Color32::from_rgb(0xEB, 0x3B, 0x2F) } else { Color32::from_rgb(0x00, 0xBD, 0x13) };
                                let (r, _) = ui.allocate_exact_size(vec2(10.0, 16.0), Sense::hover());
                                ui.painter().circle_filled(r.center(), 5.0, col);
                                ui.label(RichText::new(msg.as_str()).size(13.5).color(if dark { Color32::WHITE } else { Color32::BLACK }));
                            });
                        });
                });
            } else {
                self.toast = None;
            }
        }

        ctx.request_repaint_after(Duration::from_millis(120));
    }
}

fn draw_status_pill(ui: &mut Ui, pal: &Palette, text: &str, ok: bool) {
    let tw: f32 = text.chars().map(|c| if c.is_ascii() { 7.4 } else { 13.0 }).sum();
    let w = tw + 32.0;
    let (rect, _) = ui.allocate_exact_size(vec2(w, 32.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(255), if pal.dark { Color32::from_rgba_unmultiplied(255, 255, 255, 20) } else { Color32::from_rgba_unmultiplied(255, 255, 255, 230) });
    p.circle_filled(Pos2::new(rect.left() + 13.0, rect.center().y), 4.0, if ok { Color32::from_rgb(0x00, 0xBD, 0x13) } else { Color32::from_rgb(0xEB, 0x3B, 0x2F) });
    p.text(Pos2::new(rect.left() + 22.0, rect.center().y), Align2::LEFT_CENTER, text, egui::FontId::new(12.5, egui::FontFamily::Proportional), pal.text);
}

impl ClevoApp {
    fn page_overview(&mut self, ui: &mut Ui, content_w: f32, pal: &Palette, contour: bool, spot: bool) {
        let (fan, sys) = {
            let s = self.shared.snapshot.lock().unwrap_or_else(|e| e.into_inner());
            (s.fan.clone(), s.system.clone())
        };
        let total_w = content_w;
        let gap = 10.0f32;
        let cw = (total_w - gap * 4.0) / 5.0;
        let ct = fan.cpu_temp_c.unwrap_or(0);
        let gpu_core_t = sys.get("gpu").and_then(|g| g.get("temp_c")).and_then(|v| v.as_u64()).unwrap_or(0) as u8;
        let gt = if gpu_core_t > 0 { gpu_core_t } else { fan.gpu1_temp_c.unwrap_or(0) };
        let pwr = sys.get("gpu").and_then(|g| g.get("power_w")).and_then(|v| v.as_f64()).unwrap_or(0.0);

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            kpi_card(ui, pal, cw, "CPU 风扇", &fan.cpu_rpm.to_string(), "RPM", fan.cpu_rpm as f32 / 7000.0, pal.accent, &format!("占空 {}%", fan.cpu_duty), contour, spot);
            kpi_card(ui, pal, cw, "GPU 风扇", &fan.gpu1_rpm.to_string(), "RPM", fan.gpu1_rpm as f32 / 7000.0, Color32::from_rgb(0x00, 0xBD, 0x13), &format!("占空 {}%", fan.gpu1_duty), contour, spot);
            kpi_card(ui, pal, cw, "南桥风扇", &fan.fan3_rpm.to_string(), "RPM", fan.fan3_rpm as f32 / 7000.0, Color32::from_rgb(0xA8, 0x55, 0xF7), &format!("占空 {}%", fan.fan3_duty), contour, spot);
            kpi_card(ui, pal, cw, "CPU 温度", &ct.to_string(), "°C", ct as f32 / 100.0, Color32::from_rgb(0xFF, 0x77, 0x00), "EC 温度（同官方）", contour, spot);
            kpi_card(ui, pal, cw, "GPU 核心温度", &gt.to_string(), "°C", gt as f32 / 100.0, Color32::from_rgb(0xEB, 0x49, 0x3D), &format!("功耗 {:.1} W", pwr), contour, spot);
        });

        ui.add_space(14.0);

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            let left_w = (total_w - 14.0) * 0.63;
            let right_w = (total_w - 14.0) * 0.37;

            ui.allocate_ui(vec2(left_w, 360.0), |ui| {
                let resp = panel_frame(pal).show(ui, |ui| {
                    ui.set_width(left_w - 32.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("实时趋势").size(16.0).strong().color(pal.text));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.allocate_ui(vec2(176.0, 40.0), |ui| {
                                let labels = ["温度", "转速"];
                                coui::segmented(ui, "chart_seg", &labels, &mut self.chart_sel, pal);
                            });
                        });
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let (la, lb) = if self.chart_sel == 0 { ("● CPU 温度 (°C)", "● GPU 温度 (°C)") } else { ("● CPU 转速 (RPM)", "● GPU 转速 (RPM)") };
                        ui.label(RichText::new(la).size(12.0).color(pal.accent));
                        ui.add_space(14.0);
                        ui.label(RichText::new(lb).size(12.0).color(Color32::from_rgb(0x00, 0xBD, 0x13)));
                    });
                    draw_trend_chart(ui, pal, self.chart_sel, &self.shared);
                });
                panel_lighting(ui, resp.response.rect, pal, contour, spot);
            });

            ui.allocate_ui(vec2(right_w, 360.0), |ui| {
                let resp = panel_frame(pal).show(ui, |ui| {
                    ui.set_width(right_w - 32.0);
                    ui.label(RichText::new("系统与电源").size(16.0).strong().color(pal.text));
                    ui.add_space(10.0);
                    let cpu_u = sys.get("cpu_util").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                    let gpu_u = sys.get("gpu").and_then(|g| g.get("gpu_util")).and_then(|v| v.as_u64()).unwrap_or(0) as f32;
                    let pwr_f = pwr as f32;
                    let mem_u = sys.get("mem_percent").and_then(|v| v.as_u64()).unwrap_or(0) as f32;
                    meter_row(ui, pal, "CPU 占用率", cpu_u / 100.0, &format!("{:.0}%", cpu_u), pal.accent);
                    meter_row(ui, pal, "GPU 占用率", gpu_u / 100.0, &format!("{:.0}%", gpu_u), Color32::from_rgb(0x00, 0xBD, 0x13));
                    meter_row(ui, pal, "GPU 功耗", pwr_f / 140.0, &format!("{:.1} W", pwr_f), Color32::from_rgb(0xB8, 0x4D, 0xFF));
                    meter_row(ui, pal, "内存占用", mem_u / 100.0, &format!("{:.0}%", mem_u), Color32::from_rgb(0x00, 0xA1, 0xFF));
                    let mu_gb = sys.get("mem_used_gb").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    let mt_gb = sys.get("mem_total_gb").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    ui.label(RichText::new(format!("内存 {} / {} GB", mu_gb, mt_gb)).size(11.5).color(pal.text2));
                    ui.add_space(10.0);
                    coui::divider(ui, pal);
                    let bp = sys.get("battery_percent").and_then(|v| v.as_u64());
                    let ac = sys.get("ac_online").and_then(|v| v.as_bool());
                    let chg = sys.get("charging").and_then(|v| v.as_bool()).unwrap_or(false);
                    let ac_str = match ac {
                        Some(true) => if chg { "电源已连接 · 充电中" } else { "电源适配器已连接" },
                        Some(false) => "电池供电中",
                        None => "电源状态未知",
                    };
                    ui.add_space(8.0);
                    ui.label(RichText::new(format!("电量 {}%  ·  {}", bp.map(|p| p.to_string()).unwrap_or("--".into()), ac_str)).size(13.0).strong().color(pal.text));
                });
                panel_lighting(ui, resp.response.rect, pal, contour, spot);
            });
        });

        coui::group(ui, pal, Some("快捷风扇控制"), Some("点击胶囊分段快速切换风扇模式；切换至「自定义」前建议先在「风扇与曲线」页应用自定义曲线。"), contour, spot, |ui| {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                let labels = ["自动", "安静", "全速", "Max-Q", "IFSC", "自定义"];
                let mut sel = self.fan_sel;
                if coui::segmented(ui, "ov_fan_seg", &labels, &mut sel, pal) {
                    self.apply_fan_seg(sel);
                }
            });
            ui.add_space(8.0);
        });
    }

    fn page_fans(&mut self, ui: &mut Ui, content_w: f32, pal: &Palette, contour: bool, spot: bool) {
        let fan = self.shared.snapshot.lock().unwrap().fan.clone();
        coui::group(ui, pal, Some("三风扇实时状态（CPU / GPU / 南桥）"), Some("南桥（系统）风扇在低负载时具备停转特性（0 RPM），负载升高后自动起转（全速约 4800+ RPM），属正常现象。"), contour, spot, |ui| {
            ui.add_space(8.0);
            let inner_w = (content_w - 32.0).max(300.0);
            let col_w = ((inner_w - 32.0) / 3.0).max(120.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                fan_stat_block(ui, pal, col_w, "CPU 风扇", fan.cpu_rpm, fan.cpu_duty, pal.accent);
                fan_stat_block(ui, pal, col_w, "GPU 风扇", fan.gpu1_rpm, fan.gpu1_duty, Color32::from_rgb(0x00, 0xBD, 0x13));
                fan_stat_block(ui, pal, col_w, "南桥风扇", fan.fan3_rpm, fan.fan3_duty, Color32::from_rgb(0xA8, 0x55, 0xF7));
            });
            ui.add_space(8.0);
        });
        coui::group(ui, pal, Some("风扇模式"), Some("全速模式已实测可将双风扇拉至约 6000 RPM；点击「自动」立即恢复 EC 自动调速。"), contour, spot, |ui| {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                let labels = ["自动", "安静", "全速", "Max-Q", "IFSC", "自定义"];
                let mut sel = self.fan_sel;
                if coui::segmented(ui, "fans_mode_seg", &labels, &mut sel, pal) {
                    self.apply_fan_seg(sel);
                }
            });
            ui.add_space(8.0);
        });

        let resp = panel_frame(pal).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("三风扇 10 段自定义曲线（10°C ~ 120°C）").size(16.0).strong().color(pal.text));
                if self.curve_dirty {
                    ui.add_space(12.0);
                    ui.label(RichText::new("● 有未写入的修改").size(12.0).color(Color32::from_rgb(0xFF, 0xB2, 0x00)));
                }
            });
            ui.add_space(8.0);
            let labels = ["CPU 风扇", "GPU 风扇", "南桥风扇"];
            let mut sel = self.curve_fan.min(2);
            if coui::segmented(ui, "curve_fan_seg", &labels, &mut sel, pal) && sel != self.curve_fan {
                self.curve_fan = sel;
                self.selected_point = 0;
                self.drag_point = None;
            }
            ui.add_space(10.0);
            draw_fan10_editor(self, ui, pal);
            ui.add_space(10.0);

            {
                let fan = self.curve_fan.min(2);
                let s = self.curves[fan].pts.iter().map(|p| format!("{}°/{}%", p.temp, p.duty)).collect::<Vec<_>>().join("  ·  ");
                ui.label(RichText::new(s).size(11.5).color(pal.text2));
            }
            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                let fan = self.curve_fan.min(2);
                let idx = self.selected_point.min(9);
                ui.label(RichText::new(format!("选中点 P{} / 10：", idx + 1)).size(12.5).color(pal.text2));
                if coui::button(ui, "◀ 上一点", BtnKind::Secondary, 84.0, pal) {
                    self.selected_point = if idx == 0 { 9 } else { idx - 1 };
                }
                ui.add_space(4.0);
                if coui::button(ui, "下一点 ▶", BtnKind::Secondary, 84.0, pal) {
                    self.selected_point = (idx + 1) % 10;
                }
                ui.add_space(10.0);
                let pts = &mut self.curves[fan].pts;
                let mut t = pts[idx].temp as i32;
                let mut d = pts[idx].duty as i32;
                let lo = if idx == 0 { 10 } else { pts[idx - 1].temp as i32 + 1 };
                let hi = if idx == 9 { 120 } else { pts[idx + 1].temp as i32 - 1 };
                let hi = hi.max(lo);
                ui.label(RichText::new("温度").size(12.0).color(pal.text2));
                let ct = ui.add(egui::DragValue::new(&mut t).range(lo..=hi).suffix(" °C")).changed();
                ui.label(RichText::new("转速").size(12.0).color(pal.text2));
                let cd = ui.add(egui::DragValue::new(&mut d).range(0..=100).suffix(" %")).changed();
                if ct || cd {
                    pts[idx] = FanPt { temp: t.clamp(lo, hi) as u8, duty: d.clamp(0, 100) as u8 };
                    self.curve_dirty = true;
                }
                let max_rpm = self.curve_max_rpm[fan] as u32;
                let est = (max_rpm * pts[idx].duty as u32 + 50) / 100;
                ui.add_space(6.0);
                ui.label(RichText::new(format!("≈ {} RPM（最大 {} RPM）", est, max_rpm)).size(11.5).color(pal.text2));
            });

            ui.add_space(12.0);
            ui.horizontal_wrapped(|ui| {
                if coui::button(ui, "保存并启用自定义", BtnKind::Primary, 170.0, pal) {
                    self.apply_curve_now();
                }
                ui.add_space(8.0);
                if coui::button(ui, "恢复出厂曲线", BtnKind::Secondary, 140.0, pal) {
                    self.send(state::Cmd::RestoreFactoryCurve);
                    self.curve_dirty = false;
                }
                ui.add_space(8.0);
                if coui::button(ui, "恢复已存曲线", BtnKind::Secondary, 140.0, pal) {
                    self.send(state::Cmd::RestoreSavedCurve);
                    self.curve_dirty = false;
                }
                ui.add_space(8.0);
                if coui::button(ui, "重新读取 EC", BtnKind::Secondary, 124.0, pal) {
                    self.send(state::Cmd::RefreshNow);
                    self.curve_dirty = false;
                }
                ui.add_space(8.0);
                if coui::button(ui, "导出曲线", BtnKind::Secondary, 104.0, pal) {
                    if let Some(path) = filedlg::save_curves_dialog() {
                        let json = fan10::export_curves_json(&self.curves, &self.curve_max_rpm);
                        match std::fs::write(&path, json) {
                            Ok(_) => self.shared.push_toast(format!("三风扇曲线已导出到 {}", path.display()), false),
                            Err(e) => self.shared.push_toast(format!("导出失败: {}", e), true),
                        }
                    }
                }
                ui.add_space(8.0);
                if coui::button(ui, "导入曲线", BtnKind::Secondary, 104.0, pal) {
                    if let Some(path) = filedlg::open_curves_dialog() {
                        let parsed = std::fs::read_to_string(&path)
                            .map_err(|e| format!("读取文件失败: {}", e))
                            .and_then(|s| fan10::parse_curves_json(&s));
                        match parsed {
                            Ok(c) => {
                                self.curves = c;
                                self.curve_dirty = true;
                                self.selected_point = 0;
                                self.shared.push_toast("已导入曲线到编辑器（尚未写入 EC），点击「保存并启用自定义」生效".into(), false);
                            }
                            Err(e) => self.shared.push_toast(format!("导入失败: {}", e), true),
                        }
                    }
                }
            });
        });
        panel_lighting(ui, resp.response.rect, pal, contour, spot);

        ui.add_space(10.0);
        ui.label(RichText::new("说明：三个风扇（CPU / GPU / 南桥）各 10 个温度点，温度可设 10~120°C、转速为最大转速的 0~100%。保存时按原厂顺序执行：先切「自定义」档，再写入 RPM 表（CPU+GPU 走 PK04/41，南桥走 PK04/43），写入后立即生效，并同步写入 CC40 的 profile_Fan.xml。南桥风扇受 EC 启停温度门控（低于约 55°C 停转），温度升高后按曲线运转。").size(12.0).color(pal.text2));
    }

    fn page_rgb(&mut self, ui: &mut Ui, content_w: f32, pal: &Palette, contour: bool, spot: bool) {
        let kb_type = self.shared.snapshot.lock().unwrap().kb_type;
        let (ob_supported, ob_on) = { let s = self.shared.snapshot.lock().unwrap(); (s.extras.override_boot_supported, s.extras.override_boot) };
        let total_w = content_w;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            let left_w = (total_w - 14.0) * 0.61;
            let right_w = (total_w - 14.0) * 0.39;

            ui.allocate_ui(vec2(left_w, 420.0), |ui| {
                let resp = panel_frame(pal).show(ui, |ui| {
                    ui.set_width(left_w - 32.0);
                    ui.label(RichText::new("键盘灯效实时预览").size(16.0).strong().color(pal.text));
                    ui.add_space(12.0);
                    draw_keyboard_preview(ui, pal, self.rgb_enabled, self.rgb_color, self.rgb_brightness);
                    ui.add_space(14.0);
                    coui::divider(ui, pal);
                    ui.add_space(10.0);
                    ui.label(RichText::new("预设颜色（点击立即应用）").size(12.5).color(pal.text2));
                    ui.add_space(8.0);
                    let presets: [[u8; 3]; 8] = [
                        [235, 59, 47], [255, 119, 0], [255, 178, 0], [0, 189, 19],
                        [0, 213, 255], [0, 128, 255], [168, 85, 247], [255, 255, 255],
                    ];
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        ui.add_space(4.0);
                        for col in presets {
                            let (r, resp) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::click());
                            let p = ui.painter();
                            p.circle_filled(r.center(), 12.5, Color32::from_rgb(col[0], col[1], col[2]));
                            let selected = self.rgb_color == col;
                            p.circle_stroke(r.center(), if selected { 15.0 } else { 13.0 }, Stroke::new(if selected { 2.5_f32 } else { 1.0_f32 }, if selected { pal.accent } else { pal.divider }));
                            if resp.clicked() {
                                self.rgb_color = col;
                                self.rgb_enabled = true;
                                self.send_rgb();
                            }
                        }
                    });
                    ui.add_space(10.0);
                    ui.label(RichText::new(format!("单区 RGB15 静态背光（KBTP = {}），支持整块键盘颜色、亮度与开关。", kb_type)).size(11.5).color(pal.text2));
                });
                panel_lighting(ui, resp.response.rect, pal, contour, spot);
            });

            ui.allocate_ui(vec2(right_w, 420.0), |ui| {
                let resp = panel_frame(pal).show(ui, |ui| {
                    ui.set_width(right_w - 32.0);
                    ui.label(RichText::new("灯效模式与颜色").size(16.0).strong().color(pal.text));
                    ui.add_space(8.0);
                    let modes = ["静态", "呼吸", "波浪", "彩虹", "随机"];
                    let mode_ids = ["static", "breath", "wave", "cycle", "random"];
                    let mut mi = mode_ids.iter().position(|m| *m == self.rgb_mode).unwrap_or(0);
                    ui.add_space(4.0);
                    if coui::segmented(ui, "rgb_mode_seg", &modes, &mut mi, pal) {
                        self.rgb_mode = mode_ids[mi].to_string();
                        self.rgb_enabled = true;
                        self.send_rgb();
                    }
                    ui.add_space(6.0);
                    let mut en = self.rgb_enabled;
                    if coui::switch_row(ui, "rgb_sw_main", "键盘背光开关", Some("关闭后立即熄灭背光"), &mut en, pal) {
                        self.rgb_enabled = en;
                        self.send_rgb();
                    }
                    coui::divider(ui, pal);
                    let mut br = self.rgb_brightness;
                    let committed = coui::slider_row(ui, "rgb_b_slider", "背光亮度", &mut br, pal);
                    let changed_val = br != self.rgb_brightness;
                    self.rgb_brightness = br;
                    if committed {
                        self.send_rgb();
                    } else if changed_val {
                        ui.ctx().request_repaint();
                    }
                    coui::divider(ui, pal);
                    ui.horizontal(|ui| {
                        ui.add_space(10.0);
                        ui.label(RichText::new("精确调色 (RGB)").size(14.0).color(pal.text));
                        ui.add_space(12.0);
                        if ui.color_edit_button_srgb(&mut self.rgb_color).changed() {
                            self.rgb_enabled = true;
                            self.send_rgb();
                        }
                    });
                    coui::divider(ui, pal);
                    let mut fade = self.rgb_fade;
                    if coui::switch_row(ui, "rgb_fade_sw", "平滑渐变过渡", Some("约 0.3 秒软件过渡换色"), &mut fade, pal) {
                        self.rgb_fade = fade;
                    }
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.add_space(10.0);
                        if coui::button(ui, "立即应用到键盘", BtnKind::Primary, right_w - 92.0, pal) {
                            self.send_rgb();
                        }
                    });
                });
                panel_lighting(ui, resp.response.rect, pal, contour, spot);
            });
        });

      

  coui::group(
            ui, pal,
            Some("覆盖开机引导灯效（Boot Effect）"),
            Some("开启后，BIOS 开机时的引导灯效会被你的自定义灯效覆盖；即便重启进入桌面，键盘也会保持你的设定。切换上方灯效模式或颜色也会立即覆盖正在运行的灯效。"),
            contour, spot,
            |ui| {
                let mut b = ob_on;
                if coui::switch_row(ui, "sw_override_boot", "覆盖引导灯效（Override Boot Effect）", Some(if ob_supported { "固件已支持（读取自 EC 配置）" } else { "固件标志未上报（可尝试开启）" }), &mut b, pal) {
                    self.send(state::Cmd::SetOverrideBoot(b));
                }
            },
        );
    }

    fn page_quick(&mut self, ui: &mut Ui, _content_w: f32, pal: &Palette, contour: bool, spot: bool) {
        let ex = self.shared.snapshot.lock().unwrap().extras.clone();
        let hold = self.slider_hold_until.map(|u| Instant::now() < u).unwrap_or(false);
        if !hold {
            self.sl_brightness = ex.brightness;
            self.sl_volume = ex.volume;
            self.sl_bluelight = ex.bluelight_level;
        }

        coui::group(ui, pal, Some("键盘热键与设备开关"), Some("Win键锁 / Win-Fn 交换 / Fn键锁 三个参数固件要求一起写入，本软件会自动原子同步写入并回读校验。触摸板切换调用原厂热键。"), contour, spot, |ui| {
            let mut wl = ex.win_lock;
            if coui::switch_row(ui, "q_winlock", "Win 键锁", Some("锁定左 Windows 键，防止游戏中误触弹出开始菜单"), &mut wl, pal) {
                self.send(state::Cmd::SetKeyLocks { fn_lock: ex.fn_lock, win_lock: wl, swap: ex.win_fn_swap });
                if let Ok(mut s) = self.shared.snapshot.lock() { s.extras.win_lock = wl; }
            }
            coui::divider(ui, pal);
            let mut sw = ex.win_fn_swap;
            if coui::switch_row(ui, "q_winswap", "Win-Fn 交换", Some("交换 Windows 键与 Fn 键的位置功能"), &mut sw, pal) {
                self.send(state::Cmd::SetKeyLocks { fn_lock: ex.fn_lock, win_lock: ex.win_lock, swap: sw });
                if let Ok(mut s) = self.shared.snapshot.lock() { s.extras.win_fn_swap = sw; }
            }
            coui::divider(ui, pal);
            let mut fl = ex.fn_lock;
            if coui::switch_row(ui, "q_fnlock", "Fn 键锁", Some("开启后无需按住 Fn 即可直接触发 F1~F12 功能"), &mut fl, pal) {
                self.send(state::Cmd::SetKeyLocks { fn_lock: fl, win_lock: ex.win_lock, swap: ex.win_fn_swap });
                if let Ok(mut s) = self.shared.snapshot.lock() { s.extras.fn_lock = fl; }
            }
            coui::divider(ui, pal);
            let mut tp = ex.touchpad_enabled;
            if coui::switch_row(ui, "q_touchpad", "触摸板", Some("开启表示触摸板可用；关闭表示锁定触摸板"), &mut tp, pal) {
                self.send(state::Cmd::SetTouchpad(tp));
                if let Ok(mut s) = self.shared.snapshot.lock() { s.extras.touchpad_enabled = tp; }
            }
            coui::divider(ui, pal);
            let mut cam = ex.camera_enabled;
            if coui::switch_row(ui, "q_camera", "摄像头", Some("硬件级开关 EC 摄像头电源（关闭时系统 USB 摄像头断开）"), &mut cam, pal) {
                self.send(state::Cmd::SetCamera(cam));
                if let Ok(mut s) = self.shared.snapshot.lock() { s.extras.camera_enabled = cam; }
            }
        });

        coui::group(ui, pal, Some("系统锁键与网络"), None, contour, spot, |ui| {
            let mut cap = ex.caps_lock;
            if coui::switch_row(ui, "q_caps", "Caps Lock（大写锁定）", None, &mut cap, pal) {
                self.send(state::Cmd::SetLockKey { vk: 0x14, on: cap, label: "Caps Lock".into() });
                if let Ok(mut s) = self.shared.snapshot.lock() { s.extras.caps_lock = cap; }
            }
            coui::divider(ui, pal);
            let mut num = ex.num_lock;
            if coui::switch_row(ui, "q_num", "Num Lock（小键盘锁定）", None, &mut num, pal) {
                self.send(state::Cmd::SetLockKey { vk: 0x90, on: num, label: "Num Lock".into() });
                if let Ok(mut s) = self.shared.snapshot.lock() { s.extras.num_lock = num; }
            }
            coui::divider(ui, pal);
            let mut scr = ex.scroll_lock;
            if coui::switch_row(ui, "q_scr", "Scr Lock（滚动锁定）", None, &mut scr, pal) {
                self.send(state::Cmd::SetLockKey { vk: 0x91, on: scr, label: "Scr Lock".into() });
                if let Ok(mut s) = self.shared.snapshot.lock() { s.extras.scroll_lock = scr; }
            }
            coui::divider(ui, pal);
            let mut air = ex.airplane_on;
            if coui::switch_row(ui, "q_air", "飞行模式", Some("开启会关闭无线 Wi-Fi 射频，请谨慎操作"), &mut air, pal) {
                self.send(state::Cmd::SetAirplane(air));
                if let Ok(mut s) = self.shared.snapshot.lock() { s.extras.airplane_on = air; }
            }
        });

        coui::group(ui, pal, Some("蓝光滤镜、屏幕亮度与系统声音"), Some("蓝光滤镜与官方 Control Center 参数同步（0~10 档，0 为关闭）；屏幕亮度与音量在滑条松手时生效。"), contour, spot, |ui| {
            let mut b = self.sl_bluelight;
            let dstr = format!("{} / 10 档", b);
            let (committed, dragging) = coui::slider_row_ex(ui, "sl_blue", "蓝光滤镜（强度 0~10）", &mut b, 10, &dstr, pal);
            self.sl_bluelight = b;
            if dragging || committed {
                self.slider_hold_until = Some(Instant::now() + Duration::from_millis(1500));
            }
            if committed {
                self.send(state::Cmd::SetBlueLight(b));
            }
            coui::divider(ui, pal);
            let mut br = self.sl_brightness;
            let bd = format!("{}%", br);
            let (committed_b, drag_b) = coui::slider_row_ex(ui, "sl_bri", "屏幕亮度", &mut br, 100, &bd, pal);
            self.sl_brightness = br;
            if drag_b || committed_b {
                self.slider_hold_until = Some(Instant::now() + Duration::from_millis(2000));
            }
            if committed_b {
                self.send(state::Cmd::SetBrightness(br));
            }
            coui::divider(ui, pal);
            let mut v = self.sl_volume;
            let vd = format!("{}%", v);
            let (committed_v, drag_v) = coui::slider_row_ex(ui, "sl_vol", "系统声音（主音量）", &mut v, 100, &vd, pal);
            self.sl_volume = v;
            if drag_v || committed_v {
                self.slider_hold_until = Some(Instant::now() + Duration::from_millis(2000));
            }
            if committed_v {
                self.send(state::Cmd::SetVolume(v));
            }
        });

        let cur_label = extra::gpu_mode_label(ex.gpu_mux_uid);
        coui::group(
            ui, pal,
            Some("显卡输出模式（MUX，重启后生效）"),
            Some("重要：显卡模式写入后需要【手动重启电脑】才会真正切换硬件输出模式。本软件只负责写入目标配置，绝不会自动关机或重启。"),
            contour, spot,
            |ui| {
                kv_row(ui, pal, "当前生效模式", cur_label);
                coui::divider(ui, pal);
                if let Some(tgt) = ex.gpu_target_uid {
                    if tgt != ex.gpu_mux_uid {
                        kv_row(ui, pal, "下次启动目标（待重启）", extra::gpu_mode_label(tgt));
                        coui::divider(ui, pal);
                    }
                }
                let d_supported = ex.gpu_mux_mask == 0 || (ex.gpu_mux_mask & 0x02) != 0;
                let m_supported = ex.gpu_mux_mask == 0 || (ex.gpu_mux_mask & 0x04) != 0;
                ui.add_space(4.0);
                if d_supported {
                    let target_shown = ex.gpu_target_uid.unwrap_or(ex.gpu_mux_uid);
                    if perf_mode_row(ui, pal, "Discrete GPU only（独显直连）", "仅使用独立显卡输出，性能最高，适合外接屏与游戏，需重启", (0xEB, 0x3B, 0x2F), target_shown == 2) {
                        self.send(state::Cmd::SetGpuMux(2));
                    }
                }
                if m_supported {
                    coui::divider(ui, pal);
                    let target_shown = ex.gpu_target_uid.unwrap_or(ex.gpu_mux_uid);
                    if perf_mode_row(ui, pal, "MSHybrid（混合模式）", "核显+独显混合输出（Optimus），兼顾续航与外接扩展，需重启", (0x00, 0xBD, 0x13), target_shown == 3) {
                        self.send(state::Cmd::SetGpuMux(3));
                    }
                }
                ui.add_space(6.0);
            },
        );
    }

    fn page_power(&mut self, ui: &mut Ui, _content_w: f32, pal: &Palette, contour: bool, spot: bool) {
        let (perf_now, h2ram) = {
            let s = self.shared.snapshot.lock().unwrap_or_else(|e| e.into_inner());
            (s.perf_mode.clone(), s.h2ram_raw)
        };
        coui::group(ui, pal, Some("性能档位"), Some("切换前校验 PSF4 bit2 / PSF5 bit0 固件门控，写入后通过 H2RAM 读取 EC 内部寄存器确认生效。"), contour, spot, |ui| {
            ui.add_space(4.0);

            let modes_desc = [
                ("quiet", "安静 Quiet", "静音办公，优先压低风扇噪声与功耗", (0x00, 0xBD, 0x13)),
                ("pwrsaving", "省电 Power Saving", "降低功耗上限，换取更长离电续航", (0x00, 0xA1, 0xFF)),
                ("performance", "性能 Performance", "高功耗释放，适合游戏与渲染重载", (0xEB, 0x3B, 0x2F)),
                ("entertainment", "娱乐 Entertainment", "均衡日常娱乐与游戏（原厂默认档位）", (0xFF, 0xB2, 0x00)),
            ];
            for (i, (id, title, desc, rgb)) in modes_desc.iter().enumerate() {
                let active = perf_now.as_deref() == Some(*id);
                if perf_mode_row(ui, pal, title, desc, *rgb, active) {
                    self.send(state::Cmd::SetPerfMode(id.to_string()));
                }
                if i < modes_desc.len() - 1 {
                    coui::divider(ui, pal);
                }
            }
            ui.add_space(6.0);
        });

        coui::group(ui, pal, Some("EC 固件实时回读（H2RAM）"), Some("安全说明：EC Mode 4（Boost, 0x42）会绕过 180W 整机降功保护，需要 230W+ 电源适配器。本软件默认禁写 Mode 4 以保护电源；若外部工具已开启，上方会显示「增强」并可直接切回普通档位。"), contour, spot, |ui| {
            kv_row(ui, pal, "当前解码模式", perf_now.as_deref().map(hw::perf_mode_label).unwrap_or("未知"));
            coui::divider(ui, pal);
            kv_row(ui, pal, "EC[0x01D9] 原始字节", &format!("0x{:02X}", h2ram));
            coui::divider(ui, pal);
            kv_row(ui, pal, "性能模式固件门控", if self.shared.caps.power_modes.performance { "已开启（PSF4 bit2 与 PSF5 bit0）" } else { "未开启" });
            ui.add_space(6.0);
        });
    }

    fn page_doctor(&mut self, ui: &mut Ui, _content_w: f32, pal: &Palette, contour: bool, spot: bool) {
        coui::group(ui, pal, Some("外观与运行偏好"), Some("「启动时恢复配置」默认关闭，避免软件未经确认就改变你的风扇策略。开启后每次启动自动重放已保存的风扇/性能/RGB 设置。"), contour, spot, |ui| {
            let mut cg = self.contour_glow;
            if coui::switch_row(ui, "pref_contour", "凝光轮廓光与内晕", Some("ColorOS 17 材质边框高光与顶部内晕"), &mut cg, pal) {
                self.contour_glow = cg;
                self.persist_ui_prefs();
            }
            coui::divider(ui, pal);
            let mut sp = self.spotlight;
            if coui::switch_row(ui, "pref_spot", "鼠标跟手光 (Spotlight)", Some("鼠标悬停/按压卡片时出现径向渐变光晕"), &mut sp, pal) {
                self.spotlight = sp;
                self.persist_ui_prefs();
            }
            coui::divider(ui, pal);
            let mut ao = self.apply_on_start;
            if coui::switch_row(ui, "pref_autostart", "启动时恢复已保存配置", None, &mut ao, pal) {
                self.apply_on_start = ao;
                self.persist_ui_prefs();
            }
        });

        let need_refresh = self.doctor_cache.as_ref().map(|(t, _)| t.elapsed().as_secs_f32() > 5.0).unwrap_or(true);
        if need_refresh {
            self.doctor_cache = Some((Instant::now(), self.shared.doctor_json()));
        }

        coui::group(ui, pal, Some("硬件与驱动诊断报告"), None, contour, spot, |ui| {
            if let Some((_, d)) = &self.doctor_cache {
                let m = &d["machine"];
                kv_row(ui, pal, "OEM / 型号", &format!("{} / {}", m["manufacturer"].as_str().unwrap_or("--"), m["model"].as_str().unwrap_or("--")));
                coui::divider(ui, pal);
                kv_row(ui, pal, "主板 / BIOS", &format!("{} / {}", m["board_product"].as_str().unwrap_or("--"), m["bios_version"].as_str().unwrap_or("--")));
                coui::divider(ui, pal);
                kv_row(ui, pal, "CPU", m["cpu_name"].as_str().unwrap_or("--"));
                coui::divider(ui, pal);
                kv_row(ui, pal, "GPU", m["gpu_name"].as_str().unwrap_or("--"));
                coui::divider(ui, pal);
                kv_row(ui, pal, "通信 DLL", d["transport"]["dll_path"].as_str().unwrap_or("--"));
                coui::divider(ui, pal);
                let svcs = &d["services"];
                kv_row(ui, pal, "CCDCHUService / AcpiBridge", &format!("{} / {}", svcs["CCDCHUService"]["state"].as_str().unwrap_or("?"), svcs["AcpiBridge"]["state"].as_str().unwrap_or("?")));
                coui::divider(ui, pal);
                let g = &d["gcmd"];
                kv_row(ui, pal, "GCMD 122 / 96 / 16", &format!("{} / {} / {}", g["122_PSF2"].as_str().unwrap_or(""), g["96_PSF4"].as_str().unwrap_or(""), g["16_PSF5"].as_str().unwrap_or("")));
                coui::divider(ui, pal);
                kv_row(ui, pal, "GCMD 60 / 82 / KBTP", &format!("{} / {} / {}", g["60_GPU"].as_str().unwrap_or(""), g["82_PSF1"].as_str().unwrap_or(""), g["kb_type"]));
                coui::divider(ui, pal);
                kv_row(ui, pal, "命令 12 原始缓冲", d["live"]["raw_cmd12_26B"].as_str().unwrap_or("--"));
            }
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if coui::button(ui, "复制 JSON 诊断报告", BtnKind::Primary, 200.0, pal) {
                    if let Some((_, d)) = &self.doctor_cache {
                        ui.ctx().copy_text(serde_json::to_string_pretty(d).unwrap_or_default());
                        self.shared.push_toast("JSON 诊断报告已复制到剪贴板".into(), false);
                    }
                }
                ui.add_space(10.0);
                if coui::button(ui, "刷新诊断", BtnKind::Secondary, 130.0, pal) {
                    self.doctor_cache = Some((Instant::now(), self.shared.doctor_json()));
                    self.send(state::Cmd::RefreshNow);
                }
            });
            ui.add_space(4.0);
        });
    }
}

// =====================================================================
// Pure-Rust painted helper widgets & canvases
// =====================================================================

#[allow(clippy::too_many_arguments)]
fn kpi_card(ui: &mut Ui, pal: &Palette, width: f32, title: &str, value: &str, unit: &str, frac: f32, ring_col: Color32, foot: &str, contour: bool, spot: bool) {
    ui.allocate_ui(vec2(width, 118.0), |ui| {
        let resp = panel_frame(pal).show(ui, |ui| {
            ui.set_width((width - 32.0).max(80.0));
            ui.label(RichText::new(title).size(12.5).color(pal.text2));
            ui.horizontal(|ui| {
                ui.label(RichText::new(value).size(26.0).strong().color(pal.text));
            });
            ui.label(RichText::new(unit).size(10.5).color(pal.text2));
            ui.label(RichText::new(foot).size(10.0).color(pal.text2));
        });
        let r = resp.response.rect;
        arc_ring(ui.painter(), Pos2::new(r.right() - 28.0, r.top() + 44.0), 18.0, frac, pal.seg_track, ring_col, 4.5);
        panel_lighting(ui, r, pal, contour, spot);
    });
}

fn kv_row(ui: &mut Ui, pal: &Palette, key: &str, val: &str) {
    ui.horizontal(|ui| {
        ui.add_space(6.0);
        ui.label(RichText::new(key).size(13.0).color(pal.text2));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(6.0);
            ui.label(RichText::new(val.to_string()).size(12.5).color(pal.text));
        });
    });
}

fn meter_row(ui: &mut Ui, pal: &Palette, label: &str, frac: f32, val_str: &str, col: Color32) {
    ui.horizontal(|ui| {
        ui.add_space(4.0);
        ui.label(RichText::new(label).size(12.5).color(pal.text2));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(4.0);
            ui.label(RichText::new(val_str.to_string()).size(12.5).strong().color(pal.text));
        });
    });
    ui.add_space(4.0);
    let w = (ui.available_width() - 8.0).max(40.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 8.0), Sense::hover());
    progress_bar(ui.painter(), Rect::from_center_size(rect.center(), vec2(w, 8.0)), frac, col, pal.seg_track);
    ui.add_space(10.0);
}

fn perf_mode_row(ui: &mut Ui, pal: &Palette, title: &str, desc: &str, icon_rgb: (u8, u8, u8), active: bool) -> bool {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 66.0), Sense::click());
    let p = ui.painter();
    if active {
        let tint = Color32::from_rgba_unmultiplied(pal.accent.r(), pal.accent.g(), pal.accent.b(), 28);
        p.rect_filled(rect.shrink2(vec2(0.0, 2.0)), CornerRadius::same(16), tint);
    } else if resp.hovered() {
        p.rect_filled(rect.shrink2(vec2(0.0, 2.0)), CornerRadius::same(16), pal.hover_fill);
    }
    let ic = Pos2::new(rect.left() + 30.0, rect.center().y);
    p.circle_filled(ic, 15.0, Color32::from_rgba_unmultiplied(icon_rgb.0, icon_rgb.1, icon_rgb.2, 42));
    p.circle_filled(ic, 6.5, Color32::from_rgb(icon_rgb.0, icon_rgb.1, icon_rgb.2));
    p.text(Pos2::new(rect.left() + 58.0, rect.top() + 23.0), Align2::LEFT_CENTER, title, egui::FontId::new(14.5, egui::FontFamily::Proportional), pal.text);
    p.text(Pos2::new(rect.left() + 58.0, rect.bottom() - 19.0), Align2::LEFT_CENTER, desc, egui::FontId::new(12.0, egui::FontFamily::Proportional), pal.text2);
    if active {
        p.circle_filled(Pos2::new(rect.right() - 26.0, rect.center().y), 9.0, pal.accent);
        p.circle_filled(Pos2::new(rect.right() - 26.0, rect.center().y), 4.0, Color32::WHITE);
    } else {
        p.circle_stroke(Pos2::new(rect.right() - 26.0, rect.center().y), 9.0, Stroke::new(1.5_f32, pal.divider));
    }
    resp.clicked()
}

fn draw_trend_chart(ui: &mut Ui, pal: &Palette, mode: usize, shared: &Arc<Shared>) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(w, 255.0), Sense::hover());
    let p = ui.painter_at(rect);
    let pad_l = 40.0;
    let pad_r = 12.0;
    let pad_t = 12.0;
    let pad_b = 24.0;
    let cw = rect.width() - pad_l - pad_r;
    let ch = rect.height() - pad_t - pad_b;
    let max_v = if mode == 0 { 100.0 } else { 7000.0 };

    let grid_col = if pal.dark { Color32::from_rgba_unmultiplied(255, 255, 255, 22) } else { Color32::from_rgba_unmultiplied(0, 0, 0, 20) };
    for i in 0..=4 {
        let y = rect.top() + pad_t + ch * (i as f32 / 4.0);
        p.line_segment([Pos2::new(rect.left() + pad_l, y), Pos2::new(rect.right() - pad_r, y)], Stroke::new(1.0_f32, grid_col));
        let val = (max_v * (1.0 - i as f32 / 4.0)) as i32;
        p.text(Pos2::new(rect.left() + 4.0, y), Align2::LEFT_CENTER, format!("{}", val), egui::FontId::new(10.5, egui::FontFamily::Proportional), pal.text2);
    }

    let hist = shared.history.lock().map(|h| h.clone()).unwrap_or_default();
    if hist.len() < 2 {
        p.text(rect.center(), Align2::CENTER_CENTER, "正在收集采样数据…", egui::FontId::new(13.0, egui::FontFamily::Proportional), pal.text2);
        return;
    }

    let pts_a: Vec<Pos2> = hist.iter().enumerate().map(|(i, hp)| {
        let v = if mode == 0 { hp.cpu_temp.unwrap_or(0) as f32 } else { hp.cpu_rpm as f32 };
        Pos2::new(rect.left() + pad_l + cw * (i as f32 / 59.0), rect.top() + pad_t + ch - (v.clamp(0.0, max_v) / max_v) * ch)
    }).collect();
    let pts_b: Vec<Pos2> = hist.iter().enumerate().map(|(i, hp)| {
        let v = if mode == 0 { hp.gpu_temp.unwrap_or(0) as f32 } else { hp.gpu_rpm as f32 };
        Pos2::new(rect.left() + pad_l + cw * (i as f32 / 59.0), rect.top() + pad_t + ch - (v.clamp(0.0, max_v) / max_v) * ch)
    }).collect();

    let mut mesh = Mesh::default();
    let col_a = Color32::from_rgba_unmultiplied(pal.accent.r(), pal.accent.g(), pal.accent.b(), 28);
    for i in 0..pts_a.len() - 1 {
        let b0 = Pos2::new(pts_a[i].x, rect.top() + pad_t + ch);
        let b1 = Pos2::new(pts_a[i + 1].x, rect.top() + pad_t + ch);
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(b0, col_a);
        mesh.colored_vertex(pts_a[i], col_a);
        mesh.colored_vertex(pts_a[i + 1], col_a);
        mesh.colored_vertex(b1, col_a);
        mesh.add_triangle(base, base + 1, base + 2);
        mesh.add_triangle(base, base + 2, base + 3);
    }
    p.add(mesh);

    for pair in pts_a.windows(2) {
        p.line_segment([pair[0], pair[1]], Stroke::new(2.2_f32, pal.accent));
    }
    for pair in pts_b.windows(2) {
        p.line_segment([pair[0], pair[1]], Stroke::new(2.2_f32, Color32::from_rgb(0x00, 0xBD, 0x13)));
    }
}

fn draw_fan10_editor(app: &mut ClevoApp, ui: &mut Ui, pal: &Palette) {
    let w = ui.available_width().clamp(320.0, 1400.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 360.0), Sense::click_and_drag());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, CornerRadius::same(20), pal.seg_track);

    let pad_l = 46.0;
    let pad_r = 22.0;
    let pad_t = 22.0;
    let pad_b = 34.0;
    let cw = (rect.width() - pad_l - pad_r).max(50.0);
    let ch = (rect.height() - pad_t - pad_b).max(50.0);
    let xmin = 10.0f32;
    let xmax = 120.0f32;
    let tx = |t: f32| rect.left() + pad_l + ((t - xmin) / (xmax - xmin)) * cw;
    let yd = |d: f32| rect.top() + pad_t + ch - (d.clamp(0.0, 100.0) / 100.0) * ch;

    let grid_col = if pal.dark { Color32::from_rgba_unmultiplied(255, 255, 255, 22) } else { Color32::from_rgba_unmultiplied(0, 0, 0, 20) };
    for d in [0, 20, 40, 60, 80, 100] {
        let y = yd(d as f32);
        p.line_segment([Pos2::new(rect.left() + pad_l, y), Pos2::new(rect.right() - pad_r, y)], Stroke::new(1.0_f32, grid_col));
        p.text(Pos2::new(rect.left() + 6.0, y), Align2::LEFT_CENTER, format!("{}%", d), egui::FontId::new(10.5, egui::FontFamily::Proportional), pal.text2);
    }
    for t in (10..=120).step_by(10) {
        let x = tx(t as f32);
        p.line_segment([Pos2::new(x, rect.top() + pad_t), Pos2::new(x, rect.top() + pad_t + ch)], Stroke::new(1.0_f32, grid_col));
        p.text(Pos2::new(x, rect.bottom() - 16.0), Align2::CENTER_CENTER, format!("{}°", t), egui::FontId::new(10.0, egui::FontFamily::Proportional), pal.text2);
    }
    p.text(Pos2::new(rect.left() + pad_l, rect.top() + 10.0), Align2::LEFT_CENTER, "转速占空比 %（100% = 该风扇最大转速）", egui::FontId::new(10.5, egui::FontFamily::Proportional), pal.text2);

    let colors = [pal.accent, Color32::from_rgb(0x00, 0xBD, 0x13), Color32::from_rgb(0xA8, 0x55, 0xF7)];
    let sel_fan = app.curve_fan.min(2);

    // Non-selected curves faint for reference
    for fi in 0..3 {
        if fi == sel_fan { continue; }
        let c = colors[fi];
        let cc = Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), 80);
        let positions: Vec<Pos2> = app.curves[fi].pts.iter().map(|pt| Pos2::new(tx(pt.temp as f32), yd(pt.duty as f32))).collect();
        for pair in positions.windows(2) {
            p.line_segment([pair[0], pair[1]], Stroke::new(2.0_f32, cc));
        }
    }

    // Interaction on the selected curve
    if resp.drag_started() || resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let mut best: Option<(usize, f32)> = None;
            for idx in 0..10 {
                let pt = app.curves[sel_fan].pts[idx];
                let pp = Pos2::new(tx(pt.temp as f32), yd(pt.duty as f32));
                let dist = pos.distance(pp);
                if dist < 26.0 && best.map(|b| dist < b.1).unwrap_or(true) {
                    best = Some((idx, dist));
                }
            }
            if let Some((idx, _)) = best {
                app.drag_point = Some(idx);
                app.selected_point = idx;
            }
        }
    }
    if resp.dragged() {
        if let Some(idx) = app.drag_point {
            if let Some(pos) = resp.interact_pointer_pos() {
                let raw_t = xmin + ((pos.x - rect.left() - pad_l) / cw) * (xmax - xmin);
                let raw_d = ((rect.top() + pad_t + ch - pos.y) / ch) * 100.0;
                let pts = &mut app.curves[sel_fan].pts;
                let lo = if idx == 0 { 10u8 } else { pts[idx - 1].temp.saturating_add(1) };
                let hi = if idx == 9 { 120u8 } else { pts[idx + 1].temp.saturating_sub(1) };
                let hi = hi.max(lo);
                let t = (raw_t.round() as i32).clamp(lo as i32, hi as i32) as u8;
                let d = (raw_d.round() as i32).clamp(0, 100) as u8;
                pts[idx] = FanPt { temp: t, duty: d };
                app.curve_dirty = true;
            }
        }
    }
    if !resp.dragged() {
        app.drag_point = None;
    }

    // Selected curve
    let c = colors[sel_fan];
    let positions: Vec<Pos2> = app.curves[sel_fan].pts.iter().map(|pt| Pos2::new(tx(pt.temp as f32), yd(pt.duty as f32))).collect();
    for pair in positions.windows(2) {
        p.line_segment([pair[0], pair[1]], Stroke::new(3.0_f32, c));
    }
    for (i, pos) in positions.iter().enumerate() {
        let is_sel = i == app.selected_point.min(9);
        if is_sel {
            p.circle_stroke(*pos, 12.0, Stroke::new(2.2_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 220)));
            p.circle_filled(*pos, 8.0, c);
            let pt = app.curves[sel_fan].pts[i];
            let label = format!("{}°C / {}%", pt.temp, pt.duty);
            let lp = Pos2::new(pos.x, (pos.y - 26.0).max(rect.top() + 8.0));
            p.text(lp, Align2::CENTER_CENTER, label, egui::FontId::new(12.0, egui::FontFamily::Proportional), pal.text);
        } else {
            p.circle_stroke(*pos, 7.5, Stroke::new(2.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 150)));
            p.circle_filled(*pos, 5.5, c);
        }
    }
}


fn draw_keyboard_preview(ui: &mut Ui, _pal: &Palette, enabled: bool, color: [u8; 3], brightness: u8) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(w, 235.0), Sense::hover());
    let p = ui.painter_at(rect);
    let on = enabled && brightness > 0;
    let frac = brightness as f32 / 100.0;

    if on {
        radial_glow(&p, rect.center(), rect.width() * 0.58, Color32::from_rgb(color[0], color[1], color[2]), 0.38 * frac + 0.12);
    }

    let kb_rect = Rect::from_center_size(rect.center(), vec2(rect.width() - 30.0, 190.0));
    p.rect_filled(kb_rect, CornerRadius::same(18), Color32::from_rgb(0x1A, 0x1D, 0x24));
    if on {
        p.rect_stroke(kb_rect, CornerRadius::same(18), Stroke::new(1.5_f32, Color32::from_rgba_unmultiplied(color[0], color[1], color[2], (180.0 * frac) as u8)), StrokeKind::Inside);
    }

    let inner = kb_rect.shrink(14.0);
    let spans: [&[u8]; 5] = [
        &[1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
        &[2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
        &[2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2],
        &[3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2],
        &[1, 1, 1, 1, 1, 5, 1, 1, 1, 1, 1],
    ];
    let gap = 5.0f32;
    let row_h = (inner.height() - 4.0 * gap) / 5.0;
    for (ri, row) in spans.iter().enumerate() {
        let total_units: f32 = row.iter().map(|&u| u as f32).sum();
        let unit_w = (inner.width() - (row.len() as f32 - 1.0) * gap) / total_units;
        let mut x = inner.left();
        let y = inner.top() + ri as f32 * (row_h + gap);
        for &u in row.iter() {
            let kw = unit_w * u as f32;
            let kr = Rect::from_min_size(Pos2::new(x, y), vec2(kw, row_h)).intersect(inner);
            if on {
                let border_c = Color32::from_rgba_unmultiplied(color[0], color[1], color[2], (110.0 + 145.0 * frac) as u8);
                let fill_c = Color32::from_rgb(
                    ((color[0] as f32) * frac * 0.35 + 26.0).min(255.0) as u8,
                    ((color[1] as f32) * frac * 0.35 + 30.0).min(255.0) as u8,
                    ((color[2] as f32) * frac * 0.35 + 38.0).min(255.0) as u8,
                );
                p.rect_filled(kr, CornerRadius::same(5), fill_c);
                p.rect_stroke(kr, CornerRadius::same(5), Stroke::new(1.2_f32, border_c), StrokeKind::Inside);
            } else {
                p.rect_filled(kr, CornerRadius::same(5), Color32::from_rgb(0x22, 0x26, 0x2E));
                p.rect_stroke(kr, CornerRadius::same(5), Stroke::new(1.0_f32, Color32::from_rgb(0x38, 0x3E, 0x4C)), StrokeKind::Inside);
            }
            x += kw + gap;
        }
    }
}

fn fan_stat_block(ui: &mut Ui, pal: &Palette, width: f32, title: &str, rpm: u32, duty: u8, col: Color32) {
    ui.allocate_ui_with_layout(
        vec2(width, 96.0),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_width(width);
            ui.label(RichText::new(title).size(13.0).color(pal.text2));
            ui.horizontal(|ui| {
                ui.label(RichText::new(rpm.to_string()).size(28.0).strong().color(pal.text));
                ui.label(RichText::new("RPM").size(12.0).color(pal.text2));
            });
            ui.add_space(2.0);
            ui.label(RichText::new(format!("占空比 {}%", duty)).size(11.5).color(col));
            let (r, _) = ui.allocate_exact_size(vec2(width, 6.0), Sense::hover());
            progress_bar(ui.painter(), Rect::from_center_size(r.center(), vec2(width, 6.0)), (duty as f32 / 100.0).clamp(0.0, 1.0), col, pal.seg_track);
        },
    );
}
