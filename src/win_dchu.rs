//! Dynamic loading of the official `InsydeDCHU.dll` via `LoadLibraryW` / `GetProcAddress`.
//! Uses the exact same exported entry points the vendor CC40.exe and DCHUService.exe use.
//! Also loads the MSIX copy (which exports `SetDCHU_DataEx`) for Package-input/output commands.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[allow(non_camel_case_types)]
type GetDCHU_Data_Buffer_t = unsafe extern "system" fn(i32, *mut u8) -> i32;
#[allow(non_camel_case_types)]
type GetDCHU_Data_Integer_t = unsafe extern "system" fn(i32, *mut u32) -> u32;
#[allow(non_camel_case_types)]
type SetDCHU_Data_t = unsafe extern "system" fn(i32, *const u8, i32) -> i32;
#[allow(non_camel_case_types)]
type SetDCHU_DataEx_t = unsafe extern "system" fn(i32, *const u8, i32, *mut u8) -> i32;
#[allow(non_camel_case_types)]
type ReadAppSettings_t = unsafe extern "system" fn(i32, i32, i32, *mut u8) -> i32;
#[allow(non_camel_case_types)]
type WriteAppSettings_t = unsafe extern "system" fn(i32, i32, i32, *const u8) -> i32;

pub struct DchuTransport {
    _hmod_keep: *mut core::ffi::c_void,
    _hmod_ex_keep: *mut core::ffi::c_void,
    get_buf: GetDCHU_Data_Buffer_t,
    get_int: GetDCHU_Data_Integer_t,
    set_buf: SetDCHU_Data_t,
    set_buf_ex: Option<SetDCHU_DataEx_t>,
    read_app: ReadAppSettings_t,
    write_app: WriteAppSettings_t,
    pub dll_path: String,
    lock: Mutex<()>,
}

// Safety: function pointers & HMODULEs are thread-safe to use under our Mutex lock.
unsafe impl Send for DchuTransport {}
unsafe impl Sync for DchuTransport {}

impl DchuTransport {
    pub fn load() -> Result<Self, String> {
        let desktop = Path::new(r"C:\Program Files (x86)\ControlCenter\InsydeDCHU.dll");
        let main_path = if desktop.is_file() {
            desktop.to_path_buf()
        } else {
            msix_dchu_path().ok_or_else(|| "未找到官方 InsydeDCHU.dll".to_string())?
        };
        let wpath = wide(&main_path.to_string_lossy());
        unsafe {
            let hmod = LoadLibraryW(wpath.as_ptr());
            if hmod.is_null() {
                return Err("LoadLibraryW 加载 InsydeDCHU.dll 失败".into());
            }
            let get_buf = load_proc::<GetDCHU_Data_Buffer_t>(hmod, b"GetDCHU_Data_Buffer\0")?;
            let get_int = load_proc::<GetDCHU_Data_Integer_t>(hmod, b"GetDCHU_Data_Integer\0")?;
            let set_buf = load_proc::<SetDCHU_Data_t>(hmod, b"SetDCHU_Data\0")?;
            let read_app = load_proc::<ReadAppSettings_t>(hmod, b"ReadAppSettings\0")?;
            let write_app = load_proc::<WriteAppSettings_t>(hmod, b"WriteAppSettings\0")?;

            // SetDCHU_DataEx is only exported by the MSIX package's InsydeDCHU.dll.
            let (mut hmod_ex_keep, mut set_buf_ex) = (std::ptr::null_mut(), None);
            if main_path.to_string_lossy().contains("WindowsApps") {
                // Already loaded the MSIX DLL -> it exports SetDCHU_DataEx directly.
                if let Ok(f) = load_proc::<SetDCHU_DataEx_t>(hmod, b"SetDCHU_DataEx\0") {
                    set_buf_ex = Some(f);
                    hmod_ex_keep = hmod;
                }
            }
            if set_buf_ex.is_none() {
                if let Some(msix) = msix_dchu_path() {
                    let wx = wide(&msix.to_string_lossy());
                    let hx = LoadLibraryW(wx.as_ptr());
                    if !hx.is_null() {
                        if let Ok(f) = load_proc::<SetDCHU_DataEx_t>(hx, b"SetDCHU_DataEx\0") {
                            set_buf_ex = Some(f);
                            hmod_ex_keep = hx;
                        }
                    }
                }
            }

            Ok(Self {
                _hmod_keep: hmod,
                _hmod_ex_keep: hmod_ex_keep,
                get_buf,
                get_int,
                set_buf,
                set_buf_ex,
                read_app,
                write_app,
                dll_path: main_path.to_string_lossy().to_string(),
                lock: Mutex::new(()),
            })
        }
    }

    pub fn is_available(&self) -> bool {
        true
    }

    pub fn has_ex(&self) -> bool {
        self.set_buf_ex.is_some()
    }

    pub fn call_buffer(&self, command: i32, payload: &[u8]) -> (i32, [u8; 256]) {
        let mut buf = [0u8; 256];
        let n = payload.len().min(256);
        buf[..n].copy_from_slice(&payload[..n]);
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let ret = unsafe { (self.get_buf)(command, buf.as_mut_ptr()) };
        (ret, buf)
    }

    pub fn call_integer(&self, command: i32) -> u32 {
        let mut out: u32 = 0;
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        unsafe { (self.get_int)(command, &mut out as *mut u32) }
    }

    pub fn write_buffer(&self, command: i32, payload: &[u8]) -> i32 {
        self.write_buffer_len(command, payload, 256)
    }

    pub fn write_buffer_len(&self, command: i32, payload: &[u8], length: i32) -> i32 {
        let mut buf = [0u8; 256];
        let n = payload.len().min(256);
        buf[..n].copy_from_slice(&payload[..n]);
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        unsafe { (self.set_buf)(command, buf.as_ptr(), length) }
    }

    pub fn write_subcommand(&self, command: i32, sub: u8, value: u32) -> i32 {
        let payload = clevo_proto::message::build_subcommand_payload(value, sub);
        self.write_buffer_len(command, &payload, 4)
    }

    /// Vendor 2-arg SetWMI(cmd, value): full u32 little-endian in first 4 bytes.
    pub fn write_value32(&self, command: i32, value: u32) -> i32 {
        self.write_buffer_len(command, &value.to_le_bytes(), 4)
    }

    /// Vendor SetWMIPackageEx: sends input buffer and reads 256-byte output buffer via SetDCHU_DataEx.
    pub fn call_package_ex(&self, command: i32, payload: &[u8]) -> Result<(i32, [u8; 256]), String> {
        let ex = self.set_buf_ex.ok_or_else(|| "当前 InsydeDCHU.dll 不支持 SetDCHU_DataEx 导出".to_string())?;
        let mut bin = [0u8; 256];
        let n = payload.len().min(256);
        bin[..n].copy_from_slice(&payload[..n]);
        let mut bout = [0u8; 256];
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let ret = unsafe { ex(command, bin.as_ptr(), 256, bout.as_mut_ptr()) };
        Ok((ret, bout))
    }

    pub fn read_app_settings(&self, page: i32, offset: i32, len: i32) -> Vec<u8> {
        let mut arr = vec![0u8; len.max(1) as usize + 16];
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        unsafe { (self.read_app)(page, offset, len, arr.as_mut_ptr()) };
        arr.truncate(len.max(0) as usize);
        arr
    }

    pub fn write_app_settings(&self, page: i32, offset: i32, data: &[u8]) -> bool {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let ret = unsafe { (self.write_app)(page, offset, data.len() as i32, data.as_ptr()) };
        ret != 0
    }
}

fn msix_dchu_path() -> Option<PathBuf> {
    // 1. Known installed version (fast, no subprocess).
    let known = Path::new(r"C:\Program Files\WindowsApps\CLEVOCO.FnhotkeysandOSD_6.69.1.0_x64__6h6z29zh29qx0\FnKey\InsydeDCHU.dll");
    if known.is_file() {
        return Some(known.to_path_buf());
    }
    // 2. Query Appx package location via hidden PowerShell (fallback for updated versions).
    let ps = "(Get-AppxPackage -Name CLEVOCO.FnhotkeysandOSD -ErrorAction SilentlyContinue | Sort-Object Version -Descending | Select-Object -First 1).InstallLocation";
    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-Command", ps])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output()
        .ok()?;
    let loc = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if loc.is_empty() {
        return None;
    }
    let p = Path::new(&loc).join("FnKey").join("InsydeDCHU.dll");
    if p.is_file() { Some(p) } else { None }
}

use std::os::windows::process::CommandExt;

unsafe fn load_proc<T: Copy>(hmod: *mut core::ffi::c_void, name: &[u8]) -> Result<T, String> {
    let ptr = GetProcAddress(hmod, name.as_ptr());
    match ptr {
        Some(f) => Ok(std::mem::transmute_copy::<
            unsafe extern "system" fn() -> isize,
            T,
        >(&f)),
        None => Err(format!("找不到导出函数: {:?}", String::from_utf8_lossy(&name[..name.len() - 1]))),
    }
}
