//! C-ABI 跨平台 FFI 导出层
//!
//! 为移动端原生环境（Android JNI、iOS Swift/Objective-C、鸿蒙 C/NAPI）
//! 以及动态语言（Python ctypes、Node.js ffi-napi）提供零 GUI 依赖的高性能 C 接口。

use std::ffi::{CStr, CString};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::os::raw::c_char;
use std::time::{Duration, Instant};

use crate::models::Node;
use crate::proxy::compiler::{
    BackendCompiler, CompiledArtifact, MeowCompiler, MihomoCompiler, SingBoxCompiler,
    VpCoreCompiler, XrayCompiler,
};
use crate::proxy::ir::lower_options_to_ir;
use crate::proxy::MihomoConfigOptions;

/// 返回当前库版本字符串（静态字符串，无需释放）。
#[no_mangle]
pub extern "C" fn vpn_version() -> *const c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr() as *const c_char
}

/// 释放由本 FFI 模块分配返回的 C 字符串指针。
///
/// # Safety
/// 调用方必须确保传入的指针是由本库 FFI 函数（如 `vpn_parse_subscription`、
/// `vpn_compile_config`）返回的有效堆分配指针，且未被重复释放。
#[no_mangle]
pub unsafe extern "C" fn vpn_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        drop(CString::from_raw(ptr));
    }
}

/// 辅助函数：将 Rust String 转换为堆分配的 CString 指针（含内部 `\0` 时转为合法 JSON 错误响应）。
fn to_c_string_or_error(s: String, context: &str) -> *mut c_char {
    match CString::new(s) {
        Ok(c) => CString::into_raw(c),
        Err(_) => ffi_error_json(&format!("{context} contains interior NUL byte")),
    }
}

/// 辅助函数：将 Rust String 转换为堆分配的 CString 指针。
fn to_c_string(s: String) -> *mut c_char {
    CString::new(s)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

/// 构造合法 JSON 错误响应字符串（由 serde_json 自动转义引号与控制字符）。
fn ffi_error_json(msg: &str) -> *mut c_char {
    to_c_string(serde_json::json!({ "error": msg }).to_string())
}

/// FFI 边界异常隔离：防止 Rust panic 跨 C ABI 传播导致未定义行为。
fn ffi_catch<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(fallback)
}

/// 辅助函数：将 C 字符串安全解析为 Option<&str>，区分 NULL 与非法 UTF-8。
unsafe fn c_to_opt_str<'a>(
    ptr: *const c_char,
) -> std::result::Result<Option<&'a str>, std::str::Utf8Error> {
    if ptr.is_null() {
        Ok(None)
    } else {
        CStr::from_ptr(ptr).to_str().map(Some)
    }
}

/// 辅助函数：将 C 字符串安全解析为 &str（NULL 或非法 UTF-8 均返回 None）。
unsafe fn c_to_str<'a>(ptr: *const c_char) -> Option<&'a str> {
    c_to_opt_str(ptr).ok().flatten()
}

/// 解析订阅文本或多行节点链接为 JSON 字符串。
///
/// 输入：
/// - `content`: Base64 编码的订阅正文、Clash YAML、Sing-box JSON 或单/多行节点链接（ss/vmess/vless/trojan/hy2/tuic/wg）
///
/// 输出：
/// - 成功：JSON 数组字符串 `[ { "id": "...", "name": "...", "protocol": "...", ... } ]`
/// - 失败：JSON 错误对象 `{"error": "..."}`
///
/// 注意：返回的字符串指针必须调用 [`vpn_free_string`] 释放。
///
/// # Safety
/// 调用方必须保证 `content` 要么为 NULL，要么指向一段以 NUL 结尾、在本次调用期间
/// 保持有效的合法 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn vpn_parse_subscription(content: *const c_char) -> *mut c_char {
    ffi_catch(std::ptr::null_mut(), || {
        let Some(raw_content) = c_to_str(content) else {
            return ffi_error_json("invalid null or non-utf8 string");
        };

        let nodes = crate::parser::parse_subscription(raw_content, None);
        match serde_json::to_string(&nodes) {
            Ok(json) => to_c_string(json),
            Err(e) => ffi_error_json(&format!("serialization failed: {e}")),
        }
    })
}

/// 快捷获取订阅文本中包含的可用节点数量。
///
/// # Safety
/// 调用方必须保证 `content` 要么为 NULL，要么指向一段以 NUL 结尾、在本次调用期间
/// 保持有效的合法 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn vpn_parse_nodes_count(content: *const c_char) -> i32 {
    ffi_catch(-1, || {
        let Some(raw_content) = c_to_str(content) else {
            return -1;
        };
        let nodes = crate::parser::parse_subscription(raw_content, None);
        i32::try_from(nodes.len()).unwrap_or(i32::MAX)
    })
}

/// 将节点与配置选项编译为目标代理内核的配置内容（YAML 或 JSON 字符串）。
///
/// 参数：
/// - `kernel_kind`: 目标内核名称，支持 `"mihomo"` / `"sing-box"` / `"vp-core"` / `"xray"` / `"meow"`
/// - `node_json`: 单个节点的 JSON 字符串，反序列化为 `Node`
/// - `options_json`: 配置选项 JSON 字符串（对应 `MihomoConfigOptions`），若传 NULL 则采用默认生产配置
///
/// 输出：
/// - 成功：目标内核配置文本（Mihomo/VP-Core 为 YAML，Sing-box/Xray 为格式化 JSON）
/// - 失败：以 `{"error": "..."}` 格式返回错误原因
///
/// 注意：返回的字符串指针必须调用 [`vpn_free_string`] 释放。
///
/// # Safety
/// 调用方必须保证三个指针参数要么为 NULL，要么各自指向一段以 NUL 结尾、在本次
/// 调用期间保持有效的合法 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn vpn_compile_config(
    kernel_kind: *const c_char,
    node_json: *const c_char,
    options_json: *const c_char,
) -> *mut c_char {
    ffi_catch(std::ptr::null_mut(), || {
        let k_str = match c_to_opt_str(kernel_kind) {
            Ok(Some(s)) => s,
            Ok(None) => return ffi_error_json("kernel_kind must not be null"),
            Err(_) => return ffi_error_json("kernel_kind is not valid utf-8"),
        };
        let n_str = match c_to_opt_str(node_json) {
            Ok(Some(s)) => s,
            Ok(None) => return ffi_error_json("node_json must not be null"),
            Err(_) => return ffi_error_json("node_json is not valid utf-8"),
        };

        let node: Node = match serde_json::from_str(n_str) {
            Ok(n) => n,
            Err(e) => return ffi_error_json(&format!("invalid node_json: {e}")),
        };

        let options: MihomoConfigOptions = match c_to_opt_str(options_json) {
            Ok(Some(opt_str)) => match serde_json::from_str(opt_str) {
                Ok(opts) => opts,
                Err(e) => return ffi_error_json(&format!("invalid options_json: {e}")),
            },
            Ok(None) => MihomoConfigOptions::default(),
            Err(_) => return ffi_error_json("options_json is not valid utf-8"),
        };

        let plan = lower_options_to_ir(&options, Some(&node));

        let result = match k_str.to_ascii_lowercase().as_str() {
            "mihomo" | "clash" => MihomoCompiler::default().compile(&plan),
            "sing-box" | "singbox" => SingBoxCompiler::default().compile(&plan),
            "vp-core" | "vpcore" | "vp_core" => VpCoreCompiler.compile(&plan),
            "xray" => XrayCompiler::default().compile(&plan),
            "meow" => MeowCompiler.compile(&plan),
            other => return ffi_error_json(&format!("unsupported kernel kind: {other}")),
        };

        match result {
            Ok(artifact) => match artifact {
                CompiledArtifact::Yaml(yaml) => to_c_string_or_error(yaml, "compiled yaml"),
                CompiledArtifact::Json(json) => to_c_string_or_error(
                    serde_json::to_string_pretty(&json).unwrap_or_else(|_| json.to_string()),
                    "compiled json",
                ),
            },
            Err(e) => ffi_error_json(&format!("compilation failed: {e}")),
        }
    })
}

/// 快速轻量 TCP 握手测速（跨平台阻塞探测，毫秒单位）。
///
/// 参数：
/// - `host`: 目标主机名或 IP 地址
/// - `port`: 端口
/// - `timeout_ms`: 超时毫秒数（例如 3000）
///
/// 返回值：
/// - >= 0：握手耗时（毫秒）
/// - -1：连接超时或解析失败
///
/// # Safety
/// 调用方必须保证 `host` 要么为 NULL，要么指向一段以 NUL 结尾、在本次调用期间
/// 保持有效的合法 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn vpn_test_tcp_latency(
    host: *const c_char,
    port: u16,
    timeout_ms: u32,
) -> i32 {
    ffi_catch(-1, || {
        let Some(host_str) = c_to_str(host) else {
            return -1;
        };

        let timeout = Duration::from_millis(u64::from(timeout_ms));
        let start = Instant::now();
        let deadline = start + timeout;

        let addrs: Vec<SocketAddr> = match (host_str, port).to_socket_addrs() {
            Ok(iter) => iter.collect(),
            Err(_) => return -1,
        };

        if addrs.is_empty() {
            return -1;
        }

        // 在总 timeout 预算内依次探测候选地址，避免多地址逐一消费完整 timeout
        for addr in addrs {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            if let Ok(_stream) = TcpStream::connect_timeout(&addr, remaining) {
                let elapsed_ms = i32::try_from(start.elapsed().as_millis()).unwrap_or(i32::MAX);
                return elapsed_ms.max(1);
            }
        }

        -1
    })
}

// ── VProxy 品牌规范导出别名 ───────────────────────────────────────

#[no_mangle]
pub extern "C" fn vproxy_version() -> *const c_char {
    vpn_version()
}

/// 释放由本 FFI 模块分配返回的 C 字符串指针（[`vpn_free_string`] 的品牌别名）。
///
/// # Safety
/// 调用方必须确保传入的指针是由本库 FFI 函数返回的有效堆分配指针，且未被重复释放。
#[no_mangle]
pub unsafe extern "C" fn vproxy_free_string(ptr: *mut c_char) {
    vpn_free_string(ptr);
}

/// 解析订阅文本或多行节点链接为 JSON 字符串（[`vpn_parse_subscription`] 的品牌别名）。
///
/// # Safety
/// 调用方必须保证 `content` 要么为 NULL，要么指向一段以 NUL 结尾、在本次调用期间
/// 保持有效的合法 UTF-8 C 字符串；返回指针须用 [`vproxy_free_string`] 释放。
#[no_mangle]
pub unsafe extern "C" fn vproxy_parse_subscription(content: *const c_char) -> *mut c_char {
    vpn_parse_subscription(content)
}

/// 快捷获取订阅文本中包含的可用节点数量（[`vpn_parse_nodes_count`] 的品牌别名）。
///
/// # Safety
/// 调用方必须保证 `content` 要么为 NULL，要么指向一段以 NUL 结尾、在本次调用期间
/// 保持有效的合法 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn vproxy_parse_nodes_count(content: *const c_char) -> i32 {
    vpn_parse_nodes_count(content)
}

/// 将节点与配置选项编译为目标内核配置（[`vpn_compile_config`] 的品牌别名）。
///
/// # Safety
/// 调用方必须保证三个指针参数要么为 NULL，要么各自指向一段以 NUL 结尾、在本次
/// 调用期间保持有效的合法 UTF-8 C 字符串；返回指针须用 [`vproxy_free_string`] 释放。
#[no_mangle]
pub unsafe extern "C" fn vproxy_compile_config(
    kernel_kind: *const c_char,
    node_json: *const c_char,
    options_json: *const c_char,
) -> *mut c_char {
    vpn_compile_config(kernel_kind, node_json, options_json)
}

/// 快速轻量 TCP 握手测速（[`vpn_test_tcp_latency`] 的品牌别名）。
///
/// # Safety
/// 调用方必须保证 `host` 要么为 NULL，要么指向一段以 NUL 结尾、在本次调用期间
/// 保持有效的合法 UTF-8 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn vproxy_test_tcp_latency(
    host: *const c_char,
    port: u16,
    timeout_ms: u32,
) -> i32 {
    vpn_test_tcp_latency(host, port, timeout_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    #[test]
    fn test_ffi_version() {
        let v_ptr = vpn_version();
        let c_str = unsafe { CStr::from_ptr(v_ptr) };
        assert_eq!(c_str.to_str().unwrap(), env!("CARGO_PKG_VERSION"));

        let v2_ptr = vproxy_version();
        let c2_str = unsafe { CStr::from_ptr(v2_ptr) };
        assert_eq!(c2_str.to_str().unwrap(), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn test_ffi_parse_subscription() {
        let uri = "ss://YWVzLTEyOC1nY206cGFzc3dvcmRAMTI3LjAuMC4xOjgzODg=#TestNode";
        let c_uri = CString::new(uri).unwrap();

        unsafe {
            let count = vpn_parse_nodes_count(c_uri.as_ptr());
            assert_eq!(count, 1);

            let json_ptr = vpn_parse_subscription(c_uri.as_ptr());
            assert!(!json_ptr.is_null());
            let json_str = CStr::from_ptr(json_ptr).to_str().unwrap();
            assert!(json_str.contains("TestNode"));
            assert!(json_str.contains("127.0.0.1"));

            vpn_free_string(json_ptr);
        }
    }

    #[test]
    fn test_ffi_compile_config() {
        let uri = "ss://YWVzLTEyOC1nY206cGFzc3dvcmRAMTI3LjAuMC4xOjgzODg=#CompileTest";
        let nodes = crate::parser::parse_subscription(uri, None);
        assert_eq!(nodes.len(), 1);

        let node_json = serde_json::to_string(&nodes[0]).unwrap();
        let c_node = CString::new(node_json).unwrap();
        let c_kernel_mihomo = CString::new("mihomo").unwrap();
        let c_kernel_sb = CString::new("sing-box").unwrap();

        unsafe {
            // 1. Mihomo 编译
            let config_ptr =
                vpn_compile_config(c_kernel_mihomo.as_ptr(), c_node.as_ptr(), std::ptr::null());
            assert!(!config_ptr.is_null());
            let config_str = CStr::from_ptr(config_ptr).to_str().unwrap();
            assert!(
                config_str.contains("proxies"),
                "config should contain proxies: {config_str}"
            );
            assert!(config_str.contains("CompileTest"));
            vpn_free_string(config_ptr);

            // 2. Sing-box 编译 (测试 Hysteria2 协议)
            let hy2_uri = "hysteria2://test_pass@127.0.0.1:443#Hy2CompileTest";
            let hy2_nodes = crate::parser::parse_subscription(hy2_uri, None);
            assert_eq!(hy2_nodes.len(), 1);
            let hy2_node_json = serde_json::to_string(&hy2_nodes[0]).unwrap();
            let c_hy2_node = CString::new(hy2_node_json).unwrap();

            let config_sb_ptr =
                vpn_compile_config(c_kernel_sb.as_ptr(), c_hy2_node.as_ptr(), std::ptr::null());
            assert!(!config_sb_ptr.is_null());
            let config_sb_str = CStr::from_ptr(config_sb_ptr).to_str().unwrap();
            assert!(
                config_sb_str.contains("outbounds"),
                "sing-box config should contain outbounds: {config_sb_str}"
            );
            assert!(config_sb_str.contains("hysteria2"));
            assert!(config_sb_str.contains("127.0.0.1"));
            vpn_free_string(config_sb_ptr);
        }
    }

    #[test]
    fn test_ffi_tcp_latency_invalid() {
        // 无效域名解析失败，测试返回 -1（且不受本机全局 TUN 网卡接管影响）
        let invalid_host = CString::new("nonexistent.invalid").unwrap();
        unsafe {
            let latency = vpn_test_tcp_latency(invalid_host.as_ptr(), 54321, 100);
            assert_eq!(latency, -1);
        }
    }

    #[test]
    fn test_ffi_error_json_escapes_special_chars() {
        let valid_nodes = crate::parser::parse_subscription(
            "ss://YWVzLTEyOC1nY206cGFzc3dvcmRAMTI3LjAuMC4xOjgzODg=#T",
            None,
        );
        let good_node = CString::new(serde_json::to_string(&valid_nodes[0]).unwrap()).unwrap();
        let bad_kernel = CString::new("bad\"kernel\nline").unwrap();
        unsafe {
            let err_ptr =
                vpn_compile_config(bad_kernel.as_ptr(), good_node.as_ptr(), std::ptr::null());
            assert!(!err_ptr.is_null());
            let err_str = CStr::from_ptr(err_ptr).to_str().unwrap();
            let parsed: serde_json::Value =
                serde_json::from_str(err_str).expect("error output must always be valid JSON");
            assert!(parsed["error"]
                .as_str()
                .unwrap()
                .contains("bad\"kernel\nline"));
            vpn_free_string(err_ptr);
        }
    }
}
