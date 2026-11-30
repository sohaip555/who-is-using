//! Putting the program on a machine so it starts with Windows, and taking it off again.

use std::ffi::c_void;
use std::path::PathBuf;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::util::{from_wide, wide};

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const VALUE: PCWSTR = w!("WhoIsUsing");

/// Where the installed copy lives: %LOCALAPPDATA%\who-is-using\who-is-using.exe
pub fn installed_path() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("who-is-using").join("who-is-using.exe")
}

/// Whether Windows already starts the program at sign-in.
pub fn is_installed() -> bool {
    let mut size = 0u32;
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE, RRF_RT_REG_SZ, None, None, Some(&mut size)).is_ok()
    }
}

fn message(text: &str, flags: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    let t = wide(text);
    unsafe { MessageBoxW(None, PCWSTR(t.as_ptr()), w!("مين فاتحه؟"), flags | MB_RTLREADING | MB_RIGHT) }
}

/// First start on a machine: offers to start with Windows from now on.
pub fn offer() {
    let answer = message(
        "تبي «مين فاتحه؟» يشتغل وحده كل ما يفتح الويندوز؟\n\n\
         يقعد مستخبي، ويطلع بس لما الويندوز يرفض يمسح حاجة.",
        MB_YESNO | MB_ICONQUESTION,
    );
    if answer == IDYES {
        install(false);
    }
}

/// Copies the program to its own folder, starts it with Windows, and runs it now.
pub fn install(confirm: bool) {
    let target = installed_path();
    let me = std::env::current_exe().unwrap_or_default();
    stop_other_copies();
    if me != target {
        if let Some(dir) = target.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = std::fs::copy(&me, &target) {
            message(&format!("ما قدرتش ننسخ البرنامج:\n{e}"), MB_OK | MB_ICONERROR);
            return;
        }
    }
    let value = wide(&format!("\"{}\"", target.display()));
    unsafe {
        let _ = RegSetKeyValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            VALUE,
            REG_SZ.0,
            Some(value.as_ptr() as *const c_void),
            (value.len() * 2) as u32,
        );
    }
    if me != target {
        let _ = std::process::Command::new(&target).spawn();
    }
    if confirm {
        message("تمام. «مين فاتحه؟» شغّال توا، ويشتغل وحده مع الويندوز.", MB_OK | MB_ICONINFORMATION);
    }
}

/// Stops starting with Windows, stops the running copy, and removes the installed files.
pub fn uninstall() {
    unsafe {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE);
    }
    stop_other_copies();
    if let Some(dir) = installed_path().parent() {
        // The folder may hold this very program; remove it a moment after we exit.
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("cmd")
            .raw_arg(format!("/c ping -n 3 127.0.0.1 >nul & rmdir /s /q \"{}\"", dir.display()))
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    message("تمام. «مين فاتحه؟» تشال من الجهاز.", MB_OK | MB_ICONINFORMATION);
}

/// Ends every other running copy of this program.
fn stop_other_copies() {
    let me = unsafe { GetCurrentProcessId() };
    let name = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()))
        .unwrap_or_else(|| "who-is-using.exe".into());
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            let exe = from_wide(&e.szExeFile).to_lowercase();
            if e.th32ProcessID != me && (exe == name || exe == "who-is-using.exe") {
                if let Ok(p) = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, e.th32ProcessID) {
                    let _ = TerminateProcess(p, 0);
                    let _ = WaitForSingleObject(p, 3000);
                    let _ = CloseHandle(p);
                }
            }
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
}
