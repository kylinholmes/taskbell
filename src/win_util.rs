use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(target_os = "windows")]
pub const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

/// Decode Windows command output (UTF-8 first, fallback to GB18030 for Chinese Windows cmd/bat).
pub fn decode_windows_bytes(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    let (decoded, _, _) = encoding_rs::GB18030.decode(bytes);
    decoded.into_owned()
}

/// Split Windows-style command arguments respecting double-quoted segments without eating backslashes.
pub fn split_windows_args(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut has_token = false;

    for ch in raw.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                has_token = true;
            }
            c if c.is_whitespace() && !in_quotes => {
                if has_token {
                    args.push(std::mem::take(&mut current));
                    has_token = false;
                }
            }
            c => {
                current.push(c);
                has_token = true;
            }
        }
    }
    if has_token {
        args.push(current);
    }
    args
}

/// Smartly resolve common Windows script extensions (.bat, .cmd, .ps1, .py, .pyw).
pub fn resolve_script_command(program: &str, raw_args: &str) -> (String, Vec<String>) {
    let user_args = split_windows_args(raw_args);
    let ext = Path::new(program)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    match ext.as_str() {
        "bat" | "cmd" => {
            let mut full_args = vec!["/C".to_string(), program.to_string()];
            full_args.extend(user_args);
            ("cmd.exe".to_string(), full_args)
        }
        "ps1" => {
            let mut full_args = vec![
                "-NoProfile".to_string(),
                "-ExecutionPolicy".to_string(),
                "Bypass".to_string(),
                "-File".to_string(),
                program.to_string(),
            ];
            full_args.extend(user_args);
            ("powershell.exe".to_string(), full_args)
        }
        "py" => {
            let mut full_args = vec![program.to_string()];
            full_args.extend(user_args);
            ("python.exe".to_string(), full_args)
        }
        "pyw" => {
            let mut full_args = vec![program.to_string()];
            full_args.extend(user_args);
            ("pythonw.exe".to_string(), full_args)
        }
        _ => (program.to_string(), user_args),
    }
}

pub fn resolve_working_dir(program: &str, explicit_dir: &str) -> Option<PathBuf> {
    let trimmed = explicit_dir.trim();
    if !trimmed.is_empty() {
        let p = PathBuf::from(trimmed);
        if p.exists() {
            return Some(p);
        }
    }
    let prog_path = Path::new(program.trim());
    if let Some(parent) = prog_path.parent() {
        if !parent.as_os_str().is_empty() && parent.exists() {
            return Some(parent.to_path_buf());
        }
    }
    None
}

/// Kill an entire Windows process tree (important when stopping .bat / .ps1 scripts).
pub fn kill_process_tree(pid: u32) {
    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new("taskkill");
        cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        let _ = cmd.status();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = pid;
    }
}

/// Launch a GUI application detached from TaskBell so closing TaskBell never closes the launched app.
pub fn launch_gui_app(
    program: &str,
    raw_args: &str,
    working_dir: Option<&Path>,
) -> Result<Option<u32>> {
    let ext = Path::new(program)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    #[cfg(target_os = "windows")]
    if ext == "lnk" {
        shell_execute_open(program, raw_args, working_dir)?;
        return Ok(None);
    }

    let (exe, args) = resolve_script_command(program, raw_args);
    let mut cmd = Command::new(&exe);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = working_dir {
        cmd.current_dir(dir);
    }
    #[cfg(target_os = "windows")]
    {
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }

    let child = cmd
        .spawn()
        .with_context(|| format!("启动 GUI 程序失败: {exe}"))?;
    Ok(Some(child.id()))
}

#[cfg(target_os = "windows")]
fn shell_execute_open(target: &str, args: &str, working_dir: Option<&Path>) -> Result<()> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::PCWSTR;

    let op = to_wide("open");
    let file = to_wide(target);
    let params = to_wide(args);
    let dir = working_dir.map(|d| to_wide(&d.to_string_lossy()));

    let res = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(op.as_ptr()),
            PCWSTR(file.as_ptr()),
            if args.trim().is_empty() {
                PCWSTR::null()
            } else {
                PCWSTR(params.as_ptr())
            },
            dir.as_ref()
                .map(|v| PCWSTR(v.as_ptr()))
                .unwrap_or(PCWSTR::null()),
            SW_SHOWNORMAL,
        )
    };
    if (res.0 as isize) <= 32 {
        anyhow::bail!("ShellExecuteW 启动失败 (code={}): {}", res.0 as isize, target);
    }
    Ok(())
}

pub fn open_path_in_explorer(path: &str) {
    #[cfg(target_os = "windows")]
    {
        let p = Path::new(path.trim());
        let mut cmd = Command::new("explorer.exe");
        if p.is_file() {
            cmd.arg(format!("/select,{}", p.display()));
        } else if p.is_dir() {
            cmd.arg(p);
        } else if let Some(parent) = p.parent() {
            if parent.exists() {
                cmd.arg(parent);
            } else {
                return;
            }
        } else {
            return;
        }
        let _ = cmd.spawn();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = path;
    }
}

/// Hold a named Windows mutex so only one TaskBell scheduler runs at a time.
pub struct SingleInstanceGuard {
    #[cfg(target_os = "windows")]
    handle: windows::Win32::Foundation::HANDLE,
}

#[cfg(target_os = "windows")]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

pub fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
        use windows::Win32::System::Threading::CreateMutexW;
        use windows::core::PCWSTR;

        let name = to_wide("Local\\TaskBell_SingleInstance_Mutex_v1");
        let handle = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }.ok()?;
        let err = unsafe { GetLastError() };
        if err == ERROR_ALREADY_EXISTS {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(handle);
            }
            show_main_window();
            return None;
        }
        Some(SingleInstanceGuard { handle })
    }
    #[cfg(not(target_os = "windows"))]
    {
        Some(SingleInstanceGuard {})
    }
}

/// Bring the TaskBell window back from minimized/hidden tray state.
pub fn show_main_window() {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::UI::WindowsAndMessaging::{
            FindWindowW, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
        };
        use windows::core::PCWSTR;

        let title = to_wide("TaskBell");
        unsafe {
            if let Ok(hwnd) = FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) {
                if !hwnd.is_invalid() {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    let _ = SetForegroundWindow(hwnd);
                }
            }
        }
    }
}

/// Hide the TaskBell window into the system tray without terminating the process.
pub fn hide_main_window() {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, SW_HIDE, ShowWindow};
        use windows::core::PCWSTR;

        let title = to_wide("TaskBell");
        unsafe {
            if let Ok(hwnd) = FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) {
                if !hwnd.is_invalid() {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
            }
        }
    }
}

/// Read/write Windows HKCU Run registry key for launch-on-startup (no admin rights needed).
pub fn set_start_on_boot(enabled: bool) -> Result<()> {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::System::Registry::{
            HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW, RegOpenKeyExW,
            RegSetValueExW,
        };
        use windows::core::PCWSTR;

        let subkey = to_wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
        let val_name = to_wide("TaskBell");
        let mut hkey = windows::Win32::System::Registry::HKEY::default();

        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                Some(0),
                KEY_SET_VALUE,
                &mut hkey,
            )
        };
        if status.is_err() {
            anyhow::bail!("打开开机自启注册表项失败: {:?}", status);
        }

        let res = if enabled {
            let exe = std::env::current_exe().context("获取当前程序路径失败")?;
            let cmd = format!("\"{}\" --minimized", exe.display());
            let wide = to_wide(&cmd);
            let bytes = unsafe {
                std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2)
            };
            unsafe { RegSetValueExW(hkey, PCWSTR(val_name.as_ptr()), Some(0), REG_SZ, Some(bytes)) }
        } else {
            let r = unsafe { RegDeleteValueW(hkey, PCWSTR(val_name.as_ptr())) };
            // Ignore ERROR_FILE_NOT_FOUND when disabling
            if r.0 == 2 {
                windows::Win32::Foundation::ERROR_SUCCESS
            } else {
                r
            }
        };

        unsafe {
            let _ = RegCloseKey(hkey);
        }
        if res.is_err() {
            anyhow::bail!("更新开机自启设置失败: {:?}", res);
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = enabled;
    }
    Ok(())
}

pub fn is_start_on_boot() -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::System::Registry::{
            HKEY_CURRENT_USER, KEY_QUERY_VALUE, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
        };
        use windows::core::PCWSTR;

        let subkey = to_wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
        let val_name = to_wide("TaskBell");
        let mut hkey = windows::Win32::System::Registry::HKEY::default();
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                Some(0),
                KEY_QUERY_VALUE,
                &mut hkey,
            )
        };
        if status.is_err() {
            return false;
        }
        let exists = unsafe {
            RegQueryValueExW(hkey, PCWSTR(val_name.as_ptr()), None, None, None, None).is_ok()
        };
        unsafe {
            let _ = RegCloseKey(hkey);
        }
        exists
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

#[cfg(target_os = "windows")]
fn to_wide(s: &str) -> Vec<u16> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

/// Generate a crisp, self-contained 32x32 RGBA tray icon (indigo rounded badge + golden bell).
pub fn build_tray_icon_rgba() -> (Vec<u8>, u32, u32) {
    let size: u32 = 32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];

    for y in 0..size {
        for x in 0..size {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let idx = ((y * size + x) * 4) as usize;

            // Rounded square background (indigo slate #2563EB -> #1D4ED8)
            let dx = (fx - 16.0).abs() - 10.5;
            let dy = (fy - 16.0).abs() - 10.5;
            let dist = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - 4.5;
            if dist <= 0.6 {
                let alpha = (0.6 - dist).clamp(0.0, 1.0);
                let t = fy / 32.0;
                let r = (37.0 * (1.0 - t) + 29.0 * t) as u8;
                let g = (99.0 * (1.0 - t) + 78.0 * t) as u8;
                let b = (235.0 * (1.0 - t) + 216.0 * t) as u8;
                rgba[idx] = r;
                rgba[idx + 1] = g;
                rgba[idx + 2] = b;
                rgba[idx + 3] = (alpha * 255.0) as u8;
            }

            // Crisp white/amber bell silhouette centered at (16, 15.5)
            let bx = fx - 16.0;
            let in_dome = fy >= 7.5 && fy <= 19.5 && {
                let h_t = (fy - 7.5) / 12.0;
                let half_w = if h_t < 0.35 {
                    let u = (0.35 - h_t) / 0.35;
                    5.2 * (1.0 - u * u).max(0.0).sqrt()
                } else {
                    5.2 + (h_t - 0.35) * 4.2
                };
                bx.abs() <= half_w
            };
            let in_rim = fy >= 19.0 && fy <= 21.8 && bx.abs() <= 9.0;
            let in_knob = (bx * bx + (fy - 6.8) * (fy - 6.8)) <= 2.1 * 2.1;
            let in_clapper = (bx * bx + (fy - 23.4) * (fy - 23.4)) <= 2.3 * 2.3;

            if in_dome || in_rim || in_knob || in_clapper {
                rgba[idx] = 255;
                rgba[idx + 1] = 250;
                rgba[idx + 2] = 235;
                rgba[idx + 3] = 255;
            }
        }
    }

    (rgba, size, size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_args_and_extension_resolution() {
        let parsed = split_windows_args(r#"--path "D:\My Scripts\run me.py" --fast"#);
        assert_eq!(parsed, vec!["--path", r"D:\My Scripts\run me.py", "--fast"]);

        let (exe, args) = resolve_script_command(r"D:\auto\job.ps1", "-Verbose");
        assert_eq!(exe, "powershell.exe");
        assert_eq!(
            args,
            vec!["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", r"D:\auto\job.ps1", "-Verbose"]
        );

        let (exe, args) = resolve_script_command(r"D:\auto\job.bat", "arg1");
        assert_eq!(exe, "cmd.exe");
        assert_eq!(args, vec!["/C", r"D:\auto\job.bat", "arg1"]);
    }
}
