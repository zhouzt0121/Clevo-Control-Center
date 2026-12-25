//! Non-Windows tray stub. There is no Shell_NotifyIconW on Linux/macOS, so the
//! worker thread simply drains tray action messages until shutdown.

use crate::state::TrayAction;
use std::sync::mpsc;

pub fn start_tray(_ico_path: String, _tx: mpsc::Sender<TrayAction>) {
    // Channel sender `tx` is cloned/kept by caller as `tray_tx`; nothing to do here.
}
