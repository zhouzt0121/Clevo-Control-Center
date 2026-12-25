//! Vendor RPM-based 10-point custom fan tables (Fan1=CPU, Fan2=GPU, Fan4=Southbridge/SYS).
//!
//! Reverse-engineered from CC40 `Interface_FanTable` (`Fan_to_Buffer`, `ProfileData_to_FanInfo`,
//! `WriteEC_Fan1_Fan2_table`, `WriteEC_Fan3_Fan4_table`, `Set_CustomFanMode_RPM`) and verified live:
//! - Order matters: set fan mode = custom (121/1 = 6) FIRST, then write the tables.
//! - PK04 selector 41: [0]=41, Fan1 112-byte table at [16..128], Fan2 table at [128..240].
//! - PK04 selector 43: [0]=43, Fan3 112-byte table at [16..128], Fan4 table at [128..240].
//! - 112-byte table layout:
//!   [0] ID (0xC0 | module+1)  [1..8] temps (open_local, close_local, open, close, shutdown,
//!   passive, fanfull)  [8..10] idle RPM BE  [10..12] max RPM BE  [12..14] turbo RPM BE
//!   [22..32] temp_down[10]  [32..42] temp_up[10]  [42..62] rpm_down[10] BE u16
//!   [62..82] rpm_up[10] BE u16  [82..92] duty_up[10]  [92..102] duty_down[10]
//!   [102..112] time (high nibble time_down, low nibble time_up)
//! - temp_down[0]=0, temp_down[i]=temp_up[i-1]+1; rpm_up[i]=rpm_down[i]=round(max_rpm*pct/100);
//!   duty_up=26, duty_down=10, time_down=6, time_up=1 (exact vendor constants).
//!
//! Reading: PK04 selector 40 (Fan1 @0, Fan2 @128) and 42 (Fan3 @0, Fan4 @128). On some boots the
//! EC returns incomplete tables (ID flagged with 0xC0, arrays zeroed) — then we fall back to
//! CC40's profile XML (`C:\ComboKey\profile_Fan.xml`, active ProfileIndex = AppSettings p1[1]).

use crate::platform_dchu::DchuTransport;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct FanPt {
    pub temp: u8,
    pub duty: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FanCurve10 {
    pub pts: [FanPt; 10],
}

impl FanCurve10 {
    pub fn default_curve() -> Self {
        let temps = [10u8, 20, 30, 40, 50, 60, 70, 80, 90, 100];
        let duties = [20u8, 30, 45, 55, 65, 75, 85, 90, 95, 100];
        let mut pts = [FanPt { temp: 0, duty: 0 }; 10];
        for i in 0..10 {
            pts[i] = FanPt { temp: temps[i], duty: duties[i] };
        }
        Self { pts }
    }
    /// Clamp & enforce strict ordering (temps 10..=120, duties 0..=100).
    pub fn sanitize(&mut self) {
        for i in 0..10 {
            self.pts[i].temp = self.pts[i].temp.clamp(10, 120);
            self.pts[i].duty = self.pts[i].duty.min(100);
            if i > 0 && self.pts[i].temp <= self.pts[i - 1].temp {
                self.pts[i].temp = (self.pts[i - 1].temp + 1).min(120);
            }
        }
        // Ensure no duplicate at the top end (walk backwards if clamped to 120)
        for i in (1..10).rev() {
            if self.pts[i].temp <= self.pts[i - 1].temp {
                self.pts[i - 1].temp = self.pts[i].temp.saturating_sub(1).max(10);
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct FanHeader {
    pub id: u8,
    pub hdr: [u8; 22],
    pub max_rpm: u16,
}

#[derive(Debug, Clone)]
pub struct Fan10State {
    pub headers: [FanHeader; 3],
    pub fan3_tpl: [u8; 112],
    pub curves: [FanCurve10; 3],
    pub from_ec: [bool; 3],
}

pub fn default_headers() -> [FanHeader; 3] {
    let mut h = [FanHeader { id: 0xC1, hdr: [0u8; 22], max_rpm: 5450 }; 3];
    let base = [0xC1u8, 89, 89, 50, 45, 100, 99, 100, 3, 82, 21, 74, 21, 74, 1, 2, 3, 4, 5, 6, 7, 8];
    let mut hdr: [u8; 22] = [0; 22];
    hdr.copy_from_slice(&base);
    h[0] = FanHeader { id: 0xC1, hdr, max_rpm: 5450 };
    hdr[0] = 0xC2;
    hdr[10] = 20; hdr[11] = 210; hdr[12] = 20; hdr[13] = 210;
    h[1] = FanHeader { id: 0xC2, hdr, max_rpm: 5330 };
    hdr[0] = 0xC3;
    hdr[3] = 59; hdr[4] = 55; hdr[8] = 12; hdr[9] = 128; hdr[10] = 25; hdr[11] = 100; hdr[12] = 25; hdr[13] = 100;
    h[2] = FanHeader { id: 0xC3, hdr, max_rpm: 6500 };
    h
}

fn parse_header(buf: &[u8]) -> FanHeader {
    let mut hdr = [0u8; 22];
    hdr.copy_from_slice(&buf[0..22]);
    FanHeader {
        id: buf[0],
        hdr,
        max_rpm: ((buf[10] as u16) << 8) | buf[11] as u16,
    }
}

/// Try to parse a valid 10-level curve from a 112-byte EC table; `None` if EC returned an empty/incomplete table.
fn parse_curve(buf: &[u8], expect_id: u8) -> Option<FanCurve10> {
    if (buf[0] & 0x0F) != expect_id {
        return None;
    }
    let max_rpm = ((buf[10] as u16) << 8) | buf[11] as u16;
    if max_rpm == 0 {
        return None;
    }
    let mut pts = [FanPt { temp: 0, duty: 0 }; 10];
    for i in 0..10 {
        let temp = buf[32 + i];
        let rpm = ((buf[62 + 2 * i] as u16) << 8) | buf[63 + 2 * i] as u16;
        let duty = ((rpm as u32 * 100 + (max_rpm as u32) / 2) / max_rpm as u32).min(100) as u8;
        pts[i] = FanPt { temp, duty };
    }
    let c = FanCurve10 { pts };
    // A complete EC table has strictly increasing temps and at least one non-zero duty.
    let mut last = 0u8;
    for p in c.pts.iter() {
        if p.temp <= last || p.temp > 120 {
            return None;
        }
        last = p.temp;
    }
    if c.pts.iter().all(|p| p.duty == 0) {
        return None;
    }
    Some(c)
}

fn build_table(h: &FanHeader, c: &FanCurve10) -> [u8; 112] {
    let mut t = [0u8; 112];
    t[0] = 0xC0 | (h.id & 0x0F);
    t[1..14].copy_from_slice(&h.hdr[1..14]);
    t[10] = (h.max_rpm >> 8) as u8;
    t[11] = (h.max_rpm & 0xff) as u8;
    t[12] = (h.max_rpm >> 8) as u8;
    t[13] = (h.max_rpm & 0xff) as u8;
    // bytes 14..22 left zero like vendor Fan_to_Buffer
    let max_rpm = h.max_rpm as u32;
    for i in 0..10 {
        let temp = c.pts[i].temp.clamp(10, 120);
        t[22 + i] = if i == 0 { 0 } else { c.pts[i - 1].temp.clamp(10, 120).saturating_add(1) };
        t[32 + i] = temp;
        let rpm = ((max_rpm * c.pts[i].duty.min(100) as u32 + 50) / 100) as u16;
        t[42 + 2 * i] = (rpm >> 8) as u8;
        t[43 + 2 * i] = (rpm & 0xff) as u8;
        t[62 + 2 * i] = (rpm >> 8) as u8;
        t[63 + 2 * i] = (rpm & 0xff) as u8;
        t[82 + i] = 26;
        t[92 + i] = 10;
        t[102 + i] = (6 << 4) | 1;
    }
    t
}

fn pk04_read(t: &DchuTransport, sel: u8) -> [u8; 256] {
    let mut out = [0u8; 256];
    if let Ok((_, o)) = t.call_package_ex(4, &[sel]) {
        out = o;
    }
    out
}

/// Read current fan headers/tables. Falls back to profile XML for incomplete tables.
pub fn read_state(t: &DchuTransport) -> Fan10State {
    let r40 = pk04_read(t, 40);
    let r42 = pk04_read(t, 42);
    let mut headers = default_headers();
    let mut fan3_tpl = [0u8; 112];
    fan3_tpl.copy_from_slice(&r42[0..112]);
    // Headers are reliable even when level arrays are empty (open_local > 0 sanity check).
    let h1 = parse_header(&r40[0..22]);
    if h1.hdr[1] > 0 && h1.max_rpm > 0 { headers[0] = h1; }
    let h2 = parse_header(&r40[128..150]);
    if h2.hdr[1] > 0 && h2.max_rpm > 0 { headers[1] = h2; }
    let h4 = parse_header(&r42[128..150]);
    if h4.hdr[1] > 0 && h4.max_rpm > 0 { headers[2] = h4; }

    let mut curves = [FanCurve10::default_curve(), FanCurve10::default_curve(), FanCurve10::default_curve()];
    let mut from_ec = [false; 3];
    if let Some(c) = parse_curve(&r40[0..112], 1) { curves[0] = c; from_ec[0] = true; }
    if let Some(c) = parse_curve(&r40[128..240], 2) { curves[1] = c; from_ec[1] = true; }
    if let Some(c) = parse_curve(&r42[128..240], 3) { curves[2] = c; from_ec[2] = true; }

    if from_ec.iter().any(|&b| !b) {
        if let Some(xml_curves) = read_profile_xml(t) {
            for i in 0..3 {
                if !from_ec[i] {
                    curves[i] = xml_curves[i].clone();
                }
            }
        }
    }
    Fan10State { headers, fan3_tpl, curves, from_ec }
}

/// Set custom fan mode FIRST then write the three RPM tables (verified live order).
pub fn apply_curves(t: &DchuTransport, curves: &[FanCurve10; 3], state: &Fan10State) -> Result<(), String> {
    // 1. custom fan mode (value 6) + AppSettings p4[5]
    let ret = t.write_subcommand(121, 1, 6);
    if ret != 121 {
        return Err(format!("固件拒绝切换自定义风扇模式 (返回 {})", ret));
    }
    crate::extra::write_fan_mode_app(t, 6);
    std::thread::sleep(std::time::Duration::from_millis(60));

    // 2. Fan1 + Fan2 table via PK04 selector 41
    let f1 = build_table(&state.headers[0], &curves[0]);
    let f2 = build_table(&state.headers[1], &curves[1]);
    let mut p41 = [0u8; 256];
    p41[0] = 41;
    p41[16..128].copy_from_slice(&f1);
    p41[128..240].copy_from_slice(&f2);
    let (r1, _) = t.call_package_ex(4, &p41).map_err(|e| format!("写入 CPU/GPU 风扇曲线失败: {}", e))?;
    if r1 != 4 {
        return Err(format!("CPU/GPU 风扇曲线写入返回异常 ({}）", r1));
    }
    std::thread::sleep(std::time::Duration::from_millis(60));

    // 3. Fan3 template + Fan4 (Southbridge) table via PK04 selector 43
    let f4 = build_table(&state.headers[2], &curves[2]);
    let mut p43 = [0u8; 256];
    p43[0] = 43;
    p43[16..128].copy_from_slice(&state.fan3_tpl);
    p43[128..240].copy_from_slice(&f4);
    let (r2, _) = t.call_package_ex(4, &p43).map_err(|e| format!("写入南桥风扇曲线失败: {}", e))?;
    if r2 != 4 {
        return Err(format!("南桥风扇曲线写入返回异常 ({}）", r2));
    }
    std::thread::sleep(std::time::Duration::from_millis(80));
    Ok(())
}

// ------------------------------------------------------------------ CC40 profile XML sync (best effort)

fn xml_attr(tag: &str, name: &str) -> Option<String> {
    let key = format!("{}=\"", name);
    let s = tag.find(&key)? + key.len();
    let e = tag[s..].find('"')? + s;
    Some(tag[s..e].to_string())
}

/// Read FanModule 0 (CPU), 1 (GPU), 3 (SYS) curves of the active profile (AppSettings p1[1]).
pub fn read_profile_xml(t: &DchuTransport) -> Option<[FanCurve10; 3]> {
    let want = t.read_app_settings(1, 1, 1)[0];
    let xml = std::fs::read_to_string(r"C:\ComboKey\profile_Fan.xml").ok()?;
    let mut out: [FanCurve10; 3] = [FanCurve10::default_curve(), FanCurve10::default_curve(), FanCurve10::default_curve()];
    let mut got = [false; 3];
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
        let mut bp = 0usize;
        while let Some(crel) = body[bp..].find("<CustomFan ") {
            let cs = bp + crel;
            let ce = match body[cs..].find("/>") { Some(e) => cs + e, None => break };
            let ctag = &body[cs..ce];
            bp = ce + 2;
            let module = xml_attr(ctag, "FanModule").and_then(|s| s.parse::<usize>().ok());
            let slot = match module { Some(0) => 0, Some(1) => 1, Some(3) => 2, _ => continue };
            if let (Some(ix), Some(tp), Some(dt)) = (
                xml_attr(ctag, "index").and_then(|s| s.parse::<usize>().ok()),
                xml_attr(ctag, "temp").and_then(|s| s.parse::<u8>().ok()),
                xml_attr(ctag, "duty").and_then(|s| s.parse::<u8>().ok()),
            ) {
                if ix < 10 {
                    out[slot].pts[ix] = FanPt { temp: tp, duty: dt.min(100) };
                    got[slot] = true;
                }
            }
        }
        break;
    }
    for i in 0..3 {
        if got[i] {
            out[i].sanitize();
        }
    }
    Some(out)
}

/// Write edited curves back into the active profile of `C:\ComboKey\profile_Fan.xml` so CC40 stays in sync.
pub fn save_profile_xml(t: &DchuTransport, curves: &[FanCurve10; 3]) -> bool {
    let want = t.read_app_settings(1, 1, 1)[0];
    let path = r"C:\ComboKey\profile_Fan.xml";
    let Ok(xml) = std::fs::read_to_string(path) else { return false; };
    let mut out = String::with_capacity(xml.len() + 128);
    let mut in_target = false;
    let mut changed = false;
    for line in xml.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("<Profile ") {
            in_target = xml_attr(trimmed, "ProfileIndex").and_then(|s| s.parse::<u8>().ok()) == Some(want);
            out.push_str(line);
            continue;
        }
        if trimmed.starts_with("</Profile>") {
            in_target = false;
            out.push_str(line);
            continue;
        }
        if in_target && trimmed.starts_with("<CustomFan ") {
            let module = xml_attr(trimmed, "FanModule").and_then(|s| s.parse::<usize>().ok());
            let slot = match module { Some(0) => Some(0), Some(1) => Some(1), Some(3) => Some(2), _ => None };
            if let (Some(slot), Some(ix)) = (slot, xml_attr(trimmed, "index").and_then(|s| s.parse::<usize>().ok())) {
                if ix < 10 {
                    let p = curves[slot].pts[ix];
                    let indent = &line[..line.len() - trimmed.len()];
                    let nl = if line.ends_with('\n') { "\n" } else { "" };
                    out.push_str(&format!(
                        "{}<CustomFan FanModule=\"{}\" index=\"{}\" duty=\"{}\" temp=\"{}\" />{}",
                        indent, module.unwrap(), ix, p.duty, p.temp, nl
                    ));
                    changed = true;
                    continue;
                }
            }
        }
        out.push_str(line);
    }
    if !changed {
        return false;
    }
    let bak = format!("{}.clevo_cc.bak", path);
    if !std::path::Path::new(&bak).exists() {
        let _ = std::fs::copy(path, &bak);
    }
    let tmp = format!("{}.tmp", path);
    if std::fs::write(&tmp, out).is_ok() {
        return std::fs::rename(&tmp, path).is_ok();
    }
    false
}

// ------------------------------------------------------------------ Import / Export (JSON)

pub fn export_curves_json(curves: &[FanCurve10; 3], max_rpm: &[u16; 3]) -> String {
    let mk = |c: &FanCurve10, mx: u16| {
        let pts: Vec<serde_json::Value> = c
            .pts
            .iter()
            .map(|p| serde_json::json!({ "temp": p.temp, "duty": p.duty }))
            .collect();
        serde_json::json!({ "max_rpm": mx, "points": pts })
    };
    let v = serde_json::json!({
        "format": "clevo-cc-fan-curves",
        "version": 1,
        "fans": {
            "cpu": mk(&curves[0], max_rpm[0]),
            "gpu": mk(&curves[1], max_rpm[1]),
            "sys": mk(&curves[2], max_rpm[2]),
        }
    });
    serde_json::to_string_pretty(&v).unwrap_or_else(|_| "{}".into())
}

fn parse_points(v: &serde_json::Value) -> Result<FanCurve10, String> {
    let arr = v
        .get("points")
        .and_then(|p| p.as_array())
        .or_else(|| v.as_array())
        .ok_or_else(|| "缺少 points 数组".to_string())?;
    if arr.len() != 10 {
        return Err(format!("每条曲线需要 10 个点，实际 {} 个", arr.len()));
    }
    let mut pts = [FanPt { temp: 0, duty: 0 }; 10];
    for (i, item) in arr.iter().enumerate() {
        let (t, d) = if let Some(a) = item.as_array() {
            let t = a.get(0).and_then(|x| x.as_u64()).ok_or("点格式错误 temp")? as u8;
            let d = a.get(1).and_then(|x| x.as_u64()).ok_or("点格式错误 duty")? as u8;
            (t, d)
        } else {
            let t = item.get("temp").and_then(|x| x.as_u64()).ok_or("点缺少 temp")? as u8;
            let d = item.get("duty").and_then(|x| x.as_u64()).ok_or("点缺少 duty")? as u8;
            (t, d)
        };
        pts[i] = FanPt { temp: t, duty: d.min(100) };
    }
    let mut c = FanCurve10 { pts };
    c.sanitize();
    Ok(c)
}

/// Parse an exported JSON file. Accepts our format (`fans.cpu/gpu/sys`), or an object with
/// `cpu`/`gpu`/`sys` (or `fan1`/`fan2`/`fan4`) arrays of 10 points.
pub fn parse_curves_json(text: &str) -> Result<[FanCurve10; 3], String> {
    let v: serde_json::Value = serde_json::from_str(text).map_err(|e| format!("JSON 解析失败: {}", e))?;
    let fans = v.get("fans").unwrap_or(&v);
    let get = |names: &[&str]| -> Option<&serde_json::Value> {
        for n in names {
            if let Some(x) = fans.get(*n) {
                if !x.is_null() {
                    return Some(x);
                }
            }
        }
        None
    };
    let cpu = get(&["cpu", "fan1", "CPU"]).ok_or("找不到 CPU 曲线")?;
    let gpu = get(&["gpu", "gpu1", "fan2", "GPU"]).ok_or("找不到 GPU 曲线")?;
    let sys = get(&["sys", "fan4", "southbridge", "SYS", "南桥"]).ok_or("找不到南桥曲线")?;
    Ok([parse_points(cpu)?, parse_points(gpu)?, parse_points(sys)?])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_import_roundtrip() {
        let mut c = [FanCurve10::default_curve(), FanCurve10::default_curve(), FanCurve10::default_curve()];
        c[0].pts[3].duty = 61;
        c[2].pts[9].temp = 118;
        c[2].sanitize();
        let json = export_curves_json(&c, &[5450, 5330, 6500]);
        let back = parse_curves_json(&json).expect("parse exported json");
        assert_eq!(back[0].pts[3].duty, 61);
        assert_eq!(back[2].pts[9].temp, 118);
        assert_eq!(back[1], c[1]);
    }

    #[test]
    fn import_rejects_bad_points() {
        let bad = r#"{"fans":{"cpu":{"points":[[10,20]]},"gpu":{"points":[]},"sys":{"points":[]}}}"#;
        assert!(parse_curves_json(bad).is_err());
    }

    #[test]
    fn sanitize_enforces_range_and_order() {
        let mut c = FanCurve10::default_curve();
        c.pts[0].temp = 5;
        c.pts[1].temp = 5;
        c.pts[9].temp = 130;
        c.pts[4].duty = 150;
        c.sanitize();
        assert!(c.pts[0].temp >= 10);
        assert!(c.pts[9].temp <= 120);
        for i in 1..10 {
            assert!(c.pts[i].temp > c.pts[i - 1].temp);
        }
        assert!(c.pts[4].duty <= 100);
    }
}

#[cfg(test)]
mod live_probe {
    #[test]
    #[ignore]
    fn probe_live_state() {
        if let Ok(t) = crate::platform_dchu::DchuTransport::load() {
            let s = super::read_state(&t);
            for i in 0..3 {
                println!("fan{} id={:#x} max_rpm={} from_ec={} pts={:?}", i, s.headers[i].id, s.headers[i].max_rpm, s.from_ec[i], s.curves[i].pts.iter().map(|p| (p.temp, p.duty)).collect::<Vec<_>>());
            }
        }
    }
}
