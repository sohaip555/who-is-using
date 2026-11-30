use windows::core::PCWSTR;

/// A null-terminated UTF-16 copy of `s`.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn pcwstr(v: &[u16]) -> PCWSTR {
    PCWSTR(v.as_ptr())
}

/// Text from a UTF-16 buffer, stopping at the first null.
pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Paths compared the way Windows does: no `\\?\` prefix, lower case, no trailing slash.
pub fn normalize(path: &str) -> String {
    let mut p = path.replace('/', "\\");
    if let Some(rest) = p.strip_prefix(r"\\?\UNC\") {
        p = format!(r"\\{rest}");
    } else if let Some(rest) = p.strip_prefix(r"\\?\") {
        p = rest.to_string();
    }
    while p.len() > 3 && p.ends_with('\\') {
        p.pop();
    }
    p.to_lowercase()
}

/// Where `path` sits relative to `target`: `Some("")` when it is the target itself,
/// `Some("sub\\file")` when it is inside it, `None` otherwise. Both must be normalized.
pub fn inside<'a>(target: &str, path: &'a str) -> Option<&'a str> {
    if path == target {
        return Some("");
    }
    let rest = path.strip_prefix(target)?;
    rest.strip_prefix('\\')
}

pub fn file_name(path: &str) -> &str {
    path.trim_end_matches('\\').rsplit('\\').next().unwrap_or(path)
}
