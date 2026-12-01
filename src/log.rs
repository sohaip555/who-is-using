//! A small diary of what the watcher saw, next to the installed program
//! (`%LOCALAPPDATA%\who-is-using\log.txt`), so a missed message can be explained afterwards.

use std::io::Write;

use windows::Win32::System::SystemInformation::GetLocalTime;

const LIMIT: u64 = 256 * 1024;

pub fn write(line: &str) {
    let Ok(base) = std::env::var("LOCALAPPDATA") else { return };
    let dir = std::path::Path::new(&base).join("who-is-using");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("log.txt");
    // Keep it small: start a fresh file once it grows, keeping the previous one.
    if std::fs::metadata(&path).map(|m| m.len() > LIMIT).unwrap_or(false) {
        let _ = std::fs::rename(&path, dir.join("log.old.txt"));
    }
    let t = unsafe { GetLocalTime() };
    let stamp = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    );
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{stamp} {line}");
    }
}
