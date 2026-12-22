//! 终端代理环境变量（`HKCU\Environment`）。
//!
//! Windows 上只有走 WinINet/WinHTTP 的程序才读"系统代理"，Git Bash、curl、git、
//! npm、pip 这些只认 `HTTP_PROXY` / `HTTPS_PROXY` 环境变量 —— 这就是"系统代理开了，
//! 终端里 git clone 还是超时"的原因。这里只写用户级变量，不需要管理员。

use anyhow::{anyhow, Result};

pub const PROXY_VARS: [&str; 6] = [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
];
pub use crate::constants::network::{NO_PROXY_VALUE, NO_PROXY_VAR};

/// 我们自己写进去的值长这样，用来区分"用户原有的代理设置"。
#[cfg(any(windows, target_os = "macos", test))]
fn is_ours(value: &str) -> bool {
    value.trim().starts_with("http://127.0.0.1:")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalProxyReport {
    pub written: Vec<String>,
    pub removed: Vec<String>,
    /// 用户自己设置的、我们没有动的变量。
    pub untouched: Vec<String>,
}

impl TerminalProxyReport {
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.written.is_empty() {
            parts.push(format!("已写入 {}", self.written.join("/")));
        }
        if !self.removed.is_empty() {
            parts.push(format!("已清除 {}", self.removed.join("/")));
        }
        if !self.untouched.is_empty() {
            parts.push(format!("保留你原有的 {}", self.untouched.join("/")));
        }
        if parts.is_empty() {
            "终端代理变量无变化".into()
        } else {
            parts.join(" · ")
        }
    }
}

#[cfg(windows)]
fn read_env_value(name: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_CURRENT_USER, KEY_QUERY_VALUE,
        REG_EXPAND_SZ, REG_SZ,
    };

    let subkey_w: Vec<u16> = "Environment\0".encode_utf16().collect();
    let name_w: Vec<u16> = format!("{name}\0").encode_utf16().collect();

    unsafe {
        let mut hkey = std::ptr::null_mut();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey_w.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        ) != 0
        {
            return None;
        }

        let mut val_type = 0u32;
        let mut byte_len = 0u32;
        let status = RegQueryValueExW(
            hkey,
            name_w.as_ptr(),
            std::ptr::null_mut(),
            &mut val_type,
            std::ptr::null_mut(),
            &mut byte_len,
        );

        if status != 0 || (val_type != REG_SZ && val_type != REG_EXPAND_SZ) || byte_len == 0 {
            RegCloseKey(hkey);
            return None;
        }

        let mut buf = vec![0u8; byte_len as usize + 2];
        let mut actual_len = byte_len;
        let status = RegQueryValueExW(
            hkey,
            name_w.as_ptr(),
            std::ptr::null_mut(),
            &mut val_type,
            buf.as_mut_ptr(),
            &mut actual_len,
        );
        RegCloseKey(hkey);

        if status != 0 {
            return None;
        }

        let u16_slice =
            std::slice::from_raw_parts(buf.as_ptr() as *const u16, (actual_len as usize) / 2);
        let end = u16_slice
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(u16_slice.len());
        Some(String::from_utf16_lossy(&u16_slice[..end]))
    }
}

#[cfg(windows)]
fn write_env_value(name: &str, value: &str) -> Result<()> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY_CURRENT_USER, KEY_SET_VALUE,
        REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    let subkey_w: Vec<u16> = "Environment\0".encode_utf16().collect();
    let name_w: Vec<u16> = format!("{name}\0").encode_utf16().collect();
    let val_w: Vec<u16> = format!("{value}\0").encode_utf16().collect();

    unsafe {
        let mut hkey = std::ptr::null_mut();
        let status = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey_w.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut hkey,
            std::ptr::null_mut(),
        );
        if status != 0 {
            return Err(anyhow!(
                "无法打开注册表 HKCU\\Environment (错误码: {status})"
            ));
        }

        let write_status = RegSetValueExW(
            hkey,
            name_w.as_ptr(),
            0,
            REG_SZ,
            val_w.as_ptr() as *const u8,
            (val_w.len() * 2) as u32,
        );
        RegCloseKey(hkey);

        if write_status != 0 {
            return Err(anyhow!("写入 {name} 失败 (错误码: {write_status})"));
        }
        Ok(())
    }
}

#[cfg(windows)]
fn delete_env_value(name: &str) -> Result<()> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, HKEY_CURRENT_USER, KEY_SET_VALUE,
    };

    let subkey_w: Vec<u16> = "Environment\0".encode_utf16().collect();
    let name_w: Vec<u16> = format!("{name}\0").encode_utf16().collect();

    unsafe {
        let mut hkey = std::ptr::null_mut();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey_w.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        ) != 0
        {
            return Ok(());
        }

        let status = RegDeleteValueW(hkey, name_w.as_ptr());
        RegCloseKey(hkey);

        // 0 = ERROR_SUCCESS, 2 = ERROR_FILE_NOT_FOUND (未找到即无需删除，按成功处理)
        if status == 0 || status == 2 {
            Ok(())
        } else {
            Err(anyhow!("删除 {name} 失败 (错误码: {status})"))
        }
    }
}

/// 让已经开着的终端也能拿到新值（explorer 会转发 WM_SETTINGCHANGE）。
/// 广播 WM_SETTINGCHANGE("Environment")，让已经开着的终端也能拿到新值。
#[cfg(windows)]
fn broadcast_environment_change() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SendNotifyMessageW, HWND_BROADCAST, WM_SETTINGCHANGE,
    };

    let param: Vec<u16> = "Environment"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        SendNotifyMessageW(HWND_BROADCAST, WM_SETTINGCHANGE, 0, param.as_ptr() as isize);
    }
}

#[cfg(windows)]
fn hidden_command(program: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let mut command = std::process::Command::new(program);
    command.creation_flags(0x0800_0000);
    command
}

#[cfg(windows)]
pub fn enable(port: u16) -> Result<TerminalProxyReport> {
    if crate::diag::enabled() {
        return Err(anyhow!(crate::diag::BLOCKED));
    }
    let server = format!("http://127.0.0.1:{port}");
    let mut report = TerminalProxyReport {
        written: Vec::new(),
        removed: Vec::new(),
        untouched: Vec::new(),
    };
    // 先整体检查：只要有一个变量是用户自己设的（不是我们的），就一个都不动。
    for name in PROXY_VARS {
        if let Some(existing) = read_env_value(name) {
            if !is_ours(&existing) {
                return Err(anyhow!(
                    "{name} 已经是你自己设置的值（{existing}），为避免覆盖终端代理配置，请先手动清掉再开启"
                ));
            }
        }
    }
    for name in PROXY_VARS {
        write_env_value(name, &server)?;
        report.written.push(name.to_owned());
    }
    match read_env_value(NO_PROXY_VAR) {
        Some(value) if !value.trim().is_empty() => report.untouched.push(NO_PROXY_VAR.to_owned()),
        _ => {
            write_env_value(NO_PROXY_VAR, NO_PROXY_VALUE)?;
            report.written.push(NO_PROXY_VAR.to_owned());
        }
    }
    broadcast_environment_change();

    // 异步同步 Git 全局代理，确保已有终端和各类 IDE 插件内的 Git 操作立即可用，且绝不卡顿 UI 线程
    let server_clone = server.clone();
    std::thread::Builder::new()
        .name("git-proxy-sync".into())
        .spawn(move || {
            let _ = hidden_command("git")
                .args(["config", "--global", "http.proxy", &server_clone])
                .output();
            let _ = hidden_command("git")
                .args(["config", "--global", "https.proxy", &server_clone])
                .output();
        })
        .ok();

    Ok(report)
}

#[cfg(windows)]
pub fn disable() -> Result<TerminalProxyReport> {
    if crate::diag::enabled() {
        // 连"删掉"也拦：诊断壳从没写过这些变量，删的是用户实例留下的那份。
        return Err(anyhow!(crate::diag::BLOCKED));
    }
    let mut report = TerminalProxyReport {
        written: Vec::new(),
        removed: Vec::new(),
        untouched: Vec::new(),
    };
    for name in PROXY_VARS {
        match read_env_value(name) {
            Some(value) if is_ours(&value) => {
                delete_env_value(name)?;
                report.removed.push(name.to_owned());
            }
            Some(_) => report.untouched.push(name.to_owned()),
            None => {}
        }
    }
    // NO_PROXY 只有在没有代理变量残留时才顺手清掉，避免误删用户自己的例外列表。
    if report.untouched.is_empty() {
        if let Some(value) = read_env_value(NO_PROXY_VAR) {
            if value == NO_PROXY_VALUE {
                delete_env_value(NO_PROXY_VAR)?;
                report.removed.push(NO_PROXY_VAR.to_owned());
            }
        }
    }
    broadcast_environment_change();

    // 异步还原 Git 全局代理（仅清除指向我方 127.0.0.1 的配置），绝不阻塞当前线程
    std::thread::Builder::new()
        .name("git-proxy-unset".into())
        .spawn(move || {
            if let Ok(output) = hidden_command("git")
                .args(["config", "--global", "--get", "http.proxy"])
                .output()
            {
                let current = String::from_utf8_lossy(&output.stdout);
                if is_ours(&current) {
                    let _ = hidden_command("git")
                        .args(["config", "--global", "--unset", "http.proxy"])
                        .output();
                }
            }
            if let Ok(output) = hidden_command("git")
                .args(["config", "--global", "--get", "https.proxy"])
                .output()
            {
                let current = String::from_utf8_lossy(&output.stdout);
                if is_ours(&current) {
                    let _ = hidden_command("git")
                        .args(["config", "--global", "--unset", "https.proxy"])
                        .output();
                }
            }
        })
        .ok();

    Ok(report)
}

#[cfg(any(target_os = "macos", test))]
const SHELL_BLOCK_START: &str = "# >>> VProxy Terminal Proxy >>>";
#[cfg(any(target_os = "macos", test))]
const SHELL_BLOCK_END: &str = "# <<< VProxy Terminal Proxy <<<";

#[cfg(any(target_os = "macos", test))]
fn render_shell_proxy_block(port: u16) -> String {
    let http = format!("http://127.0.0.1:{port}");
    let socks = format!("socks5://127.0.0.1:{port}");
    format!(
        "{SHELL_BLOCK_START}\n\
         export HTTP_PROXY=\"{http}\"\n\
         export HTTPS_PROXY=\"{http}\"\n\
         export ALL_PROXY=\"{socks}\"\n\
         export http_proxy=\"{http}\"\n\
         export https_proxy=\"{http}\"\n\
         export all_proxy=\"{socks}\"\n\
         export NO_PROXY=\"{NO_PROXY_VALUE}\"\n\
         export no_proxy=\"{NO_PROXY_VALUE}\"\n\
         {SHELL_BLOCK_END}"
    )
}

#[cfg(any(target_os = "macos", test))]
fn remove_shell_proxy_block(content: &str) -> (String, bool) {
    let mut out = String::with_capacity(content.len());
    let mut inside = false;
    let mut changed = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed == SHELL_BLOCK_START {
            inside = true;
            changed = true;
            continue;
        }
        if inside {
            if trimmed == SHELL_BLOCK_END {
                inside = false;
            }
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
    }
    if inside {
        // 缺少结束标记时不做截断，原样保留文件，避免误删后续用户配置。
        return (content.to_string(), false);
    }
    let trimmed = out.trim_end_matches('\n').to_string();
    if trimmed.is_empty() {
        (String::new(), changed)
    } else {
        (format!("{trimmed}\n"), changed)
    }
}

#[cfg(any(target_os = "macos", test))]
fn upsert_shell_proxy_block(content: &str, port: u16) -> String {
    let (cleaned, _) = remove_shell_proxy_block(content);
    let block = render_shell_proxy_block(port);
    if cleaned.trim().is_empty() {
        format!("{block}\n")
    } else {
        format!("{cleaned}\n{block}\n")
    }
}

#[cfg(target_os = "macos")]
fn sync_git_global_proxy_macos(server: Option<&str>) {
    let server_owned = server.map(str::to_string);
    std::thread::Builder::new()
        .name("git-proxy-sync".into())
        .spawn(move || match server_owned {
            Some(addr) => {
                let _ = std::process::Command::new("git")
                    .args(["config", "--global", "http.proxy", &addr])
                    .output();
                let _ = std::process::Command::new("git")
                    .args(["config", "--global", "https.proxy", &addr])
                    .output();
            }
            None => {
                for key in ["http.proxy", "https.proxy"] {
                    if let Ok(output) = std::process::Command::new("git")
                        .args(["config", "--global", "--get", key])
                        .output()
                    {
                        let current = String::from_utf8_lossy(&output.stdout);
                        if is_ours(&current) {
                            let _ = std::process::Command::new("git")
                                .args(["config", "--global", "--unset", key])
                                .output();
                        }
                    }
                }
            }
        })
        .ok();
}

#[cfg(target_os = "macos")]
pub fn enable(port: u16) -> Result<TerminalProxyReport> {
    if crate::diag::enabled() {
        return Err(anyhow!(crate::diag::BLOCKED));
    }
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| anyhow!("无法定位 HOME 目录，无法写入终端代理配置"))?;
    let http = format!("http://127.0.0.1:{port}");
    let socks = format!("socks5://127.0.0.1:{port}");

    let mut report = TerminalProxyReport {
        written: Vec::new(),
        removed: Vec::new(),
        untouched: Vec::new(),
    };

    // ~/.zshrc 默认必定维护；若用户已用 bash，则仅在对应 rc 文件已存在时同步写入。
    let zshrc = home.join(".zshrc");
    let mut targets = vec![zshrc];
    for candidate in [".zprofile", ".bash_profile", ".bashrc"] {
        let p = home.join(candidate);
        if p.exists() {
            targets.push(p);
        }
    }
    for path in targets {
        let existing = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => {
                return Err(anyhow!(
                    "读取 {} 失败，已中止写入以免破坏原有配置: {e}",
                    path.display()
                ))
            }
        };
        let next = upsert_shell_proxy_block(&existing, port);
        std::fs::write(&path, next).map_err(|e| anyhow!("写入 {} 失败: {e}", path.display()))?;
    }

    for var in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
        let _ = std::process::Command::new("/bin/launchctl")
            .args(["setenv", var, &http])
            .output();
        report.written.push(var.to_owned());
    }
    for var in ["ALL_PROXY", "all_proxy"] {
        let _ = std::process::Command::new("/bin/launchctl")
            .args(["setenv", var, &socks])
            .output();
        report.written.push(var.to_owned());
    }
    for var in ["NO_PROXY", "no_proxy"] {
        let _ = std::process::Command::new("/bin/launchctl")
            .args(["setenv", var, NO_PROXY_VALUE])
            .output();
    }
    report.written.push(NO_PROXY_VAR.to_owned());

    sync_git_global_proxy_macos(Some(&http));
    Ok(report)
}

#[cfg(target_os = "macos")]
pub fn disable() -> Result<TerminalProxyReport> {
    if crate::diag::enabled() {
        return Err(anyhow!(crate::diag::BLOCKED));
    }
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| anyhow!("无法定位 HOME 目录，无法清除终端代理配置"))?;

    let mut report = TerminalProxyReport {
        written: Vec::new(),
        removed: Vec::new(),
        untouched: Vec::new(),
    };

    for candidate in [".zshrc", ".zprofile", ".bash_profile", ".bashrc"] {
        let path = home.join(candidate);
        if !path.exists() {
            continue;
        }
        if let Ok(existing) = std::fs::read_to_string(&path) {
            let (next, changed) = remove_shell_proxy_block(&existing);
            if changed {
                std::fs::write(&path, next)
                    .map_err(|e| anyhow!("清理 {} 失败: {e}", path.display()))?;
            }
        }
    }

    for var in PROXY_VARS.into_iter().chain([NO_PROXY_VAR, "no_proxy"]) {
        let _ = std::process::Command::new("/bin/launchctl")
            .args(["unsetenv", var])
            .output();
        report.removed.push(var.to_owned());
    }

    sync_git_global_proxy_macos(None);
    Ok(report)
}

#[cfg(all(not(windows), not(target_os = "macos")))]
pub fn enable(_port: u16) -> Result<TerminalProxyReport> {
    Err(anyhow!(
        "Linux 请在终端执行 `export http_proxy=http://127.0.0.1:端口 https_proxy=http://127.0.0.1:端口` 或开启 TUN 模式"
    ))
}

#[cfg(all(not(windows), not(target_os = "macos")))]
pub fn disable() -> Result<TerminalProxyReport> {
    Err(anyhow!(
        "Linux 请在终端执行 `unset http_proxy https_proxy all_proxy` 取消代理环境变量"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_own_values_are_ever_touched() {
        assert!(is_ours("http://127.0.0.1:9980"));
        assert!(!is_ours("http://proxy.corp.example:3128"));
        assert!(!is_ours("socks5://127.0.0.1:1080"));
        assert!(!is_ours(""));
    }

    #[test]
    fn report_summary_reads_in_chinese() {
        let report = TerminalProxyReport {
            written: vec!["HTTP_PROXY".into()],
            removed: Vec::new(),
            untouched: vec!["NO_PROXY".into()],
        };
        let text = report.summary();
        assert!(text.contains("已写入 HTTP_PROXY"));
        assert!(text.contains("保留你原有的 NO_PROXY"));
    }

    #[test]
    #[cfg(windows)]
    fn test_win32_registry_roundtrip() {
        let test_var = "__VPN_PARSER_TEST_VAR__";
        let test_val = "http://127.0.0.1:54321";
        // Ensure clean before
        let _ = delete_env_value(test_var);
        assert_eq!(read_env_value(test_var), None);

        // Write
        write_env_value(test_var, test_val).expect("write should succeed");
        assert_eq!(read_env_value(test_var).as_deref(), Some(test_val));

        // Delete
        delete_env_value(test_var).expect("delete should succeed");
        assert_eq!(read_env_value(test_var), None);
    }

    #[test]
    fn macos_shell_block_upsert_and_remove_preserves_user_lines() {
        let initial = "export PATH=\"$HOME/bin:$PATH\"\nalias ll='ls -la'\n";
        let updated = upsert_shell_proxy_block(initial, 9980);
        assert!(updated.contains("export PATH=\"$HOME/bin:$PATH\""));
        assert!(updated.contains("export HTTPS_PROXY=\"http://127.0.0.1:9980\""));
        assert!(updated.contains("export ALL_PROXY=\"socks5://127.0.0.1:9980\""));

        let updated2 = upsert_shell_proxy_block(&updated, 17890);
        assert_eq!(updated2.matches(SHELL_BLOCK_START).count(), 1);
        assert!(updated2.contains("17890"));
        assert!(!updated2.contains("9980"));

        let (cleaned, changed) = remove_shell_proxy_block(&updated2);
        assert!(changed);
        assert_eq!(cleaned, initial);

        let broken = format!(
            "{SHELL_BLOCK_START}\nexport HTTP_PROXY=\"http://127.0.0.1:9980\"\nexport KEEP_ME=1\n"
        );
        let (kept, broken_changed) = remove_shell_proxy_block(&broken);
        assert!(!broken_changed);
        assert_eq!(kept, broken);
    }
}
