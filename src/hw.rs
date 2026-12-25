//! Hardware protocol operations bridging Windows `DchuTransport` with the vendored
//! `clevo-proto` pure-Rust protocol crate. All write semantics follow the verified
//! DCHU rules (fan mode 121/1, perf mode 121/25, RGB15 command 103 on KBTP=6).
//! Three-fan 10-point RPM curves live in `fan10.rs`. EC Mode 4 is read-only and never written.

use crate::platform_dchu::DchuTransport;
use clevo_proto::capability::{capabilities_from_gcmd, GcmdCapabilities};
use clevo_proto::fan_curve::{parse_curve, FanCurve, FanCurveInfo, FanPoint};
use clevo_proto::fan_status::{parse_fan_status, TdpClass};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::time::Duration;

pub const FAN_MODES: [(&str, &str, u32); 6] = [
    ("auto", "自动", 0),
    ("quiet", "安静", 8),
    ("max", "全速", 1),
    ("maxq", "Max-Q", 5),
    ("ifsc", "IFSC", 9),
    ("custom", "自定义", 6),
];

/// Map EC/vendor fan mode value (AppSettings p4[5] / cmd 121 sub 1) to our internal id.
pub fn fan_mode_id_from_value(v: u8) -> Option<&'static str> {
    FAN_MODES.iter().find(|m| m.2 == v as u32).map(|m| m.0)
}

pub const PERF_MODES: [(&str, &str, u32); 4] = [
    ("quiet", "安静 Quiet", 0),
    ("pwrsaving", "省电 Power Saving", 1),
    ("performance", "性能 Performance", 2),
    ("entertainment", "娱乐 Entertainment", 3),
];

pub fn fan_mode_label(id: &str) -> &str {
    FAN_MODES.iter().find(|m| m.0 == id).map(|m| m.1).unwrap_or(id)
}

pub fn perf_mode_label(id: &str) -> &str {
    match id {
        "quiet" => "安静",
        "pwrsaving" => "省电",
        "performance" => "性能",
        "entertainment" => "娱乐",
        "mode4" => "增强 (Mode 4)",
        _ => id,
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct PointPct {
    pub temp: u8,
    pub duty: u8,
}

impl From<FanPoint> for PointPct {
    fn from(p: FanPoint) -> Self {
        Self { temp: p.temp, duty: p.duty_pct }
    }
}
impl From<PointPct> for FanPoint {
    fn from(p: PointPct) -> Self {
        FanPoint { temp: p.temp, duty_pct: p.duty }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CurveData {
    pub cpu: [PointPct; 4],
    pub gpu1: [PointPct; 4],
    pub gpu2: [PointPct; 4],
}

impl CurveData {
    pub fn from_proto(c: &FanCurve) -> Self {
        Self {
            cpu: c.cpu.map(Into::into),
            gpu1: c.gpu1.map(Into::into),
            gpu2: c.gpu2.map(Into::into),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct FanReading {
    pub cpu_rpm: u32,
    pub gpu1_rpm: u32,
    pub fan3_rpm: u32,
    pub cpu_period: u16,
    pub gpu1_period: u16,
    pub fan3_period: u16,
    pub cpu_duty: u8,
    pub gpu1_duty: u8,
    pub fan3_duty: u8,
    pub cpu_temp_c: Option<u8>,
    pub gpu1_temp_c: Option<u8>,
    pub fan3_temp_c: Option<u8>,
    pub raw_hex: String,
}

pub struct Hardware {
    pub transport: DchuTransport,
    action_lock: Mutex<()>,
}

impl Hardware {
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            transport: DchuTransport::load()?,
            action_lock: Mutex::new(()),
        })
    }

    pub fn fan_status(&self) -> Result<FanReading, String> {
        let (_, mut buf) = self.transport.call_buffer(12, &[0u8; 256]);
        let mut s = parse_fan_status(&buf[..42]).map_err(|e| format!("解析命令12失败: {:?}", e))?;
        // Guard transient zero-period replies right after fan mode switches.
        if s.cpu_period == 0 && s.gpu1_period == 0 && s.cpu_temp_raw != 0 {
            std::thread::sleep(Duration::from_millis(120));
            let (_, b2) = self.transport.call_buffer(12, &[0u8; 256]);
            if let Ok(s2) = parse_fan_status(&b2[..42]) {
                if s2.cpu_period != 0 || s2.gpu1_period != 0 {
                    buf = b2;
                    s = s2;
                }
            }
        }
        // Third fan on this machine is the Southbridge / System fan (`Fan_Sys` in vendor CC40):
        // period BE at [36..37], duty raw at [38], temp byte at [40] (CC40 FAN::Read_FanSpeed IL).
        let p3 = ((buf[36] as u16) << 8) | buf[37] as u16;
        let rpm3 = if p3 > 0 { clevo_proto::fan_status::period_raw_to_rpm(p3) } else { 0 };
        let t3 = buf[40];
        Ok(FanReading {
            cpu_rpm: s.cpu_rpm(),
            gpu1_rpm: s.gpu1_rpm(),
            fan3_rpm: rpm3,
            cpu_period: s.cpu_period,
            gpu1_period: s.gpu1_period,
            fan3_period: p3,
            cpu_duty: ((buf[16] as u32 * 100 + 127) / 255) as u8,
            gpu1_duty: ((buf[19] as u32 * 100 + 127) / 255) as u8,
            fan3_duty: ((buf[38] as u32 * 100 + 127) / 255) as u8,
            cpu_temp_c: s.cpu_temp_c(TdpClass::Raw),
            gpu1_temp_c: s.gpu1_temp_c,
            fan3_temp_c: if t3 != 0 { Some(t3) } else { None },
            raw_hex: hex_encode(&buf[..42]),
        })
    }

    pub fn curve_info(&self) -> Result<FanCurveInfo, String> {
        let (_, buf) = self.transport.call_buffer(13, &[0u8; 256]);
        parse_curve(&buf[..0x28]).map_err(|e| format!("解析命令13失败: {:?}", e))
    }

    pub fn gcmd(&self) -> GcmdCapabilities {
        GcmdCapabilities {
            features: self.transport.call_integer(122),
            extended_features: self.transport.call_integer(96),
            supported_apps: self.transport.call_integer(16),
            gpu_power_status: self.transport.call_integer(60),
            platform_features: self.transport.call_integer(82),
        }
    }

    /// Two-step H2RAM read of EC_RAM[0x1D9] via 0x6B (107) and 0x73 (115).
    pub fn read_perf_mode(&self) -> (Option<String>, u8) {
        #[cfg(target_os = "linux")]
        {
            let name = self.transport.sysfs_perf_mode();
            let m = match name.as_deref() {
                Some("quiet") => Some("quiet".to_string()),
                Some("pwrsaving") => Some("pwrsaving".to_string()),
                Some("performance") => Some("performance".to_string()),
                Some("entertainment") => Some("entertainment".to_string()),
                Some("mode4") => Some("mode4".to_string()),
                _ => None,
            };
            return (m, self.transport.read_perf_reg());
        }
        #[allow(unreachable_code)]
        self.transport.write_buffer(107, &[0xD9, 0, 0, 0]);
        let (_, buf) = self.transport.call_buffer(115, &[0u8; 256]);
        let raw = buf[0];
        if raw == 0x00 || raw == 0xFF {
            return (None, raw);
        }
        let m = match raw & 0x0D {
            0x04 => "performance",
            0x08 => "quiet",
            0x0C => "pwrsaving",
            0x00 => "entertainment",
            0x01 => "mode4",
            _ => return (None, raw),
        };
        (Some(m.to_string()), raw)
    }

    fn set_fan_mode_unlocked(&self, mode: &str) -> Result<(), String> {
        let val = FAN_MODES
            .iter()
            .find(|m| m.0 == mode)
            .map(|m| m.2)
            .ok_or_else(|| format!("不支持的风扇模式: {}", mode))?;
        let ret = self.transport.write_subcommand(121, 1, val);
        if ret != 121 {
            return Err(format!("固件拒绝设置风扇模式 (返回 {})", ret));
        }
        // Mirror vendor CC40 Interface_Fan::Set_FanMode: persist mode value in AppSettings page 4 offset 5.
        crate::extra::write_fan_mode_app(&self.transport, val as u8);
        Ok(())
    }

    pub fn set_fan_mode(&self, mode: &str) -> Result<(), String> {
        let _guard = self.action_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.set_fan_mode_unlocked(mode)
    }

    pub fn set_perf_mode(&self, mode: &str) -> Result<(bool, String), String> {
        let _guard = self.action_lock.lock().unwrap_or_else(|e| e.into_inner());
        let cap = capabilities_from_gcmd(self.gcmd());
        if !cap.power_modes.quiet && !cap.power_modes.performance {
            return Err("固件特性门控 (PSF4 bit2 / PSF5 bit0) 未开启".into());
        }
        let val = PERF_MODES
            .iter()
            .find(|m| m.0 == mode)
            .map(|m| m.2)
            .ok_or_else(|| format!("不支持的性能模式: {}", mode))?;
        let ret = self.transport.write_subcommand(121, 25, val);
        if ret != 121 {
            return Err(format!("固件拒绝设置性能模式 (返回 {})", ret));
        }
        let mut actual = None;
        for _ in 0..4 {
            std::thread::sleep(Duration::from_millis(250));
            let (m, _) = self.read_perf_mode();
            actual = m;
            if actual.as_deref() == Some(mode) {
                break;
            }
        }
        let verified = actual.as_deref() == Some(mode);
        Ok((verified, format!("回读 {} (0x{:02x})", actual.unwrap_or_else(|| "未知".into()), self.read_perf_mode().1)))
    }

    fn rgb_word(&self, word: u32) -> Result<(), String> {
        let payload = word.to_le_bytes();
        let ret = self.transport.write_buffer(103, &payload);
        if ret != 103 {
            return Err(format!("键盘背光命令失败 (返回 {})", ret));
        }
        Ok(())
    }

    fn color_word(r: u8, g: u8, b: u8) -> u32 {
        (0xF0u32 << 24) | ((b as u32) << 16) | ((r as u32) << 8) | (g as u32)
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn set_rgb(
        &self,
        enabled: bool,
        color: [u8; 3],
        brightness: u8,
        prev_color: Option<[u8; 3]>,
    ) -> Result<(), String> {
        let _guard = self.action_lock.lock().unwrap_or_else(|e| e.into_inner());
        let brightness = brightness.min(100);
        let raw_b = ((brightness as u32 * 191 + 50) / 100) as u32;

        if !enabled {
            self.rgb_word(0xF400_0000)?;
            self.rgb_word(0xE000_0007)?;
            self.transport.write_subcommand(121, 24, 0);
            return Ok(());
        }

        self.rgb_word(0xE007_1007)?;
        self.rgb_word(0xF400_0000 | raw_b)?;
        let [r, g, b] = color;
        if let Some([pr, pg, pb]) = prev_color {
            let steps = 24u32;
            for step in 1..=steps {
                let lerp = |a: u8, z: u8| (a as f32 + (z as f32 - a as f32) * step as f32 / steps as f32).round() as u8;
                let (cr, cg, cb) = (lerp(pr, r), lerp(pg, g), lerp(pb, b));
                self.rgb_word(Self::color_word(cr, cg, cb))?;
                if step != steps {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        } else {
            self.rgb_word(Self::color_word(r, g, b))?;
        }
        self.transport.write_subcommand(121, 24, 0);
        Ok(())
    }
}

impl Hardware {
    /// Apply vendor RPM 10-point custom fan curves (CPU/Fan1, GPU/Fan2, Southbridge/Fan4):
    /// switches fan mode to custom first, then writes PK04/41 + PK04/43 tables and syncs CC40 profile XML.
    pub fn apply_rpm_curves(&self, curves: &[crate::fan10::FanCurve10; 3]) -> Result<(), String> {
        let _guard = self.action_lock.lock().unwrap_or_else(|e| e.into_inner());
        let st = crate::fan10::read_state(&self.transport);
        crate::fan10::apply_curves(&self.transport, curves, &st)?;
        let _ = crate::fan10::save_profile_xml(&self.transport, curves);
        Ok(())
    }
}

pub fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}
