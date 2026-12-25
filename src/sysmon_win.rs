//! Native Win32 + NVML monitoring via `windows-sys` (no admin, no subprocess).

use crate::platform_dchu::wide;
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
use windows_sys::Win32::System::Services::{CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetSystemTimes;

fn reg_read(subkey: &str, value: &str) -> Option<String> {
    let key = wide(subkey);
    let val = wide(value);
    let mut buf = [0u16; 512];
    let mut cb: u32 = (buf.len() * 2) as u32;
    unsafe {
        let rc = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            val.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut _,
            &mut cb,
        );
        if rc != 0 {
            return None;
        }
        let len = (cb as usize / 2).min(buf.len());
        let s = String::from_utf16_lossy(&buf[..len]).trim_matches('\0').trim().to_string();
        if s.is_empty() { None } else { Some(s) }
    }
}

pub fn machine_info() -> serde_json::Value {
    let sk = r"HARDWARE\DESCRIPTION\System\BIOS";
    let bios = sk;
    let cpu = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0";
    serde_json::json!({
        "manufacturer": reg_read(bios, "SystemManufacturer"),
        "model": reg_read(bios, "SystemProductName"),
        "board_product": reg_read(bios, "BaseBoardProduct"),
        "bios_version": reg_read(bios, "BIOSVersion"),
        "bios_date": reg_read(bios, "BIOSReleaseDate"),
        "cpu_name": reg_read(cpu, "ProcessorNameString"),
    })
}

pub fn service_status(name: &str) -> serde_json::Value {
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), 0x0001);
        if scm.is_null() {
            return serde_json::json!({ "error": "OpenSCManager denied" });
        }
        let wname = wide(name);
        let h = OpenServiceW(scm, wname.as_ptr(), 0x0004);
        if h.is_null() {
            CloseServiceHandle(scm);
            return serde_json::json!({ "error": "OpenService failed" });
        }
        // SERVICE_STATUS_PROCESS is 36 bytes on Win10/11; allocate 48.
        let mut buf = [0u8; 48];
        let mut needed: u32 = 0;
        let ok = QueryServiceStatusEx(h, 0, buf.as_mut_ptr(), buf.len() as u32, &mut needed);
        CloseServiceHandle(h);
        CloseServiceHandle(scm);
        if ok == 0 {
            return serde_json::json!({ "error": "QueryServiceStatusEx failed" });
        }
        let state = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
        let pid = u32::from_le_bytes([buf[28], buf[29], buf[30], buf[31]]);
        let label = match state {
            1 => "stopped",
            4 => "running",
            other => return serde_json::json!({ "state": format!("state {}", other), "pid": pid }),
        };
        serde_json::json!({ "state": label, "pid": pid })
    }
}

#[repr(C)]
#[derive(Default, Copy, Clone)]
struct NvmlUtil {
    gpu: u32,
    memory: u32,
}

type NvmlInitT = unsafe extern "system" fn() -> i32;
type NvmlHandleByIdxT = unsafe extern "system" fn(u32, *mut *mut core::ffi::c_void) -> i32;
type NvmlUtilRatesT = unsafe extern "system" fn(*mut core::ffi::c_void, *mut NvmlUtil) -> i32;
type NvmlPowerUsageT = unsafe extern "system" fn(*mut core::ffi::c_void, *mut u32) -> i32;
type NvmlTempT = unsafe extern "system" fn(*mut core::ffi::c_void, u32, *mut u32) -> i32;
type NvmlNameT = unsafe extern "system" fn(*mut core::ffi::c_void, *mut u8, u32) -> i32;

struct NvmlApi {
    _hmod: *mut core::ffi::c_void,
    util: NvmlUtilRatesT,
    power: NvmlPowerUsageT,
    temp: NvmlTempT,
}

unsafe impl Send for NvmlApi {}

pub struct SystemMonitor {
    prev_cpu: (u64, u64, u64),
    pub machine: serde_json::Value,
    nvml: Option<NvmlApi>,
    nvml_handle: *mut core::ffi::c_void,
}

unsafe impl Send for SystemMonitor {}

impl SystemMonitor {
    pub fn new() -> Self {
        let mut machine = machine_info();
        let mut nvml_api = None;
        let mut nvml_handle: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut gpu_name = None;

        unsafe {
            let hmod = LoadLibraryW(wide("nvml.dll").as_ptr());
            if !hmod.is_null() {
                if let Some(init) = GetProcAddress(hmod, b"nvmlInit_v2\0".as_ptr()) {
                    let init: NvmlInitT = std::mem::transmute_copy(&init);
                    if init() == 0 {
                        if let Some(geth) = GetProcAddress(hmod, b"nvmlDeviceGetHandleByIndex_v2\0".as_ptr()) {
                            let geth: NvmlHandleByIdxT = std::mem::transmute_copy(&geth);
                            if geth(0, &mut nvml_handle) == 0 {
                                let util = get_fn::<NvmlUtilRatesT>(hmod, b"nvmlDeviceGetUtilizationRates\0");
                                let power = get_fn::<NvmlPowerUsageT>(hmod, b"nvmlDeviceGetPowerUsage\0");
                                let temp = get_fn::<NvmlTempT>(hmod, b"nvmlDeviceGetTemperature\0");
                                if let (Some(u), Some(p), Some(t)) = (util, power, temp) {
                                    nvml_api = Some(NvmlApi { _hmod: hmod, util: u, power: p, temp: t });
                                }
                                if let Some(nf) = get_fn::<NvmlNameT>(hmod, b"nvmlDeviceGetName\0") {
                                    let mut nb = [0u8; 96];
                                    if nf(nvml_handle, nb.as_mut_ptr(), 96) == 0 {
                                        let end = nb.iter().position(|&b| b == 0).unwrap_or(nb.len());
                                        gpu_name = Some(String::from_utf8_lossy(&nb[..end]).to_string());
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        if let Some(n) = &gpu_name {
            machine["gpu_name"] = serde_json::Value::String(n.clone());
        }
        let mut m = Self {
            prev_cpu: read_cpu_times(),
            machine,
            nvml: nvml_api,
            nvml_handle,
        };
        // prime delta
        m.prev_cpu = read_cpu_times();
        m
    }

    fn cpu_percent(&mut self) -> f32 {
        let cur = read_cpu_times();
        let (pi, pk, pu) = self.prev_cpu;
        self.prev_cpu = cur;
        let dt = (cur.1.saturating_sub(pk)) + (cur.2.saturating_sub(pu));
        let di = cur.0.saturating_sub(pi);
        if dt == 0 {
            return 0.0;
        }
        (((1.0 - di as f64 / dt as f64) * 100.0).clamp(0.0, 100.0) * 10.0).round() as f32 / 10.0
    }

    pub fn snapshot(&mut self) -> serde_json::Value {
        let cpu = self.cpu_percent();
        let mut mem = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..unsafe { std::mem::zeroed() } };
        unsafe { GlobalMemoryStatusEx(&mut mem) };
        let total_gb = mem.ullTotalPhys as f64 / 1024f64.powi(3);
        let used_gb = (mem.ullTotalPhys - mem.ullAvailPhys) as f64 / 1024f64.powi(3);

        let mut ps: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
        let has_power = unsafe { GetSystemPowerStatus(&mut ps) } != 0;
        let bat_pct = if has_power && ps.BatteryLifePercent != 255 { serde_json::json!(ps.BatteryLifePercent) } else { serde_json::Value::Null };
        let ac_online = if !has_power || ps.ACLineStatus == 255 { serde_json::Value::Null } else { serde_json::json!(ps.ACLineStatus == 1) };
        let charging = has_power && (ps.BatteryFlag & 0x08 != 0) && ac_online != serde_json::json!(false);

        let mut gpu = serde_json::json!({ "available": false });
        if let Some(nv) = &self.nvml {
            unsafe {
                let mut u = NvmlUtil::default();
                let mut pw = 0u32;
                let mut tp = 0u32;
                let ok_u = (nv.util)(self.nvml_handle, &mut u) == 0;
                let ok_p = (nv.power)(self.nvml_handle, &mut pw) == 0;
                let ok_t = (nv.temp)(self.nvml_handle, 0, &mut tp) == 0;
                gpu = serde_json::json!({
                    "available": true,
                    "gpu_util": if ok_u { u.gpu } else { 0 },
                    "mem_util": if ok_u { u.memory } else { 0 },
                    "power_w": if ok_p { (pw as f64 / 1000.0 * 10.0).round() / 10.0 } else { 0.0 },
                    "temp_c": if ok_t { tp } else { 0 },
                });
            }
        }

        serde_json::json!({
            "cpu_util": cpu,
            "mem_percent": mem.dwMemoryLoad,
            "mem_used_gb": (used_gb * 10.0).round() / 10.0,
            "mem_total_gb": (total_gb * 10.0).round() / 10.0,
            "battery_percent": bat_pct,
            "ac_online": ac_online,
            "charging": charging,
            "gpu": gpu,
        })
    }
}

fn read_cpu_times() -> (u64, u64, u64) {
    unsafe {
        let mut idle: FILETIME = std::mem::zeroed();
        let mut kernel: FILETIME = std::mem::zeroed();
        let mut user: FILETIME = std::mem::zeroed();
        if GetSystemTimes(&mut idle, &mut kernel, &mut user) != 0 {
            let to_u64 = |t: FILETIME| ((t.dwHighDateTime as u64) << 32) | (t.dwLowDateTime as u64);
            (to_u64(idle), to_u64(kernel), to_u64(user))
        } else {
            (0, 0, 0)
        }
    }
}

unsafe fn get_fn<T: Copy>(hmod: *mut core::ffi::c_void, name: &[u8]) -> Option<T> {
    GetProcAddress(hmod, name.as_ptr()).map(|f| std::mem::transmute_copy(&f))
}

