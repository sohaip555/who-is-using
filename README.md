# مين فاتحه؟ · who-is-using

<div dir="rtl">

تمسح مجلد، والويندوز يقولك «Folder In Use» من غير ما يقول شنو البرنامج اللي فاتحه.
«مين فاتحه؟» يقعد مستخبي، ولما الويندوز يرفض المسح يطلعلك نافذة فيها اسم كل برنامج فاتح الحاجة وشنو فاتح فيها،
مع زر يسكّره ويكمّل المسح. لو ما في حتى مشكلة، ما يطلع شي.

### التركيب
1. نزّل `who-is-using.exe` من [آخر نسخة](../../releases/latest).
2. افتحه. يسألك: «تبيه يشتغل وحده كل ما يفتح الويندوز؟» اضغط «نعم».
3. لو ظهرت رسالة «Windows protected your PC»: اضغط «More info» ثم «Run anyway» (البرنامج مش موقّع).

لإزالته: `who-is-using.exe --uninstall`

</div>

---

When Windows refuses to delete a file or folder because it is *in use*, **who-is-using** shows a small window
naming every program that holds it (and what it holds), with a button to close each one and carry on with the
delete. When nothing blocks the delete, it shows nothing. The window is in Arabic, right to left, and follows
the system's dark or light mode.

- Written in Rust on the Win32 API: one ~270 KB file, no runtime, looks up the holders in about half a second.
- Programs with a window are asked to close normally, so they can offer to save. Programs without one
  (a shell in a terminal, a dev server) are ended. Windows services are stopped. Explorer and Windows' own
  processes are never closed.
- Each program says which app started it, e.g. a PowerShell opened from VS Code.

## Install

1. Download `who-is-using.exe` from the [latest release](../../releases/latest).
2. Open it and answer **Yes** to start it with Windows. It copies itself to
   `%LOCALAPPDATA%\who-is-using` and runs at sign-in for the current user only (no administrator rights).
3. The build is not code-signed, so SmartScreen may warn: **More info → Run anyway**.

Remove it with `who-is-using.exe --uninstall`.

## Limits

- Windows 10 and 11, with Windows in English or Arabic (it recognises Explorer's "Folder In Use" /
  "File In Use" message in those languages).
- It sees programs running as the same user. To see programs started as administrator, run it as
  administrator.
- Deletes from Explorer and the desktop. Other programs' own delete errors are not caught.

## Build

```
cargo build --release
```

`target/release/who-is-using.exe --check <path>` prints who holds a path; `--show <path>` opens the window for it.

## License

MIT
