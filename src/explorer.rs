//! Talks to Windows Explorer: recognises its "in use" message, finds what was being deleted,
//! and presses its "Try Again" button.

use windows::core::{Interface, BSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::core::VARIANT;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::scan::image_path;
use crate::util::{file_name, from_wide};

pub fn title(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) } as usize;
    from_wide(&buf[..n])
}

/// Explorer's "Folder In Use" / "File In Use" message (English or Arabic Windows).
pub fn is_in_use_dialog(hwnd: HWND) -> bool {
    let t = title(hwnd);
    let words = t.contains("In Use") || t.contains("قيد الاستخدام");
    if !words {
        return false;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    image_path(pid).map(|p| file_name(&p).eq_ignore_ascii_case("explorer.exe")).unwrap_or(false)
}

pub fn is_folder_dialog(hwnd: HWND) -> bool {
    let t = title(hwnd);
    t.contains("Folder") || t.contains("المجلد")
}

/// Every text and button shown inside the message, read through Windows' accessibility interface.
fn dialog_elements(dialog: HWND) -> Vec<(String, bool, Option<IUIAutomationElement>)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(uia) = CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER) else {
            return out;
        };
        let Ok(root) = uia.ElementFromHandle(dialog) else { return out };
        let Ok(all) = uia.CreateTrueCondition() else { return out };
        let Ok(found) = root.FindAll(TreeScope_Descendants, &all) else { return out };
        let n = found.Length().unwrap_or(0);
        for i in 0..n {
            let Ok(e) = found.GetElement(i) else { continue };
            let name = e.CurrentName().map(|b: BSTR| b.to_string()).unwrap_or_default();
            let button = e.CurrentControlType().map(|t| t == UIA_ButtonControlTypeId).unwrap_or(false);
            out.push((name, button, Some(e)));
        }
    }
    out
}

/// The full paths of what Explorer was deleting when it showed `dialog`.
pub fn targets(dialog: HWND) -> Vec<String> {
    let texts: Vec<String> = dialog_elements(dialog).into_iter().map(|(t, _, _)| t.trim().to_string()).collect();
    // Explorer shows the name without its extension when extensions are hidden (Windows' default).
    let shown = |path: &str| {
        let name = file_name(path);
        texts.iter().any(|t| same_name(t, name))
    };

    let owner = unsafe { GetAncestor(dialog, GA_ROOTOWNER) };
    let mut same_window = Vec::new();
    let mut others = Vec::new();
    for (hwnd, selection) in explorer_selections() {
        if hwnd == owner {
            same_window.extend(selection);
        } else {
            others.extend(selection);
        }
    }

    // The selected items whose name the message shows; first in the window that owns the message.
    for list in [&same_window, &others] {
        let named: Vec<String> = list.iter().filter(|p| shown(p)).cloned().collect();
        if !named.is_empty() {
            return dedup(named);
        }
    }
    // Deleting from the desktop: the desktop is not an Explorer window, so look for the shown name there.
    let names: Vec<&String> =
        texts.iter().filter(|t| !t.is_empty() && !t.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])).collect();
    for desk in desktop_folders() {
        let Ok(entries) = std::fs::read_dir(&desk) else { continue };
        let found: Vec<String> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                names.iter().any(|t| same_name(t, &name)).then(|| format!("{desk}\\{name}"))
            })
            .collect();
        if !found.is_empty() {
            return dedup(found);
        }
    }
    dedup(same_window)
}

/// Whether `shown` (a name in Explorer's message) is `name`, with or without its extension.
fn same_name(shown: &str, name: &str) -> bool {
    if shown.eq_ignore_ascii_case(name) || shown.to_lowercase() == name.to_lowercase() {
        return true;
    }
    match name.rfind('.') {
        Some(dot) if dot > 0 => {
            let stem = &name[..dot];
            shown.eq_ignore_ascii_case(stem) || shown.to_lowercase() == stem.to_lowercase()
        }
        _ => false,
    }
}

fn dedup(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v.dedup();
    v
}

/// The user's desktop (wherever it was moved, e.g. into OneDrive) and the desktop shared by all users.
fn desktop_folders() -> Vec<String> {
    let mut v = Vec::new();
    for id in [&FOLDERID_Desktop, &FOLDERID_PublicDesktop] {
        unsafe {
            if let Ok(p) = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) {
                if let Ok(s) = p.to_string() {
                    v.push(s);
                }
                CoTaskMemFree(Some(p.0 as *const _));
            }
        }
    }
    for var in ["USERPROFILE", "OneDrive", "PUBLIC"] {
        if let Ok(base) = std::env::var(var) {
            let d = format!("{base}\\Desktop");
            if !v.iter().any(|x| x.eq_ignore_ascii_case(&d)) {
                v.push(d);
            }
        }
    }
    v
}

/// For every open Explorer window or tab: its top window and the full paths of its selected items.
fn explorer_selections() -> Vec<(HWND, Vec<String>)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(windows) = CoCreateInstance::<_, IShellWindows>(&ShellWindows, None, CLSCTX_ALL) else {
            return out;
        };
        let count = windows.Count().unwrap_or(0);
        for i in 0..count {
            let Ok(item) = windows.Item(&VARIANT::from(i)) else { continue };
            let Ok(browser) = item.cast::<IWebBrowser2>() else { continue };
            let hwnd = browser.HWND().map(|h| HWND(h.0 as *mut _)).unwrap_or_default();
            let Ok(provider) = browser.cast::<IServiceProvider>() else { continue };
            let Ok(shell) = provider.QueryService::<IShellBrowser>(&SID_STopLevelBrowser) else { continue };
            let Ok(view) = shell.QueryActiveShellView() else { continue };
            let Ok(folder) = view.cast::<IFolderView>() else { continue };
            let Ok(selected) = folder.Items::<IShellItemArray>(SVGIO_SELECTION) else { continue };
            let mut paths = Vec::new();
            for j in 0..selected.GetCount().unwrap_or(0) {
                let Ok(si) = selected.GetItemAt(j) else { continue };
                if let Ok(name) = si.GetDisplayName(SIGDN_FILESYSPATH) {
                    if let Ok(s) = name.to_string() {
                        paths.push(s);
                    }
                    CoTaskMemFree(Some(name.0 as *const _));
                }
            }
            out.push((hwnd, paths));
        }
    }
    out
}

/// Presses the message's "Try Again", so Explorer carries on with the delete.
pub fn try_again(dialog: HWND) -> bool {
    let buttons: Vec<_> = dialog_elements(dialog).into_iter().filter(|(_, b, _)| *b).collect();
    let pick = buttons
        .iter()
        .find(|(n, _, _)| {
            let n = n.replace('&', "").to_lowercase();
            n.contains("try again") || n.contains("إعادة المحاولة") || n.contains("حاول")
        });
    // Never press a button we are not sure of (it could be Skip or Cancel).
    let Some((_, _, Some(e))) = pick else { return false };
    unsafe {
        match e.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
            Ok(p) => p.Invoke().is_ok(),
            Err(_) => false,
        }
    }
}
