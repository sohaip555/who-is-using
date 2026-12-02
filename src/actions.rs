//! Closing the programs that hold a file.

use windows::Win32::Foundation::*;
use windows::Win32::System::Services::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::scan::{windows_of, Holder, Kind};
use crate::util::{pcwstr, wide};

/// Closes one holder; on failure, an Arabic sentence saying why.
pub fn close(h: &Holder) -> Result<(), String> {
    match &h.kind {
        Kind::Window => close_window_program(h),
        Kind::Console => end_program(h),
        Kind::Service(key) => stop_service(h, key),
        Kind::Explorer | Kind::System => Err(format!("{} ما ينسكرش من هنا", h.name)),
    }
}

fn wait_exit(pid: u32, ms: u32) -> bool {
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else { return true };
        let done = WaitForSingleObject(p, ms) == WAIT_OBJECT_0;
        let _ = CloseHandle(p);
        done
    }
}

/// Asks the program to close the normal way, as if its X were pressed, so it can ask to save.
fn close_window_program(h: &Holder) -> Result<(), String> {
    let visible = windows_of(h.pid, true);
    let in_tray = visible.is_empty();
    let windows = if in_tray { windows_of(h.pid, false) } else { visible };
    for w in windows {
        unsafe {
            let _ = PostMessageW(w, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
    if wait_exit(h.pid, 6000) {
        Ok(())
    } else if in_tray {
        Err(format!("{} شغّال في الخلفية. سكّره من أيقونته جنب الساعة وعاود", h.name))
    } else {
        Err(format!("{} ما تسكّرش. يمكن يسألك تحفظ حاجة، شوفه", h.name))
    }
}

fn end_program(h: &Holder) -> Result<(), String> {
    unsafe {
        let p = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, h.pid)
            .map_err(|_| format!("{} يبي صلاحية مسؤول باش يتسكّر", h.name))?;
        let ok = TerminateProcess(p, 1).is_ok() && WaitForSingleObject(p, 3000) == WAIT_OBJECT_0;
        let _ = CloseHandle(p);
        if ok {
            Ok(())
        } else {
            Err(format!("{} ما تسكّرش", h.name))
        }
    }
}

fn stop_service(h: &Holder, key: &str) -> Result<(), String> {
    let need_admin = || format!("إيقاف {} يبي صلاحية مسؤول", h.name);
    unsafe {
        let scm = OpenSCManagerW(None, None, SC_MANAGER_CONNECT).map_err(|_| need_admin())?;
        let name = wide(key);
        let svc = OpenServiceW(scm, pcwstr(&name), SERVICE_STOP | SERVICE_QUERY_STATUS);
        let result = match svc {
            Err(_) => Err(need_admin()),
            Ok(svc) => {
                let mut status = SERVICE_STATUS::default();
                let r = if ControlService(svc, SERVICE_CONTROL_STOP, &mut status).is_err() {
                    Err(need_admin())
                } else {
                    let mut stopped = false;
                    for _ in 0..60 {
                        if QueryServiceStatus(svc, &mut status).is_ok() && status.dwCurrentState == SERVICE_STOPPED {
                            stopped = true;
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(250));
                    }
                    if stopped {
                        Ok(())
                    } else {
                        Err(format!("{} ما وقفتش", h.name))
                    }
                };
                let _ = CloseServiceHandle(svc);
                r
            }
        };
        let _ = CloseServiceHandle(scm);
        result
    }
}
