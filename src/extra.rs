//! Extended Clevo quick switches, lighting modes, Blue Light gamma filter, CoreAudio volume,
//! and GPU MUX target control. All command parameters and value directions were verified from
//! vendor `CC40.exe` (`Interface_Preference`), `FnKey.exe` and `KBLED.dll` (`CC.RGBKB`) IL and live tests.

use crate::platform_dchu::DchuTransport;
#[cfg(windows)]
use crate::platform_dchu::wide;
use serde::Serialize;
use std::process::Command;
#[cfg(windows)]
use windows_sys::core::GUID;
#[cfg(windows)]
use windows_sys::Win32::Foundation::HWND;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
use windows_sys::Win32::Graphics::Gdi::{GetDC, ReleaseDC};
#[cfg(windows)]
use windows_sys::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
#[cfg(windows)]
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
#[cfg(windows)]
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD};
#[cfg(windows)]
use windows_sys::Win32::UI::ColorSystem::SetDeviceGammaRamp;
#[cfg(windows)]
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{keybd_event, GetKeyState};

#[derive(Debug, Clone, Serialize)]
pub struct ExtraState {
    pub win_lock: bool,
    pub win_fn_swap: bool,
    pub fn_lock: bool,
    pub touchpad_enabled: bool,
    pub camera_enabled: bool,
    pub airplane_on: bool,
    pub caps_lock: bool,
    pub num_lock: bool,
    pub scroll_lock: bool,
    pub bluelight_level: u8, // 0..10
    pub brightness: u8,      // 0..100
    pub volume: u8,          // 0..100
    pub override_boot: bool,
    pub override_boot_supported: bool,
    pub gpu_mux_uid: u8,   // 2 = Discrete GPU only, 3 = MSHybrid, 1 = iGPU only, 4 = Dynamic
    pub gpu_mux_mask: u8,  // support bitmask
    pub gpu_target_uid: Option<u8>, // pending target chosen in our app for next boot
}

impl Default for ExtraState {
    fn default() -> Self {
        Self {
            win_lock: false,
            win_fn_swap: false,
            fn_lock: false,
            touchpad_enabled: true,
            camera_enabled: true,
            airplane_on: false,
            caps_lock: false,
            num_lock: false,
            scroll_lock: false,
            bluelight_level: 0,
            brightness: 100,
            volume: 50,
            override_boot: false,
            override_boot_supported: false,
            gpu_mux_uid: 0,
            gpu_mux_mask: 0,
            gpu_target_uid: None,
        }
    }
}

pub fn gpu_mode_label(uid: u8) -> &'static str {
    match uid {
        1 => "Integrated GPU only",
        2 => "Discrete GPU only（独显直连）",
        3 => "MSHybrid（混合模式）",
        4 => "Dynamic（动态切换）",
        _ => "未知",
    }
}

// ------------------------------------------------------------------ keyboard three toggles

fn read_keyboard_triple(t: &DchuTransport) -> (u8, u8, u8) {
    let b = t.read_app_settings(1, 36, 3);
    (b[0], b[1], b[2])
}

pub fn read_key_locks(t: &DchuTransport) -> (bool, bool, bool) {
    let (fn_b, win_b, swap_b) = read_keyboard_triple(t);
    // Vendor CC40 Interface_Preference IL:
    // - Fn: p1[36]==1 -> _isFnLockEnable (label "Fn 键锁" checked)
    // - Win: p1[37]==2 -> _isWinKeyEnable, and btn_winkey ("Win 键锁") IsChecked = _isWinKeyEnable!
    //   (i.e. byte 2 = Win lock ON, byte 1 = Win unlocked — opposite to our previous assumption)
    // - Swap: p1[38]==1 -> _isWinFnSwitch (label "Win-Fn 交换" checked)
    (fn_b == 1, win_b == 2, swap_b == 1)
}

pub fn set_key_locks(t: &DchuTransport, fn_lock: bool, win_lock: bool, win_fn_swap: bool) -> Result<(), String> {
    let fn_b: u8 = if fn_lock { 1 } else { 2 };
    let win_b: u8 = if win_lock { 2 } else { 1 };
    let sw_b: u8 = if win_fn_swap { 1 } else { 2 };
    let mut pin = [0u8; 256];
    pin[0] = 25;
    pin[1] = fn_b;
    pin[2] = win_b;
    pin[3] = sw_b;
    t.call_package_ex(4, &pin).map_err(|e| format!("键盘设置接口失败: {}", e))?;
    let ok = t.write_app_settings(1, 36, &[fn_b, win_b, sw_b]);
    if !ok {
        return Err("写入键盘锁状态 AppSettings 失败".into());
    }
    std::thread::sleep(std::time::Duration::from_millis(60));
    let (r_fn, r_win, r_sw) = read_keyboard_triple(t);
    if (r_fn, r_win, r_sw) != (fn_b, win_b, sw_b) {
        return Err(format!("回读键盘锁状态不一致 ({},{},{})", r_fn, r_win, r_sw));
    }
    Ok(())
}

// ------------------------------------------------------------------ touchpad & camera

pub fn read_touchpad_enabled(t: &DchuTransport) -> bool {
    // Vendor CC40 Interface_Preference::SetTouchPadStatusToInsyde stores 1 = enabled, 0 = disabled in AppSettings p1[10].
    t.read_app_settings(1, 10, 1)[0] == 1
}

#[cfg(windows)]
fn send_win_ctrl_f24() {
    unsafe {
        // Exact key sequence from vendor Send_Win_Ctrl_F24 IL (keybd_event vk, scan=0, flags, extra=0).
        keybd_event(17, 0, 0, 0);     // VK_CONTROL down
        keybd_event(91, 0, 0, 0);     // VK_LWIN down
        keybd_event(135, 0, 0, 0);    // VK_F24 down
        keybd_event(17, 0, 2, 0);     // KEYEVENTF_KEYUP
        keybd_event(91, 0, 2, 0);
        keybd_event(135, 0, 2, 0);
    }
}

pub fn set_touchpad_enabled(t: &DchuTransport, target_enabled: bool) -> Result<(), String> {
    let cur = t.read_app_settings(1, 10, 1)[0];
    let target_byte: u8 = if target_enabled { 1 } else { 0 };
    if target_byte != cur {
        // Simulate vendor hotkey combo once (handled by running FnKey.exe hotkey daemon), then write state.
        #[cfg(windows)]
        {
            send_win_ctrl_f24();
            std::thread::sleep(std::time::Duration::from_millis(220));
        }
    }
    if !t.write_app_settings(1, 10, &[target_byte]) {
        return Err("写入触摸板状态失败".into());
    }
    Ok(())
}

pub fn read_camera_enabled(t: &DchuTransport) -> bool {
    // Vendor FnKey.Features::GetCCD/SetCCD: AppSettings p1[6] == 1 means camera enabled, 0 means disabled (USB disconnected).
    t.read_app_settings(1, 6, 1)[0] == 1
}

pub fn set_camera_enabled(t: &DchuTransport, target_enabled: bool) -> Result<(), String> {
    let v: u8 = if target_enabled { 1 } else { 0 };
    if !t.write_app_settings(1, 6, &[v]) {
        return Err("写入摄像头状态 AppSettings 失败".into());
    }
    t.write_value32(34, v as u32);
    std::thread::sleep(std::time::Duration::from_millis(150));
    let actual = read_camera_enabled(t);
    if actual != target_enabled {
        return Err(format!(
            "摄像头状态写入后回读不一致（当前{}）",
            if actual { "开" } else { "关" }
        ));
    }
    Ok(())
}

// ------------------------------------------------------------------ airplane mode

#[cfg(windows)]
fn read_hklm_default_dword(subkey: &str) -> Option<u32> {
    let key = wide(subkey);
    let mut val: u32 = 0;
    let mut cb: u32 = 4;
    unsafe {
        // Empty string value name L"" reads the default value of the key (vendor used Registry.GetValue(path, "")).
        let empty_val = [0u16];
        let rc = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            empty_val.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut val as *mut u32 as *mut _,
            &mut cb,
        );
        if rc == 0 { Some(val) } else { None }
    }
}

#[cfg(windows)]
pub fn read_airplane_on() -> bool {
    read_hklm_default_dword(r"SYSTEM\CurrentControlSet\Control\RadioManagement\SystemRadioState")
        .map(|v| v != 0)
        .unwrap_or(false)
}

#[cfg(windows)]
pub fn set_airplane(t: &DchuTransport, on: bool) -> Result<(), String> {
    type SetAirplaneFn = unsafe extern "system" fn(i32) -> i32;
    unsafe {
        // 1. Vendor SetWMI(121, sub=26, value = on ? 1 : 0)
        t.write_subcommand(121, 26, if on { 1 } else { 0 });
        // 2. Vendor calls user32!SetAirplaneMode(BOOL)
        let user32 = LoadLibraryW(wide("user32.dll").as_ptr());
        if !user32.is_null() {
            if let Some(p) = GetProcAddress(user32, b"SetAirplaneMode\0".as_ptr()) {
                let f: SetAirplaneFn = std::mem::transmute_copy(&p);
                f(if on { 1 } else { 0 });
            }
        }
        // 3. Vendor SetWMI(109, 0)
        t.write_value32(109, 0);
    }
    Ok(())
}

// ------------------------------------------------------------------ Caps / Num / Scroll Lock

#[cfg(windows)]
pub fn get_lock_key(vk: i32) -> bool {
    // GetKeyState low bit is the toggle (locked) state; GetAsyncKeyState low bit only means "pressed since last query".
    unsafe { (GetKeyState(vk) & 1) != 0 }
}

#[cfg(windows)]
pub fn set_lock_key(vk: i32, target_on: bool) -> Result<(), String> {
    if get_lock_key(vk) != target_on {
        unsafe {
            keybd_event(vk as u8, 0, 0, 0);
            keybd_event(vk as u8, 0, 2, 0);
        }
        std::thread::sleep(std::time::Duration::from_millis(80));
    }
    Ok(())
}

// ------------------------------------------------------------------ Blue light filter (GDI gamma ramp)

#[repr(C)]
#[derive(Clone, Copy)]
#[cfg(windows)]
struct GammaRamp {
    red: [u16; 256],
    green: [u16; 256],
    blue: [u16; 256],
}

#[cfg(windows)]
pub fn set_bluelight(t: &DchuTransport, level: u8) -> Result<(), String> {
    let lvl = level.min(10);
    // Vendor SetBlueLightFilter: db = (level) / 10 + 1.0 (level 0 -> 1.0 identity, level 10 -> 2.0)
    let db = 1.0 + (lvl as f64) * 0.1;
    let mut ramp = GammaRamp { red: [0u16; 256], green: [0u16; 256], blue: [0u16; 256] };
    for i in 0..256 {
        ramp.red[i] = (i * 256) as u16;
        ramp.green[i] = (i * 256) as u16;
        ramp.blue[i] = ((256.0 / db) * i as f64) as u16;
    }
    unsafe {
        let hdc = GetDC(std::ptr::null_mut() as HWND);
        if hdc.is_null() {
            return Err("GetDC 失败".into());
        }
        let ok = SetDeviceGammaRamp(hdc, &ramp as *const GammaRamp as *const _);
        ReleaseDC(std::ptr::null_mut() as HWND, hdc);
        if ok == 0 {
            return Err("SetDeviceGammaRamp 失败".into());
        }
    }
    // Sync official AppSettings p1 offset 34 (vendor stores 0..100 percent; level*10)
    t.write_app_settings(1, 34, &[lvl.saturating_mul(10)]);
    Ok(())
}

pub fn read_bluelight_level(t: &DchuTransport) -> u8 {
    let v = t.read_app_settings(1, 34, 1)[0];
    ((v as u16 + 5) / 10).min(10) as u8
}

// ------------------------------------------------------------------ Screen brightness via WMI (hidden, worker thread)

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
pub fn read_brightness_wmi() -> Option<u8> {
    let out = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-Command",
            "$b = (Get-CimInstance -Namespace root/wmi -ClassName WmiMonitorBrightness -ErrorAction SilentlyContinue | Select-Object -First 1).CurrentBrightness; if ($null -ne $b) { [int]$b }",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse::<u8>().ok().map(|v| v.min(100))
}

#[cfg(windows)]
pub fn set_brightness_wmi(val: u8) -> Result<(), String> {
    let v = val.min(100);
    // CimInstance exposes WMI methods via Invoke-CimMethod (direct $_.WmiSetBrightness(...) fails silently with exit code 0).
    let script = format!(
        "$m = Get-CimInstance -Namespace root/wmi -ClassName WmiMonitorBrightnessMethods -ErrorAction Stop | Select-Object -First 1; if ($null -eq $m) {{ Write-Error 'no brightness method'; exit 2 }}; $r = Invoke-CimMethod -InputObject $m -MethodName WmiSetBrightness -Arguments @{{ Timeout = 1; Brightness = {} }} -ErrorAction Stop; if ($null -ne $r -and $null -ne $r.ReturnValue -and $r.ReturnValue -ne 0) {{ Write-Error ('WmiSetBrightness failed: ' + $r.ReturnValue); exit 3 }}",
        v
    );
    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("启动亮度设置失败: {}", e))?;
    if !out.status.success() {
        return Err(format!(
            "WMI 设置亮度失败: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    std::thread::sleep(std::time::Duration::from_millis(120));
    if let Some(actual) = read_brightness_wmi() {
        if actual != v {
            return Err(format!("屏幕亮度设置未生效（当前 {}%，目标 {}%）", actual, v));
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ CoreAudio volume via minimal COM vtables

#[cfg(windows)]
const CLSID_MMDEVICE_ENUMERATOR: GUID = GUID::from_u128(0xbcde0395_e52f_467c_8e3d_c4579291692e);
#[cfg(windows)]
const IID_IMM_DEVICE_ENUMERATOR: GUID = GUID::from_u128(0xa95664d2_9614_4f35_a746_de8db63617e6);
#[cfg(windows)]
const IID_IAUDIO_ENDPOINT_VOLUME: GUID = GUID::from_u128(0x5cdf2c82_841e_4546_9722_0cf74078229a);

#[cfg(windows)]
pub struct AudioEndpoint {
    enumerator: *mut core::ffi::c_void,
    device: *mut core::ffi::c_void,
    endpoint: *mut core::ffi::c_void,
    com_initialized: bool,
}

#[cfg(windows)]
unsafe impl Send for AudioEndpoint {}

#[cfg(windows)]
unsafe fn vfn<T: Copy>(obj: *mut core::ffi::c_void, index: usize) -> T {
    let obj_ptr = obj as *mut *mut core::ffi::c_void;
    let vtbl = *obj_ptr as *const *const core::ffi::c_void;
    let fptr = *vtbl.add(index);
    std::mem::transmute_copy(&fptr)
}

#[cfg(windows)]
impl AudioEndpoint {
    pub fn new() -> Result<Self, String> {
        unsafe {
            let mut com_init = false;
            let hr_init = CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED as u32);
            if hr_init == 0 {
                com_init = true;
            }
            let mut enum_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
            let hr = CoCreateInstance(
                &CLSID_MMDEVICE_ENUMERATOR,
                std::ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_IMM_DEVICE_ENUMERATOR,
                &mut enum_ptr as *mut *mut core::ffi::c_void as *mut _,
            );
            if hr < 0 || enum_ptr.is_null() {
                return Err(format!("CoCreateInstance MMDeviceEnumerator 失败 hr=0x{:x}", hr as u32));
            }
            // IMMDeviceEnumerator::GetDefaultAudioEndpoint is vtable index 4
            type GetDefFn = unsafe extern "system" fn(*mut core::ffi::c_void, i32, i32, *mut *mut core::ffi::c_void) -> i32;
            let get_def: GetDefFn = vfn(enum_ptr, 4);
            let mut dev_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
            let hr2 = get_def(enum_ptr, 0, 0, &mut dev_ptr);
            if hr2 < 0 || dev_ptr.is_null() {
                type RelFn = unsafe extern "system" fn(*mut core::ffi::c_void) -> u32;
                let rel: RelFn = vfn(enum_ptr, 2);
                rel(enum_ptr);
                if com_init { CoUninitialize(); }
                return Err("GetDefaultAudioEndpoint 失败（可能没有默认扬声器）".into());
            }
            // IMMDevice::Activate is vtable index 3
            type ActivateFn = unsafe extern "system" fn(*mut core::ffi::c_void, *const GUID, u32, *mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> i32;
            let activate: ActivateFn = vfn(dev_ptr, 3);
            let mut ep_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
            let hr3 = activate(dev_ptr, &IID_IAUDIO_ENDPOINT_VOLUME, 1, std::ptr::null_mut(), &mut ep_ptr);
            if hr3 < 0 || ep_ptr.is_null() {
                type RelFn = unsafe extern "system" fn(*mut core::ffi::c_void) -> u32;
                let rel_dev: RelFn = vfn(dev_ptr, 2);
                let rel_enum: RelFn = vfn(enum_ptr, 2);
                rel_dev(dev_ptr);
                rel_enum(enum_ptr);
                if com_init { CoUninitialize(); }
                return Err(format!("Activate IAudioEndpointVolume 失败 hr=0x{:x}", hr3 as u32));
            }
            Ok(Self {
                enumerator: enum_ptr,
                device: dev_ptr,
                endpoint: ep_ptr,
                com_initialized: com_init,
            })
        }
    }

    pub fn get_volume(&self) -> Option<u8> {
        unsafe {
            // GetMasterVolumeLevelScalar is vtable index 9
            type GetFn = unsafe extern "system" fn(*mut core::ffi::c_void, *mut f32) -> i32;
            let f: GetFn = vfn(self.endpoint, 9);
            let mut v: f32 = 0.0;
            if f(self.endpoint, &mut v as *mut f32) == 0 {
                Some((v * 100.0).round().clamp(0.0, 100.0) as u8)
            } else {
                None
            }
        }
    }

    pub fn set_volume(&self, pct: u8) -> Result<(), String> {
        unsafe {
            // SetMasterVolumeLevelScalar is vtable index 7
            type SetFn = unsafe extern "system" fn(*mut core::ffi::c_void, f32, *const GUID) -> i32;
            let f: SetFn = vfn(self.endpoint, 7);
            let hr = f(self.endpoint, (pct.min(100) as f32) / 100.0, std::ptr::null());
            if hr != 0 {
                return Err(format!("SetMasterVolumeLevelScalar 失败 hr=0x{:x}", hr as u32));
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for AudioEndpoint {
    fn drop(&mut self) {
        unsafe {
            type RelFn = unsafe extern "system" fn(*mut core::ffi::c_void) -> u32;
            let rel: RelFn = vfn(self.endpoint, 2);
            rel(self.endpoint);
            let rd: RelFn = vfn(self.device, 2);
            rd(self.device);
            let re: RelFn = vfn(self.enumerator, 2);
            re(self.enumerator);
            if self.com_initialized {
                CoUninitialize();
            }
        }
    }
}

// ------------------------------------------------------------------ Non-Windows platform fallbacks

#[cfg(not(windows))]
fn backlight_nodes() -> Vec<std::path::PathBuf> {
    let dir = std::path::Path::new("/sys/class/backlight");
    std::fs::read_dir(dir)
        .ok()
        .map(|it| it.filter_map(|e| e.ok()).map(|e| e.path()).collect())
        .unwrap_or_default()
}

#[cfg(not(windows))]
pub fn read_brightness_wmi() -> Option<u8> {
    for node in backlight_nodes() {
        let cur = std::fs::read_to_string(node.join("brightness")).ok()?.trim().parse::<u32>().ok()?;
        let max = std::fs::read_to_string(node.join("max_brightness")).ok()?.trim().parse::<u32>().ok()?;
        if max > 0 {
            return Some(((cur * 100 + max / 2) / max).min(100) as u8);
        }
    }
    None
}

#[cfg(not(windows))]
pub fn set_brightness_wmi(_val: u8) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    for node in backlight_nodes() {
        let max = std::fs::read_to_string(node.join("max_brightness"))
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(0);
        if max > 0 {
            let target = (_val.min(100) as u32 * max + 50) / 100;
            std::fs::write(node.join("brightness"), target.to_string())
                .map_err(|e| format!("写入 sysfs 亮度失败（可能需要 root 或 backlight 组权限）: {}", e))?;
            return Ok(());
        }
    }
    Err("当前平台/环境不支持屏幕亮度控制（Linux 需 /sys/class/backlight 与写权限）".into())
}

#[cfg(not(windows))]
pub fn read_airplane_on() -> bool {
    false
}

#[cfg(not(windows))]
pub fn set_airplane(_t: &DchuTransport, _on: bool) -> Result<(), String> {
    Err("当前平台不支持飞行模式硬件控制".into())
}

#[cfg(not(windows))]
pub fn get_lock_key(_vk: i32) -> bool {
    false
}

#[cfg(not(windows))]
pub fn set_lock_key(_vk: i32, _target_on: bool) -> Result<(), String> {
    Err("当前平台不支持锁键状态控制".into())
}

#[cfg(not(windows))]
pub fn set_bluelight(_t: &DchuTransport, _level: u8) -> Result<(), String> {
    Err("当前平台不支持 GDI 蓝光滤镜".into())
}

#[cfg(not(windows))]
pub struct AudioEndpoint;

#[cfg(not(windows))]
impl AudioEndpoint {
    pub fn new() -> Result<Self, String> {
        Ok(Self)
    }

    pub fn get_volume(&self) -> Option<u8> {
        #[cfg(target_os = "macos")]
        let out = Command::new("osascript")
            .args(["-e", "output volume of (get volume settings)"])
            .output()
            .ok()?;
        #[cfg(target_os = "linux")]
        let out = Command::new("pactl")
            .args(["get-sink-volume", "@DEFAULT_SINK@"])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        text.split_whitespace()
            .find_map(|tok| tok.trim_end_matches('%').parse::<u8>().ok())
            .map(|v| v.min(100))
    }

    pub fn set_volume(&self, pct: u8) -> Result<(), String> {
        let v = pct.min(100).to_string();
        #[cfg(target_os = "macos")]
        {
            let status = Command::new("osascript")
                .args(["-e", &format!("set volume output volume {}", v)])
                .status()
                .map_err(|e| format!("设置音量失败: {}", e))?;
            if !status.success() {
                return Err("osascript 设置音量失败".into());
            }
            return Ok(());
        }
        #[cfg(target_os = "linux")]
        {
            let status = Command::new("pactl")
                .args(["set-sink-volume", "@DEFAULT_SINK@", &format!("{}%", v)])
                .status()
                .map_err(|e| format!("设置音量失败（需要 pactl / PipeWire-Pulse）: {}", e))?;
            if !status.success() {
                return Err("pactl 设置音量失败".into());
            }
            return Ok(());
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        Err("当前平台不支持音量控制".into())
    }
}

// ------------------------------------------------------------------ Fan mode persistence (vendor AppSettings p4[5])

pub fn read_fan_mode_app(t: &DchuTransport) -> u8 {
    t.read_app_settings(4, 5, 1)[0]
}

pub fn write_fan_mode_app(t: &DchuTransport, value: u8) {
    t.write_app_settings(4, 5, &[value]);
}

// ------------------------------------------------------------------ GPU MUX via PK04 selector 21/22

pub fn read_gpu_mux(t: &DchuTransport) -> Option<(u8, u8)> {
    let (_, out) = t.call_package_ex(4, &[21]).ok()?;
    if out[0] == 0 || out[0] > 4 {
        return None;
    }
    Some((out[0], out[1]))
}

pub fn set_gpu_mux_target(t: &DchuTransport, target_uid: u8) -> Result<(), String> {
    let (_, mask) = read_gpu_mux(t).ok_or_else(|| "读取当前显卡 MUX 状态失败".to_string())?;
    let bit_needed: u8 = match target_uid {
        1 => 0,
        2 => 1,
        3 => 2,
        4 => 3,
        _ => return Err("不支持的显卡模式目标".into()),
    };
    if (mask & (1 << bit_needed)) == 0 {
        return Err(format!("固件不支持该显卡模式（支持掩码 0x{:02x}）", mask));
    }
    let mut pin = [0u8; 256];
    pin[0] = 22; // selector 22 (0x16)
    pin[1] = target_uid;
    let (ret, _out) = t.call_package_ex(4, &pin).map_err(|e| format!("写入显卡模式失败: {}", e))?;
    if ret != 4 {
        return Err(format!("写入显卡模式返回异常: {}", ret));
    }
    Ok(())
}

// ------------------------------------------------------------------ RGB keyboard Override Boot Effect & lighting modes

pub fn read_override_boot(t: &DchuTransport) -> bool {
    t.read_app_settings(2, 7, 1)[0] == 1
}

#[allow(dead_code)]
pub fn read_app_override_supported(t: &DchuTransport) -> bool {
    t.read_app_settings(2, 7, 1).len() == 1
}

pub fn set_override_boot(t: &DchuTransport, on: bool) -> Result<(), String> {
    let ok = t.write_app_settings(2, 7, &[if on { 1 } else { 0 }]);
    if !ok {
        return Err("写入覆盖引导灯效 AppSettings 失败".into());
    }
    // Vendor RGBKB.SetOverrideBootEffect: SetDCHU_Data(121, u32 LE word = 0x1E000000 + (on?1:0), 4)
    let word: u32 = 0x1E00_0000u32 + if on { 1 } else { 0 };
    let ret = t.write_value32(121, word);
    if ret <= 0 {
        return Err(format!("覆盖引导灯效命令返回异常: {}", ret));
    }
    Ok(())
}

/// Apply keyboard backlight mode. `mode` in: "static", "breath", "wave", "cycle", "random".
/// Static color uses exact vendor `kb_type == 6` formula: (0xF0<<24) | (B/2<<16) | (R/2<<8) | (G/2).
pub fn apply_rgb_mode(
    t: &DchuTransport,
    enabled: bool,
    mode: &str,
    color: [u8; 3],
    brightness: u8,
    prev_color: Option<[u8; 3]>,
    fade: bool,
) -> Result<(), String> {
    let br = brightness.min(100);
    let raw_b = ((br as u32 * 191 + 50) / 100) as u32;

    let rgb_word = |word: u32| -> Result<(), String> {
        let ret = t.write_buffer_len(103, &word.to_le_bytes(), 4);
        if ret != 103 {
            return Err(format!("键盘背光命令返回异常: {}", ret));
        }
        Ok(())
    };

    let color_word_kb6 = |r: u8, g: u8, b: u8| -> u32 {
        (0xF0u32 << 24) | (((b / 2) as u32) << 16) | (((r / 2) as u32) << 8) | ((g / 2) as u32)
    };

    if !enabled {
        rgb_word(0xF400_0000)?;
        rgb_word(0xE000_0007)?;
        t.write_subcommand(121, 24, 0);
        return Ok(());
    }

    match mode {
        "static" => {
            rgb_word(0xE007_1007)?;
            if fade {
                if let Some([pr, pg, pb]) = prev_color {
                    for step in 1..=24u32 {
                        let lerp = |a: u8, z: u8| (a as f32 + (z as f32 - a as f32) * step as f32 / 24.0).round() as u8;
                        rgb_word(color_word_kb6(lerp(pr, color[0]), lerp(pg, color[1]), lerp(pb, color[2])))?;
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                } else {
                    rgb_word(color_word_kb6(color[0], color[1], color[2]))?;
                }
            } else {
                rgb_word(color_word_kb6(color[0], color[1], color[2]))?;
            }
        }
        "breath" => {
            // Vendor SetBreathMode writes color words first, then 0x1002A000 mode word.
            rgb_word(color_word_kb6(color[0], color[1], color[2]))?;
            rgb_word(0x1002_A000)?;
        }
        "wave" => rgb_word(0xB000_0000)?,
        "cycle" => rgb_word(0x3300_0000)?,
        "random" => rgb_word(0x7000_0000)?,
        _ => return Err(format!("不支持的灯效模式: {}", mode)),
    }

    // Apply brightness and disable sleep timer so EC never blanks it after 30s.
    rgb_word(0xF400_0000 | raw_b)?;
    t.write_subcommand(121, 24, 0);
    Ok(())
}


// ------------------------------------------------------------------ Southbridge (Fan4 / Fan_Sys) profile curve

fn xml_attr(tag: &str, name: &str) -> Option<String> {
    let key = format!("{}=\"", name);
    let start = tag.find(&key)? + key.len();
    let end = tag[start..].find('"')? + start;
    Some(tag[start..end].to_string())
}

/// Read the Southbridge (FanModule="3" = Fan4_SYS) 10-point curve from CC40's profile XML
/// (`C:/ComboKey/profile_Fan.xml`), choosing the profile matching AppSettings p1[1].
pub fn read_southbridge_curve(t: &DchuTransport) -> Option<(u8, Vec<(u8, u8)>)> {
    let want = t.read_app_settings(1, 1, 1)[0];
    let xml = std::fs::read_to_string(r"C:/ComboKey/profile_Fan.xml").ok()?;
    let mut found: Option<(u8, Vec<(u8, u8)>)> = None;
    let mut pos = 0usize;
    while let Some(rel) = xml[pos..].find("<Profile ") {
        let pstart = pos + rel;
        let tag_end = xml[pstart..].find('>')? + pstart;
        let tag = &xml[pstart..tag_end];
        let body_end = xml[tag_end..].find("</Profile>")? + tag_end;
        let body = &xml[tag_end..body_end];
        let pidx: u8 = xml_attr(tag, "ProfileIndex").and_then(|s| s.parse().ok()).unwrap_or(0);
        pos = body_end + 10;
        if pidx != want {
            continue;
        }
        let mut pts: Vec<(u8, u8)> = Vec::new();
        let mut bp = 0usize;
        while let Some(crel) = body[bp..].find("<CustomFan ") {
            let cstart = bp + crel;
            let cend = match body[cstart..].find("/>") {
                Some(e) => cstart + e,
                None => break,
            };
            let ctag = &body[cstart..cend];
            bp = cend + 2;
            if xml_attr(ctag, "FanModule").as_deref() != Some("3") {
                continue;
            }
            let temp = xml_attr(ctag, "temp").and_then(|s| s.parse::<u8>().ok());
            let duty = xml_attr(ctag, "duty").and_then(|s| s.parse::<u8>().ok());
            let idx = xml_attr(ctag, "index").and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
            if let (Some(tp), Some(dt)) = (temp, duty) {
                pts.push((tp, dt));
                if idx >= 9 {
                    // keep collecting, sorted later by index
                }
            }
        }
        // Re-collect with index ordering for accuracy
        let mut indexed: Vec<(usize, u8, u8)> = Vec::new();
        let mut bp2 = 0usize;
        while let Some(crel) = body[bp2..].find("<CustomFan ") {
            let cstart = bp2 + crel;
            let cend = match body[cstart..].find("/>") {
                Some(e) => cstart + e,
                None => break,
            };
            let ctag = &body[cstart..cend];
            bp2 = cend + 2;
            if xml_attr(ctag, "FanModule").as_deref() != Some("3") {
                continue;
            }
            if let (Some(tp), Some(dt), Some(ix)) = (
                xml_attr(ctag, "temp").and_then(|s| s.parse::<u8>().ok()),
                xml_attr(ctag, "duty").and_then(|s| s.parse::<u8>().ok()),
                xml_attr(ctag, "index").and_then(|s| s.parse::<usize>().ok()),
            ) {
                indexed.push((ix, tp, dt));
            }
        }
        indexed.sort_by_key(|p| p.0);
        let ordered: Vec<(u8, u8)> = indexed.into_iter().map(|(_, t, d)| (t, d)).collect();
        if ordered.len() == 10 {
            found = Some((pidx, ordered));
            break;
        }
        let _ = pts;
    }
    found
}
