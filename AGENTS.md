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

## Installing
- `who-is-using.exe --install` copies it to `%LOCALAPPDATA%\who-is-using\who-is-using.exe` and starts it with
  Windows (the `WhoIsUsing` value under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`).
  `--uninstall` undoes both. Opening it by hand on a machine where it is not set up offers to install.
- After a change on a machine that has it installed: build release, then run the new build with `--install`
  (it stops the running copy and replaces it).
- Releases: the release build is attached to a GitHub release (`gh release create vX.Y.Z target/release/who-is-using.exe`).
