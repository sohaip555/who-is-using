#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod explorer;
mod install;
mod log;
mod paint;
mod scan;
mod ui;
mod util;

use std::sync::atomic::{AtomicIsize, Ordering};

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::*;

/// The Explorer message currently being handled.
pub static CURRENT_DIALOG: AtomicIsize = AtomicIsize::new(0);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--check") if args.len() > 1 => check(&args[1..]),
        Some("--show") if args.len() > 1 => run(Some(args[1..].to_vec())),
        Some("--install") => install::install(true),
        Some("--uninstall") => install::uninstall(),
        _ => {
            // Opened by hand on a machine where it is not set up yet: offer to start with Windows.
            // (Accepting starts the installed copy, which takes over the watching.)
            if !install::is_installed() {
                install::offer();
                if install::is_installed() {
                    return;
                }
            } else if !install::is_installed_copy() {
                // A newer download opened on a machine that has it: it replaces the installed copy.
                install::install(true);
                return;
            }
            run(None)
        }
    }
}

/// Prints who holds the given paths (for testing from a terminal).
fn check(paths: &[String]) {
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
    let started = std::time::Instant::now();
    let holders = scan::find_holders(paths);
    for h in &holders {
        println!("{} [{}] {:?}: {} (from {:?})", h.name, h.pid, h.kind, h.detail, h.origin);
    }
    println!("{} found in {} ms", holders.len(), started.elapsed().as_millis());
}

/// Without `paths`: waits in the background for Explorer's "in use" message.
/// With `paths`: shows the window for those paths right away (for testing).
fn run(paths: Option<Vec<String>>) {
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
        if paths.is_none() {
            let _ = CreateMutexW(None, true, w!("Local\\who-is-using"));
            if GetLastError() == ERROR_ALREADY_EXISTS {
                return;
            }
        }

        // The window draws with COM-based graphics and reads program icons.
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class = WNDCLASSW {
            lpfnWndProc: Some(message_proc),
            hInstance: instance.into(),
            lpszClassName: w!("WhoIsUsingMessages"),
            ..Default::default()
        };
        RegisterClassW(&class);
        ui::register_classes();
        let messages = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("WhoIsUsingMessages"),
            w!(""),
            WINDOW_STYLE(0),
            0, 0, 0, 0,
            HWND_MESSAGE,
            None,
            instance,
            None,
        )
        .unwrap_or_default();
        ui::MESSAGE_WINDOW.store(messages.0 as isize, Ordering::SeqCst);

        match paths {
            Some(p) => {
                ui::TEST_MODE.store(1, Ordering::SeqCst);
                ui::investigate(0, Some(p));
            }
            None => {
                // Windows appearing, hiding or closing anywhere (EVENT_OBJECT_DESTROY..EVENT_OBJECT_HIDE),
                // and windows getting their title, since Explorer can show its message before titling it.
                let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
                let shown = SetWinEventHook(EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, None, Some(on_window_event), 0, 0, flags);
                let named = SetWinEventHook(EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_NAMECHANGE, None, Some(on_window_event), 0, 0, flags);
                log::write(&format!(
                    "started {} (watching: {}, titles: {})",
                    env!("CARGO_PKG_VERSION"),
                    !shown.is_invalid(),
                    !named.is_invalid()
                ));
            }
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe extern "system" fn on_window_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    _time: u32,
) {
    if object != OBJID_WINDOW.0 || child != CHILDID_SELF as i32 || hwnd.is_invalid() {
        return;
    }
    let id = hwnd.0 as isize;
    if event == EVENT_OBJECT_SHOW || event == EVENT_OBJECT_NAMECHANGE {
        if GetAncestor(hwnd, GA_ROOT) != hwnd || CURRENT_DIALOG.load(Ordering::SeqCst) == id {
            return;
        }
        // A title change only counts on a window that is on screen (Explorer may title its message after showing it).
        if event == EVENT_OBJECT_NAMECHANGE && !IsWindowVisible(hwnd).as_bool() {
            return;
        }
        if explorer::is_in_use_dialog(hwnd) {
            let how = if event == EVENT_OBJECT_SHOW { "shown" } else { "titled after showing" };
            log::write(&format!("in-use message {how}: \"{}\"", explorer::title(hwnd)));
            CURRENT_DIALOG.store(id, Ordering::SeqCst);
            ui::investigate(id, None);
        }
    } else if event != EVENT_OBJECT_NAMECHANGE && CURRENT_DIALOG.load(Ordering::SeqCst) == id {
        // Explorer's message closed: our window has nothing left to say.
        CURRENT_DIALOG.store(0, Ordering::SeqCst);
        if ui::popup_dialog() == Some(id) {
            ui::close_popup();
        }
    }
}

unsafe extern "system" fn message_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if ui::on_message(msg, lparam) {
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
