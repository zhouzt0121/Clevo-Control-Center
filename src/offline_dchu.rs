//! Offline transport for platforms without an Insyde DCHU / EC hardware channel
//! (macOS and other non-Windows, non-Linux targets). The full UI runs normally
//! while hardware controls are explicitly marked unavailable.

use std::sync::Mutex;

pub struct DchuTransport {
    pub dll_path: String,
    #[allow(dead_code)]
    pub available: bool,
    lock: Mutex<()>,
}

impl DchuTransport {
    pub fn load() -> Result<Self, String> {
        Ok(Self {
            dll_path: "macOS / 其他平台：无 Insyde EC 硬件通道（仅界面模式）".into(),
            available: false,
            lock: Mutex::new(()),
        })
    }

    pub fn is_available(&self) -> bool {
        false
    }

    pub fn has_ex(&self) -> bool {
        false
    }

    pub fn call_buffer(&self, command: i32, _payload: &[u8]) -> (i32, [u8; 256]) {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = [0u8; 256];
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
        (0, out)
    }

    pub fn call_integer(&self, _command: i32) -> u32 {
        0
    }

    pub fn write_buffer(&self, command: i32, _payload: &[u8]) -> i32 {
        command
    }

    pub fn write_buffer_len(&self, command: i32, _payload: &[u8], _len: i32) -> i32 {
        command
    }

    pub fn write_subcommand(&self, command: i32, _sub: u8, _value: u32) -> i32 {
        command
    }

    pub fn write_value32(&self, command: i32, _value: u32) -> i32 {
        command
    }

    pub fn call_package_ex(
        &self,
        _command: i32,
        _payload: &[u8],
    ) -> Result<(i32, [u8; 256]), String> {
        Err("当前平台不支持 Insyde EC 硬件通道".into())
    }

    pub fn read_app_settings(&self, _page: i32, _offset: i32, len: i32) -> Vec<u8> {
        vec![0u8; len.max(0) as usize]
    }

    pub fn write_app_settings(&self, _page: i32, _offset: i32, _data: &[u8]) -> bool {
        true
    }
}
