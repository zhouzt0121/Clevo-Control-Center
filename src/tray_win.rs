//! Pure Win32 system tray icon implemented directly with `windows-sys` and Shell_NotifyIconW.
//! Runs its own message loop on a background thread; communicates via mpsc channel.

use crate::state::TrayAction;
use crate::platform_dchu::wide;
use std::sync::{mpsc, OnceLock};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{Shell_NotifyIconW, NOTIFYICONDATAW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_TRAY_CALLBACK: u32 = 0x8001;

static TRAY_TX: OnceLock<mpsc::Sender<TrayAction>> = OnceLock::new();

pub fn start_tray(ico_path: String, tx: mpsc::Sender<TrayAction>) {
    let _ = TRAY_TX.set(tx);
    std::thread::spawn(move || unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let class_name = wide("ClevoCCRsTrayWnd");

        let mut wc = WNDCLASSW::default();
        wc.lpfnWndProc = Some(tray_wnd_proc);
        wc.hInstance = hinst;
        wc.lpszClassName = class_name.as_ptr();
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            wide("ClevoCC Rs Tray").as_ptr(),
            WS_OVERLAPPED,
            0, 0, 0, 0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return;
        }

        let hicon_handle = LoadImageW(
            std::ptr::null_mut(),
            wide(&ico_path).as_ptr(),
            IMAGE_ICON,
            0,
            0,
            LR_LOADFROMFILE,
        );
        let hicon = hicon_handle as HICON;

        let mut nid = NOTIFYICONDATAW::default();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY_CALLBACK;
        nid.hIcon = hicon;
        let tip = wide("Clevo Control Center (Rust) · 蓝天控制中心");
        let n = tip.len().min(nid.szTip.len());
        nid.szTip[..n].copy_from_slice(&tip[..n]);
        Shell_NotifyIconW(NIM_ADD, &nid);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // On exit remove icon
        nid.uFlags = NIF_MESSAGE;
        Shell_NotifyIconW(NIM_DELETE, &nid);
    });
}

unsafe extern "system" fn tray_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY_CALLBACK => {
            let ev = (lparam & 0xFFFF) as u32;
            if ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK {
                send(TrayAction::ShowWindow);
                return 0;
            } else if ev == WM_RBUTTONUP {
                show_popup_menu(hwnd);
                return 0;
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn send(action: TrayAction) {
    if let Some(tx) = TRAY_TX.get() {
        let _ = tx.send(action);
    }
}

unsafe fn show_popup_menu(hwnd: HWND) {
    let hmenu = CreatePopupMenu();
    if hmenu.is_null() {
        return;
    }
    let items: [(u32, &str); 12] = [
        (1001, "打开控制中心界面"),
        (0, ""),
        (101, "性能模式：安静"),
        (102, "性能模式：省电"),
        (103, "性能模式：性能"),
        (104, "性能模式：娱乐"),
        (201, "风扇模式：自动"),
        (202, "风扇模式：全速"),
        (0, ""),
        (300, "退出应用"),
        (301, "退出并恢复风扇为自动"),
        (0, "占位"),
    ];
    // Append first 11 entries cleanly (avoid trailing separator)
    for (mid, text) in items.iter().take(11) {
        if *mid == 0 {
            AppendMenuW(hmenu, MF_SEPARATOR, 0, std::ptr::null());
        } else {
            let w = wide(text);
            AppendMenuW(hmenu, MF_STRING, *mid as usize, w.as_ptr());
        }
    }

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(
        hmenu,
        TPM_RETURNCMD | TPM_LEFTALIGN | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        hwnd,
        std::ptr::null(),
    );
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(hmenu);

    match cmd as u32 {
        1001 => send(TrayAction::ShowWindow),
        101 => send(TrayAction::SetPerf("quiet".into())),
        102 => send(TrayAction::SetPerf("pwrsaving".into())),
        103 => send(TrayAction::SetPerf("performance".into())),
        104 => send(TrayAction::SetPerf("entertainment".into())),
        201 => send(TrayAction::SetFan("auto".into())),
        202 => send(TrayAction::SetFan("max".into())),
        300 => send(TrayAction::Exit { restore_auto: false }),
        301 => send(TrayAction::Exit { restore_auto: true }),
        _ => {}
    }
}
