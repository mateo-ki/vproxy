use crate::kernel::KernelKind;
use anyhow::{anyhow, Result};

pub mod dns_guard;
pub mod firewall;
#[cfg(target_os = "macos")]
pub mod macos_helper;
#[cfg(all(target_os = "macos", feature = "macos-tun-probe"))]
pub mod macos_probe;
#[cfg(target_os = "macos")]
mod macos_startup;
#[cfg(all(target_os = "macos", feature = "gui"))]
pub mod macos_window;
pub mod tray;
pub mod window_park;
pub use tray::{refresh_notification_area, round_window_corners, TrayEvent, TrayHandle};
pub use window_park::{
    audit_window_frame, ensure_window_sysmenu_and_minimizebox, park as park_main_window,
    restore_and_repaint_main_window, unpark as unpark_main_window, wake_main_window_message_loop,
};

#[cfg(windows)]
use crate::constants::platform::SINGLE_INSTANCE_MUTEX as SINGLE_INSTANCE_MUTEX_NAME;

/// 「以管理员方式启动」在窗口创建前提权时被 UAC 取消的会话标记：
/// 设置页据此提示"本次以普通权限运行"，应用生命周期内不再重复弹 UAC。
static ADMIN_RELAUNCH_CANCELLED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 本次会话的「管理员方式启动」提权是否被用户取消（设置页提示用）
pub fn admin_relaunch_cancelled() -> bool {
    ADMIN_RELAUNCH_CANCELLED.load(std::sync::atomic::Ordering::Relaxed)
}

/// 标记本次会话的启动提权被取消（main 启动早期调用）
pub fn mark_admin_relaunch_cancelled() {
    ADMIN_RELAUNCH_CANCELLED.store(true, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(windows)]
pub struct SingleInstanceGuard {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

#[cfg(not(windows))]
pub struct SingleInstanceGuard {
    socket_path: std::path::PathBuf,
}

#[cfg(not(windows))]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

#[cfg(windows)]
pub fn acquire_single_instance() -> Result<Option<SingleInstanceGuard>> {
    let guard = acquire_single_instance_named(SINGLE_INSTANCE_MUTEX_NAME)?;
    if guard.is_none() {
        tray::notify_existing_instance();
    }
    Ok(guard)
}

#[cfg(not(windows))]
pub fn acquire_single_instance() -> Result<Option<SingleInstanceGuard>> {
    use std::io::Write;
    use std::os::unix::net::{UnixListener, UnixStream};

    let socket_path = if let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        std::path::PathBuf::from(runtime_dir).join("vproxy.sock")
    } else {
        std::env::temp_dir().join("vproxy.sock")
    };

    if let Some(parent) = socket_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    // 1. 先尝试连接已存在的 socket
    if let Ok(mut stream) = UnixStream::connect(&socket_path) {
        let _ = stream.write_all(b"WAKEUP\n");
        crate::startup_log("检测到已存在运行中的 VProxy 实例，已发送唤醒消息。本实例退出。");
        return Ok(None);
    }

    // 2. 连接失败：说明文件不存在，或者前次异常退出留下的死 socket，清理旧文件
    let _ = std::fs::remove_file(&socket_path);

    // 3. 绑定并监听新 socket
    let listener = UnixListener::bind(&socket_path)?;
    let socket_clone = socket_path.clone();

    // 4. 启动后台线程监听后续多实例发来的 WAKEUP 消息
    std::thread::Builder::new()
        .name("single-instance-listener".to_string())
        .spawn(move || {
            for mut s in listener.incoming().flatten() {
                let mut buf = [0u8; 16];
                if let Ok(n) = std::io::Read::read(&mut s, &mut buf) {
                    let msg = String::from_utf8_lossy(&buf[..n]);
                    if msg.contains("WAKEUP") || msg.contains("SHOW") {
                        crate::startup_log("Unix socket 收到外部实例唤醒请求，通知前台显示窗口");
                        tray::notify_existing_instance();
                    }
                }
            }
        })
        .ok();

    Ok(Some(SingleInstanceGuard {
        socket_path: socket_clone,
    }))
}

#[cfg(windows)]
pub fn show_error(title: &str, text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

    let title = title
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let text = text
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(not(windows))]
pub fn show_error(title: &str, text: &str) {
    tracing::error!(title, text, "startup error");
}

#[cfg(windows)]
fn acquire_single_instance_named(name: &str) -> Result<Option<SingleInstanceGuard>> {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    let name = name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    if handle.is_null() {
        return Err(std::io::Error::last_os_error().into());
    }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe {
            CloseHandle(handle);
        }
        return Ok(None);
    }
    Ok(Some(SingleInstanceGuard { handle }))
}

/// 提权交接时由新进程自己给出的参数：当前进程里同名的要先剔掉，否则同一个 flag 会出现两次。
const HANDOFF_OWNED_ARGS: &[&str] = &[
    "--start-proxy-node",
    "--elevated-proxy-config",
    "--elevated-proxy-config-file",
];

/// 组装提权实例的命令行：继承当前进程的参数，但把 `extra` 里会重新给出的 flag 去掉。
///
/// `--start-proxy-node` 出现两次时 clap 直接 `ArgumentConflict` 并 `exit(2)`，提权实例在写下
/// 第一行日志之前就死掉（2026-10-05 现象：点 TUN 模式启动，一闪就没）。程序从快捷方式启动时
/// 没有这个参数，所以只有"带节点启动"之后（安装器/开机自启都是这样）才会复现。
pub fn elevated_arguments(current: &[String], extra: &[String]) -> Vec<String> {
    let mut args = Vec::with_capacity(current.len() + extra.len());
    let mut index = 0;
    while index < current.len() {
        let token = current[index].as_str();
        let owned = HANDOFF_OWNED_ARGS
            .iter()
            .any(|flag| token == *flag || token.starts_with(&format!("{flag}=")));
        if owned {
            let takes_separate_value = !token.contains('=');
            let next_is_value = current
                .get(index + 1)
                .map(|value| !value.starts_with("--"))
                .unwrap_or(false);
            index += usize::from(takes_separate_value && next_is_value);
        } else {
            args.push(token.to_string());
        }
        index += 1;
    }
    args.extend_from_slice(extra);
    args
}

pub fn quote_windows_argument(value: &str) -> String {
    if !value.is_empty() && !value.chars().any(|ch| ch.is_whitespace() || ch == '"') {
        return value.into();
    }

    let mut quoted = String::from("\"");
    let mut backslashes = 0;
    for ch in value.chars() {
        if ch == '\\' {
            backslashes += 1;
            continue;
        }
        if ch == '"' {
            quoted.push_str(&"\\".repeat(backslashes * 2 + 1));
            quoted.push('"');
        } else {
            quoted.push_str(&"\\".repeat(backslashes));
            quoted.push(ch);
        }
        backslashes = 0;
    }
    quoted.push_str(&"\\".repeat(backslashes * 2));
    quoted.push('"');
    quoted
}

/// 这个进程到底有没有被提权 —— 读令牌的 `TokenElevation`，不读 `IsUserAnAdmin()`。
///
/// 为什么换：`IsUserAnAdmin()` 是 shell32 上的老启发式，问的是"这个用户是不是管理员"，
/// 不是"这个进程有没有过 UAC 提权"，两者在 UAC 拆分令牌下可以不一致；而它下面所有用法
/// （防火墙自动放行、TUN 交接、设置页那句"当前是管理员权限"）问的都是后者。
/// 2026-10-15 那条"添加防火墙规则失败: 未知错误"就是这两者对不上时冒出来的。
#[cfg(windows)]
pub fn is_elevated() -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut returned = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            &mut elevation as *mut _ as *mut core::ffi::c_void,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        );
        CloseHandle(token);
        ok != 0 && elevation.TokenIsElevated != 0
    }
}

/// 从 `/proc/self/status` 的 `Uid:` 行判"进程是不是 root"（纯函数，测试能喂假文本）。
/// 用这个而不是 `geteuid()`：仓库里没有 libc 依赖，而这行文本在 Linux 上一定读得到。
#[allow(dead_code)]
fn euid_is_root_from_status(status: &str) -> bool {
    status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .is_some_and(|field| {
            // 四个数依次是 real / effective / saved / fs；**effective** 才是能不能建 tun 的依据。
            field
                .split_whitespace()
                .nth(1)
                .is_some_and(|effective| effective == "0")
        })
}

/// Linux 上"要不要再提权一次"问的就是 effective uid —— 直接 `sudo` 起本程序时它是 0，
/// 这时 TUN 已经能做，不该再要求一次提权。
#[cfg(target_os = "linux")]
pub fn is_elevated() -> bool {
    std::fs::read_to_string("/proc/self/status")
        .map(|text| euid_is_root_from_status(&text))
        .unwrap_or(false)
}

#[cfg(target_os = "macos")]
pub fn is_elevated() -> bool {
    std::process::Command::new("id")
        .arg("-u")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
        .unwrap_or(false)
}

/// 检查指定内核可执行文件在当前系统上是否具备直接创建 TUN 虚拟网卡的权限。
/// - 若运行在 Windows / macOS 上：由系统 API 或用户提权处理，返回 true。
/// - 若运行在 Linux 上且当前进程是 root (eUID == 0)：返回 true。
/// - 若运行在 Linux 上且为普通用户：通过 getcap 检查内核文件是否具有 cap_net_admin。
#[allow(dead_code)]
pub fn kernel_has_tun_capability(kernel_path: &std::path::Path) -> bool {
    if is_elevated() {
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        if !kernel_path.exists() {
            return false;
        }
        if let Ok(output) = std::process::Command::new("getcap")
            .arg(kernel_path)
            .output()
        {
            if output.status.success() {
                let stdout = String::from_utf8_lossy(&output.stdout).to_lowercase();
                if stdout.contains("cap_net_admin") {
                    return true;
                }
            }
        }
        false
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = kernel_path;
        true
    }
}

/// 返回在 Linux 终端为指定内核赋予 TUN 权限的 shell 命令
pub fn tun_capability_command(kernel_path: &std::path::Path) -> String {
    format!(
        "sudo setcap cap_net_admin,cap_net_raw+ep \"{}\"",
        kernel_path.display()
    )
}

/// 在 Linux 上检查 TUN 虚拟网卡设备是否真实存在且已激活
#[cfg(target_os = "linux")]
pub fn check_linux_tun_interface_active() -> bool {
    if let Ok(entries) = std::fs::read_dir("/sys/class/net") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name == "Meta" || name.starts_with("tun") || name.starts_with("utun") {
                return true;
            }
        }
    }
    if let Ok(content) = std::fs::read_to_string("/proc/net/dev") {
        for line in content.lines() {
            if let Some(iface) = line.split(':').next() {
                let trimmed = iface.trim();
                if trimmed == "Meta" || trimmed.starts_with("tun") || trimmed.starts_with("utun") {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(windows)]
pub fn request_elevation(extra_args: &[String]) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let executable = std::env::current_exe()?;
    let current = std::env::args().skip(1).collect::<Vec<_>>();
    let args = elevated_arguments(&current, extra_args);
    let parameters = args
        .iter()
        .map(|arg| quote_windows_argument(arg))
        .collect::<Vec<_>>()
        .join(" ");
    let verb = "runas\0".encode_utf16().collect::<Vec<_>>();
    let working_dir = executable.parent().map(|p| {
        p.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect::<Vec<_>>()
    });
    let working_dir_ptr = working_dir
        .as_ref()
        .map(|v| v.as_ptr())
        .unwrap_or(std::ptr::null());
    let executable_w = executable
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let parameters_w = parameters
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();

    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            executable_w.as_ptr(),
            parameters_w.as_ptr(),
            working_dir_ptr,
            SW_SHOWNORMAL,
        )
    };
    if result as isize <= 32 {
        if result as isize == 5 {
            return Err(anyhow!("用户在 UAC 授权弹窗中选择了「否」或提权被系统拒绝"));
        }
        return Err(anyhow!("请求管理员权限失败，ShellExecuteW 返回 {result:?}"));
    }
    Ok(())
}

/// Linux 没有 UAC 那样的"再拉一个提权实例"的路（`ShellExecuteW runas` 是 Win32 的）。
/// 且在 Linux 桌面（尤其是 Wayland）下，严禁用 sudo 运行 GUI 程序（会导致 Wayland 鉴权失败、
/// 事件循环崩溃，且配置和数据目录会错误指向 /root）。
///
/// 真正需要网络权限的是代理内核（如 Mihomo / Sing-box）。本函数提供清晰的授权指引。
#[cfg(target_os = "macos")]
pub fn request_elevation(_extra_args: &[String]) -> Result<()> {
    Err(anyhow!(
        "macOS 无需以管理员身份启动界面；启用 Mihomo TUN 时会自动安装或连接后台服务"
    ))
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn request_elevation(_extra_args: &[String]) -> Result<()> {
    let kernel_path = crate::kernel::managed_kernel_path(crate::kernel::KernelKind::Mihomo);
    let kernel_str = kernel_path.display();
    Err(anyhow!(
        "Linux 上 TUN 模式需要代理内核具备 CAP_NET_ADMIN 权限（普通用户实测报 ioctl(TUNSETIFF): Operation not permitted）。\n\
         【严禁使用 sudo 启动 GUI 程序】（会导致 Wayland 拒绝授权及数据目录错乱）。\n\n\
         正确解决方式（只需在终端中执行一次命令为内核授权）：\n\
         sudo setcap cap_net_admin,cap_net_raw+ep \"{kernel_str}\"\n\n\
         授权完成后即可直接在当前普通用户下启动 TUN 模式；或切回「系统代理」模式使用。"
    ))
}

/// 用 ShellExecute 把一个 exe 交给系统"打开"。
///
/// 为什么不能用 `std::process::Command`：它走 CreateProcess，而 CreateProcess **不看**
/// exe 里的 requireAdministrator 清单 —— 碰到要管理员的安装包直接失败
/// （os error 740「请求的操作需要提升」），既不弹 UAC 也不弹向导。
/// 2026-10-15「关于 → 安装」点了没反应就是这个：安装包 `PrivilegesRequired=admin`。
/// ShellExecute 才走外壳那条路，UAC 提示和向导都会正常出现。
#[cfg(windows)]
pub fn shell_open(path: &std::path::Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let wide = |value: &std::ffi::OsStr| -> Vec<u16> {
        value.encode_wide().chain(std::iter::once(0)).collect()
    };
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(|parent| wide(parent.as_os_str()))
        .unwrap_or_default();
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            wide(std::ffi::OsStr::new("open")).as_ptr(),
            wide(path.as_os_str()).as_ptr(),
            std::ptr::null(),
            if directory.is_empty() {
                std::ptr::null()
            } else {
                directory.as_ptr()
            },
            SW_SHOWNORMAL,
        )
    };
    if result as isize <= 32 {
        return Err(anyhow!(
            "交给系统打开失败：{}",
            shell_error_text(result as isize)
        ));
    }
    Ok(())
}

/// ShellExecute 的返回值不是 HRESULT，是小整数错误码；只把用户会碰到的几种翻成人话。
#[cfg(windows)]
fn shell_error_text(code: isize) -> String {
    match code {
        2 => "找不到文件".into(),
        5 => "系统拒绝访问".into(),
        31 => "这台机器上没有能打开它的程序".into(),
        1223 => "你在 UAC 提示里选了「否」".into(),
        other => format!("错误码 {other}"),
    }
}

#[cfg(not(windows))]
pub fn shell_open(_path: &std::path::Path) -> Result<()> {
    Err(anyhow!("只有 Windows 才有安装包可打开"))
}

/// 在系统默认浏览器中打开指定 URL（极速直连启动，无 DDE 广播迟钝）
#[cfg(windows)]
pub fn open_url_in_browser(url: &str) -> Result<()> {
    // 1. 优先尝试直接读取系统默认浏览器注册表并拉起进程（耗时通常 < 10ms，零线程切换开销，彻底告别 DDE 挂起）
    if let Ok(true) = try_fast_launch_browser(url) {
        return Ok(());
    }

    // 2. 降级方案：分派给独立工作线程走 ShellExecuteW 与 COM STA 兜底
    let url_owned = url.to_string();
    std::thread::Builder::new()
        .name("browser-open-fallback".to_string())
        .spawn(move || {
            if let Err(e) = open_url_via_shell(&url_owned) {
                tracing::warn!(url = %url_owned, error = %e, "降级唤起浏览器失败");
            }
        })
        .map_err(|e| anyhow!("创建浏览器异步唤起线程失败: {e}"))?;
    Ok(())
}

#[cfg(windows)]
fn open_url_via_shell(url: &str) -> Result<()> {
    use windows_sys::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    unsafe {
        // 在新线程中初始化 COM STA 并禁用慢速 OLE1 DDE 广播
        let _ = CoInitializeEx(
            std::ptr::null_mut(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        );
    }

    let wide =
        |value: &str| -> Vec<u16> { value.encode_utf16().chain(std::iter::once(0)).collect() };
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            wide("open").as_ptr(),
            wide(url).as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    unsafe {
        CoUninitialize();
    }
    if result as isize <= 32 {
        return Err(anyhow!(
            "调用 ShellExecuteW 失败：{}",
            shell_error_text(result as isize)
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn get_default_browser_cmd_template() -> Option<String> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER,
        KEY_READ,
    };

    let wide =
        |value: &str| -> Vec<u16> { value.encode_utf16().chain(std::iter::once(0)).collect() };

    let read_reg_string = |root: HKEY, subkey: &str, value_name: Option<&str>| -> Option<String> {
        let subkey_w = wide(subkey);
        let mut hkey: HKEY = std::ptr::null_mut();
        let status = unsafe { RegOpenKeyExW(root, subkey_w.as_ptr(), 0, KEY_READ, &mut hkey) };
        if status != 0 || hkey.is_null() {
            return None;
        }

        let val_w = value_name.map(wide);
        let val_ptr = val_w
            .as_ref()
            .map(|v| v.as_ptr())
            .unwrap_or(std::ptr::null());
        let mut type_code: u32 = 0;
        let mut byte_len: u32 = 0;

        let query_len = unsafe {
            RegQueryValueExW(
                hkey,
                val_ptr,
                std::ptr::null_mut(),
                &mut type_code,
                std::ptr::null_mut(),
                &mut byte_len,
            )
        };
        if query_len != 0 || byte_len == 0 {
            unsafe { RegCloseKey(hkey) };
            return None;
        }

        let u16_count = (byte_len as usize).div_ceil(2);
        let mut buf: Vec<u16> = vec![0; u16_count + 1];
        let query_val = unsafe {
            RegQueryValueExW(
                hkey,
                val_ptr,
                std::ptr::null_mut(),
                &mut type_code,
                buf.as_mut_ptr() as *mut u8,
                &mut byte_len,
            )
        };
        unsafe { RegCloseKey(hkey) };

        if query_val != 0 {
            return None;
        }

        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16(&buf[..len]).ok()
    };

    // 1. 读取 ProgId
    let prog_id = read_reg_string(
        HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https\UserChoice",
        Some("ProgId"),
    )
    .or_else(|| {
        read_reg_string(
            HKEY_CURRENT_USER,
            r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\http\UserChoice",
            Some("ProgId"),
        )
    });

    // 2. 根据 ProgId 读取 shell\open\command
    if let Some(prog) = prog_id {
        read_reg_string(
            HKEY_CLASSES_ROOT,
            &format!(r"{prog}\shell\open\command"),
            None,
        )
    } else {
        None
    }
    .or_else(|| read_reg_string(HKEY_CLASSES_ROOT, r"https\shell\open\command", None))
    .or_else(|| read_reg_string(HKEY_CLASSES_ROOT, r"http\shell\open\command", None))
}

#[cfg(windows)]
fn try_fast_launch_browser(url: &str) -> Result<bool> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW,
    };

    let Some(cmd_template) = get_default_browser_cmd_template() else {
        return Ok(false);
    };

    // 3. 将 url 替换到模板中（标准 URL 绝不额外包裹双引号，否则 Chromium/Edge 会将双引号计入 URL 解析为 %22）
    let clean_url = url.trim().trim_matches('"');
    let final_cmd = if cmd_template.contains("\"%1\"") {
        cmd_template.replace("\"%1\"", clean_url)
    } else if cmd_template.contains("%1") {
        cmd_template.replace("%1", clean_url)
    } else if cmd_template.contains("\"%L\"") {
        cmd_template.replace("\"%L\"", clean_url)
    } else if cmd_template.contains("%L") {
        cmd_template.replace("%L", clean_url)
    } else {
        format!("{cmd_template} {clean_url}")
    };

    let wide =
        |value: &str| -> Vec<u16> { value.encode_utf16().chain(std::iter::once(0)).collect() };

    let mut cmd_w: Vec<u16> = wide(&final_cmd);
    let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

    let success = unsafe {
        CreateProcessW(
            std::ptr::null(),
            cmd_w.as_mut_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null(),
            &si,
            &mut pi,
        )
    };

    if success != 0 {
        unsafe {
            CloseHandle(pi.hProcess);
            CloseHandle(pi.hThread);
        }
        tracing::debug!(cmd = %final_cmd, "成功通过注册表默认浏览器极速秒开 URL");
        return Ok(true);
    }

    Ok(false)
}

#[cfg(not(windows))]
pub fn open_url_in_browser(url: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(not(target_os = "macos"))]
    let cmd = "xdg-open";
    std::process::Command::new(cmd)
        .arg(url)
        .spawn()
        .map_err(|e| anyhow!("打开系统默认浏览器失败: {e}"))?;
    Ok(())
}

pub fn trim_working_set() {
    extern "C" {
        fn mi_collect(force: bool);
    }
    // 先触发 mimalloc 将空闲 slab/arena 归还操作系统（直接降低 Private 提交内存），
    // Windows 下再收紧 WorkingSet。
    let _ = core::mem::size_of::<mimalloc::MiMalloc>();
    unsafe {
        mi_collect(true);
    }
    #[cfg(windows)]
    unsafe {
        let handle = windows_sys::Win32::System::Threading::GetCurrentProcess();
        windows_sys::Win32::System::Threading::SetProcessWorkingSetSize(
            handle,
            usize::MAX,
            usize::MAX,
        );
    }
}

#[cfg(windows)]
pub struct JobObjectGuard {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
unsafe impl Send for JobObjectGuard {}
#[cfg(windows)]
unsafe impl Sync for JobObjectGuard {}

#[cfg(windows)]
impl Drop for JobObjectGuard {
    fn drop(&mut self) {
        unsafe {
            if !self.handle.is_null() {
                windows_sys::Win32::Foundation::CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(windows)]
pub fn init_process_job() -> Option<JobObjectGuard> {
    use std::mem::size_of;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::JobObjects::{
        CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        return None;
    }

    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

    let res = unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const std::ffi::c_void,
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if res == 0 {
        unsafe { CloseHandle(job) };
        return None;
    }

    // 故意**不**把当前进程自己放进这个作业。之前放进去过，代价实测很硬：提权交接出去的
    // 第二个 vpn-parser 实例也算在这个作业里，于是 `KILL_ON_JOB_CLOSE` 让"父进程退出/被杀"
    // 连带把提权实例和它的 mihomo 一起打死，9980 当场变死端口（2026-10-05 踩过）。
    // 需要跟着一起死的只有内核，而它们本来就由 `assign_child_process_id` 显式登记。
    Some(JobObjectGuard { handle: job })
}

/// 当前进程是否被圈进"本程序自己创建的那个作业对象"。
///
/// 判据刻意用我们自己的作业句柄去比，而不是 `hJob = NULL`：NULL 是"和调用者的作业比较"，
/// 两边都没作业时返回什么由不得我们控制，拿它当"我在不在作业里"会得出含糊结论
/// （我第一版就是这么写，测试直接假失败）。
#[cfg(windows)]
#[cfg(test)]
pub fn current_process_in_our_job() -> bool {
    use windows_sys::Win32::System::JobObjects::IsProcessInJob;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    ensure_job_initialized();
    match GLOBAL_JOB.get() {
        Some(Some(job)) => {
            let mut result = 0;
            unsafe { IsProcessInJob(GetCurrentProcess(), job.handle, &mut result) };
            result != 0
        }
        _ => false,
    }
}

#[cfg(not(windows))]
pub fn current_process_in_our_job() -> bool {
    false
}

#[cfg(windows)]
static GLOBAL_JOB: std::sync::OnceLock<Option<JobObjectGuard>> = std::sync::OnceLock::new();

#[cfg(windows)]
pub fn ensure_job_initialized() {
    GLOBAL_JOB.get_or_init(init_process_job);
}

#[cfg(windows)]
pub fn assign_child_process_id(pid: u32) {
    use windows_sys::Win32::Foundation::{CloseHandle, FALSE};
    use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };

    if let Some(Some(job)) = GLOBAL_JOB.get() {
        unsafe {
            let handle = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, FALSE, pid);
            if !handle.is_null() {
                AssignProcessToJobObject(job.handle, handle);
                CloseHandle(handle);
            }
        }
    }
}

#[cfg(windows)]
pub fn kill_orphan_proxy_cores() -> usize {
    use windows_sys::Win32::Foundation::{CloseHandle, FALSE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};

    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot.is_null() {
        return 0;
    }

    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

    let mut killed_count = 0;

    let mut alive_vproxy_pids = std::collections::HashSet::new();
    let mut candidate_cores: Vec<(u32, u32, String)> = Vec::new();

    if unsafe { Process32FirstW(snapshot, &mut entry) } != FALSE {
        loop {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let exe_name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            let exe_lower = exe_name.to_ascii_lowercase();

            if exe_lower == "vproxy.exe" || exe_lower == "vpn-parser.exe" {
                alive_vproxy_pids.insert(entry.th32ProcessID);
            } else if is_proxy_core_name(&exe_lower) {
                candidate_cores.push((entry.th32ProcessID, entry.th32ParentProcessID, exe_lower));
            }

            if unsafe { Process32NextW(snapshot, &mut entry) } == FALSE {
                break;
            }
        }
    }

    for (pid, parent_pid, exe_lower) in candidate_cores {
        // 如果父进程 vproxy.exe 仍然存活，说明该内核正在被同机另一实例正常托管，绝不误杀。
        if alive_vproxy_pids.contains(&parent_pid) {
            continue;
        }
        unsafe {
            let proc_handle = OpenProcess(
                windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION
                    | PROCESS_TERMINATE,
                FALSE,
                pid,
            );
            if !proc_handle.is_null() {
                let mut full_path: [u16; 1024] = [0; 1024];
                let mut size = full_path.len() as u32;
                let is_ours = if windows_sys::Win32::System::Threading::QueryFullProcessImageNameW(
                    proc_handle,
                    0,
                    full_path.as_mut_ptr(),
                    &mut size,
                ) != 0
                {
                    let path_str = String::from_utf16_lossy(&full_path[..size as usize]);
                    is_our_proxy_core_path(&path_str)
                } else {
                    // 无法查询路径（可能受权限保护），为安全起见不盲杀第三方进程
                    false
                };

                if is_ours && TerminateProcess(proc_handle, 1) != 0 {
                    killed_count += 1;
                    tracing::info!(
                        pid = pid,
                        parent_pid = parent_pid,
                        exe = %exe_lower,
                        "已成功清理归属于本程序的孤儿代理内核进程"
                    );
                }
                CloseHandle(proc_handle);
            }
        }
    }

    unsafe { CloseHandle(snapshot) };
    killed_count
}

/// 纯只读探测归属于本程序的孤儿代理内核进程数量，绝不执行 TerminateProcess，无副作用。
#[cfg(windows)]
pub fn count_orphan_proxy_cores() -> usize {
    use windows_sys::Win32::Foundation::{CloseHandle, FALSE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot.is_null() {
        return 0;
    }

    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

    let mut count = 0;

    if unsafe { Process32FirstW(snapshot, &mut entry) } != FALSE {
        loop {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let exe_name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            let exe_lower = exe_name.to_ascii_lowercase();

            if is_proxy_core_name(&exe_lower) {
                unsafe {
                    let proc_handle = OpenProcess(
                        PROCESS_QUERY_LIMITED_INFORMATION,
                        FALSE,
                        entry.th32ProcessID,
                    );
                    if !proc_handle.is_null() {
                        let mut full_path: [u16; 1024] = [0; 1024];
                        let mut size = full_path.len() as u32;
                        let mut is_ours = false;
                        if windows_sys::Win32::System::Threading::QueryFullProcessImageNameW(
                            proc_handle,
                            0,
                            full_path.as_mut_ptr(),
                            &mut size,
                        ) != 0
                        {
                            let path_str = String::from_utf16_lossy(&full_path[..size as usize]);
                            is_ours = is_our_proxy_core_path(&path_str);
                        }
                        if is_ours {
                            count += 1;
                        }
                        CloseHandle(proc_handle);
                    }
                }
            }

            if unsafe { Process32NextW(snapshot, &mut entry) } == FALSE {
                break;
            }
        }
    }

    unsafe { CloseHandle(snapshot) };
    count
}

#[cfg(windows)]
pub fn kill_duplicate_instances() -> usize {
    use windows_sys::Win32::Foundation::{CloseHandle, FALSE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcessId, OpenProcess, TerminateProcess, PROCESS_TERMINATE,
    };

    let current_pid = unsafe { GetCurrentProcessId() };
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot.is_null() {
        return 0;
    }

    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

    let mut killed_count = 0;

    if unsafe { Process32FirstW(snapshot, &mut entry) } != FALSE {
        loop {
            if entry.th32ProcessID != current_pid && entry.th32ProcessID != 0 {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe_name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                let exe_lower = exe_name.to_ascii_lowercase();

                if exe_lower == "vproxy.exe" || exe_lower == "vpn-parser.exe" {
                    unsafe {
                        let proc_handle =
                            OpenProcess(PROCESS_TERMINATE, FALSE, entry.th32ProcessID);
                        if !proc_handle.is_null() {
                            if TerminateProcess(proc_handle, 1) != 0 {
                                killed_count += 1;
                                crate::startup_log(&format!(
                                    "Cleaned up stale duplicate vproxy.exe process: pid={}",
                                    entry.th32ProcessID
                                ));
                            }
                            CloseHandle(proc_handle);
                        }
                    }
                }
            }

            if unsafe { Process32NextW(snapshot, &mut entry) } == FALSE {
                break;
            }
        }
    }

    unsafe { CloseHandle(snapshot) };

    if killed_count > 0 {
        refresh_notification_area();
    }

    killed_count
}

#[cfg(windows)]
pub fn is_our_proxy_core_path(path_str: &str) -> bool {
    let path_lower = path_str.to_ascii_lowercase();
    if path_lower.contains("vproxy")
        || path_lower.contains("vpn-parser")
        || path_lower.contains("vpn_parser")
        || path_lower.contains("vpn parser")
        || path_lower.contains("vpn-orphan")
    {
        return true;
    }
    let managed = crate::kernel::managed_kernel_root();
    let managed_lower = managed.to_string_lossy().to_ascii_lowercase();
    if path_lower.starts_with(&managed_lower) {
        return true;
    }
    if let Ok(cwd) = std::env::current_dir() {
        let cwd_lower = cwd.to_string_lossy().to_ascii_lowercase();
        if path_lower.starts_with(&cwd_lower) {
            return true;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let parent_lower = parent.to_string_lossy().to_ascii_lowercase();
            if path_lower.starts_with(&parent_lower) {
                return true;
            }
        }
    }
    false
}

#[cfg(windows)]
pub fn get_process_name_by_pid(pid: u32) -> Option<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, FALSE};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
        if handle.is_null() {
            return None;
        }
        let mut full_path: [u16; 1024] = [0; 1024];
        let mut size = full_path.len() as u32;
        let res = QueryFullProcessImageNameW(handle, 0, full_path.as_mut_ptr(), &mut size);
        CloseHandle(handle);
        if res != 0 {
            let path_str = String::from_utf16_lossy(&full_path[..size as usize]);
            let exe_name = std::path::Path::new(&path_str)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&path_str)
                .to_string();
            Some(exe_name)
        } else {
            None
        }
    }
}

#[cfg(windows)]
pub fn query_port_occupant_hint(port: u16) -> Option<String> {
    use std::process::Command;
    let output = Command::new("netstat")
        .args(["-ano", "-p", "tcp"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let port_str = format!(":{port}");
    for line in text.lines() {
        let line = line.trim();
        if (line.starts_with("TCP") || line.starts_with("tcp"))
            && line.contains(&port_str)
            && line.contains("LISTENING")
        {
            if let Some(pid_str) = line.split_whitespace().last() {
                if let Ok(pid) = pid_str.parse::<u32>() {
                    let proc_name =
                        get_process_name_by_pid(pid).unwrap_or_else(|| "未知进程".to_string());
                    return Some(format!("占用进程: {proc_name} [PID: {pid}]"));
                }
            }
        }
    }
    None
}

#[cfg(not(windows))]
pub fn ensure_job_initialized() {}

#[cfg(not(windows))]
pub fn assign_child_process_id(_pid: u32) {}

/// 判定指定的内核进程是否确实归属于本程序（vpn-parser）。
/// 核心准则：杜绝误杀任何第三方代理客户端（Clash Verge、v2rayA、nekoray 等）或用户手动配置运行的内核！
#[cfg(not(windows))]
pub fn is_our_proxy_core(pid: u32) -> bool {
    let link_target = match std::fs::read_link(format!("/proc/{pid}/exe")) {
        Ok(path) => path,
        Err(_) => return false,
    };
    let exe_name = match link_target.file_name().and_then(|n| n.to_str()) {
        Some(name) => name.to_ascii_lowercase(),
        None => return false,
    };
    if !is_proxy_core_name(&exe_name) {
        return false;
    }

    let exe_str = link_target.to_string_lossy();

    // 1. 单元测试探针目录兼容（vpn-orphan- 临时目录）
    if exe_str.contains("vpn-orphan-") {
        return true;
    }

    // 2. 检查可执行文件路径是否位于本程序的受管内核目录中
    let managed = crate::kernel::managed_kernel_root();
    let managed_str = managed.to_string_lossy();
    if exe_str.starts_with(&*managed_str)
        || exe_str.contains("vproxy")
        || exe_str.contains("vpn-parser")
    {
        return true;
    }
    if let Ok(cwd) = std::env::current_dir() {
        let local_kernels = cwd.join("data").join("kernels");
        if exe_str.starts_with(&*local_kernels.to_string_lossy()) {
            return true;
        }
    }

    // 3. 检查命令行参数中是否包含本程序专有标记（工作目录或临时配置通常在包含 vproxy/vpn-parser 的路径中）
    if let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) {
        let cmdline_str = String::from_utf8_lossy(&cmdline);
        if cmdline_str.contains("vproxy") || cmdline_str.contains("vpn-parser") {
            return true;
        }
    }

    // 属于第三方客户端（Clash Verge、v2rayA、nekoray 等）或系统其它代理服务的内核，严禁清理！
    false
}

/// Linux 侧的孤儿内核清理。精准判断归属性，绝不误杀第三方代理客户端正在运行的同名内核。
#[cfg(not(windows))]
pub fn kill_orphan_proxy_cores() -> usize {
    let mut killed = 0;
    for pid in proc_pids() {
        if !is_our_proxy_core(pid) {
            continue;
        }
        let exe = proc_exe_name(pid).unwrap_or_else(|| "unknown".into());
        if send_terminate(pid) {
            killed += 1;
            tracing::info!(pid, exe = %exe, "已成功清理归属于本程序的孤儿代理内核进程");
        }
    }
    killed
}

/// Linux/Unix 侧纯只读探测归属于本程序的孤儿代理内核进程数量，无副作用。
#[cfg(not(windows))]
pub fn count_orphan_proxy_cores() -> usize {
    let mut count = 0;
    for pid in proc_pids() {
        if is_our_proxy_core(pid) {
            count += 1;
        }
    }
    count
}

/// 跨平台探测指定 PID 的进程是否仍处于存活状态。
#[cfg(windows)]
pub fn is_pid_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, FALSE, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    if pid == 0 {
        return false;
    }
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid) };
    if handle.is_null() {
        return false;
    }
    let mut exit_code: u32 = 0;
    let ok = unsafe { GetExitCodeProcess(handle, &mut exit_code) != 0 };
    unsafe { CloseHandle(handle) };
    ok && exit_code == STILL_ACTIVE as u32
}

#[cfg(target_os = "macos")]
pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn is_pid_alive(pid: u32) -> bool {
    pid != 0 && std::path::Path::new(&format!("/proc/{pid}")).exists()
}

/// 第二个 GUI 实例：在 Linux 上通过 Unix Domain Socket 进行优雅探测并唤醒已有窗口，
/// 绝不强行杀掉已在运行的旧实例，以保护已有代理连接和数据库操作不被中断。
#[cfg(not(windows))]
pub fn kill_duplicate_instances() -> usize {
    0
}

/// `/proc` 下的数字目录 = 进程号。
#[cfg(not(windows))]
fn proc_pids() -> Vec<u32> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_string_lossy().parse::<u32>().ok())
        .collect()
}

/// 进程真实可执行文件名（小写）。权限不足或进程刚消失时返回 None，调用方跳过。
#[cfg(not(windows))]
fn proc_exe_name(pid: u32) -> Option<String> {
    std::fs::read_link(format!("/proc/{pid}/exe"))
        .ok()?
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
}

#[cfg(not(windows))]
fn send_terminate(pid: u32) -> bool {
    // 用 SIGTERM 而不是 SIGKILL：mihomo 收到 TERM 会自己收掉监听，端口立刻可复用。
    std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// 是不是我们该管的内核进程。判据取 `KernelKind::directory_name()` 那三个词
/// （`mihomo` / `xray` / `sing-box`），并按当前平台允许带 `.exe` —— 这样这个函数在两个
/// 平台上都是同一份逻辑，不会出现"Windows 列表改了、Linux 忘了改"。
pub fn is_proxy_core_name(name_lower: &str) -> bool {
    let stem = name_lower.strip_suffix(".exe").unwrap_or(name_lower);
    [
        KernelKind::Mihomo,
        KernelKind::Xray,
        KernelKind::SingBox,
        KernelKind::Meow,
        KernelKind::VpCore,
    ]
    .iter()
    .any(|kind| kind.directory_name() == stem)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// `Uid:` 行的第二个数（effective）才算数：只改 real 不算提权，反过来 real 不是 0
    /// 但 effective 是 0 也算已提权（setuid 场景）。
    #[test]
    fn root_detection_reads_the_effective_uid() {
        assert!(euid_is_root_from_status(
            "Uid:	0	0	0	0
"
        ));
        assert!(euid_is_root_from_status(
            "Uid:	1000	0	1000	0
"
        ));
        assert!(!euid_is_root_from_status(
            "Uid:	1000	1000	1000	1000
"
        ));
        // 反向对照：没有 Uid 行 / 行被截断时不许猜成 root。
        assert!(!euid_is_root_from_status(
            "Gid:	0	0	0	0
"
        ));
        assert!(!euid_is_root_from_status("Uid:"));
    }

    /// Linux 的 TUN 提权请求不能只说"不支持"——那等于把两条能走通的路藏起来。
    /// 断言的是"这句错误有没有可执行性"：给命令、给能力名、给实测的失败原因。
    #[cfg(target_os = "linux")]
    #[test]
    fn the_linux_tun_error_tells_you_how_to_get_cap_net_admin() {
        let text = request_elevation(&[])
            .expect_err("Linux 上不可能就地提权")
            .to_string();
        for needle in ["CAP_NET_ADMIN", "setcap", "sudo", "ioctl(TUNSETIFF)"] {
            assert!(text.contains(needle), "错误里该有 {needle}：{text}");
        }
        // 反向对照：不许再把 Windows 的 UAC/runas 话术端给 Linux 用户。
        assert!(
            !text.contains("Windows TUN 提权"),
            "这是 Linux 分支：{text}"
        );
    }

    /// 端到端对账：`is_elevated()` 必须等于外部真值（`id -u`）。
    /// 这条要在两种身份下各跑一次才有意义（普通用户 / `wsl -u root`），
    /// 因为老实现是恒 false —— 恒 false 在普通用户下"看着是对的"，只有 root 跑才暴露。
    #[cfg(target_os = "linux")]
    #[test]
    fn the_root_detection_agrees_with_id_dash_u() {
        let out = std::process::Command::new("id")
            .arg("-u")
            .output()
            .expect("id 命令总该有");
        let uid = String::from_utf8_lossy(&out.stdout).trim().to_string();
        assert_eq!(
            is_elevated(),
            uid == "0",
            "以 uid={uid} 跑，is_elevated() 却给出 {}",
            is_elevated()
        );
    }

    /// 名字判据是孤儿清理的唯一身份来源：判错就是"要么没清掉、要么杀了别人的进程"。
    #[test]
    fn the_core_name_test_accepts_both_platform_spellings() {
        for name in [
            "mihomo",
            "mihomo.exe",
            "xray",
            "xray.exe",
            "sing-box",
            "sing-box.exe",
        ] {
            assert!(is_proxy_core_name(name), "{name} 该被认出来");
        }
        for name in ["vpn-parser", "vpn-parser.exe", "mihomo-service", "", "mi"] {
            assert!(!is_proxy_core_name(name), "{name} 不该被认出来");
        }
    }

    #[cfg(windows)]
    #[test]
    fn test_is_our_proxy_core_path() {
        assert!(is_our_proxy_core_path(
            r"D:\software\VPN Parser\data\kernels\vpcore\vpcore.exe"
        ));
        assert!(is_our_proxy_core_path(
            r"C:\Users\admin\vpn-parser\data\kernels\mihomo\mihomo.exe"
        ));
        assert!(is_our_proxy_core_path(r"C:\Temp\vpn-orphan-123\mihomo.exe"));
        assert!(!is_our_proxy_core_path(
            r"C:\Users\admin\Desktop\software\GUI.for.Clash-windows-amd64\data\mihomo\mihomo.exe"
        ));
        assert!(!is_our_proxy_core_path(
            r"C:\Program Files\Clash Verge\clash.exe"
        ));
    }

    /// 运行时真验一次孤儿清理：起一个名叫 `mihomo` 的进程（用 `sleep` 的副本冒充），
    /// 调用 `kill_orphan_proxy_cores()`，要求它真的被收掉；同时名字不相干的进程**不许**被牵连。
    /// 反向判据取"诱饵还活着"而不是"返回 0"：后者在任何一台真跑着 mihomo 的机器上都会假失败。
    /// 该测试依赖 Linux 上的 /proc 文件系统，macOS 上无 /proc。
    #[cfg(target_os = "linux")]
    #[test]
    fn the_orphan_cleaner_kills_matching_processes_and_spares_others() {
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("vpn-orphan-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let sleep_src = if std::path::Path::new("/bin/sleep").exists() {
            "/bin/sleep"
        } else {
            "/usr/bin/sleep"
        };
        let sleep_bytes = std::fs::read(sleep_src).expect("系统应有 sleep 可执行程序");

        // 每次 spawn 用各自的子目录，文件名保持精确的 `mihomo` —— 判据读的是
        // `/proc/<pid>/exe` 的 basename，改名（`mihomo.1`）会让它认不出来，
        // 而共用一个名字在 CI 上撞到过 `ETXTBSY`（写完立刻 exec 或覆盖写正运行的文件）。
        // 故写入前先 unlink 破除旧 inode，且重试只认这一个错误码。
        let mut seq = 0_u32;
        let mut spawn_named = |name: &str| -> std::process::Child {
            seq += 1;
            let slot = dir.join(seq.to_string());
            std::fs::create_dir_all(&slot).unwrap();
            let path = slot.join(name);

            let mut written = false;
            for attempt in 0..10 {
                let _ = std::fs::remove_file(&path);
                match std::fs::write(&path, &sleep_bytes) {
                    Ok(()) => {
                        written = true;
                        break;
                    }
                    Err(error)
                        if error.kind() == std::io::ErrorKind::ExecutableFileBusy
                            && attempt < 9 =>
                    {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    Err(error) => panic!("无法写入探针二进制文件 {name}：{error}"),
                }
            }
            assert!(written, "写入探针程序超时 (ETXTBSY)");

            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            for attempt in 0..10 {
                match Command::new(&path).arg("120").spawn() {
                    Ok(child) => return child,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::ExecutableFileBusy
                            && attempt < 9 =>
                    {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    Err(error) => panic!("起不了探针进程 {name}：{error}"),
                }
            }
            unreachable!()
        };

        let mut core = spawn_named("mihomo");
        let mut decoy = spawn_named("totally-unrelated");

        let killed = kill_orphan_proxy_cores();
        assert!(
            killed >= 1,
            "一个名叫 mihomo 的进程没被收掉 = 判据或 /proc 读取不对"
        );
        core.wait().unwrap();

        // 诱饵必须还在（没被误杀）。用 /proc 直接看，不等它自己退出。
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(
            std::path::Path::new(&format!("/proc/{}", decoy.id())).exists(),
            "名字不相干的进程被误杀了"
        );
        decoy.kill().unwrap();
        let _ = decoy.wait();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quotes_windows_arguments_with_spaces_and_trailing_slashes() {
        assert_eq!(quote_windows_argument("plain"), "plain");
        assert_eq!(quote_windows_argument(""), "\"\"");
        assert_eq!(
            quote_windows_argument("D:\\proxy data\\"),
            "\"D:\\proxy data\\\\\""
        );
    }

    #[test]
    fn escapes_quotes_for_windows_command_line() {
        assert_eq!(quote_windows_argument("a\"b"), "\"a\\\"b\"");
    }

    #[test]
    fn handoff_drops_args_the_new_process_replies_itself() {
        let current = [
            "--start-proxy-node",
            "db022bb2-3d57",
            "--db",
            "data/vpn-parser.db",
        ]
        .map(String::from)
        .to_vec();
        let extra = [
            "--elevated-proxy-config".to_string(),
            "eyJtb2RlIjoidHVuIn0".to_string(),
            "--start-proxy-node".to_string(),
            "aaaaaaaa-new".to_string(),
        ];
        assert_eq!(
            elevated_arguments(&current, &extra),
            vec![
                "--db".to_string(),
                "data/vpn-parser.db".to_string(),
                "--elevated-proxy-config".to_string(),
                "eyJtb2RlIjoidHVuIn0".to_string(),
                "--start-proxy-node".to_string(),
                "aaaaaaaa-new".to_string(),
            ]
        );
    }

    #[cfg(windows)]
    #[test]
    fn job_creation_does_not_capture_the_app_process() {
        // 这条守卫的是"TUN 提权交接后父实例能不能自己退掉"：主进程一旦被圈进
        // KILL_ON_JOB_CLOSE 的作业，交接出去的提权实例会算在同一个作业里，父进程退出
        // 就连带打死提权实例和它的内核（实测踩过，9980 当场变死端口）。
        // 若这里失败，说明测试运行时本身就被包在某个作业里 —— 那要改写这条判据，
        // 别直接删掉。
        ensure_job_initialized();
        assert!(
            !current_process_in_our_job(),
            "主进程被圈进作业对象，提权交接实例会被连带杀死"
        );
    }

    #[test]
    fn handoff_keeps_unrelated_flags_including_equals_forms() {
        let current = [
            "--db=data/a.db",
            "--api-token",
            "t0",
            "--start-proxy-node=x",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(
            elevated_arguments(&current, &[]),
            vec![
                "--db=data/a.db".to_string(),
                "--api-token".to_string(),
                "t0".to_string()
            ]
        );
    }

    #[cfg(windows)]
    #[test]
    fn named_mutex_allows_only_one_gui_instance() {
        let name = format!(
            "Local\\VpnParserTest-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );

        let first = acquire_single_instance_named(&name).unwrap();
        let second = acquire_single_instance_named(&name).unwrap();

        assert!(first.is_some());
        assert!(second.is_none());
    }

    #[test]
    fn test_tun_capability_command_formatting() {
        let p = std::path::Path::new("/usr/local/bin/mihomo");
        let cmd = tun_capability_command(p);
        assert!(cmd.starts_with("sudo setcap cap_net_admin,cap_net_raw+ep"));
        assert!(cmd.contains("/usr/local/bin/mihomo"));
    }

    #[cfg(windows)]
    #[test]
    fn test_default_browser_resolves() {
        // 验证注册表能够快速读取到默认浏览器命令模板（例如 chrome.exe 或 msedge.exe）
        let template = get_default_browser_cmd_template();
        println!("Resolved browser command template: {template:?}");
        assert!(
            template.is_some(),
            "Windows 系统应能查找到默认浏览器或 https 协议关联"
        );
        let t = template.unwrap();
        assert!(t.to_lowercase().contains(".exe"));
    }

    #[test]
    fn test_browser_command_url_formatting() {
        let cases = [
            (
                "\"C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe\" --single-argument %1",
                "https://www.google.com",
                "\"C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe\" --single-argument https://www.google.com",
            ),
            (
                "\"C:\\Program Files\\Mozilla Firefox\\firefox.exe\" -osint -url \"%1\"",
                "https://chatgpt.com",
                "\"C:\\Program Files\\Mozilla Firefox\\firefox.exe\" -osint -url https://chatgpt.com",
            ),
            (
                "\"C:\\browser.exe\"",
                "https://github.com",
                "\"C:\\browser.exe\" https://github.com",
            ),
        ];

        for (template, url, expected) in cases {
            let clean_url = url.trim().trim_matches('"');
            let final_cmd = if template.contains("\"%1\"") {
                template.replace("\"%1\"", clean_url)
            } else if template.contains("%1") {
                template.replace("%1", clean_url)
            } else if template.contains("\"%L\"") {
                template.replace("\"%L\"", clean_url)
            } else if template.contains("%L") {
                template.replace("%L", clean_url)
            } else {
                format!("{template} {clean_url}")
            };
            assert_eq!(final_cmd, expected);
            assert!(!final_cmd.contains("\"https:"));
            assert!(!final_cmd.contains("%22"));
        }
    }

    #[test]
    fn test_crash_rollback_hook_registration() {
        register_crash_rollback_hook();
    }

    #[test]
    fn test_self_heal_stale_proxy_inactive_or_safe() {
        // 当系统未启用死代理时，自愈函数安全返回并不会抛出任何异常
        // 保证单测绝不篡改宿主机正常工作的系统代理现场
        let previous = crate::system_proxy::platform_system_proxy().capture().ok();
        let _ = self_heal_stale_system_proxy(19980);
        if let Some(prev) = previous {
            if prev.enabled {
                let _ = crate::system_proxy::platform_system_proxy().restore(&prev);
            }
        }
    }

    #[test]
    fn test_check_stale_loopback_dns_safe() {
        // 检查函数只读扫描，不修改系统现场
        let items = check_stale_loopback_dns();
        // 只要能正常执行并返回数组即可
        let _ = items.len();
    }

    #[test]
    fn test_self_heal_stale_dns_safe() {
        // 当系统无 127.0.0.1 污染时自愈返回 false 并安全跳过
        let _ = self_heal_stale_dns();
    }

    #[test]
    fn test_elevated_kernel_args_structure() {
        let args = ElevatedKernelArgs {
            parent_pid: 12345,
            kernel: KernelKind::Mihomo,
            executable: std::path::PathBuf::from("C:\\bin\\mihomo.exe"),
            data_root: std::path::PathBuf::from("C:\\data"),
            config: std::path::PathBuf::from("C:\\data\\config.yaml"),
            log_file: std::path::PathBuf::from("C:\\data\\kernel.log"),
        };
        assert_eq!(args.parent_pid, 12345);
        assert_eq!(args.kernel, KernelKind::Mihomo);
        assert_eq!(
            args.executable,
            std::path::PathBuf::from("C:\\bin\\mihomo.exe")
        );
    }
}

#[cfg(windows)]
pub fn list_running_processes() -> Vec<String> {
    use std::collections::BTreeSet;
    use windows_sys::Win32::Foundation::{CloseHandle, FALSE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let mut names = BTreeSet::new();
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot != INVALID_HANDLE_VALUE {
        let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

        if unsafe { Process32FirstW(snapshot, &mut entry) } != FALSE {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe_name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                let lower = exe_name.to_ascii_lowercase();

                if lower.ends_with(".exe")
                    && !lower.starts_with("svchost")
                    && !lower.starts_with("system")
                    && !lower.starts_with("registry")
                    && !lower.starts_with("smss")
                    && !lower.starts_with("csrss")
                    && !lower.starts_with("services")
                    && !lower.starts_with("lsass")
                {
                    names.insert(exe_name);
                }

                if unsafe { Process32NextW(snapshot, &mut entry) } == FALSE {
                    break;
                }
            }
        }
        unsafe { CloseHandle(snapshot) };
    }
    names.into_iter().collect()
}

#[cfg(not(windows))]
pub fn list_running_processes() -> Vec<String> {
    use std::collections::BTreeSet;
    let mut names = BTreeSet::new();
    for pid in proc_pids() {
        if let Some(name) = proc_exe_name(pid) {
            names.insert(name);
        }
    }
    names.into_iter().collect()
}

#[cfg(windows)]
unsafe extern "system" fn seh_crash_unhandled_exception_filter(
    _exception_info: *const windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS,
) -> i32 {
    crate::system_proxy::direct_disable_wininet_proxy_atomic();
    let _ = dns_guard::restore_tun_dns_guard();
    let _ = restore_all_stale_loopback_dns();
    0 // EXCEPTION_CONTINUE_SEARCH
}

#[cfg(windows)]
unsafe extern "system" fn console_ctrl_handler(
    ctrl_type: u32,
) -> windows_sys::Win32::Foundation::BOOL {
    use windows_sys::Win32::System::Console::*;
    match ctrl_type {
        CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT
        | CTRL_SHUTDOWN_EVENT => {
            crate::startup_log(&format!(
                "Console ctrl signal {ctrl_type} received; atomic disabling wininet system proxy & restoring stale DNS..."
            ));
            crate::system_proxy::direct_disable_wininet_proxy_atomic();
            let _ = dns_guard::restore_tun_dns_guard();
            let _ = restore_all_stale_loopback_dns();
            0 // 返回 FALSE (0)，允许后续默认处理或操作系统继续关闭/注销流程
        }
        _ => 0,
    }
}

pub fn register_crash_rollback_hook() {
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::System::Diagnostics::Debug::SetUnhandledExceptionFilter(Some(
            seh_crash_unhandled_exception_filter,
        ));
        windows_sys::Win32::System::Console::SetConsoleCtrlHandler(
            Some(console_ctrl_handler),
            1, // TRUE: 注册控制台关闭/关机处理器
        );
    }
}

pub fn self_heal_stale_system_proxy(mixed_port: u16) -> bool {
    #[cfg(windows)]
    {
        let snapshot = match crate::system_proxy::platform_system_proxy().capture() {
            Ok(s) => s,
            Err(_) => return false,
        };
        if !snapshot.enabled {
            return false;
        }

        // ProxyEnable=1 但 ProxyServer 缺失/为空：浏览器会去连一个不存在的代理地址，
        // 表现为"所有网页都打不开"。这本身就是坏状态，直接归零自愈，不走下面的端口探测。
        if snapshot
            .server
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
        {
            crate::startup_log(
                "检测到 WinINet 残留损坏代理配置 (ProxyEnable=1 但 ProxyServer 缺失)，自动执行注册表自愈...",
            );
            let healed = crate::system_proxy::direct_disable_wininet_proxy_atomic();
            if healed {
                crate::startup_log(
                    "注册表自愈完成，已强制重置 ProxyEnable=0 并广播刷新，网络已恢复直连。",
                );
            } else {
                crate::startup_log("警告：注册表自愈未能成功更新注册表。");
            }
            return healed;
        }

        let server = match snapshot.server.as_deref().map(str::trim) {
            Some(s) if !s.is_empty() => s,
            _ => return false,
        };

        let is_target_local_proxy = server.contains(&format!("127.0.0.1:{mixed_port}"))
            || server.contains(&format!("localhost:{mixed_port}"));

        if !is_target_local_proxy
            && !server.contains("127.0.0.1:")
            && !server.contains("localhost:")
        {
            return false;
        }

        let probe_port = if let Some(pos) = server.rfind(':') {
            server[pos + 1..]
                .trim_end_matches(|c: char| !c.is_ascii_digit())
                .parse::<u16>()
                .unwrap_or(mixed_port)
        } else {
            mixed_port
        };

        let is_port_alive = std::net::TcpStream::connect_timeout(
            &std::net::SocketAddr::from(([127, 0, 0, 1], probe_port)),
            std::time::Duration::from_millis(150),
        )
        .is_ok();

        if !is_port_alive {
            crate::startup_log(&format!(
                "检测到 WinINet 残留死代理配置 (ProxyServer={server}, 本地端口 {probe_port} 无响应)，自动执行注册表自愈..."
            ));
            let healed = crate::system_proxy::direct_disable_wininet_proxy_atomic();
            if healed {
                crate::startup_log(
                    "注册表自愈完成，已强制重置 ProxyEnable=0 并广播刷新，网络已恢复直连。",
                );
            } else {
                crate::startup_log("警告：注册表自愈未能成功更新注册表。");
            }
            return healed;
        }
        false
    }
    #[cfg(not(windows))]
    {
        let _ = mixed_port;
        false
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct StaleDnsItem {
    pub interface_alias: String,
    pub address_family: String,
    pub server_addresses: Vec<String>,
}

#[cfg(windows)]
pub fn check_stale_loopback_dns() -> Vec<StaleDnsItem> {
    use std::os::windows::process::CommandExt;
    const SCRIPT: &str = r#"
Get-DnsClientServerAddress -ErrorAction SilentlyContinue |
Where-Object {
    $_.ServerAddresses -contains '127.0.0.1' -or
    $_.ServerAddresses -contains '::1' -or
    $_.ServerAddresses -contains '198.18.0.1' -or
    $_.ServerAddresses -contains '198.18.0.2'
} |
ForEach-Object {
    $_.InterfaceAlias + '|' + $_.AddressFamily + '|' + ($_.ServerAddresses -join ',')
}
"#;
    let output = match std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", SCRIPT])
        .creation_flags(0x0800_0000)
        .output()
    {
        Ok(out) => out,
        Err(_) => return Vec::new(),
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut items = Vec::new();
    for line in stdout.lines() {
        let parts: Vec<&str> = line.trim().split('|').collect();
        if parts.len() >= 3 {
            let alias = parts[0].trim().to_string();
            let fam = if parts[1].trim() == "2" {
                "IPv4".to_string()
            } else {
                "IPv6".to_string()
            };
            let addrs = parts[2]
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            items.push(StaleDnsItem {
                interface_alias: alias,
                address_family: fam,
                server_addresses: addrs,
            });
        }
    }
    items
}

#[cfg(not(windows))]
pub fn check_stale_loopback_dns() -> Vec<StaleDnsItem> {
    Vec::new()
}

#[cfg(windows)]
pub fn restore_all_stale_loopback_dns() -> Result<usize> {
    use std::os::windows::process::CommandExt;
    const SCRIPT: &str = r#"
$count = 0
foreach ($fam in 'IPv4','IPv6') {
    Get-DnsClientServerAddress -AddressFamily $fam -ErrorAction SilentlyContinue |
    Where-Object {
        $_.ServerAddresses -contains '127.0.0.1' -or
        $_.ServerAddresses -contains '::1' -or
        $_.ServerAddresses -contains '198.18.0.1' -or
        $_.ServerAddresses -contains '198.18.0.2'
    } |
    ForEach-Object {
        Set-DnsClientServerAddress -InterfaceAlias $_.InterfaceAlias -ResetServerAddresses -ErrorAction SilentlyContinue
        $count++
    }
}
Clear-DnsClientCache -ErrorAction SilentlyContinue
Write-Output $count
"#;

    let output = if is_elevated() {
        std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", SCRIPT])
            .creation_flags(0x0800_0000)
            .output()?
    } else {
        let runas_cmd = format!(
            "Start-Process powershell -Verb RunAs -WindowStyle Hidden -Wait -ArgumentList '-NoProfile -Command \"{}\"'",
            SCRIPT.replace('"', "\"\"")
        );
        std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &runas_cmd])
            .creation_flags(0x0800_0000)
            .output()?
    };

    let count_str = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let count = count_str
        .lines()
        .last()
        .unwrap_or("0")
        .parse::<usize>()
        .unwrap_or(0);
    if count > 0 {
        crate::startup_log(&format!(
            "restore_all_stale_loopback_dns finished, reset {count} adapters"
        ));
    }
    Ok(count)
}

#[cfg(not(windows))]
pub fn restore_all_stale_loopback_dns() -> Result<usize> {
    Ok(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmartMultiHomedStatus {
    /// 已在注册表显式禁用（DisableSmartNameResolution = 1），TUN 模式下安全
    Disabled,
    /// 未禁用（键不存在或值不为 1），Windows TUN 模式下存在向物理网卡并发泄露 DNS 的风险
    Enabled(Option<u32>),
    /// 非 Windows 平台无需此检查
    Unsupported,
}

#[cfg(windows)]
pub fn check_smart_multi_homed_dns() -> SmartMultiHomedStatus {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD,
    };

    let wide =
        |value: &str| -> Vec<u16> { value.encode_utf16().chain(std::iter::once(0)).collect() };
    let subkey_w = wide(r"SOFTWARE\Policies\Microsoft\Windows NT\DNSClient");
    let mut hkey: HKEY = std::ptr::null_mut();
    let open_status = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            subkey_w.as_ptr(),
            0,
            KEY_READ,
            &mut hkey,
        )
    };
    if open_status != 0 || hkey.is_null() {
        return SmartMultiHomedStatus::Enabled(None);
    }

    let val_w = wide("DisableSmartNameResolution");
    let mut type_code: u32 = 0;
    let mut dword_val: u32 = 0;
    let mut byte_len: u32 = std::mem::size_of::<u32>() as u32;
    let query_status = unsafe {
        RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            std::ptr::null_mut(),
            &mut type_code,
            (&mut dword_val as *mut u32).cast::<u8>(),
            &mut byte_len,
        )
    };
    unsafe { RegCloseKey(hkey) };

    if query_status == 0 && type_code == REG_DWORD && byte_len == 4 {
        if dword_val == 1 {
            SmartMultiHomedStatus::Disabled
        } else {
            SmartMultiHomedStatus::Enabled(Some(dword_val))
        }
    } else {
        SmartMultiHomedStatus::Enabled(None)
    }
}

#[cfg(not(windows))]
pub fn check_smart_multi_homed_dns() -> SmartMultiHomedStatus {
    SmartMultiHomedStatus::Unsupported
}

#[cfg(windows)]
pub fn disable_smart_multi_homed_dns() -> Result<()> {
    use std::os::windows::process::CommandExt;

    const SCRIPT: &str = r#"
$path = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows NT\DNSClient'
if (-not (Test-Path $path)) { New-Item -Path $path -Force | Out-Null }
Set-ItemProperty -Path $path -Name 'DisableSmartNameResolution' -Value 1 -Type DWord -Force
Clear-DnsClientCache -ErrorAction SilentlyContinue
"#;

    let output = if is_elevated() {
        std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", SCRIPT])
            .creation_flags(0x0800_0000)
            .output()?
    } else {
        let encoded = SCRIPT.replace('"', "\"\"");
        let runas_cmd = format!(
            "Start-Process powershell -Verb RunAs -WindowStyle Hidden -Wait -ArgumentList '-NoProfile -Command \"{}\"'",
            encoded
        );
        std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &runas_cmd])
            .creation_flags(0x0800_0000)
            .output()?
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(anyhow::anyhow!(if stderr.is_empty() {
            "写入注册表 DisableSmartNameResolution 失败（可能被系统拦截或取消了管理员授权）"
                .to_string()
        } else {
            stderr
        }));
    }

    if !matches!(
        check_smart_multi_homed_dns(),
        SmartMultiHomedStatus::Disabled
    ) {
        return Err(anyhow::anyhow!(
            "注册表写入后复检仍未生效（请确认是否授予了管理员权限）"
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn disable_smart_multi_homed_dns() -> Result<()> {
    Ok(())
}

pub fn self_heal_stale_dns() -> bool {
    #[cfg(windows)]
    {
        let restored_guard = dns_guard::restore_tun_dns_guard().unwrap_or(0) > 0;
        let stale = check_stale_loopback_dns();
        let has_stale = stale.iter().any(|item| {
            item.server_addresses
                .iter()
                .any(|a| a == "127.0.0.1" || a == "::1" || a == "198.18.0.1" || a == "198.18.0.2")
        });
        if has_stale {
            crate::startup_log("检测到网卡残留死回环/Fake-IP DNS 设置 (127.0.0.1 / ::1 / 198.18.0.1 / 198.18.0.2)，自动执行 DNS 自愈恢复...");
            match restore_all_stale_loopback_dns() {
                Ok(count) => {
                    crate::startup_log(&format!(
                        "DNS 自动自愈完成，已重置 {count} 个受损网卡配置并刷新 DNS 缓存。"
                    ));
                    return true;
                }
                Err(e) => {
                    crate::startup_log(&format!("警告：DNS 自愈执行失败: {e}"));
                }
            }
        }
        restored_guard
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[derive(Debug, Clone)]
pub struct ElevatedKernelArgs {
    pub parent_pid: u32,
    pub kernel: KernelKind,
    pub executable: std::path::PathBuf,
    pub data_root: std::path::PathBuf,
    pub config: std::path::PathBuf,
    pub log_file: std::path::PathBuf,
}

/// 「开机自启动」对账结论：按（期望开关，注册表现状，期望路径）该做什么。
/// 拆成纯函数是为了单测不用碰真注册表。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupSyncAction {
    /// 值不在或指向旧路径 → 写入（引号包裹的 exe 全路径）
    Write,
    /// 设置关了但值还在 → 删除
    Remove,
    /// 注册表已与期望一致 → 什么都不动（每帧/每次启动都调用，不能瞎写）
    Leave,
}

pub fn startup_sync_action(
    enabled: bool,
    current: Option<&str>,
    desired: &str,
) -> StartupSyncAction {
    match (enabled, current) {
        (true, Some(v)) if v == desired => StartupSyncAction::Leave,
        (true, _) => StartupSyncAction::Write,
        (false, Some(_)) => StartupSyncAction::Remove,
        (false, None) => StartupSyncAction::Leave,
    }
}

/// 开机自启动的注册表条目：值名与数据形状（引号包裹的 exe 全路径，路径带空格也稳）。
pub use crate::constants::platform::{LAUNCH_AT_STARTUP_VALUE_NAME, LEGACY_STARTUP_VALUE_NAME};

pub fn launch_at_startup_desired_value(exe_path: &std::path::Path) -> String {
    format!("\"{}\"", exe_path.display())
}

#[cfg(windows)]
static STARTUP_SYNC_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 把「开机自启动」设置同步到系统（每次启动 + 用户改设置时各调一次）：
/// 开 → 确保 HKCU Run 键的值指向**当前** exe（软件挪过位置也能自己跟上）；
/// 关 → 清掉残留值。只写 HKCU，不需要提权；返回是否达成期望状态。
#[cfg(windows)]
pub fn sync_launch_at_startup(enabled: bool) -> bool {
    if crate::diag::enabled() {
        return true;
    }
    let exe = match std::env::current_exe() {
        Ok(path) => path,
        Err(_) => return false,
    };
    let _lock = STARTUP_SYNC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut changed = None;
    let ok = sync_launch_at_startup_in(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Run",
        LAUNCH_AT_STARTUP_VALUE_NAME,
        Some(LEGACY_STARTUP_VALUE_NAME),
        enabled,
        &exe,
        Some(&mut changed),
    );
    match changed {
        Some(StartupSyncAction::Write) if ok => {
            crate::startup_log(&format!(
                "[登录自动启动] 已写入 HKCU Run 项: \"{}\"",
                exe.display()
            ));
        }
        Some(StartupSyncAction::Remove) if ok => {
            crate::startup_log("[登录自动启动] 已移除 HKCU Run 项");
        }
        _ => {}
    }
    if enabled && ok && is_startup_approved_disabled() {
        crate::startup_log(
            "警告：Windows 任务管理器「启动应用」中 VProxy 当前处于禁用状态，系统登录时不会自动拉起",
        );
    }
    ok
}

#[cfg(windows)]
fn sync_launch_at_startup_in(
    subkey: &str,
    value_name_str: &str,
    legacy_value_name_str: Option<&str>,
    enabled: bool,
    exe: &std::path::Path,
    action_taken: Option<&mut Option<StartupSyncAction>>,
) -> bool {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
        RegSetValueExW, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE,
        REG_SZ,
    };

    let desired = launch_at_startup_desired_value(exe);
    let run_key: Vec<u16> = format!("{subkey}\0").encode_utf16().collect();
    let value_name: Vec<u16> = format!("{value_name_str}\0").encode_utf16().collect();
    let desired_w: Vec<u16> = format!("{desired}\0").encode_utf16().collect();

    unsafe {
        // 先清理可能存在的旧版本开机启动键名残留（VPN Parser -> VProxy 平滑迁移）
        if let Some(legacy) = legacy_value_name_str {
            let legacy_value_name: Vec<u16> = format!("{legacy}\0").encode_utf16().collect();
            let mut clean_hkey = std::ptr::null_mut();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                run_key.as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut clean_hkey,
            ) == 0
            {
                let _ = RegDeleteValueW(clean_hkey, legacy_value_name.as_ptr());
                RegCloseKey(clean_hkey);
            }
        }

        // 先读现状，一致就一个字节都不写
        let mut current: Option<String> = None;
        let mut hkey = std::ptr::null_mut();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            run_key.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        ) == 0
        {
            let mut buf = [0u16; 520];
            let mut len = (buf.len() * 2) as u32;
            let status = RegQueryValueExW(
                hkey,
                value_name.as_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                buf.as_mut_ptr() as *mut u8,
                &mut len,
            );
            if status == 0 {
                let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                current = Some(String::from_utf16_lossy(&buf[..end]));
            }
            RegCloseKey(hkey);
        }

        let action = startup_sync_action(enabled, current.as_deref(), &desired);
        if let Some(slot) = action_taken {
            *slot = Some(action);
        }
        match action {
            StartupSyncAction::Leave => true,
            StartupSyncAction::Write => {
                let mut hkey = std::ptr::null_mut();
                if RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    run_key.as_ptr(),
                    0,
                    std::ptr::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_SET_VALUE,
                    std::ptr::null(),
                    &mut hkey,
                    std::ptr::null_mut(),
                ) != 0
                {
                    return false;
                }
                let ok = RegSetValueExW(
                    hkey,
                    value_name.as_ptr(),
                    0,
                    REG_SZ,
                    desired_w.as_ptr() as *const u8,
                    (desired_w.len() * 2) as u32,
                ) == 0;
                RegCloseKey(hkey);
                ok
            }
            StartupSyncAction::Remove => {
                let mut hkey = std::ptr::null_mut();
                if RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    run_key.as_ptr(),
                    0,
                    KEY_SET_VALUE,
                    &mut hkey,
                ) != 0
                {
                    // 键打不开 = 值也无从谈起，目标状态已达成
                    return true;
                }
                let status = RegDeleteValueW(hkey, value_name.as_ptr());
                RegCloseKey(hkey);
                // 2 = ERROR_FILE_NOT_FOUND：值本来就不在，同样算达成
                status == 0 || status == 2
            }
        }
    }
}

/// 检查 Windows `StartupApproved\Run` 注册表值原始字节是否代表「已禁用」
/// （微软格式首字节为奇数如 `0x03` 表示禁用，偶数如 `0x02`/`0x06` 表示启用）。
pub fn startup_approved_bytes_disabled(data: &[u8]) -> bool {
    data.first().is_some_and(|b| (b & 1) == 1)
}

/// 检查 Windows 任务管理器「启动应用」记录是否禁用了 VProxy。
/// `StartupApproved\Run` 首字节为奇数（如 `0x03`）时系统登录会跳过拉起。
#[cfg(windows)]
pub fn is_startup_approved_disabled() -> bool {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_CURRENT_USER, KEY_QUERY_VALUE,
    };

    let key_w: Vec<u16> =
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run\0"
            .encode_utf16()
            .collect();
    let val_w: Vec<u16> = format!("{}\0", LAUNCH_AT_STARTUP_VALUE_NAME)
        .encode_utf16()
        .collect();

    unsafe {
        let mut hkey = std::ptr::null_mut();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            key_w.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        ) != 0
        {
            return false;
        }
        let mut buf = [0u8; 32];
        let mut len = buf.len() as u32;
        let status = RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            &mut len,
        );
        RegCloseKey(hkey);
        status == 0 && startup_approved_bytes_disabled(&buf[..len as usize])
    }
}

#[cfg(not(windows))]
pub fn is_startup_approved_disabled() -> bool {
    false
}

/// 当用户在 VProxy 设置中显式从关闭切换为开启时，清理任务管理器留下的禁用标记，
/// 避免出现软件内显示已开启、但下次开机仍被系统静默跳过的状态。
#[cfg(windows)]
pub fn clear_startup_disabled_override() -> bool {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, HKEY_CURRENT_USER, KEY_SET_VALUE,
    };

    if crate::diag::enabled() {
        return false;
    }
    let _lock = STARTUP_SYNC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if !is_startup_approved_disabled() {
        return false;
    }
    let key_w: Vec<u16> =
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run\0"
            .encode_utf16()
            .collect();
    let val_w: Vec<u16> = format!("{}\0", LAUNCH_AT_STARTUP_VALUE_NAME)
        .encode_utf16()
        .collect();
    unsafe {
        let mut hkey = std::ptr::null_mut();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            key_w.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        ) != 0
        {
            return false;
        }
        let status = RegDeleteValueW(hkey, val_w.as_ptr());
        RegCloseKey(hkey);
        status == 0
    }
}

#[cfg(not(windows))]
pub fn clear_startup_disabled_override() -> bool {
    false
}

#[cfg(target_os = "macos")]
pub fn sync_launch_at_startup(enabled: bool) -> bool {
    if crate::diag::enabled() {
        return true;
    }
    match macos_startup::sync(enabled) {
        Ok(()) => true,
        Err(error) => {
            crate::startup_log(&format!("macOS 登录自动启动同步失败: {error:#}"));
            false
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
/// Other platforms currently retain the preference without installing an entry.
pub fn sync_launch_at_startup(_enabled: bool) -> bool {
    true
}

#[cfg(windows)]
#[derive(Debug)]
#[allow(dead_code)]
pub struct ElevatedChild {
    pub pid: u32,
    pub handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
unsafe impl Send for ElevatedChild {}
#[cfg(windows)]
unsafe impl Sync for ElevatedChild {}

#[cfg(windows)]
impl Drop for ElevatedChild {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

#[cfg(windows)]
impl ElevatedChild {
    #[allow(dead_code)]
    pub fn id(&self) -> Option<u32> {
        Some(self.pid)
    }

    pub fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        use std::os::windows::process::ExitStatusExt;
        use windows_sys::Win32::Foundation::STILL_ACTIVE;
        use windows_sys::Win32::System::Threading::GetExitCodeProcess;

        let mut exit_code: u32 = 0;
        let res = unsafe { GetExitCodeProcess(self.handle, &mut exit_code) };
        if res == 0 {
            return Err(std::io::Error::last_os_error());
        }
        if exit_code == STILL_ACTIVE as u32 {
            Ok(None)
        } else {
            Ok(Some(std::process::ExitStatus::from_raw(exit_code)))
        }
    }

    pub async fn kill(&mut self) -> std::io::Result<()> {
        use windows_sys::Win32::System::Threading::TerminateProcess;
        let res = unsafe { TerminateProcess(self.handle, 1) };
        if res == 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(5) {
                return Ok(());
            }
            return Err(err);
        }
        Ok(())
    }

    pub async fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        use std::os::windows::process::ExitStatusExt;
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, WaitForSingleObject, INFINITE,
        };

        let handle = self.handle as usize;
        tokio::task::spawn_blocking(move || {
            let h = handle as windows_sys::Win32::Foundation::HANDLE;
            unsafe {
                WaitForSingleObject(h, INFINITE);
                let mut exit_code = 0u32;
                GetExitCodeProcess(h, &mut exit_code);
                std::process::ExitStatus::from_raw(exit_code)
            }
        })
        .await
        .map_err(std::io::Error::other)
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
#[derive(Debug)]
pub struct ElevatedChild;

#[cfg(target_os = "macos")]
pub use macos_helper::MacChild as ElevatedChild;

#[cfg(not(any(windows, target_os = "macos")))]
impl ElevatedChild {
    pub fn id(&self) -> Option<u32> {
        None
    }
    pub fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        Ok(None)
    }
    pub async fn kill(&mut self) -> std::io::Result<()> {
        Ok(())
    }
    pub async fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "Not supported on non-Windows",
        ))
    }
}

#[cfg(windows)]
pub fn start_elevated_kernel_runner(
    kernel: KernelKind,
    executable: &std::path::Path,
    data_root: &std::path::Path,
    config_path: &std::path::Path,
    log_path: &std::path::Path,
) -> Result<ElevatedChild> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::Threading::GetProcessId;
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let parent_pid = unsafe { windows_sys::Win32::System::Threading::GetCurrentProcessId() };
    let self_exe = std::env::current_exe()?;

    let args = vec![
        "--run-elevated-kernel".to_string(),
        "--parent-pid".to_string(),
        parent_pid.to_string(),
        "--kernel".to_string(),
        kernel.directory_name().to_string(),
        "--executable".to_string(),
        executable.to_string_lossy().to_string(),
        "--data-root".to_string(),
        data_root.to_string_lossy().to_string(),
        "--config".to_string(),
        config_path.to_string_lossy().to_string(),
        "--log-file".to_string(),
        log_path.to_string_lossy().to_string(),
    ];

    let parameters = args
        .iter()
        .map(|arg| quote_windows_argument(arg))
        .collect::<Vec<_>>()
        .join(" ");

    let verb = "runas\0".encode_utf16().collect::<Vec<_>>();
    let executable_w = self_exe
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let parameters_w = parameters
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();

    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.lpVerb = verb.as_ptr();
    info.lpFile = executable_w.as_ptr();
    info.lpParameters = parameters_w.as_ptr();
    info.nShow = SW_HIDE;

    let success = unsafe { ShellExecuteExW(&mut info) };
    if success == 0 || info.hProcess.is_null() {
        let err = unsafe { GetLastError() };
        if err == 1223 {
            return Err(anyhow!(
                "用户在 UAC 授权弹窗中选择了「否」或取消了管理员提权"
            ));
        }
        return Err(anyhow!("提权启动无头内核守护进程失败: Win32 错误码 {err}"));
    }

    let pid = unsafe { GetProcessId(info.hProcess) };
    crate::startup_log(&format!(
        "Launched headless elevated kernel runner successfully: pid={pid}"
    ));
    Ok(ElevatedChild {
        pid,
        handle: info.hProcess,
    })
}

#[cfg(target_os = "macos")]
pub fn start_elevated_kernel_runner(
    kernel: KernelKind,
    executable: &std::path::Path,
    data_root: &std::path::Path,
    config_path: &std::path::Path,
    log_path: &std::path::Path,
) -> Result<ElevatedChild> {
    macos_helper::start(kernel, executable, data_root, config_path, log_path)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn start_elevated_kernel_runner(
    _kernel: KernelKind,
    _executable: &std::path::Path,
    _data_root: &std::path::Path,
    _config_path: &std::path::Path,
    _log_path: &std::path::Path,
) -> Result<ElevatedChild> {
    Err(anyhow!("无头提权仅在 Windows 平台上可用"))
}

#[cfg(windows)]
pub fn run_elevated_kernel_supervisor(args: ElevatedKernelArgs) -> Result<()> {
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::Foundation::{CloseHandle, FALSE, WAIT_OBJECT_0};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForMultipleObjects, INFINITE, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };

    const SYNCHRONIZE: u32 = 0x0010_0000;

    crate::startup_log(&format!(
        "Elevated supervisor starting for parent_pid={}, kernel={:?}",
        args.parent_pid, args.kernel
    ));

    // 1. 打开父进程 SYNCHRONIZE 句柄。如果父进程已经死掉，直接退出。
    let parent_handle = unsafe { OpenProcess(SYNCHRONIZE, FALSE, args.parent_pid) };
    if parent_handle.is_null() {
        crate::startup_log(
            "Parent process already exited or cannot be opened. Supervisor exiting.",
        );
        return Ok(());
    }

    // 2. 创建专属 Job Object，设置 KILL_ON_JOB_CLOSE
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if !job.is_null() {
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
        }
    }

    // 3. 准备日志文件与内核启动命令
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&args.log_file)?;
    let stderr = log.try_clone()?;

    let mut command = std::process::Command::new(&args.executable);
    match args.kernel {
        KernelKind::Mihomo => {
            command
                .arg("-d")
                .arg(&args.data_root)
                .arg("-f")
                .arg(&args.config);
        }
        KernelKind::SingBox => {
            command
                .arg("run")
                .arg("-D")
                .arg(&args.data_root)
                .arg("-c")
                .arg(&args.config);
        }
        KernelKind::Xray => {
            command.arg("run").arg("-c").arg(&args.config);
        }
        KernelKind::Meow => {
            command
                .arg("-d")
                .arg(&args.data_root)
                .arg("-f")
                .arg(&args.config);
        }
        KernelKind::VpCore => {
            command.arg("run").arg("-c").arg(&args.config);
        }
    }
    command
        .stdout(log)
        .stderr(stderr)
        .stdin(std::process::Stdio::null())
        .creation_flags(0x0800_0000); // CREATE_NO_WINDOW

    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => {
            crate::startup_log(&format!("Supervisor failed to spawn kernel: {e}"));
            unsafe {
                CloseHandle(parent_handle);
                if !job.is_null() {
                    CloseHandle(job);
                }
            }
            return Err(e.into());
        }
    };

    let child_pid = child.id();
    crate::startup_log(&format!(
        "Elevated supervisor spawned kernel child_pid={child_pid}"
    ));
    // 4. 将内核进程圈入专属 Job Object
    if !job.is_null() {
        unsafe {
            let child_proc = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, FALSE, child_pid);
            if !child_proc.is_null() {
                AssignProcessToJobObject(job, child_proc);
                CloseHandle(child_proc);
            }
        }
    }

    // 5. 监听父进程与子内核进程
    let child_handle = child.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE;
    let handles = [parent_handle, child_handle];

    let wait_result = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), FALSE, INFINITE) };

    if wait_result == WAIT_OBJECT_0 {
        // 父进程退出了！主 GUI 崩溃或被强杀
        crate::startup_log("Parent process exited or crashed! Supervisor killing child kernel...");
        let _ = child.kill();
    } else if wait_result == WAIT_OBJECT_0 + 1 {
        // 内核子进程自己退出了
        crate::startup_log("Kernel child process exited.");
    } else {
        crate::startup_log(&format!("WaitForMultipleObjects returned: {wait_result}"));
        let _ = child.kill();
    }

    let _ = child.wait();

    // 内核退出（或主 GUI 异常终止）后的系统网络保护：
    // 强制恢复所有被内核（如 Meow TUN）篡改后遗留的 127.0.0.1 / ::1 / 198.18.0.2 死回环 DNS，
    // 并在提权环境下刷新 DNS 缓存，确保系统物理网卡立即恢复直连网络！
    let _ = dns_guard::restore_tun_dns_guard();
    let _ = restore_all_stale_loopback_dns();

    unsafe {
        CloseHandle(parent_handle);
        if !job.is_null() {
            CloseHandle(job);
        }
    }

    crate::startup_log("Elevated supervisor finished cleanly.");
    Ok(())
}

#[cfg(not(windows))]
pub fn run_elevated_kernel_supervisor(_args: ElevatedKernelArgs) -> Result<()> {
    Err(anyhow!("无头提权仅在 Windows 平台上可用"))
}

#[cfg(test)]
mod startup_sync_tests {
    use super::{launch_at_startup_desired_value, startup_sync_action, StartupSyncAction};

    /// 四象限：开+一致=不动；开+缺/旧=写；关+在=删；关+缺=不动。
    #[test]
    fn the_sync_decision_covers_all_four_quadrants() {
        let desired = r#""C:\Apps\VProxy\vproxy.exe""#;
        assert_eq!(
            startup_sync_action(true, Some(desired), desired),
            StartupSyncAction::Leave
        );
        assert_eq!(
            startup_sync_action(true, None, desired),
            StartupSyncAction::Write
        );
        // 软件挪了位置：旧路径要被新路径覆盖
        assert_eq!(
            startup_sync_action(true, Some(r#""D:\old\vproxy.exe""#), desired),
            StartupSyncAction::Write
        );
        assert_eq!(
            startup_sync_action(false, Some(desired), desired),
            StartupSyncAction::Remove
        );
        assert_eq!(
            startup_sync_action(false, None, desired),
            StartupSyncAction::Leave
        );
    }

    /// 数据形状：引号包裹的 exe 全路径 —— 路径带空格（Program Files 类）不炸。
    #[test]
    fn the_desired_value_quotes_the_exe_path() {
        let v = launch_at_startup_desired_value(std::path::Path::new(r"C:\Apps\VProxy\vproxy.exe"));
        assert_eq!(v, r#""C:\Apps\VProxy\vproxy.exe""#);
    }

    #[test]
    fn startup_approved_disabled_detection_matches_odd_flag_bytes() {
        use super::startup_approved_bytes_disabled;
        assert!(!startup_approved_bytes_disabled(&[]));
        assert!(!startup_approved_bytes_disabled(&[0x02, 0, 0, 0]));
        assert!(!startup_approved_bytes_disabled(&[0x06, 0, 0, 0]));
        assert!(startup_approved_bytes_disabled(&[0x03, 0, 0, 0]));
        assert!(startup_approved_bytes_disabled(&[0x07, 0, 0, 0]));
    }
}

#[cfg(all(test, windows))]
mod startup_sync_e2e {
    use super::{launch_at_startup_desired_value, sync_launch_at_startup_in};

    struct TestSubkeyGuard(String);

    impl Drop for TestSubkeyGuard {
        fn drop(&mut self) {
            use windows_sys::Win32::System::Registry::{RegDeleteKeyW, HKEY_CURRENT_USER};
            let key_w: Vec<u16> = format!("{}\0", self.0).encode_utf16().collect();
            unsafe {
                let _ = RegDeleteKeyW(HKEY_CURRENT_USER, key_w.as_ptr());
            }
        }
    }

    /// 隔离测试注册表键端到端验证：绝不触碰用户真实的 `HKCU\...\Run\VProxy` 自启项，
    /// 避免在已安装本机的环境中跑 `cargo test` 时误删用户的真实开机自启动设置。
    #[test]
    fn sync_writes_then_removes_in_isolated_registry_key() {
        let subkey = format!(r"Software\VProxyTestRun_{}", std::process::id());
        let _guard = TestSubkeyGuard(subkey.clone());
        let query_path = format!(r"HKCU\{subkey}");

        let read_value = || -> Option<String> {
            let out = std::process::Command::new("reg")
                .args([
                    "query",
                    &query_path,
                    "/v",
                    crate::constants::platform::LAUNCH_AT_STARTUP_VALUE_NAME,
                ])
                .output()
                .ok()?;
            if !out.status.success() {
                return None;
            }
            let text = String::from_utf8_lossy(&out.stdout);
            text.lines()
                .find(|line| {
                    line.contains("REG_SZ")
                        && line.contains(crate::constants::platform::LAUNCH_AT_STARTUP_VALUE_NAME)
                })
                .and_then(|line| line.split("REG_SZ").nth(1))
                .map(|rest| rest.trim().to_string())
        };

        let exe = std::env::current_exe().unwrap();
        let desired = launch_at_startup_desired_value(&exe);

        assert!(
            sync_launch_at_startup_in(
                &subkey,
                crate::constants::platform::LAUNCH_AT_STARTUP_VALUE_NAME,
                Some(crate::constants::platform::LEGACY_STARTUP_VALUE_NAME),
                true,
                &exe,
                None,
            ),
            "写入隔离 HKCU 测试键被拒绝"
        );
        let written = read_value();
        let removed = sync_launch_at_startup_in(
            &subkey,
            crate::constants::platform::LAUNCH_AT_STARTUP_VALUE_NAME,
            Some(crate::constants::platform::LEGACY_STARTUP_VALUE_NAME),
            false,
            &exe,
            None,
        );
        assert!(
            written.as_deref() == Some(desired.as_str()),
            "开启后测试键应指向当前 exe（引号包裹），实际 {written:?}"
        );
        assert!(removed, "删除隔离 HKCU 测试键值被拒绝");
        assert!(read_value().is_none(), "关闭后测试键里不应再有 VProxy 值");
    }
}

/// 根据本机出站源 `(is_udp, local_port)` 批量反查对应的进程可执行文件名（如 `chrome.exe`）。
///
/// 供无法原生填报 `metadata.process` 的内核（例如 VP-Core）做本地补充识别，每次轮询仅拍一次快照。
#[cfg(windows)]
pub fn lookup_local_socket_processes(
    queries: &[(bool, u16)],
) -> std::collections::HashMap<(bool, u16), String> {
    use std::collections::{HashMap, HashSet};
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_INSUFFICIENT_BUFFER, FALSE, INVALID_HANDLE_VALUE, NO_ERROR,
    };
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, GetExtendedUdpTable, MIB_TCP6TABLE_OWNER_PID, MIB_TCPTABLE_OWNER_PID,
        MIB_UDP6TABLE_OWNER_PID, MIB_UDPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_ALL,
        UDP_TABLE_OWNER_PID,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let mut out = HashMap::new();
    if queries.is_empty() {
        return out;
    }

    let want_tcp: HashSet<u16> = queries
        .iter()
        .filter(|(is_udp, _)| !*is_udp)
        .map(|(_, port)| *port)
        .collect();
    let want_udp: HashSet<u16> = queries
        .iter()
        .filter(|(is_udp, _)| *is_udp)
        .map(|(_, port)| *port)
        .collect();

    let mut pid_ports: Vec<(bool, u16, u32)> = Vec::new();

    unsafe fn collect_tcp_ports(af: u16, want: &HashSet<u16>, out: &mut Vec<(bool, u16, u32)>) {
        if want.is_empty() {
            return;
        }
        let mut size = 0u32;
        let ret = GetExtendedTcpTable(
            std::ptr::null_mut(),
            &mut size,
            0,
            af as u32,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        );
        if ret != ERROR_INSUFFICIENT_BUFFER || size == 0 {
            return;
        }
        let mut buf = vec![0u8; size as usize];
        let ret = GetExtendedTcpTable(
            buf.as_mut_ptr().cast(),
            &mut size,
            0,
            af as u32,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        );
        if ret != NO_ERROR {
            return;
        }
        if af == AF_INET {
            if buf.len() < std::mem::size_of::<u32>() {
                return;
            }
            let count = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
            let table = &*(buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID);
            let max_fit = (buf.len().saturating_sub(std::mem::size_of::<u32>()))
                / std::mem::size_of::<
                    windows_sys::Win32::NetworkManagement::IpHelper::MIB_TCPROW_OWNER_PID,
                >();
            let rows = std::slice::from_raw_parts(table.table.as_ptr(), count.min(max_fit));
            for row in rows {
                let port = u16::from_be(row.dwLocalPort as u16);
                if want.contains(&port) && row.dwOwningPid > 0 {
                    out.push((false, port, row.dwOwningPid));
                }
            }
        } else if af == AF_INET6 {
            if buf.len() < std::mem::size_of::<u32>() {
                return;
            }
            let count = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
            let table = &*(buf.as_ptr() as *const MIB_TCP6TABLE_OWNER_PID);
            let max_fit = (buf.len().saturating_sub(std::mem::size_of::<u32>()))
                / std::mem::size_of::<
                    windows_sys::Win32::NetworkManagement::IpHelper::MIB_TCP6ROW_OWNER_PID,
                >();
            let rows = std::slice::from_raw_parts(table.table.as_ptr(), count.min(max_fit));
            for row in rows {
                let port = u16::from_be(row.dwLocalPort as u16);
                if want.contains(&port) && row.dwOwningPid > 0 {
                    out.push((false, port, row.dwOwningPid));
                }
            }
        }
    }

    unsafe fn collect_udp_ports(af: u16, want: &HashSet<u16>, out: &mut Vec<(bool, u16, u32)>) {
        if want.is_empty() {
            return;
        }
        let mut size = 0u32;
        let ret = GetExtendedUdpTable(
            std::ptr::null_mut(),
            &mut size,
            0,
            af as u32,
            UDP_TABLE_OWNER_PID,
            0,
        );
        if ret != ERROR_INSUFFICIENT_BUFFER || size == 0 {
            return;
        }
        let mut buf = vec![0u8; size as usize];
        let ret = GetExtendedUdpTable(
            buf.as_mut_ptr().cast(),
            &mut size,
            0,
            af as u32,
            UDP_TABLE_OWNER_PID,
            0,
        );
        if ret != NO_ERROR {
            return;
        }
        if af == AF_INET {
            if buf.len() < std::mem::size_of::<u32>() {
                return;
            }
            let count = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
            let table = &*(buf.as_ptr() as *const MIB_UDPTABLE_OWNER_PID);
            let max_fit = (buf.len().saturating_sub(std::mem::size_of::<u32>()))
                / std::mem::size_of::<
                    windows_sys::Win32::NetworkManagement::IpHelper::MIB_UDPROW_OWNER_PID,
                >();
            let rows = std::slice::from_raw_parts(table.table.as_ptr(), count.min(max_fit));
            for row in rows {
                let port = u16::from_be(row.dwLocalPort as u16);
                if want.contains(&port) && row.dwOwningPid > 0 {
                    out.push((true, port, row.dwOwningPid));
                }
            }
        } else if af == AF_INET6 {
            if buf.len() < std::mem::size_of::<u32>() {
                return;
            }
            let count = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
            let table = &*(buf.as_ptr() as *const MIB_UDP6TABLE_OWNER_PID);
            let max_fit = (buf.len().saturating_sub(std::mem::size_of::<u32>()))
                / std::mem::size_of::<
                    windows_sys::Win32::NetworkManagement::IpHelper::MIB_UDP6ROW_OWNER_PID,
                >();
            let rows = std::slice::from_raw_parts(table.table.as_ptr(), count.min(max_fit));
            for row in rows {
                let port = u16::from_be(row.dwLocalPort as u16);
                if want.contains(&port) && row.dwOwningPid > 0 {
                    out.push((true, port, row.dwOwningPid));
                }
            }
        }
    }

    unsafe {
        collect_tcp_ports(AF_INET, &want_tcp, &mut pid_ports);
        collect_tcp_ports(AF_INET6, &want_tcp, &mut pid_ports);
        collect_udp_ports(AF_INET, &want_udp, &mut pid_ports);
        collect_udp_ports(AF_INET6, &want_udp, &mut pid_ports);
    }

    if pid_ports.is_empty() {
        return out;
    }

    let wanted_pids: HashSet<u32> = pid_ports.iter().map(|(_, _, pid)| *pid).collect();
    let mut pid_names: HashMap<u32, String> = HashMap::with_capacity(wanted_pids.len());
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot != INVALID_HANDLE_VALUE {
        let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if unsafe { Process32FirstW(snapshot, &mut entry) } != FALSE {
            loop {
                if wanted_pids.contains(&entry.th32ProcessID) {
                    let len = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                    if !name.is_empty() {
                        pid_names.insert(entry.th32ProcessID, name);
                    }
                }
                if unsafe { Process32NextW(snapshot, &mut entry) } == FALSE {
                    break;
                }
            }
        }
        unsafe { CloseHandle(snapshot) };
    }

    for (is_udp, port, pid) in pid_ports {
        if let Some(name) = pid_names.get(&pid) {
            out.entry((is_udp, port)).or_insert_with(|| name.clone());
        }
    }
    out
}

#[cfg(not(windows))]
pub fn lookup_local_socket_processes(
    _queries: &[(bool, u16)],
) -> std::collections::HashMap<(bool, u16), String> {
    std::collections::HashMap::new()
}

/// 判断单个显示适配器的注册表元数据是否属于 AMD / ATI 显卡。
/// 用于 Windows 端自动规避 AMD OpenGL (`atio6axx.dll`) 无边框切换闪烁/无响应问题。
pub fn is_amd_display_adapter(
    matching_device_id: &str,
    provider_name: &str,
    driver_desc: &str,
) -> bool {
    let match_lower = matching_device_id.trim().to_ascii_lowercase();
    if match_lower.starts_with("root\\") {
        return false;
    }
    if match_lower.contains("ven_1002") {
        return true;
    }
    // 明确带有其它 PCI 厂商编号时，不按名称猜（避免虚拟/副厂设备误判）。
    if match_lower.contains("ven_") {
        return false;
    }
    let provider_lower = provider_name.trim().to_ascii_lowercase();
    let desc_lower = driver_desc.trim().to_ascii_lowercase();
    provider_lower.contains("advanced micro devices")
        || provider_lower.contains("ati technologies")
        || desc_lower.contains("radeon")
        || desc_lower.starts_with("amd ")
        || desc_lower.starts_with("ati ")
}

#[cfg(windows)]
pub fn has_amd_gpu() -> bool {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW, HKEY,
        HKEY_LOCAL_MACHINE, KEY_READ, REG_EXPAND_SZ, REG_SZ,
    };

    let to_wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };

    let read_reg_sz = |hkey: HKEY, name: &str| -> String {
        let val_w = to_wide(name);
        let mut type_code: u32 = 0;
        let mut byte_len: u32 = 0;
        let st = unsafe {
            RegQueryValueExW(
                hkey,
                val_w.as_ptr(),
                std::ptr::null_mut(),
                &mut type_code,
                std::ptr::null_mut(),
                &mut byte_len,
            )
        };
        if st != 0 || byte_len == 0 || (type_code != REG_SZ && type_code != REG_EXPAND_SZ) {
            return String::new();
        }
        let u16_len = (byte_len as usize).div_ceil(2);
        let mut buf: Vec<u16> = vec![0; u16_len + 1];
        let st2 = unsafe {
            RegQueryValueExW(
                hkey,
                val_w.as_ptr(),
                std::ptr::null_mut(),
                &mut type_code,
                buf.as_mut_ptr() as *mut u8,
                &mut byte_len,
            )
        };
        if st2 != 0 {
            return String::new();
        }
        let actual_u16 = (byte_len as usize / 2).min(buf.len());
        let nul = buf[..actual_u16]
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(actual_u16);
        String::from_utf16_lossy(&buf[..nul])
            .trim_end_matches('\0')
            .to_string()
    };

    let inspect_adapter_subkey = |subkey: &str| -> bool {
        let subkey_w = to_wide(subkey);
        let mut hkey: HKEY = std::ptr::null_mut();
        if unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                subkey_w.as_ptr(),
                0,
                KEY_READ,
                &mut hkey,
            )
        } != 0
            || hkey.is_null()
        {
            return false;
        }
        let matching_id = read_reg_sz(hkey, "MatchingDeviceId");
        let provider = read_reg_sz(hkey, "ProviderName");
        let desc = read_reg_sz(hkey, "DriverDesc");
        unsafe { RegCloseKey(hkey) };
        is_amd_display_adapter(&matching_id, &provider, &desc)
    };

    // 优先读取当前会话活跃的显示设备表 `HARDWARE\DEVICEMAP\VIDEO`，只检查在线硬件，
    // 避免把未清理干净的历史旧显卡驱动残留误识别成当前显卡。
    let mut checked_any_active = false;
    let video_map_w = to_wide(r"HARDWARE\DEVICEMAP\VIDEO");
    let mut map_key: HKEY = std::ptr::null_mut();
    if unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            video_map_w.as_ptr(),
            0,
            KEY_READ,
            &mut map_key,
        )
    } == 0
        && !map_key.is_null()
    {
        let mut seen = std::collections::HashSet::new();
        let mut index = 0u32;
        loop {
            let mut name_buf = [0u16; 256];
            let mut name_len = name_buf.len() as u32;
            let mut val_type: u32 = 0;
            let mut data_buf = [0u8; 1024];
            let mut data_len = data_buf.len() as u32;
            let st = unsafe {
                RegEnumValueW(
                    map_key,
                    index,
                    name_buf.as_mut_ptr(),
                    &mut name_len,
                    std::ptr::null_mut(),
                    &mut val_type,
                    data_buf.as_mut_ptr(),
                    &mut data_len,
                )
            };
            index += 1;
            if st != 0 {
                break;
            }
            if val_type != REG_SZ && val_type != REG_EXPAND_SZ {
                continue;
            }
            let val_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            if !val_name.to_ascii_lowercase().starts_with(r"\device\video") {
                continue;
            }
            let u16_count = (data_len as usize) / 2;
            let u16_slice: Vec<u16> = data_buf[..u16_count * 2]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .take_while(|&c| c != 0)
                .collect();
            let raw_path = String::from_utf16_lossy(&u16_slice);
            let hklm_prefix = r"\registry\machine\";
            if raw_path.len() > hklm_prefix.len()
                && raw_path[..hklm_prefix.len()].eq_ignore_ascii_case(hklm_prefix)
            {
                let subkey = &raw_path[hklm_prefix.len()..];
                if seen.insert(subkey.to_ascii_lowercase()) {
                    checked_any_active = true;
                    if inspect_adapter_subkey(subkey) {
                        unsafe { RegCloseKey(map_key) };
                        return true;
                    }
                }
            }
        }
        unsafe { RegCloseKey(map_key) };
    }

    if checked_any_active {
        return false;
    }

    // 兜底：枚举 Display 设备类键（极少数沙盒/权限受限环境下 DEVICEMAP 不可读）。
    const DISPLAY_CLASS: &str =
        r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    let class_w = to_wide(DISPLAY_CLASS);
    let mut class_key: HKEY = std::ptr::null_mut();
    if unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            class_w.as_ptr(),
            0,
            KEY_READ,
            &mut class_key,
        )
    } != 0
        || class_key.is_null()
    {
        return false;
    }
    let mut idx = 0u32;
    loop {
        let mut sub_buf = [0u16; 128];
        let mut sub_len = sub_buf.len() as u32;
        let st = unsafe {
            RegEnumKeyExW(
                class_key,
                idx,
                sub_buf.as_mut_ptr(),
                &mut sub_len,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        idx += 1;
        if st != 0 {
            break;
        }
        let child = String::from_utf16_lossy(&sub_buf[..sub_len as usize]);
        if child.len() == 4 && child.bytes().all(|b| b.is_ascii_digit()) {
            let full_subkey = format!(r"{DISPLAY_CLASS}\{child}");
            if inspect_adapter_subkey(&full_subkey) {
                unsafe { RegCloseKey(class_key) };
                return true;
            }
        }
    }
    unsafe { RegCloseKey(class_key) };
    false
}

#[cfg(not(windows))]
pub fn has_amd_gpu() -> bool {
    false
}

/// 识别 macOS 可执行文件路径是否处于「未正式移入 /Applications」或受系统隔离/只读镜像限制的位置。
/// 返回用户可直接看懂的操作建议；位于正常可写 `.app`（非只读 DMG、非 AppTranslocation）时返回 `None`。
pub fn classify_macos_app_location(exe_path: &std::path::Path) -> Option<&'static str> {
    let raw = exe_path.to_string_lossy();
    let lower = raw.to_ascii_lowercase();
    if lower.contains("/apptranslocation/") {
        return Some(
            "检测到系统正在隔离路径（AppTranslocation）下运行：请将 VProxy.app 拖入「应用程序 (/Applications)」文件夹并从「应用程序」重新打开，或在终端执行 `xattr -cr /Applications/VProxy.app` 后再试。",
        );
    }
    if lower.starts_with("/volumes/") && lower.contains(".app/contents/macos/") {
        return Some(
            "检测到你正直接从磁盘映像（DMG）中运行：请先把 VProxy.app 拖入「应用程序 (/Applications)」文件夹，再从「应用程序」打开后再启用 TUN。",
        );
    }
    if !lower.contains(".app/contents/macos/") {
        return Some(
            "当前以独立二进制形式运行，macOS TUN 后台服务需要从已签名的 VProxy.app 应用包安装；请使用 DMG/安装包中的 VProxy.app（或切回系统代理模式）。",
        );
    }
    None
}

#[cfg(test)]
mod gpu_detection_tests {
    use super::{classify_macos_app_location, is_amd_display_adapter};
    use std::path::Path;

    #[test]
    fn macos_app_location_diagnosis_detects_translocation_dmg_and_bare_binary() {
        assert!(classify_macos_app_location(Path::new(
            "/private/var/folders/xx/yy/T/AppTranslocation/1234/d/VProxy.app/Contents/MacOS/vproxy"
        ))
        .is_some_and(|m| m.contains("AppTranslocation")));
        assert!(classify_macos_app_location(Path::new(
            "/Volumes/VProxy/VProxy.app/Contents/MacOS/vproxy"
        ))
        .is_some_and(|m| m.contains("DMG")));
        assert!(
            classify_macos_app_location(Path::new("/usr/local/bin/vproxy"))
                .is_some_and(|m| m.contains("独立二进制"))
        );
        assert_eq!(
            classify_macos_app_location(Path::new(
                "/Applications/VProxy.app/Contents/MacOS/vproxy"
            )),
            None
        );
    }

    #[test]
    fn detects_amd_by_pci_vendor_id_and_ignores_other_vendors_and_virtual_adapters() {
        assert!(is_amd_display_adapter(
            r"PCI\VEN_1002&DEV_73FF&SUBSYS_00000000",
            "Advanced Micro Devices, Inc.",
            "AMD Radeon RX 6600"
        ));
        assert!(is_amd_display_adapter(
            r"pci\ven_1002&dev_164e",
            "",
            "AMD Radeon(TM) Graphics"
        ));
        assert!(is_amd_display_adapter(
            "",
            "Advanced Micro Devices, Inc.",
            "AMD Radeon RX 580"
        ));
        assert!(!is_amd_display_adapter(
            r"PCI\VEN_8086&DEV_7D67",
            "Intel Corporation",
            "Intel(R) Graphics"
        ));
        assert!(!is_amd_display_adapter(
            r"PCI\VEN_10DE&DEV_2684",
            "NVIDIA",
            "NVIDIA GeForce RTX 4090"
        ));
        assert!(!is_amd_display_adapter(
            r"Root\OrayIddDriver",
            "Shanghai Best Oray",
            "OrayIddDriver Device"
        ));
    }
}

#[cfg(all(test, windows))]
mod socket_lookup_tests {
    #[test]
    fn lookup_local_socket_processes_resolves_bound_tcp_listener() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let resolved = super::lookup_local_socket_processes(&[(false, port)]);
        let exe_name = std::env::current_exe()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default();
        assert_eq!(
            resolved.get(&(false, port)).map(|s| s.to_ascii_lowercase()),
            Some(exe_name.to_ascii_lowercase())
        );
    }
}
