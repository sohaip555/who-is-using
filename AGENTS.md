# who-is-using (مين فاتحه؟)

A small Windows background tool written in Rust. When Windows refuses to delete a file or folder because it is
"in use", it shows an Arabic window naming every program that holds it, with a button to close each one and
continue the delete. When nothing blocks the delete, it shows nothing.

## Rules
- Speed and small size come first: plain Rust with the Win32 API (the `windows` crate), no web view, no UI
  framework.
- The window is Arabic and right-to-left.
- Never close `explorer.exe` or a system process from the window; say instead that Windows itself holds the file.
- Programs with windows are asked to close normally (so they can ask to save); only console programs are ended
  directly.
- Build: `cargo build --release`; the program is `target/release/who-is-using.exe`.
- Testing: `who-is-using.exe --check <path>` prints who holds a path; `--show <path>` opens the window for it.
  `WIU_THEME=light` or `dark` forces a look.

## Installed on Sohaip's machine (2026-11-30)
- Runs from `%LOCALAPPDATA%\who-is-using\who-is-using.exe`, started with Windows by the `WhoIsUsing` value
  under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
- After a change: build release, stop the running copy, copy the new exe over it, start it again.
