use std::path::{Path, PathBuf};

use tokio::process::Command;

use crate::AcpError;

/// Resolves an executable command across Windows (`.exe`, `.cmd`, `.bat`, `.ps1`),
/// macOS, and Linux via `which` before spawning.
pub fn resolve_command(cmd: &str, args: &[String]) -> Result<(PathBuf, Vec<String>), AcpError> {
    let resolved = probe_executable(cmd).ok_or_else(|| AcpError::CommandNotFound(cmd.into()))?;
    Ok(command_invocation(&resolved, args))
}

fn command_invocation(resolved: &Path, args: &[String]) -> (PathBuf, Vec<String>) {
    #[cfg(windows)]
    {
        if let Some(ext) = resolved.extension().and_then(|e| e.to_str())
            && ext.eq_ignore_ascii_case("ps1")
        {
            let mut wrapped = vec![
                "-NoProfile".to_string(),
                "-ExecutionPolicy".to_string(),
                "Bypass".to_string(),
                "-File".to_string(),
                dunce::simplified(resolved).to_string_lossy().into_owned(),
            ];
            wrapped.extend(args.iter().cloned());
            let ps =
                which::which("powershell.exe").unwrap_or_else(|_| PathBuf::from("powershell.exe"));
            return (ps, wrapped);
        }
    }

    (dunce::simplified(resolved).to_path_buf(), args.to_vec())
}

/// Checks whether a command (or any of its configured fallbacks) can be resolved on `PATH`.
pub fn probe_executable(cmd: &str) -> Option<PathBuf> {
    let found = which::which(cmd).ok();
    #[cfg(windows)]
    let found = found.or_else(|| {
        // PowerShell scripts need an interpreter and are usually absent from PATHEXT.
        (Path::new(cmd).extension().is_none())
            .then(|| which::which(format!("{cmd}.ps1")).ok())
            .flatten()
    });
    found
}

/// Locates an AI harness CLI executable on `PATH` or standard per-OS user installation paths.
pub fn find_cli_binary(name: &str) -> Option<PathBuf> {
    if let Some(found) = probe_executable(name) {
        return Some(found);
    }
    if Path::new(name).components().count() > 1 {
        return None;
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            if name.eq_ignore_ascii_case("codex") {
                candidates.push(local.join("Programs/OpenAI/Codex/bin/codex.exe"));
            } else if name.eq_ignore_ascii_case("claude") {
                candidates.push(local.join("Programs/claude-code/claude.exe"));
            } else if name.eq_ignore_ascii_case("agy") {
                candidates.push(local.join("agy/bin/agy.exe"));
                candidates.push(local.join("Programs/Antigravity/bin/agy.exe"));
            }
        }
        if let Some(appdata) = std::env::var_os("APPDATA").map(PathBuf::from) {
            candidates.push(appdata.join(format!("npm/{name}.cmd")));
            candidates.push(appdata.join(format!("npm/{name}.exe")));
        }
        if let Some(home) = dirs::home_dir() {
            candidates.push(home.join(format!(".local/bin/{name}.exe")));
            candidates.push(home.join(format!(".claude/local/{name}.exe")));
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(home) = dirs::home_dir() {
            candidates.push(home.join(format!(".local/bin/{name}")));
            candidates.push(home.join(format!(".npm-global/bin/{name}")));
            candidates.push(home.join(format!(".claude/local/{name}")));
        }
        #[cfg(target_os = "macos")]
        candidates.push(PathBuf::from(format!("/opt/homebrew/bin/{name}")));
        candidates.push(PathBuf::from(format!("/usr/local/bin/{name}")));
        #[cfg(target_os = "macos")]
        if name == "agy" {
            candidates.push(PathBuf::from(
                "/Applications/Antigravity.app/Contents/Resources/app/bin/agy",
            ));
        }
    }

    candidates
        .into_iter()
        .find_map(|p| which::which(p).ok())
        .map(|p| dunce::simplified(&p).to_path_buf())
}

pub(crate) fn cli_process(path: &Path) -> Command {
    let (program, prefix) = command_invocation(path, &[]);
    let mut command = Command::new(program);
    command.args(prefix);
    command
}

/// Opens a native OS folder selection dialog on the local desktop machine.
/// Returns `Ok(Some(path))` if selected, `Ok(None)` if the user cancelled, or
/// `Err(...)` when no GUI dialog provider is available.
pub async fn pick_folder_native() -> Result<Option<PathBuf>, AcpError> {
    #[cfg(windows)]
    {
        let script = r#"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -AssemblyName System.Windows.Forms
[System.Windows.Forms.Application]::EnableVisualStyles()
$owner = New-Object System.Windows.Forms.Form
$owner.TopMost = $true
$owner.ShowInTaskbar = $false
$owner.FormBorderStyle = [System.Windows.Forms.FormBorderStyle]::FixedToolWindow
$owner.StartPosition = [System.Windows.Forms.FormStartPosition]::CenterScreen
$owner.Opacity = 0
$owner.Size = New-Object System.Drawing.Size(1, 1)
$dlg = New-Object System.Windows.Forms.FolderBrowserDialog
$dlg.Description = 'Select Project Folder for Meta-Harness'
$dlg.UseDescriptionForTitle = $true
$dlg.ShowNewFolderButton = $true
$owner.Show()
$res = $dlg.ShowDialog($owner)
$owner.Dispose()
if ($res -eq [System.Windows.Forms.DialogResult]::OK -and $dlg.SelectedPath) {
    [Console]::Out.Write($dlg.SelectedPath)
}
"#;
        let output = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-STA",
                "-Command",
                script,
            ])
            .output()
            .await?;
        let chosen = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if chosen.is_empty() {
            Ok(None)
        } else {
            Ok(Some(PathBuf::from(chosen)))
        }
    }

    #[cfg(target_os = "macos")]
    {
        let output = Command::new("osascript")
            .args([
                "-e",
                r#"POSIX path of (choose folder with prompt "Select Project Folder for Meta-Harness")"#,
            ])
            .output()
            .await?;
        if !output.status.success() {
            return Ok(None);
        }
        let chosen = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if chosen.is_empty() {
            Ok(None)
        } else {
            Ok(Some(PathBuf::from(chosen)))
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let has_display = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
            || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
        if !has_display {
            return Err(AcpError::CommandNotFound(
                "no X11/Wayland display available for native folder dialog".into(),
            ));
        }

        if let Ok(bin) = which::which("zenity") {
            let output = Command::new(bin)
                .args([
                    "--file-selection",
                    "--directory",
                    "--title=Select Project Folder for Meta-Harness",
                ])
                .output()
                .await?;
            let chosen = String::from_utf8_lossy(&output.stdout).trim().to_string();
            return Ok(
                (output.status.success() && !chosen.is_empty()).then(|| PathBuf::from(chosen))
            );
        }

        if let Ok(bin) = which::which("kdialog") {
            let output = Command::new(bin)
                .args(["--getexistingdirectory", "."])
                .output()
                .await?;
            let chosen = String::from_utf8_lossy(&output.stdout).trim().to_string();
            return Ok(
                (output.status.success() && !chosen.is_empty()).then(|| PathBuf::from(chosen))
            );
        }

        if let Ok(bin) = which::which("yad") {
            let output = Command::new(bin)
                .args([
                    "--file",
                    "--directory",
                    "--title=Select Project Folder for Meta-Harness",
                ])
                .output()
                .await?;
            let chosen = String::from_utf8_lossy(&output.stdout).trim().to_string();
            return Ok(
                (output.status.success() && !chosen.is_empty()).then(|| PathBuf::from(chosen))
            );
        }

        Err(AcpError::CommandNotFound(
            "zenity, kdialog, or yad is required for native folder selection".into(),
        ))
    }
}

/// Returns the user's preferred interactive shell `(program, args)` on Windows, macOS, and Linux.
pub fn default_shell() -> (String, Vec<String>) {
    #[cfg(windows)]
    {
        if let Ok(pwsh) = which::which("pwsh.exe") {
            return (pwsh.to_string_lossy().into_owned(), vec!["-NoLogo".into()]);
        }
        if let Ok(ps) = which::which("powershell.exe") {
            return (ps.to_string_lossy().into_owned(), vec!["-NoLogo".into()]);
        }
        ("cmd.exe".to_string(), Vec::new())
    }
    #[cfg(not(windows))]
    {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
        (shell, Vec::new())
    }
}

/// Builds a shell invocation `(program, args)` for running a single command string in `terminal/*`.
pub fn shell_command_invocation(raw_command: &str) -> (String, Vec<String>) {
    #[cfg(windows)]
    {
        (
            "cmd.exe".to_string(),
            vec!["/D".into(), "/S".into(), "/C".into(), raw_command.into()],
        )
    }
    #[cfg(not(windows))]
    {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
        (shell, vec!["-c".into(), raw_command.into()])
    }
}

/// Opens a URL in the user's default browser on Windows, macOS, or Linux.
pub fn open_url_in_browser(url: &str) -> Result<(), AcpError> {
    #[cfg(windows)]
    {
        let wide_url: Vec<u16> = url.encode_utf16().chain([0]).collect();
        // SAFETY: The terminated URL stays alive for the duration of ShellExecuteW.
        let result = unsafe {
            windows_sys::Win32::UI::Shell::ShellExecuteW(
                std::ptr::null_mut(),
                std::ptr::null(),
                wide_url.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
            )
        };
        if result as usize <= 32 {
            return Err(std::io::Error::other("Windows could not open the default browser").into());
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(url).spawn()?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(url).spawn()?;
        Ok(())
    }
}

/// Opens a local terminal window rooted in `dir` across Windows, macOS, and Linux.
pub fn open_terminal_in_dir(dir: &Path) -> Result<(), AcpError> {
    let dir_clean = dunce::simplified(dir);
    #[cfg(windows)]
    {
        if which::which("wt.exe").is_ok() {
            std::process::Command::new("wt.exe")
                .args(["-d"])
                .arg(dir_clean)
                .spawn()?;
        } else {
            std::process::Command::new("cmd.exe")
                .args(["/C", "start", "powershell.exe", "-NoExit"])
                .current_dir(dir_clean)
                .spawn()?;
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .args(["-a", "Terminal"])
            .arg(dir_clean)
            .spawn()?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for (term, args) in [
            ("x-terminal-emulator", vec![]),
            ("gnome-terminal", vec!["--working-directory"]),
            ("konsole", vec!["--workdir"]),
            ("xterm", vec![]),
        ] {
            if which::which(term).is_ok() {
                let mut c = std::process::Command::new(term);
                if !args.is_empty() {
                    c.args(&args).arg(dir_clean);
                } else {
                    c.current_dir(dir_clean);
                }
                c.spawn()?;
                return Ok(());
            }
        }
        Err(AcpError::CommandNotFound(
            "no terminal emulator found on PATH".into(),
        ))
    }
}

/// Configures OS-specific process-group isolation on a `Command` prior to spawning.
pub fn prepare_isolated_command(cmd: &mut Command) {
    #[cfg(target_os = "linux")]
    crate::signal_scope::guard_command(cmd);
    prepare_process_tree(cmd);
}

pub(crate) fn prepare_process_tree(cmd: &mut Command) {
    cmd.envs(mh_core::outbound_proxy::environment());
    #[cfg(unix)]
    {
        cmd.process_group(0);
        #[cfg(target_os = "linux")]
        {
            // SAFETY: prctl(PR_SET_PDEATHSIG, SIGTERM) is async-signal-safe in pre_exec
            // and guarantees child termination if the parent Rust process dies.
            unsafe {
                cmd.pre_exec(|| {
                    libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                    Ok(())
                });
            }
        }
    }
    #[cfg(windows)]
    {
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
}

pub(crate) fn background_command(program: &str) -> Command {
    let mut command = Command::new(program);
    #[cfg(target_os = "linux")]
    crate::signal_scope::guard_command(&mut command);
    command.envs(mh_core::outbound_proxy::environment());
    #[cfg(windows)]
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    command.kill_on_drop(true);
    command
}

pub fn outbound_http_builder() -> reqwest::ClientBuilder {
    let variables = mh_core::outbound_proxy::environment();
    let mut builder = reqwest::Client::builder().no_proxy();
    let value = |name| {
        variables
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    };
    for proxy in [
        value("HTTP_PROXY")
            .filter(|url| !url.is_empty())
            .and_then(|url| reqwest::Proxy::http(url).ok()),
        value("HTTPS_PROXY")
            .filter(|url| !url.is_empty())
            .and_then(|url| reqwest::Proxy::https(url).ok()),
    ]
    .into_iter()
    .flatten()
    {
        builder = builder
            .proxy(proxy.no_proxy(value("NO_PROXY").and_then(reqwest::NoProxy::from_string)));
    }
    builder
}

/// Cross-platform child process tree lifetime guard.
/// - Windows: binds child process into a Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
/// - macOS & Linux: tracks the dedicated process group ID and sends `SIGTERM` -> `SIGKILL` to `killpg`.
pub struct ProcessTreeGuard {
    #[cfg(windows)]
    job: windows_sys::Win32::Foundation::HANDLE,
    #[cfg(unix)]
    pgid: Option<i32>,
}

// SAFETY: On Windows, the owned Win32 Job Object handle is synchronized by external owner ownership
// and only closed on Drop or terminated via TerminateJobObject.
#[cfg(windows)]
unsafe impl Send for ProcessTreeGuard {}
#[cfg(windows)]
unsafe impl Sync for ProcessTreeGuard {}

impl ProcessTreeGuard {
    pub fn attach(child: &tokio::process::Child) -> Self {
        #[cfg(windows)]
        {
            Self::attach_windows(child.raw_handle())
        }

        #[cfg(unix)]
        {
            Self::attach_process_group(child.id())
        }
    }

    #[cfg(windows)]
    pub fn attach_windows(handle: Option<std::os::windows::io::RawHandle>) -> Self {
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };

        let mut job: HANDLE = std::ptr::null_mut();
        // SAFETY: Standard Win32 Job Object creation and handle assignment for the spawned child.
        unsafe {
            let created = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if !created.is_null() {
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    created,
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if ok != 0
                    && let Some(raw_proc) = handle
                {
                    let proc_handle: HANDLE = raw_proc.cast();
                    if AssignProcessToJobObject(created, proc_handle) != 0 {
                        job = created;
                    }
                }
                if job.is_null() {
                    CloseHandle(created);
                }
            }
        }
        Self { job }
    }

    #[cfg(unix)]
    pub fn attach_process_group(pid: Option<u32>) -> Self {
        Self {
            pgid: pid.map(|id| id as i32),
        }
    }

    pub fn kill_tree(&mut self) {
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::JobObjects::TerminateJobObject;
            if !self.job.is_null() {
                // SAFETY: `self.job` is a valid owned Job Object handle.
                unsafe {
                    TerminateJobObject(self.job, 1);
                }
            }
        }
        #[cfg(unix)]
        {
            if let Some(pgid) = self.pgid.take() {
                // SAFETY: `pgid` was created via `process_group(0)` matching the child PID.
                unsafe {
                    libc::killpg(pgid, libc::SIGTERM);
                }
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(120));
                    // SAFETY: Escalate to SIGKILL if any grandchild ignored SIGTERM.
                    unsafe {
                        libc::killpg(pgid, libc::SIGKILL);
                    }
                });
            }
        }
    }
}

impl Drop for ProcessTreeGuard {
    fn drop(&mut self) {
        self.kill_tree();
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::CloseHandle;
            if !self.job.is_null() {
                // SAFETY: Closing our unique Job Object handle triggers KILL_ON_JOB_CLOSE too.
                unsafe {
                    CloseHandle(self.job);
                }
                self.job = std::ptr::null_mut();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_adapter_commands_must_be_executable_files() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(find_cli_binary(tmp.path().to_str().unwrap()).is_none());
        #[cfg(unix)]
        {
            let script = tmp.path().join("adapter");
            std::fs::write(&script, "#!/bin/sh\n").unwrap();
            assert!(find_cli_binary(script.to_str().unwrap()).is_none());
        }
        #[cfg(windows)]
        {
            let script = tmp.path().join("test adapter.ps1");
            std::fs::write(&script, "exit 0").unwrap();
            let bare = script.with_extension("");
            let (program, args) =
                resolve_command(bare.to_str().unwrap(), &["--version".into()]).unwrap();
            assert!(program.ends_with("powershell.exe"));
            assert_eq!(args[4], script.to_str().unwrap());
            assert_eq!(args[5], "--version");
            let probe = cli_process(&script);
            assert_eq!(probe.as_std().get_program(), program.as_os_str());
            assert_eq!(probe.as_std().get_args().last(), Some(script.as_os_str()));
        }
    }
}
