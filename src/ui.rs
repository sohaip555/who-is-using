//! The Arabic, right-to-left window that names the programs holding a file.

use std::cell::RefCell;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::OnceLock;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::scan::{find_holders, Holder, Kind};
use crate::util::{file_name, pcwstr, wide};
use crate::{actions, explorer};

pub const WM_REPORT: u32 = WM_APP + 1;
const WM_AFTER_CLOSE: u32 = WM_APP + 2;

const ID_ALL: usize = 1;
const ID_CANCEL: usize = 2;
const ID_STATUS: usize = 50;
const ID_HOLDER: usize = 100;

const WIDTH: i32 = 500;
const MARGIN: i32 = 20;

/// The hidden window that receives results from the worker threads.
pub static MESSAGE_WINDOW: AtomicIsize = AtomicIsize::new(0);
/// True when started with --show: the program ends when the window closes.
pub static TEST_MODE: AtomicIsize = AtomicIsize::new(0);

pub struct Report {
    /// Explorer's message window; 0 when there is none (test mode).
    pub dialog: isize,
    pub targets: Vec<String>,
    pub holders: Vec<Holder>,
    pub folder: bool,
    pub status: String,
    pub cleared: bool,
}

struct Popup {
    hwnd: HWND,
    report: Report,
    greys: Vec<isize>,
}

thread_local! {
    static POPUP: RefCell<Option<Popup>> = const { RefCell::new(None) };
}

struct Fonts {
    normal: HFONT,
    bold: HFONT,
    small: HFONT,
}
unsafe impl Send for Fonts {}
unsafe impl Sync for Fonts {}
static FONTS: OnceLock<Fonts> = OnceLock::new();

/// Layout numbers are written for a normal screen; this scales them to the real one.
pub fn px(v: i32) -> i32 {
    let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForSystem() } as i32;
    v * dpi.max(96) / 96
}

fn font(size: i32, weight: i32) -> HFONT {
    unsafe {
        CreateFontW(
            -px(size), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET.0 as u32, OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32, CLEARTYPE_QUALITY.0 as u32, DEFAULT_PITCH.0 as u32, w!("Segoe UI"),
        )
    }
}

fn fonts() -> &'static Fonts {
    FONTS.get_or_init(|| Fonts { normal: font(16, 400), bold: font(19, 600), small: font(14, 400) })
}

pub fn post(msg: u32, data: Box<Report>) {
    let hwnd = HWND(MESSAGE_WINDOW.load(Ordering::SeqCst) as *mut _);
    unsafe {
        if PostMessageW(hwnd, msg, WPARAM(0), LPARAM(Box::into_raw(data) as isize)).is_err() {
            // The message never arrives; nothing else owns the box.
        }
    }
}

/// Looks up what blocks the delete behind `dialog` (or `targets` directly in test mode), off the window thread.
pub fn investigate(dialog: isize, targets: Option<Vec<String>>) {
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let (targets, folder) = match targets {
            Some(t) => {
                let folder = t.iter().any(|p| std::path::Path::new(p).is_dir());
                (t, folder)
            }
            None => {
                // Give Explorer a moment to fill its message.
                std::thread::sleep(std::time::Duration::from_millis(150));
                let d = HWND(dialog as *mut _);
                (explorer::targets(d), explorer::is_folder_dialog(d))
            }
        };
        let holders = if targets.is_empty() { Vec::new() } else { find_holders(&targets) };
        post(WM_REPORT, Box::new(Report { dialog, targets, holders, folder, status: String::new(), cleared: false }));
    });
}

/// Handles the results that worker threads post to the hidden window.
pub fn on_message(msg: u32, lparam: LPARAM) -> bool {
    if msg != WM_REPORT && msg != WM_AFTER_CLOSE {
        return false;
    }
    let report = unsafe { Box::from_raw(lparam.0 as *mut Report) };
    let dialog_gone = report.dialog != 0 && unsafe { !IsWindow(HWND(report.dialog as *mut _)).as_bool() };
    if msg == WM_AFTER_CLOSE && report.cleared && report.dialog != 0 {
        // "Try Again" was pressed for the user; Explorer carries on with the delete.
        close_popup();
        return true;
    }
    if dialog_gone && msg == WM_REPORT {
        return true;
    }
    show(*report);
    true
}

pub fn close_popup() {
    let hwnd = POPUP.with(|p| p.borrow().as_ref().map(|p| p.hwnd));
    if let Some(h) = hwnd {
        unsafe {
            let _ = DestroyWindow(h);
        }
    }
}

pub fn popup_dialog() -> Option<isize> {
    POPUP.with(|p| p.borrow().as_ref().map(|p| p.report.dialog))
}

pub fn register_classes() {
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class = WNDCLASSW {
            lpfnWndProc: Some(popup_proc),
            hInstance: instance.into(),
            lpszClassName: w!("WhoIsUsingPopup"),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: GetSysColorBrush(COLOR_WINDOW),
            ..Default::default()
        };
        RegisterClassW(&class);
    }
}

fn label(parent: HWND, text: &str, x: i32, y: i32, w: i32, h: i32, f: HFONT, id: usize) -> HWND {
    let t = wide(text);
    unsafe {
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            pcwstr(&t),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(0x80 | 0x4000),
            px(x), px(y), px(w), px(h),
            parent,
            HMENU(id as *mut _),
            None,
            None,
        )
        .unwrap_or_default();
        SendMessageW(hwnd, WM_SETFONT, WPARAM(f.0 as usize), LPARAM(1));
        hwnd
    }
}

fn button(parent: HWND, text: &str, id: usize, x: i32, y: i32, w: i32, h: i32) -> HWND {
    let t = wide(text);
    unsafe {
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("BUTTON"),
            pcwstr(&t),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            px(x), px(y), px(w), px(h),
            parent,
            HMENU(id as *mut _),
            None,
            None,
        )
        .unwrap_or_default();
        SendMessageW(hwnd, WM_SETFONT, WPARAM(fonts().normal.0 as usize), LPARAM(1));
        hwnd
    }
}

fn target_line(targets: &[String]) -> String {
    match targets {
        [] => String::new(),
        [one] => one.clone(),
        [first, rest @ ..] => format!("{} و{} حاجات تانية", file_name(first), rest.len()),
    }
}

fn show(report: Report) {
    close_popup();
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let ex = WS_EX_TOPMOST | WS_EX_LAYOUTRTL;
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
        let hwnd = CreateWindowExW(
            ex,
            w!("WhoIsUsingPopup"),
            w!("مين فاتحه؟"),
            style,
            0, 0, WIDTH, 200,
            None,
            None,
            instance,
            None,
        )
        .unwrap_or_default();

        let f = fonts();
        let inner = WIDTH - 2 * MARGIN;
        let mut greys = Vec::new();
        let mut y = 18;
        let closable = report.holders.iter().any(|h| h.closable());
        let what = if report.folder { "المجلد" } else { "الملف" };
        let heading = if report.cleared {
            "خلاص، ما عاد حد فاتحه. تقدر تمسحه توا".to_string()
        } else if report.holders.is_empty() {
            "ما لقيتش البرنامج اللي فاتحه".to_string()
        } else {
            format!("{what} ما يقدرش يتمسح توا")
        };
        label(hwnd, &heading, MARGIN, y, inner, 28, f.bold, 0);
        y += 34;
        if !report.targets.is_empty() {
            greys.push(label(hwnd, &target_line(&report.targets), MARGIN, y, inner, 22, f.small, 0).0 as isize);
            y += 32;
        }

        if !report.cleared {
            if report.holders.is_empty() {
                let why = "يمكن برنامج شغّال كمسؤول. شغّل «مين فاتحه؟» كمسؤول وعاود.";
                greys.push(label(hwnd, why, MARGIN, y, inner, 44, f.normal, 0).0 as isize);
                y += 50;
            } else {
                label(hwnd, "لازم تسكّر البرامج هذي الأول:", MARGIN, y, inner, 24, f.normal, 0);
                y += 32;
                for (i, h) in report.holders.iter().enumerate() {
                    let text_w = if h.closable() { inner - 120 } else { inner };
                    label(hwnd, &h.name, MARGIN, y, text_w, 22, f.normal, 0);
                    greys.push(label(hwnd, &h.detail, MARGIN, y + 23, text_w, 20, f.small, 0).0 as isize);
                    if h.closable() {
                        let text = if matches!(h.kind, Kind::Service(_)) { "وقّفها" } else { "سكّره" };
                        button(hwnd, text, ID_HOLDER + i, WIDTH - MARGIN - 104, y + 4, 104, 34);
                    }
                    y += 54;
                }
            }
        }

        let status = label(hwnd, &report.status, MARGIN, y, inner, 40, f.small, ID_STATUS);
        y += if report.status.is_empty() { 6 } else { 46 };

        if closable && !report.cleared {
            let all = if report.dialog != 0 { "سكّرهم كلهم وكمّل المسح" } else { "سكّرهم كلهم" };
            button(hwnd, all, ID_ALL, MARGIN, y, 230, 36);
            button(hwnd, "إلغاء", ID_CANCEL, MARGIN + 240, y, 100, 36);
        } else {
            button(hwnd, "تمام", ID_CANCEL, MARGIN, y, 100, 36);
        }
        y += 36 + 20;

        // Size the window to its content and put it next to Explorer's message.
        let mut rect = RECT { left: 0, top: 0, right: px(WIDTH), bottom: px(y) };
        let _ = AdjustWindowRectEx(&mut rect, style, false, ex);
        let (ww, wh) = (rect.right - rect.left, rect.bottom - rect.top);
        let mut work = RECT::default();
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut work as *mut RECT as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        let mut d = RECT::default();
        let (x, y) = if report.dialog != 0 && GetWindowRect(HWND(report.dialog as *mut _), &mut d).is_ok() {
            let x = d.left + (d.right - d.left - ww) / 2;
            let below = d.bottom + px(10);
            let y = if below + wh <= work.bottom { below } else { (d.top - wh - px(10)).max(work.top) };
            (x, y)
        } else {
            (work.left + (work.right - work.left - ww) / 2, work.top + (work.bottom - work.top - wh) / 3)
        };
        let x = x.clamp(work.left, (work.right - ww).max(work.left));
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, ww, wh, SWP_SHOWWINDOW);
        let _ = SetForegroundWindow(hwnd);

        let _ = status;
        POPUP.with(|p| *p.borrow_mut() = Some(Popup { hwnd, report, greys }));
    }
}

fn set_buttons_enabled(hwnd: HWND, enabled: bool) {
    unsafe extern "system" fn each(child: HWND, lparam: LPARAM) -> BOOL {
        let mut class = [0u16; 16];
        let n = GetClassNameW(child, &mut class) as usize;
        if String::from_utf16_lossy(&class[..n]).eq_ignore_ascii_case("button") {
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(child, lparam.0 != 0);
        }
        TRUE
    }
    unsafe {
        let _ = EnumChildWindows(hwnd, Some(each), LPARAM(enabled as isize));
    }
}

fn set_status(hwnd: HWND, text: &str) {
    let t = wide(text);
    unsafe {
        if let Ok(s) = GetDlgItem(hwnd, ID_STATUS as i32) {
            let _ = SetWindowTextW(s, PCWSTR(t.as_ptr()));
        }
    }
}

/// Closes the chosen holders (all when `only` is None) on a worker thread, then checks again.
fn start_closing(hwnd: HWND, only: Option<usize>) {
    let Some((dialog, targets, folder, chosen)) = POPUP.with(|p| {
        p.borrow().as_ref().map(|p| {
            let chosen: Vec<Holder> = match only {
                Some(i) => p.report.holders.get(i).cloned().into_iter().collect(),
                None => p.report.holders.iter().filter(|h| h.closable()).cloned().collect(),
            };
            (p.report.dialog, p.report.targets.clone(), p.report.folder, chosen)
        })
    }) else {
        return;
    };
    set_buttons_enabled(hwnd, false);
    set_status(hwnd, "نسكّر فيهم...");

    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let errors: Vec<String> = chosen.iter().filter_map(|h| actions::close(h).err()).collect();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let holders = find_holders(&targets);
        let cleared = holders.is_empty();
        if cleared && dialog != 0 && IsWindow(HWND(dialog as *mut _)).as_bool() {
            explorer::try_again(HWND(dialog as *mut _));
        }
        post(
            WM_AFTER_CLOSE,
            Box::new(Report { dialog, targets, holders, folder, status: errors.join("\n"), cleared }),
        );
    });
}

/// The user closed the window (as opposed to it being replaced by a fresh one).
fn user_closed(hwnd: HWND) {
    unsafe {
        let _ = DestroyWindow(hwnd);
        if TEST_MODE.load(Ordering::SeqCst) != 0 {
            // In test mode the window is the whole program.
            PostQuitMessage(0);
        }
    }
}

unsafe extern "system" fn popup_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            match id {
                ID_CANCEL => user_closed(hwnd),
                ID_ALL => start_closing(hwnd, None),
                i if i >= ID_HOLDER => start_closing(hwnd, Some(i - ID_HOLDER)),
                _ => {}
            }
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC => {
            let hdc = HDC(wparam.0 as *mut _);
            let control = lparam.0;
            let grey = POPUP.with(|p| p.borrow().as_ref().map(|p| p.greys.contains(&control)).unwrap_or(false));
            let is_status = GetDlgCtrlID(HWND(control as *mut _)) == ID_STATUS as i32;
            if is_status {
                SetTextColor(hdc, COLORREF(0x0028_28B0));
            } else if grey {
                SetTextColor(hdc, COLORREF(0x006E_6E6E));
            }
            SetBkColor(hdc, COLORREF(GetSysColor(COLOR_WINDOW)));
            LRESULT(GetSysColorBrush(COLOR_WINDOW).0 as isize)
        }
        WM_CLOSE => {
            user_closed(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            POPUP.with(|p| {
                let mut p = p.borrow_mut();
                if p.as_ref().map(|p| p.hwnd == hwnd).unwrap_or(false) {
                    *p = None;
                }
            });
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
