//! Starting extension processes *without* administrator rights.
//!
//! hscope runs elevated (it reads the game's memory and edits the hosts file),
//! and a child process normally inherits that. Extensions are third-party code
//! and must not, so when hscope is elevated it starts them with the desktop
//! shell's token instead: the same rights as anything the user opens from
//! Explorer.

use anyhow::{anyhow, bail, Result};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A started process that can be checked on and ended.
pub enum Proc {
    Std(std::process::Child),
    #[cfg(windows)]
    Win(win::Handle),
}

impl Proc {
    pub fn kill(&mut self) {
        match self {
            Proc::Std(c) => {
                let _ = c.kill();
            }
            #[cfg(windows)]
            Proc::Win(h) => h.terminate(),
        }
    }

    pub fn is_running(&mut self) -> bool {
        match self {
            Proc::Std(c) => matches!(c.try_wait(), Ok(None)),
            #[cfg(windows)]
            Proc::Win(h) => h.wait(Duration::ZERO).is_none(),
        }
    }

    /// Wait up to `timeout` for the process to end; its exit code, or None if
    /// it is still running.
    pub fn wait(&mut self, timeout: Duration) -> Option<i64> {
        match self {
            Proc::Std(c) => {
                let end = std::time::Instant::now() + timeout;
                loop {
                    if let Ok(Some(status)) = c.try_wait() {
                        return Some(status.code().unwrap_or(-1) as i64);
                    }
                    if std::time::Instant::now() >= end {
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            #[cfg(windows)]
            Proc::Win(h) => h.wait(timeout).map(|c| c as i64),
        }
    }
}

/// Start `program args...` in `cwd` with no console window, without
/// administrator rights. Output is discarded.
pub fn spawn(program: &Path, args: &[String], cwd: &Path) -> Result<Proc> {
    #[cfg(windows)]
    if crate::elevate::is_elevated() {
        return win::spawn_unelevated(program, args, cwd).map(Proc::Win);
    }
    let mut cmd = std::process::Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    Ok(Proc::Std(cmd.spawn().map_err(|e| anyhow!("starting {}: {e}", program.display()))?))
}

/// Open a web page in the user's browser (not elevated).
pub fn open_url(url: &str) {
    #[cfg(windows)]
    {
        let windir = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let _ = spawn(&windir.join("explorer.exe"), &[url.to_string()], &windir);
    }
}

/// The Python interpreter extensions run with: `HSCOPE_PYTHON` if set,
/// otherwise the first real `python.exe` on PATH or in the usual install
/// folders (the Microsoft Store placeholder is skipped).
pub fn find_python() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("HSCOPE_PYTHON") {
        return Some(PathBuf::from(p));
    }
    let exe = if cfg!(windows) { "python.exe" } else { "python3" };
    let on_path = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .filter(|d| !d.to_string_lossy().contains("WindowsApps"))
        .map(|d| d.join(exe))
        .find(|p| p.is_file());
    if on_path.is_some() {
        return on_path;
    }
    // Default per-user install location: %LOCALAPPDATA%\Programs\Python\Python3xx.
    let base = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Programs").join("Python");
    let mut found: Vec<PathBuf> = std::fs::read_dir(base)
        .ok()?
        .flatten()
        .map(|e| e.path().join(exe))
        .filter(|p| p.is_file())
        .collect();
    found.sort();
    found.pop()
}

/// Run `python -m pip install --target <dir> <requirements>` (not elevated),
/// waiting up to five minutes.
pub fn pip_install(python: &Path, target: &Path, requirements: &[String]) -> Result<()> {
    let mut args = vec![
        "-m".into(),
        "pip".into(),
        "install".into(),
        "--disable-pip-version-check".into(),
        "--no-input".into(),
        "--target".into(),
        target.display().to_string(),
    ];
    args.extend(requirements.iter().cloned());
    let cwd = target.parent().unwrap_or(target);
    let mut p = spawn(python, &args, cwd)?;
    match p.wait(Duration::from_secs(300)) {
        Some(0) => Ok(()),
        Some(code) => bail!("installing its Python packages failed (pip exit code {code})"),
        None => {
            p.kill();
            bail!("installing its Python packages took longer than 5 minutes")
        }
    }
}

#[cfg(windows)]
mod win {
    use anyhow::{anyhow, bail, Result};
    use std::path::Path;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
    use windows_sys::Win32::Security::{
        DuplicateTokenEx, SecurityImpersonation, TokenPrimary, TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_SESSIONID,
        TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{
        CreateProcessWithTokenW, GetExitCodeProcess, OpenProcess, OpenProcessToken, TerminateProcess,
        WaitForSingleObject, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION,
        PROCESS_QUERY_LIMITED_INFORMATION, STARTUPINFOW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};

    /// An owned process handle.
    pub struct Handle(HANDLE);
    // SAFETY: a process handle may be used from any thread.
    unsafe impl Send for Handle {}

    impl Handle {
        pub fn terminate(&self) {
            // SAFETY: self.0 is an open process handle.
            unsafe { TerminateProcess(self.0, 1) };
        }

        pub fn wait(&self, timeout: Duration) -> Option<u32> {
            // SAFETY: self.0 is an open process handle; `code` is a valid out-pointer.
            unsafe {
                if WaitForSingleObject(self.0, timeout.as_millis().min(u32::MAX as u128 - 1) as u32) != WAIT_OBJECT_0 {
                    return None;
                }
                let mut code = 0u32;
                GetExitCodeProcess(self.0, &mut code);
                Some(code)
            }
        }
    }

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: we own the handle.
            unsafe { CloseHandle(self.0) };
        }
    }

    struct Owned(HANDLE);
    impl Drop for Owned {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: we own the handle.
                unsafe { CloseHandle(self.0) };
            }
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Quote one argument the way CommandLineToArgvW / the C runtime parse it.
    fn quote(arg: &str) -> String {
        if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
            return arg.to_string();
        }
        let mut out = String::from("\"");
        let mut backslashes = 0;
        for c in arg.chars() {
            match c {
                '\\' => backslashes += 1,
                '"' => {
                    out.push_str(&"\\".repeat(backslashes * 2 + 1));
                    out.push('"');
                    backslashes = 0;
                }
                c => {
                    out.push_str(&"\\".repeat(backslashes));
                    out.push(c);
                    backslashes = 0;
                }
            }
        }
        out.push_str(&"\\".repeat(backslashes * 2));
        out.push('"');
        out
    }

    pub fn spawn_unelevated(program: &Path, args: &[String], cwd: &Path) -> Result<Handle> {
        // SAFETY: plain Win32 calls; every handle is owned and closed, and all
        // pointers refer to live locals.
        unsafe {
            let shell = GetShellWindow();
            if shell.is_null() {
                bail!("no desktop shell to start the extension from (is Explorer running?)");
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(shell, &mut pid);
            let proc = Owned(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid));
            if proc.0.is_null() {
                bail!("cannot open the desktop shell process");
            }
            let mut tok = Owned(std::ptr::null_mut());
            if OpenProcessToken(proc.0, TOKEN_DUPLICATE, &mut tok.0) == 0 {
                bail!("cannot read the desktop shell's rights");
            }
            let mut primary = Owned(std::ptr::null_mut());
            let access = TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_DUPLICATE | TOKEN_ADJUST_DEFAULT | TOKEN_ADJUST_SESSIONID;
            if DuplicateTokenEx(tok.0, access, std::ptr::null(), SecurityImpersonation, TokenPrimary, &mut primary.0) == 0 {
                bail!("cannot copy the desktop shell's rights");
            }

            let mut cmdline = quote(&program.to_string_lossy());
            for a in args {
                cmdline.push(' ');
                cmdline.push_str(&quote(a));
            }
            let app = wide(&program.to_string_lossy());
            let mut cmd = wide(&cmdline);
            let dir = wide(&cwd.to_string_lossy());
            let mut si: STARTUPINFOW = std::mem::zeroed();
            si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
            let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
            let ok = CreateProcessWithTokenW(
                primary.0,
                0,
                app.as_ptr(),
                cmd.as_mut_ptr(),
                CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
                std::ptr::null(),
                dir.as_ptr(),
                &si,
                &mut pi,
            );
            if ok == 0 {
                return Err(anyhow!(
                    "cannot start {} without administrator rights: {}",
                    program.display(),
                    std::io::Error::last_os_error()
                ));
            }
            CloseHandle(pi.hThread);
            Ok(Handle(pi.hProcess))
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn quoting() {
            assert_eq!(super::quote("plain"), "plain");
            assert_eq!(super::quote("has space"), "\"has space\"");
            assert_eq!(super::quote(r"C:\dir with\"), r#""C:\dir with\\""#);
            assert_eq!(super::quote(r#"a"b"#), r#""a\"b""#);
            assert_eq!(super::quote(""), "\"\"");
        }
    }
}
