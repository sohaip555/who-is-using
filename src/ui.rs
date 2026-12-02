//! The window that names the programs holding a file: its state, input, and the work behind its buttons.

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::paint::{self, Button, Icons, Painter, View, ID_ALL, ID_CANCEL, ID_HOLDER, WIDTH};
use crate::scan::{find_holders, Holder};
use crate::{actions, explorer};

pub const WM_REPORT: u32 = WM_APP + 1;
const WM_AFTER_CLOSE: u32 = WM_APP + 2;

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
    dark: bool,
    hover: Option<usize>,
    pressed: Option<usize>,
    busy: bool,
    buttons: Vec<Button>,
    target: Option<ID2D1HwndRenderTarget>,
    icons: Icons,
}

thread_local! {
    static POPUP: RefCell<Option<Popup>> = const { RefCell::new(None) };
}

fn test_mode() -> bool {
    TEST_MODE.load(Ordering::SeqCst) != 0
}

pub fn post(msg: u32, data: Box<Report>) {
    let hwnd = HWND(MESSAGE_WINDOW.load(Ordering::SeqCst) as *mut _);
    unsafe {
        let _ = PostMessageW(hwnd, msg, WPARAM(0), LPARAM(Box::into_raw(data) as isize));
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
        if dialog != 0 {
            crate::log::write(&format!("deleting {:?}: {} holder(s)", targets, holders.len()));
        }
        post(WM_REPORT, Box::new(Report { dialog, targets, holders, folder, status: String::new(), cleared: false }));
    });
}

/// Handles the results that worker threads post to the hidden window.
pub fn on_message(msg: u32, lparam: LPARAM) -> bool {
    if msg != WM_REPORT && msg != WM_AFTER_CLOSE {
        return false;
    }
    let report = unsafe { Box::from_raw(lparam.0 as *mut Report) };
    if msg == WM_AFTER_CLOSE && report.cleared && report.dialog != 0 {
        // "Try Again" was pressed for the user; Explorer carries on with the delete.
        close_popup();
        return true;
    }
    // Explorer's message was answered (closed, or hidden by Skip or Cancel) while we were looking.
    let dialog_gone = report.dialog != 0
        && (crate::CURRENT_DIALOG.load(Ordering::SeqCst) != report.dialog
            || unsafe { !IsWindowVisible(HWND(report.dialog as *mut _)).as_bool() });
    if dialog_gone && msg == WM_REPORT {
        crate::log::write("Explorer's message closed before the window could show");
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
            ..Default::default()
        };
        RegisterClassW(&class);
    }
}

/// Whether Windows is set to dark mode for apps.
fn system_dark() -> bool {
    // For checking both looks without changing Windows' setting.
    if let Ok(t) = std::env::var("WIU_THEME") {
        return t == "dark";
    }
    let mut value = 1u32;
    let mut size = 4u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut c_void),
            Some(&mut size),
        )
    };
    r.is_ok() && value == 0
}

/// Title bar in the same colour as the window, rounded corners.
fn style_frame(hwnd: HWND, dark: bool) {
    unsafe {
        let on: u32 = dark as u32;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &on as *const u32 as *const c_void, 4);
        let caption = paint::bg_color(dark);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &caption as *const u32 as *const c_void, 4);
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const c_void, 4);
    }
}

const STYLE: WINDOW_STYLE = WINDOW_STYLE(WS_OVERLAPPED.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0);
const EX_STYLE: WINDOW_EX_STYLE = WINDOW_EX_STYLE(WS_EX_APPWINDOW.0 | WS_EX_RTLREADING.0 | WS_EX_RIGHT.0);

fn dpi_of(hwnd: HWND) -> f32 {
    (unsafe { GetDpiForWindow(hwnd) }).max(96) as f32
}

/// The window's outer size for content `height` DIPs tall.
fn outer_size(hwnd: HWND, height: f32) -> (i32, i32) {
    let dpi = dpi_of(hwnd);
    let mut r = RECT {
        left: 0,
        top: 0,
        right: (WIDTH * dpi / 96.0).round() as i32,
        bottom: (height * dpi / 96.0).round() as i32,
    };
    unsafe {
        let _ = AdjustWindowRectExForDpi(&mut r, STYLE, false, EX_STYLE, dpi as u32);
    }
    (r.right - r.left, r.bottom - r.top)
}

fn content_height(p: &mut Popup) -> f32 {
    let view = View { report: &p.report, dark: p.dark, hover: None, pressed: None, busy: p.busy, test_mode: test_mode() };
    paint::scene(&view, &mut p.icons, dpi_of(p.hwnd), None).0
}

fn show(report: Report) {
    // Same message from Explorer: update the open window in place.
    // (Resizing happens after the state is released: the window handles the resize synchronously.)
    let updated = POPUP.with(|cell| {
        let mut cell = cell.borrow_mut();
        let Some(p) = cell.as_mut() else { return None };
        if p.report.dialog != report.dialog {
            return None;
        }
        p.report = report_take(&report);
        p.busy = false;
        p.icons.clear();
        // The old buttons point at the old list; they come back with the next paint.
        p.buttons.clear();
        p.hover = None;
        p.pressed = None;
        Some(p.hwnd)
    });
    if let Some(hwnd) = updated {
        refit(hwnd);
        return;
    }
    close_popup();

    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let Ok(hwnd) = CreateWindowExW(
            EX_STYLE,
            w!("WhoIsUsingPopup"),
            w!("مين فاتحه؟"),
            STYLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            100,
            100,
            None,
            None,
            instance,
            None,
        ) else {
            return;
        };
        let dark = system_dark();
        style_frame(hwnd, dark);
        let dialog = report.dialog;
        let mut popup = Popup {
            hwnd,
            report,
            dark,
            hover: None,
            pressed: None,
            busy: false,
            buttons: Vec::new(),
            target: None,
            icons: Vec::new(),
        };
        let h = content_height(&mut popup);
        let (ww, wh) = outer_size(hwnd, h);
        POPUP.with(|p| *p.borrow_mut() = Some(popup));

        // Next to Explorer's message (below it, or above when there is no room).
        let mut work = RECT::default();
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut work as *mut RECT as *mut c_void), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        let mut d = RECT::default();
        let (x, y) = if dialog != 0 && GetWindowRect(HWND(dialog as *mut _), &mut d).is_ok() {
            let x = d.left + (d.right - d.left - ww) / 2;
            let below = d.bottom + 8;
            let y = if below + wh <= work.bottom { below } else { (d.top - wh - 8).max(work.top) };
            (x, y)
        } else {
            (work.left + (work.right - work.left - ww) / 2, work.top + (work.bottom - work.top - wh) / 3)
        };
        let x = x.clamp(work.left, (work.right - ww).max(work.left));

        // In front once when it appears, then an ordinary window that other windows can cover.
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, ww, wh, SWP_SHOWWINDOW);
        let _ = SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        let _ = SetForegroundWindow(hwnd);
    }
}

/// Reports are moved, not shared; this keeps `show` simple about ownership.
fn report_take(r: &Report) -> Report {
    Report {
        dialog: r.dialog,
        targets: r.targets.clone(),
        holders: r.holders.clone(),
        folder: r.folder,
        status: r.status.clone(),
        cleared: r.cleared,
    }
}

/// Closes the chosen holders (all when `only` is None) on a worker thread, then checks again.
fn start_closing(only: Option<usize>) {
    let Some((hwnd, dialog, targets, folder, chosen)) = POPUP.with(|cell| {
        let mut cell = cell.borrow_mut();
        let p = cell.as_mut()?;
        if p.busy {
            return None;
        }
        let chosen: Vec<Holder> = match only {
            Some(i) => p.report.holders.get(i).cloned().into_iter().collect(),
            None => p.report.holders.iter().filter(|h| h.closable()).cloned().collect(),
        };
        p.busy = true;
        p.report.status.clear();
        Some((p.hwnd, p.report.dialog, p.report.targets.clone(), p.report.folder, chosen))
    }) else {
        return;
    };
    refit(hwnd);

    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let errors: Vec<String> = chosen.iter().filter_map(|h| actions::close(h).err()).collect();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let holders = find_holders(&targets);
        let cleared = holders.is_empty();
        if cleared && dialog != 0 && !test_mode() && IsWindow(HWND(dialog as *mut _)).as_bool() {
            explorer::try_again(HWND(dialog as *mut _));
        }
        let status = if cleared && (dialog == 0 || test_mode()) { "تقدر تمسحه توا".to_string() } else { errors.join("\n") };
        post(WM_AFTER_CLOSE, Box::new(Report { dialog, targets, holders, folder, status, cleared }));
    });
}

/// Resizes the window to its content and redraws it.
fn refit(hwnd: HWND) {
    let size = POPUP.with(|cell| cell.borrow_mut().as_mut().map(|p| outer_size(p.hwnd, content_height(p))));
    if let Some((w, h)) = size {
        unsafe {
            let _ = SetWindowPos(hwnd, None, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

/// The user closed the window (as opposed to it being replaced by a fresh one).
fn user_closed(hwnd: HWND) {
    unsafe {
        let _ = DestroyWindow(hwnd);
        if test_mode() {
            // In test mode the window is the whole program.
            PostQuitMessage(0);
        }
    }
}

fn activate(hwnd: HWND, id: usize) {
    match id {
        ID_CANCEL => user_closed(hwnd),
        ID_ALL => start_closing(None),
        i if i >= ID_HOLDER => start_closing(Some(i - ID_HOLDER)),
        _ => {}
    }
}

fn paint(hwnd: HWND) {
    POPUP.with(|cell| {
        let mut cell = cell.borrow_mut();
        let Some(p) = cell.as_mut() else { return };
        unsafe {
            let dpi = dpi_of(hwnd);
            if p.target.is_none() {
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let props = D2D1_RENDER_TARGET_PROPERTIES { dpiX: dpi, dpiY: dpi, ..Default::default() };
                let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                    hwnd,
                    pixelSize: D2D_SIZE_U { width: rc.right as u32, height: rc.bottom as u32 },
                    presentOptions: D2D1_PRESENT_OPTIONS_NONE,
                };
                p.target = paint::d2d().CreateHwndRenderTarget(&props, &hwnd_props).ok();
                p.icons.clear();
            }
            let Some(rt) = p.target.clone() else { return };
            rt.SetDpi(dpi, dpi);
            rt.BeginDraw();
            let view = View {
                report: &p.report,
                dark: p.dark,
                hover: p.hover,
                pressed: p.pressed,
                busy: p.busy,
                test_mode: test_mode(),
            };
            let mut painter = Painter { rt: &rt };
            let (_, buttons) = paint::scene(&view, &mut p.icons, dpi, Some(&mut painter));
            p.buttons = buttons;
            if rt.EndDraw(None, None).is_err() {
                // The graphics device was reset: build everything again on the next paint.
                p.target = None;
                p.icons.clear();
            }
        }
    });
}

/// Mouse position in layout units.
fn mouse(hwnd: HWND, lparam: LPARAM) -> (f32, f32) {
    let x = (lparam.0 & 0xFFFF) as i16 as f32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
    let scale = 96.0 / dpi_of(hwnd);
    (x * scale, y * scale)
}

fn button_at(x: f32, y: f32) -> Option<usize> {
    POPUP.with(|cell| {
        let cell = cell.borrow();
        let p = cell.as_ref()?;
        if p.busy {
            return None;
        }
        p.buttons.iter().find(|b| b.contains(x, y)).map(|b| b.id)
    })
}

fn set_hover(hwnd: HWND, id: Option<usize>) {
    let changed = POPUP.with(|cell| {
        let mut cell = cell.borrow_mut();
        let Some(p) = cell.as_mut() else { return false };
        let changed = p.hover != id;
        p.hover = id;
        changed
    });
    if changed {
        unsafe {
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

unsafe extern "system" fn popup_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            BeginPaint(hwnd, &mut ps);
            paint(hwnd);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            let (w, h) = ((lparam.0 & 0xFFFF) as u32, ((lparam.0 >> 16) & 0xFFFF) as u32);
            POPUP.with(|cell| {
                if let Some(rt) = cell.borrow().as_ref().and_then(|p| p.target.clone()) {
                    let _ = rt.Resize(&D2D_SIZE_U { width: w, height: h });
                }
            });
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = mouse(hwnd, lparam);
            set_hover(hwnd, button_at(x, y));
            let mut track = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            let _ = TrackMouseEvent(&mut track);
            LRESULT(0)
        }
        0x02A3 => {
            // WM_MOUSELEAVE
            set_hover(hwnd, None);
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let over = POPUP.with(|cell| cell.borrow().as_ref().map(|p| p.hover.is_some()).unwrap_or(false));
            if over && (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                SetCursor(LoadCursorW(None, IDC_HAND).unwrap_or_default());
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = mouse(hwnd, lparam);
            let id = button_at(x, y);
            POPUP.with(|cell| {
                if let Some(p) = cell.borrow_mut().as_mut() {
                    p.pressed = id;
                }
            });
            if id.is_some() {
                SetCapture(hwnd);
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            let (x, y) = mouse(hwnd, lparam);
            let over = button_at(x, y);
            let pressed = POPUP.with(|cell| cell.borrow_mut().as_mut().and_then(|p| p.pressed.take()));
            let _ = InvalidateRect(hwnd, None, false);
            if let (Some(a), Some(b)) = (pressed, over) {
                if a == b {
                    activate(hwnd, a);
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            match VIRTUAL_KEY(wparam.0 as u16) {
                VK_ESCAPE => user_closed(hwnd),
                // Enter only dismisses: a key meant for Explorer's own message must never close programs.
                VK_RETURN => {
                    let cancel = POPUP.with(|cell| {
                        cell.borrow().as_ref().filter(|p| !p.busy).map(|p| p.buttons.iter().any(|b| b.id == ID_CANCEL))
                    });
                    if cancel == Some(true) {
                        user_closed(hwnd);
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE | WM_THEMECHANGED => {
            let dark = system_dark();
            POPUP.with(|cell| {
                if let Some(p) = cell.borrow_mut().as_mut() {
                    p.dark = dark;
                }
            });
            style_frame(hwnd, dark);
            let _ = InvalidateRect(hwnd, None, false);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DPICHANGED => {
            let r = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            POPUP.with(|cell| {
                if let Some(p) = cell.borrow_mut().as_mut() {
                    p.icons.clear();
                }
            });
            refit(hwnd);
            LRESULT(0)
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
