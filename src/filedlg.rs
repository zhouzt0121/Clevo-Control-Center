//! Native Windows Open/Save file dialogs via comdlg32 (no extra crates).

use std::ffi::c_void;
use std::path::PathBuf;

#[repr(C)]
struct OpenFileNameW {
    l_struct_size: u32,
    hwnd_owner: *mut c_void,
    h_instance: *mut c_void,
    lpstr_filter: *const u16,
    lpstr_custom_filter: *mut u16,
    n_max_cust_filter: u32,
    n_filter_index: u32,
    lpstr_file: *mut u16,
    n_max_file: u32,
    lpstr_file_title: *mut u16,
    n_max_file_title: u32,
    lpstr_initial_dir: *const u16,
    lpstr_title: *const u16,
    flags: u32,
    n_file_offset: u16,
    n_file_extension: u16,
    lpstr_def_ext: *const u16,
    l_cust_data: isize,
    lpfn_hook: *mut c_void,
    lp_template_name: *const u16,
    pv_reserved: *mut c_void,
    dw_reserved: u32,
    flags_ex: u32,
}

#[link(name = "comdlg32")]
extern "system" {
    fn GetOpenFileNameW(ofn: *mut OpenFileNameW) -> i32;
    fn GetSaveFileNameW(ofn: *mut OpenFileNameW) -> i32;
}

const OFN_OVERWRITEPROMPT: u32 = 0x0000_0002;
const OFN_HIDEREADONLY: u32 = 0x0000_0004;
const OFN_NOCHANGEDIR: u32 = 0x0000_0008;
const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
const OFN_EXPLORER: u32 = 0x0008_0000;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn dialog(save: bool, title: &str, default_name: &str, init_dir: Option<&str>) -> Option<PathBuf> {
    let filter: Vec<u16> = "JSON 曲线文件 (*.json)\0*.json\0所有文件 (*.*)\0*.*\0\0".encode_utf16().collect();
    let title_w = wide(title);
    let ext_w = wide("json");
    let dir_w = init_dir.map(wide);
    let mut file_buf = vec![0u16; 1024];
    for (i, ch) in default_name.encode_utf16().enumerate() {
        if i < file_buf.len() - 1 {
            file_buf[i] = ch;
        }
    }
    let mut ofn = OpenFileNameW {
        l_struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
        hwnd_owner: std::ptr::null_mut(),
        h_instance: std::ptr::null_mut(),
        lpstr_filter: filter.as_ptr(),
        lpstr_custom_filter: std::ptr::null_mut(),
        n_max_cust_filter: 0,
        n_filter_index: 1,
        lpstr_file: file_buf.as_mut_ptr(),
        n_max_file: file_buf.len() as u32,
        lpstr_file_title: std::ptr::null_mut(),
        n_max_file_title: 0,
        lpstr_initial_dir: dir_w.as_ref().map(|d| d.as_ptr()).unwrap_or(std::ptr::null()),
        lpstr_title: title_w.as_ptr(),
        flags: OFN_EXPLORER | OFN_HIDEREADONLY | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST
            | (if save { OFN_OVERWRITEPROMPT } else { OFN_FILEMUSTEXIST }),
        n_file_offset: 0,
        n_file_extension: 0,
        lpstr_def_ext: ext_w.as_ptr(),
        l_cust_data: 0,
        lpfn_hook: std::ptr::null_mut(),
        lp_template_name: std::ptr::null(),
        pv_reserved: std::ptr::null_mut(),
        dw_reserved: 0,
        flags_ex: 0,
    };
    let ok = unsafe {
        if save { GetSaveFileNameW(&mut ofn) } else { GetOpenFileNameW(&mut ofn) }
    };
    if ok == 0 {
        return None;
    }
    let end = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
    if end == 0 {
        return None;
    }
    let s = String::from_utf16_lossy(&file_buf[..end]);
    Some(PathBuf::from(s))
}

pub fn save_curves_dialog() -> Option<PathBuf> {
    dialog(true, "导出风扇曲线", "clevo_fan_curves.json", Some(r"C:/ComboKey"))
}

pub fn open_curves_dialog() -> Option<PathBuf> {
    dialog(false, "导入风扇曲线", "", Some(r"C:/ComboKey"))
}
