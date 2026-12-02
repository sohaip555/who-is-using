//! Finds every process that holds a file or folder open.

use std::collections::HashMap;
use std::ffi::c_void;

use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::ProcessStatus::*;
use windows::Win32::System::Services::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::util::{file_name, from_wide, inside, normalize, pcwstr, wide};

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// A program with its own window: asked to close normally.
    Window,
    /// A program without a window (a shell in a terminal, a server): ended directly.
    Console,
    /// A Windows service: stopped. Holds the service's key name.
    Service(String),
    /// Windows Explorer itself: never closed.
    Explorer,
    /// Windows' own core: never closed.
    System,
}

#[derive(Clone, Debug)]
pub struct Holder {
    pub pid: u32,
    pub name: String,
    pub detail: String,
    pub kind: Kind,
    /// The program that started this one, when that helps tell it apart (e.g. "Claude", "PhpStorm").
    pub origin: Option<String>,
    /// The program's file, for its icon.
    pub image: Option<String>,
}

impl Holder {
    pub fn closable(&self) -> bool {
        matches!(self.kind, Kind::Window | Kind::Console | Kind::Service(_))
    }
}

#[repr(C)]
struct HandleEntry {
    object: *mut c_void,
    pid: usize,
    handle: usize,
    access: u32,
    backtrace: u16,
    type_index: u16,
    attributes: u32,
    reserved: u32,
}

#[link(name = "ntdll")]
extern "system" {
    fn NtQuerySystemInformation(class: u32, info: *mut c_void, len: u32, ret: *mut u32) -> i32;
}

const SYSTEM_EXTENDED_HANDLE_INFORMATION: u32 = 64;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;

/// What one process does with the targets: the first thing found is kept.
struct Use {
    detail: String,
}

/// Every process holding one of `targets` (full paths), most useful first.
pub fn find_holders(targets: &[String]) -> Vec<Holder> {
    let targets: Vec<(String, bool)> = targets
        .iter()
        .map(|t| (normalize(t), std::path::Path::new(t).is_dir()))
        .collect();
    let mut uses: HashMap<u32, Use> = HashMap::new();

    let mut note = |pid: u32, path: &str, module: bool| {
        if uses.contains_key(&pid) {
            return;
        }
        for (t, is_dir) in &targets {
            if let Some(rel) = inside(t, path) {
                let detail = if module {
                    if rel.is_empty() {
                        "شغّال من الملف هذا".to_string()
                    } else {
                        format!("شغّال من الملف {rel}")
                    }
                } else if rel.is_empty() {
                    if *is_dir {
                        "واقف داخل المجلد".to_string()
                    } else {
                        "فاتح الملف".to_string()
                    }
                } else {
                    format!("فاتح {rel}")
                };
                uses.insert(pid, Use { detail });
                return;
            }
        }
    };

    // The targets without their drive letter ("\users\..."); empty means "check every file" (network paths).
    let tails: Vec<String> = targets
        .iter()
        .map(|(t, _)| if t.as_bytes().get(1) == Some(&b':') { t[2..].to_string() } else { String::new() })
        .collect();
    let full: Vec<String> = targets.iter().map(|(t, _)| t.clone()).collect();
    let (opened, running) = std::thread::scope(|s| {
        let opened = s.spawn(|| scan_handles(&full, &tails));
        let running = s.spawn(|| scan_modules(&full));
        (opened.join().unwrap_or_default(), running.join().unwrap_or_default())
    });
    for (pid, path) in opened {
        note(pid, &path, false);
    }
    for (pid, path) in running {
        note(pid, &path, true);
    }

    let services = services_by_pid();
    let parents = parents();
    let mut holders: Vec<Holder> = uses
        .into_iter()
        .map(|(pid, u)| describe(pid, u.detail, &services, &parents))
        .collect();

    // Explorer keeps a watch on open folders that never blocks a delete; show it only when nothing else holds the target.
    if holders.iter().any(|h| h.kind != Kind::Explorer) {
        holders.retain(|h| h.kind != Kind::Explorer);
    }
    holders.sort_by_key(|h| (!h.closable(), h.name.to_lowercase()));
    holders
}

fn scan_handles(targets: &[String], tails: &[String]) -> Vec<(u32, String)> {
    unsafe {
        let me = GetCurrentProcessId();
        // Open a file of our own, so its entry in the table tells which type number means "file".
        let exe = std::env::current_exe().unwrap_or_default();
        let exe_w = wide(&exe.to_string_lossy());
        let probe = CreateFileW(
            pcwstr(&exe_w),
            FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        );
        let Ok(probe) = probe else { return Vec::new() };

        let mut size: u32 = 4 << 20;
        let mut buf: Vec<u8>;
        loop {
            buf = vec![0u8; size as usize];
            let mut needed = 0u32;
            let status = NtQuerySystemInformation(
                SYSTEM_EXTENDED_HANDLE_INFORMATION,
                buf.as_mut_ptr() as *mut c_void,
                size,
                &mut needed,
            );
            if status == STATUS_INFO_LENGTH_MISMATCH {
                size = needed.max(size) * 2;
                continue;
            }
            if status < 0 {
                let _ = CloseHandle(probe);
                return Vec::new();
            }
            break;
        }

        let count = *(buf.as_ptr() as *const usize);
        let first = buf.as_ptr().add(2 * std::mem::size_of::<usize>()) as *const HandleEntry;
        let entries = std::slice::from_raw_parts(first, count);

        let file_type = entries
            .iter()
            .find(|e| e.pid == me as usize && e.handle == probe.0 as usize)
            .map(|e| e.type_index);
        let _ = CloseHandle(probe);
        let Some(file_type) = file_type else { return Vec::new() };

        let wanted: Vec<(usize, usize)> = entries
            .iter()
            .filter(|e| e.type_index == file_type && e.pid != me as usize && e.pid > 4)
            .map(|e| (e.pid, e.handle))
            .collect();
        drop(buf);

        // One handle per process, shared by all the workers (kept as numbers so they can cross threads).
        let mut processes: HashMap<usize, isize> = HashMap::new();
        for (pid, _) in &wanted {
            if !processes.contains_key(pid) {
                if let Ok(h) = OpenProcess(PROCESS_DUP_HANDLE, false, *pid as u32) {
                    processes.insert(*pid, h.0 as isize);
                }
            }
        }

        let targets = std::sync::Arc::new(targets.to_vec());
        let tails = std::sync::Arc::new(tails.to_vec());
        let found = parallel(&wanted, |chunk| {
            let current = GetCurrentProcess();
            let mut namer = Namer::new(targets.clone(), tails.clone());
            let mut hits = Vec::new();
            for (pid, handle) in chunk {
                let Some(&process) = processes.get(pid) else { continue };
                if stuck().lock().map(|s| s.contains(&(*pid, *handle))).unwrap_or(false) {
                    continue;
                }
                let mut dup = HANDLE::default();
                if DuplicateHandle(
                    HANDLE(process as *mut c_void),
                    HANDLE(*handle as *mut c_void),
                    current,
                    &mut dup,
                    0,
                    false,
                    DUPLICATE_SAME_ACCESS,
                )
                .is_err()
                {
                    continue;
                }
                match namer.ask(dup.0 as isize) {
                    Some(answer) => {
                        if let Some(p) = answer {
                            hits.push((*pid as u32, p));
                        }
                        let _ = CloseHandle(dup);
                    }
                    None => {
                        // Windows never answered for this handle: leave it (and its stuck helper) behind,
                        // remember to skip it next time, and carry on with a fresh helper.
                        if let Ok(mut s) = stuck().lock() {
                            s.insert((*pid, *handle));
                        }
                        namer = Namer::new(targets.clone(), tails.clone());
                    }
                }
            }
            hits
        });
        for h in processes.into_values() {
            let _ = CloseHandle(HANDLE(h as *mut c_void));
        }
        found
    }
}

/// Handles that once made Windows hang when asked for their name: (process, handle).
fn stuck() -> &'static std::sync::Mutex<std::collections::HashSet<(usize, usize)>> {
    static STUCK: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<(usize, usize)>>> =
        std::sync::OnceLock::new();
    STUCK.get_or_init(Default::default)
}

/// Asks Windows for a handle's file name on a helper thread, so a handle that never answers
/// (some pipes, a dead network share) cannot freeze the whole search.
struct Namer {
    ask: std::sync::mpsc::Sender<isize>,
    answer: std::sync::mpsc::Receiver<Option<String>>,
}

impl Namer {
    fn new(targets: std::sync::Arc<Vec<String>>, tails: std::sync::Arc<Vec<String>>) -> Namer {
        let (ask, questions) = std::sync::mpsc::channel::<isize>();
        let (reply, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut path = vec![0u16; 1024];
            for h in questions {
                let found = unsafe { matching_name(HANDLE(h as *mut c_void), &targets, &tails, &mut path) };
                if reply.send(found).is_err() {
                    break;
                }
            }
        });
        Namer { ask, answer }
    }

    /// The handle's full name when it is inside a target; `None` when Windows did not answer in time.
    fn ask(&self, handle: isize) -> Option<Option<String>> {
        self.ask.send(handle).ok()?;
        self.answer.recv_timeout(std::time::Duration::from_millis(1500)).ok()
    }
}

unsafe fn matching_name(dup: HANDLE, targets: &[String], tails: &[String], path: &mut [u16]) -> Option<String> {
    // Only real disk files.
    if GetFileType(dup) != FILE_TYPE_DISK {
        return None;
    }
    // A cheap first look without the drive letter; the full name only for a possible match.
    let flags = GETFINALPATHNAMEBYHANDLE_FLAGS(FILE_NAME_OPENED.0 | VOLUME_NAME_NONE.0);
    let n = GetFinalPathNameByHandleW(dup, path, flags) as usize;
    let near = n > 0 && n < path.len() && {
        let short = String::from_utf16_lossy(&path[..n]).to_lowercase();
        tails.iter().any(|t| t.is_empty() || inside(t, &short).is_some())
    };
    if !near {
        return None;
    }
    let n = GetFinalPathNameByHandleW(dup, path, FILE_NAME_NORMALIZED) as usize;
    if n == 0 || n >= path.len() {
        return None;
    }
    let p = normalize(&String::from_utf16_lossy(&path[..n]));
    targets.iter().any(|t| inside(t, &p).is_some()).then_some(p)
}

/// Runs `work` over `items` split across every processor core, and joins the results.
fn parallel<T: Sync, R: Send>(items: &[T], work: impl Fn(&[T]) -> Vec<R> + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let size = items.len().div_ceil(threads).max(1);
    std::thread::scope(|s| {
        let jobs: Vec<_> = items.chunks(size).map(|c| s.spawn(|| work(c))).collect();
        jobs.into_iter().flat_map(|j| j.join().unwrap_or_default()).collect()
    })
}

/// Programs started from the target, or that loaded a file from it.
fn scan_modules(targets: &[String]) -> Vec<(u32, String)> {
    let me = unsafe { GetCurrentProcessId() };
    let mut pids = vec![0u32; 4096];
    let mut bytes = 0u32;
    if unsafe { EnumProcesses(pids.as_mut_ptr(), (pids.len() * 4) as u32, &mut bytes) }.is_err() {
        return Vec::new();
    }
    pids.truncate(bytes as usize / 4);
    pids.retain(|&p| p > 4 && p != me);

    let hit = |p: String| -> Option<String> {
        let p = normalize(&p);
        targets.iter().any(|t| inside(t, &p).is_some()).then_some(p)
    };
    parallel(&pids, |chunk| {
        let mut hits = Vec::new();
        let mut modules = vec![HMODULE::default(); 2048];
        let mut name = vec![0u16; 1024];
        for &pid in chunk {
            unsafe {
                let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, false, pid) else {
                    if let Some(p) = image_path(pid).and_then(hit) {
                        hits.push((pid, p));
                    }
                    continue;
                };
                let mut needed = 0u32;
                if EnumProcessModulesEx(
                    process,
                    modules.as_mut_ptr(),
                    (modules.len() * std::mem::size_of::<HMODULE>()) as u32,
                    &mut needed,
                    LIST_MODULES_ALL,
                )
                .is_ok()
                {
                    let n = (needed as usize / std::mem::size_of::<HMODULE>()).min(modules.len());
                    for m in &modules[..n] {
                        let len = GetModuleFileNameExW(process, *m, &mut name) as usize;
                        if len > 0 {
                            if let Some(p) = hit(String::from_utf16_lossy(&name[..len])) {
                                hits.push((pid, p));
                                break;
                            }
                        }
                    }
                } else if let Some(p) = image_path(pid).and_then(hit) {
                    hits.push((pid, p));
                }
                let _ = CloseHandle(process);
            }
        }
        hits
    })
}

pub fn image_path(pid: u32) -> Option<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut size);
        let _ = CloseHandle(process);
        ok.ok()?;
        Some(String::from_utf16_lossy(&buf[..size as usize]))
    }
}

fn describe(
    pid: u32,
    detail: String,
    services: &HashMap<u32, (String, String, usize)>,
    parents: &HashMap<u32, (u32, String)>,
) -> Holder {
    let image = image_path(pid);
    let exe = image.as_deref().map(file_name).unwrap_or("").to_lowercase();
    let base = |name: String, detail: String, kind: Kind| Holder {
        pid,
        name,
        detail,
        kind,
        origin: None,
        image: image.clone(),
    };

    if let Some((key, display, count)) = services.get(&pid) {
        if *count > 1 {
            // Several services share this process: stopping "one" could stop the wrong one.
            return base(
                "خدمات الويندوز".to_string(),
                "عدة خدمات من الويندوز مع بعض، ما ينسكروش من هنا".to_string(),
                Kind::System,
            );
        }
        return base(format!("خدمة الويندوز: {display}"), detail, Kind::Service(key.clone()));
    }
    if exe == "explorer.exe" {
        return base(
            "مستكشف الويندوز".to_string(),
            "المجلد مفتوح في نافذة أو تبويب تاني. سكّره وعاود".to_string(),
            Kind::Explorer,
        );
    }
    let Some(path) = image.clone() else {
        return base("الويندوز نفسه".to_string(), "برنامج من الويندوز ما ينسكرش من هنا".to_string(), Kind::System);
    };
    let visible = !windows_of(pid, true).is_empty();
    let exe_name = file_name(&path).to_lowercase();
    // A part of Windows working in the background (search, thumbnails, indexing): not ours to close.
    // Shells and terminal tools from the Windows folder stay closable.
    const USER_TOOLS: [&str; 6] = ["cmd.exe", "powershell.exe", "powershell_ise.exe", "wsl.exe", "bash.exe", "notepad.exe"];
    if !visible && in_windows_folder(&path) && !USER_TOOLS.contains(&exe_name.as_str()) {
        return base(
            "الويندوز نفسه".to_string(),
            "جزء من الويندوز شغّال في الخلفية، ما ينسكرش من هنا".to_string(),
            Kind::System,
        );
    }
    // A program with a window (even one hidden in the tray, like OneDrive or Teams) is asked to close,
    // never ended by force; only window-less programs (a shell, a server) are ended.
    let kind = if visible || !windows_of(pid, false).is_empty() { Kind::Window } else { Kind::Console };
    let mut h = base(friendly_name(&path), detail, kind);
    h.origin = origin(pid, parents);
    h
}

fn in_windows_folder(path: &str) -> bool {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    inside(&normalize(&root), &normalize(path)).is_some()
}

/// Every running process: its parent and its file name.
fn parents() -> HashMap<u32, (u32, String)> {
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    let mut map = HashMap::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return map };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            map.insert(e.th32ProcessID, (e.th32ParentProcessID, from_wide(&e.szExeFile).to_lowercase()));
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    map
}

/// The program a shell or tool was opened from, skipping the shells in between
/// (e.g. PowerShell started by cmd started by Claude gives "Claude").
fn origin(pid: u32, parents: &HashMap<u32, (u32, String)>) -> Option<String> {
    const IN_BETWEEN: [&str; 8] =
        ["cmd.exe", "conhost.exe", "pwsh.exe", "powershell.exe", "bash.exe", "sh.exe", "wsl.exe", "openconsole.exe"];
    const NOT_USEFUL: [&str; 5] = ["explorer.exe", "services.exe", "svchost.exe", "userinit.exe", "wininit.exe"];
    let mut current = pid;
    for _ in 0..6 {
        let (parent, _) = parents.get(&current)?;
        let (_, exe) = parents.get(parent)?;
        if NOT_USEFUL.contains(&exe.as_str()) {
            return None;
        }
        if !IN_BETWEEN.contains(&exe.as_str()) {
            return image_path(*parent).map(|p| friendly_name(&p));
        }
        current = *parent;
    }
    None
}

/// The name people know a program by (from its file details), else its file name.
pub fn friendly_name(image: &str) -> String {
    let stem = file_name(image).trim_end_matches(".exe").trim_end_matches(".EXE").to_string();
    let description = version_string(image, "FileDescription");
    let product = version_string(image, "ProductName");
    match description {
        Some(d) if d.chars().count() > 4 && !d.eq_ignore_ascii_case(&stem) => d,
        _ => product.filter(|p| p.chars().count() > 2).unwrap_or(stem),
    }
}

fn version_string(image: &str, key: &str) -> Option<String> {
    unsafe {
        let path = wide(image);
        let size = GetFileVersionInfoSizeW(pcwstr(&path), None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(pcwstr(&path), 0, size, data.as_mut_ptr() as *mut c_void).ok()?;

        let mut ptr: *mut c_void = std::ptr::null_mut();
        let mut len = 0u32;
        let mut langs = vec![(0x0409u16, 0x04B0u16)];
        if VerQueryValueW(data.as_ptr() as *const c_void, w!("\\VarFileInfo\\Translation"), &mut ptr, &mut len)
            .as_bool()
            && len >= 4
        {
            let pairs = std::slice::from_raw_parts(ptr as *const u16, (len / 2) as usize);
            langs.insert(0, (pairs[0], pairs[1]));
        }
        for (lang, cp) in langs {
            let sub = wide(&format!("\\StringFileInfo\\{lang:04x}{cp:04x}\\{key}"));
            if VerQueryValueW(data.as_ptr() as *const c_void, PCWSTR(sub.as_ptr()), &mut ptr, &mut len).as_bool()
                && len > 1
            {
                let text = from_wide(std::slice::from_raw_parts(ptr as *const u16, len as usize));
                let text = text.trim().to_string();
                if !text.is_empty() {
                    return Some(text);
                }
            }
        }
        None
    }
}

/// The program's own top-level windows: only those on screen, or also hidden ones (a program in the tray).
pub fn windows_of(pid: u32, visible_only: bool) -> Vec<HWND> {
    struct Search {
        pid: u32,
        visible_only: bool,
        found: Vec<HWND>,
    }
    unsafe extern "system" fn each(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let search = &mut *(lparam.0 as *mut Search);
        let mut owner = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut owner));
        if owner != search.pid || !GetWindow(hwnd, GW_OWNER).map(|o| o.is_invalid()).unwrap_or(true) {
            return TRUE;
        }
        if IsWindowVisible(hwnd).as_bool() {
            search.found.push(hwnd);
        } else if !search.visible_only {
            // Windows gives every program a few invisible helper windows (typing, input); those don't count.
            let mut class = [0u16; 64];
            let n = GetClassNameW(hwnd, &mut class) as usize;
            let class = String::from_utf16_lossy(&class[..n]);
            if !matches!(class.as_str(), "IME" | "MSCTFIME UI" | "GDI+ Hook Window Class" | "ConsoleWindowClass")
                && !class.starts_with("OleMainThreadWndClass")
                && !class.starts_with("CicMarshalWndClass")
            {
                search.found.push(hwnd);
            }
        }
        TRUE
    }
    let mut search = Search { pid, visible_only, found: Vec::new() };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut search as *mut Search as isize));
    }
    search.found
}

/// Running services by process: (key name, display name).
fn services_by_pid() -> HashMap<u32, (String, String, usize)> {
    let mut map = HashMap::new();
    unsafe {
        let Ok(scm) = OpenSCManagerW(None, None, SC_MANAGER_ENUMERATE_SERVICE) else { return map };
        let mut needed = 0u32;
        let mut count = 0u32;
        let _ = EnumServicesStatusExW(
            scm,
            SC_ENUM_PROCESS_INFO,
            SERVICE_WIN32,
            SERVICE_ACTIVE,
            None,
            &mut needed,
            &mut count,
            None,
            None,
        );
        if needed > 0 {
            let mut buf = vec![0u8; needed as usize + 1024];
            if EnumServicesStatusExW(
                scm,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_ACTIVE,
                Some(&mut buf),
                &mut needed,
                &mut count,
                None,
                None,
            )
            .is_ok()
            {
                let items =
                    std::slice::from_raw_parts(buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW, count as usize);
                for s in items {
                    let pid = s.ServiceStatusProcess.dwProcessId;
                    if pid != 0 {
                        map.entry(pid)
                            .or_insert_with(|| {
                                (
                                    s.lpServiceName.to_string().unwrap_or_default(),
                                    s.lpDisplayName.to_string().unwrap_or_default(),
                                    0,
                                )
                            })
                            .2 += 1;
                    }
                }
            }
        }
        let _ = CloseServiceHandle(scm);
    }
    map
}
