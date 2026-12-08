//! Windows actions: open a file, show it in Explorer, restart as administrator.

use std::os::windows::process::CommandExt;
use std::process::Command;
use windows_sys::Win32::UI::Shell::{IsUserAnAdmin, ShellExecuteW};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Runs ShellExecute; returns true on success (Windows returns a value > 32).
fn shell_execute(verb: &str, file: &str) -> bool {
    let (verb, file) = (wide(verb), wide(file));
    let r = unsafe {
        ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), std::ptr::null(),
                      std::ptr::null(), SW_SHOWNORMAL)
    };
    r as isize > 32
}

/// Opens a file with its default app, or a folder in File Explorer.
pub fn open(path: &str) -> bool {
    shell_execute("open", path)
}

/// Opens File Explorer with the item selected.
pub fn reveal(path: &str) {
    let path = path.trim_end_matches('\\');
    let _ = Command::new("explorer.exe").raw_arg(format!("/select,\"{path}\"")).spawn();
}

/// True when the app is running with administrator rights.
pub fn is_admin() -> bool {
    unsafe { IsUserAnAdmin() != 0 }
}

/// Starts a new copy of the app as administrator (Windows asks for permission).
/// Returns true if it started, in which case this copy should close.
pub fn restart_as_admin() -> bool {
    match std::env::current_exe() {
        Ok(exe) => shell_execute("runas", &exe.to_string_lossy()),
        Err(_) => false,
    }
}

/// Font files to borrow from Windows: Segoe UI for a native look, plus fallbacks so
/// Chinese, Japanese, Korean, Arabic, Hindi etc. file names don't show as boxes.
pub fn system_fonts() -> (Option<Vec<u8>>, Vec<Vec<u8>>) {
    let dir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into()) + r"\Fonts\";
    let read = |f: &str| std::fs::read(format!("{dir}{f}")).ok();
    let main = read("segoeui.ttf");
    let fallbacks = ["msyh.ttc", "malgun.ttf", "Nirmala.ttc", "Nirmala.ttf", "seguisym.ttf"]
        .iter()
        .filter_map(|f| read(f))
        .collect();
    (main, fallbacks)
}
